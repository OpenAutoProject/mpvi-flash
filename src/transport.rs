//! The MPVI wire: one frame out, one reply in, and the resync gate.
//!
//! `send()` drains stale frames, then chooses the frame type. `request()`
//! sends, then owns the reply until a short frame or the last chunk. One
//! primitive reads replies; `Reply` owns what a reply means.

use std::time::{Duration, Instant};

use crate::backend::{Backend, UsbDevice, create_backend};
use crate::errors::Error;
use crate::framing::{
    Route, build_long_chunk, build_short_packet, hex_preview, parse_long_frame, parse_response,
    parse_short_frame,
};

/// Per-response budget: 1 s. Info commands answer in under 10 ms and
/// enter-programming in under 20 ms, so this is margin, not a guess.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);

/// Which frame carried a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Long,
    Short,
}

/// One device reply: the frame's data, status byte intact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub raw: Vec<u8>,
    pub frame: FrameKind,
}

impl Reply {
    pub fn payload(&self) -> &[u8] {
        self.raw.get(1..).unwrap_or(&[])
    }

    pub fn success(&self) -> bool {
        parse_response(&self.raw).2
    }

    /// Everything after the status byte when the device acked; `None` on a NAK.
    pub fn payload_if_acked(&self) -> Option<&[u8]> {
        self.success().then(|| self.payload())
    }

    /// True only when the whole reply is `expected`: the exact-ack rule.
    pub fn is_exactly(&self, expected: &[u8]) -> bool {
        self.raw == expected
    }
}

/// One command to send, and how its reply must be read.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub route: Route,
    pub payload: &'a [u8],
    pub timeout: Duration,
    pub force_long: bool,
    pub max_read_ms: u32,
    pub reply_route: Option<Route>,
}

impl<'a> Request<'a> {
    /// A plain request: default budget, frame type chosen from the payload.
    pub fn new(route: Route, payload: &'a [u8]) -> Self {
        Self {
            route,
            payload,
            timeout: DEFAULT_TIMEOUT,
            force_long: false,
            max_read_ms: 1000,
            reply_route: None,
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Send a one-byte command as a long chunk.
    ///
    /// A one-byte short packet is silently ignored by the device, so every
    /// one-byte command has to take this flag.
    pub fn force_long(mut self) -> Self {
        self.force_long = true;
        self
    }

    pub fn max_read_ms(mut self, max_read_ms: u32) -> Self {
        self.max_read_ms = max_read_ms;
        self
    }

    /// For the one command whose answer arrives on a different route.
    pub fn reply_route(mut self, reply_route: Route) -> Self {
        self.reply_route = Some(reply_route);
        self
    }
}

/// How a backend is created: one call per `open`.
///
/// A boxed closure, not a function pointer: a test factory returns a clone of
/// its fake on every open, so the fake survives a reconnect through the same
/// seam production uses.
pub type BackendFactory =
    Box<dyn FnMut(&UsbDevice, bool) -> Result<Option<Box<dyn Backend>>, Error>>;

/// The USB link: open it, feed it frames, read replies back.
pub struct MpviTransport {
    usb: UsbDevice,
    backend: Option<Box<dyn Backend>>,
    factory: BackendFactory,
    verbose: bool,
    pub resync_bytes: usize,
}

impl MpviTransport {
    /// A transport that opens a real device on `open()`.
    pub fn new(usb: UsbDevice, verbose: bool) -> Self {
        Self {
            usb,
            backend: None,
            factory: Box::new(create_backend),
            verbose,
            resync_bytes: 0,
        }
    }

    /// A transport that builds its backend with `factory` on every open.
    pub fn with_factory<F>(usb: UsbDevice, factory: F, verbose: bool) -> Self
    where
        F: FnMut(&UsbDevice, bool) -> Result<Option<Box<dyn Backend>>, Error> + 'static,
    {
        Self {
            factory: Box::new(factory),
            ..Self::new(usb, verbose)
        }
    }

    // ── Connection ───────────────────────────────────────────────────

    /// Open the link. True when the factory produced a backend.
    ///
    /// Asks for a new backend on every open; a dead handle fails every read.
    pub fn open(&mut self) -> Result<bool, Error> {
        self.close();
        self.backend = (self.factory)(&self.usb, self.verbose)?;
        if self.backend.is_none() && self.verbose {
            eprintln!("No MPVI device found");
        }
        Ok(self.backend.is_some())
    }

    pub fn close(&mut self) {
        if let Some(backend) = self.backend.as_mut() {
            backend.close();
        }
        self.backend = None;
    }

    // ── One command, one reply ───────────────────────────────────────

    /// Send one command and own its reply.
    ///
    /// One termination rule for every command: a short frame ends the reply;
    /// long chunks are assembled until the last-chunk flag. `None` means the
    /// device stayed mute — never "the command failed".
    pub fn request(&mut self, request: Request<'_>) -> Result<Option<Reply>, Error> {
        self.send(request.route, request.payload, request.force_long)?;
        let read_route = request.reply_route.unwrap_or(request.route);
        let deadline = Instant::now() + request.timeout;
        let mut buffer: Vec<u8> = Vec::new();
        let mut assembled: Vec<u8> = Vec::new();

        loop {
            // Parse before reading: one read can carry two chunks, and a frame
            // already in the buffer must not wait on the next read.
            if let Some((data, is_last, rest)) = parse_long_frame(&buffer, read_route) {
                assembled.extend_from_slice(data);
                buffer = rest.to_vec();
                if is_last {
                    return Ok(Some(Reply {
                        raw: assembled,
                        frame: FrameKind::Long,
                    }));
                }
                continue;
            }
            if let Some((raw, _rest)) = parse_short_frame(&buffer, read_route) {
                return Ok(Some(Reply {
                    raw: raw.to_vec(),
                    frame: FrameKind::Short,
                }));
            }

            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining_ms = (deadline - now).as_millis() as u64;
            let read_ms = remaining_ms.min(u64::from(request.max_read_ms)).max(1) as u32;

            if let Some(chunk) = self.read(read_ms)? {
                buffer.extend_from_slice(&chunk);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // ── Low level ────────────────────────────────────────────────────

    /// The one command gate: drain stale frames, choose the frame type.
    pub fn send(&mut self, route: Route, payload: &[u8], force_long: bool) -> Result<(), Error> {
        self.resync();
        if payload.len() == 1 || force_long {
            self.write_packet_long(route, payload)
        } else {
            self.write_packet_short(route, payload)
        }
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        let Some(backend) = self.backend.as_mut() else {
            return Ok(None);
        };
        backend.read(timeout_ms)
    }

    /// Discard frames pending at a command boundary; returns bytes dropped.
    /// A non-zero count means a command timed out or the device spoke out of
    /// turn. Drains until 5 ms pass with no payload, and stops on a device
    /// that never goes quiet.
    pub fn resync(&mut self) -> usize {
        const READ_MS: u32 = 5;
        const QUIET: Duration = Duration::from_millis(5);
        const BUDGET: Duration = Duration::from_millis(100);

        let Some(backend) = self.backend.as_mut() else {
            return 0;
        };
        let start = Instant::now();
        let mut quiet_since = start;
        let mut dropped = 0;
        while start.elapsed() < BUDGET && quiet_since.elapsed() < QUIET {
            match backend.read(READ_MS) {
                Ok(Some(chunk)) if !chunk.is_empty() => {
                    dropped += chunk.len();
                    quiet_since = Instant::now();
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if dropped > 0 {
            self.resync_bytes += dropped;
            if self.verbose {
                eprintln!("  [resync] discarded {dropped} stale bytes");
            }
        }
        dropped
    }

    fn write_packet_short(&mut self, route: Route, payload: &[u8]) -> Result<(), Error> {
        self.write_packet(build_short_packet(route, payload), "short", route)
    }

    fn write_packet_long(&mut self, route: Route, payload: &[u8]) -> Result<(), Error> {
        self.write_packet(build_long_chunk(route, payload, true, true), "long", route)
    }

    fn write_packet(&mut self, packet: Vec<u8>, kind: &str, route: Route) -> Result<(), Error> {
        if self.verbose {
            eprintln!("  >> ({kind} {route:?}) {}", hex_preview(&packet));
        }
        match self.backend.as_mut() {
            Some(backend) => backend.write(&packet),
            None => Ok(()),
        }
    }
}
