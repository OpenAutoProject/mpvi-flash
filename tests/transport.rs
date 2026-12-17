//! Transport tests: the request gates and the reopen gate.
//!
//! Silence vs NAK, stale-frame drain and short-frame termination run here,
//! against the transport itself. Reopening after a reboot reset needs a fresh
//! backend factory; that is the last gate.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mpvi_flash::errors::Error;
use mpvi_flash::internals::session::MPVI_USB;
use mpvi_flash::internals::wire::{
    Backend, DEFAULT_TIMEOUT, FrameKind, MpviTransport, Request, Route, UsbDevice, build_long_chunk,
};

use support::{FakeTransport, ScriptedTransport, hex, long_frame};

/// A transport already bound to one backend; the factory supplies a clone on
/// every open, the way production asks for a fresh handle.
fn transport_with<B>(backend: B) -> MpviTransport
where
    B: Backend + Clone + 'static,
{
    let mut transport = MpviTransport::with_factory(
        MPVI_USB,
        move |_, _| Ok(Some(Box::new(backend.clone()) as Box<dyn Backend>)),
        false,
    );
    transport.open().expect("bind the fake backend");
    transport
}

static BUILD_CALLS: AtomicUsize = AtomicUsize::new(0);

/// The first open finds a device; the next one finds a chip still resetting.
fn factory(_usb: &UsbDevice, _verbose: bool) -> Result<Option<Box<dyn Backend>>, Error> {
    let call = BUILD_CALLS.fetch_add(1, Ordering::SeqCst);
    if call == 0 {
        Ok(Some(Box::new(ScriptedTransport::new(vec![]))))
    } else {
        Ok(None)
    }
}

#[test]
fn a_reopen_asks_for_a_fresh_backend() {
    // A reopen asks for a new handle; the reboot resets the chip and reads on
    // the old handle fail.
    let mut transport = MpviTransport::with_factory(MPVI_USB, factory, false);

    assert!(transport.open().expect("first open binds the fake"));
    transport.close();
    assert!(
        !transport.open().expect("second open runs"),
        "the reopen reused the dead handle instead of asking for a new one"
    );
    assert_eq!(BUILD_CALLS.load(Ordering::SeqCst), 2);
}

#[test]
fn a_factory_backend_survives_close() {
    // Fakes have to survive the reconnect loop; the factory supplies a fresh
    // clone on every open, the way production asks for a fresh handle.
    let mut transport = transport_with(ScriptedTransport::new(vec![]));

    transport.close();
    assert!(
        transport.open().expect("reopen"),
        "the factory was not asked again"
    );
}

/// A chip that holds buffered bytes for its latency timer before reporting
/// them, the way the FTDI does: a poll shorter than the timer sees nothing.
#[derive(Clone)]
struct LatencyTransport {
    inbox: Vec<u8>,
}

impl Backend for LatencyTransport {
    fn write(&mut self, _data: &[u8]) -> Result<(), Error> {
        Ok(())
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        if self.inbox.is_empty() || timeout_ms < u32::from(MPVI_USB.latency_ms) {
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut self.inbox)))
    }

    fn close(&mut self) {}
}

#[test]
fn resync_outlasts_the_chip_latency_timer() {
    // A 1 ms drain returns before the chip's buffered stale frame, which is
    // then read as the next reply.
    let stale = vec![0x07, 0xc0, 0x81, 0x30, 0x31, 0x32, 0x30, 0x0a];
    let mut transport = transport_with(LatencyTransport {
        inbox: stale.clone(),
    });

    assert_eq!(
        transport.resync(),
        stale.len(),
        "a frame held for the chip's latency timer survived the drain"
    );
}

#[test]
fn stale_frame_does_not_satisfy_the_next_command() {
    // A late ack from a timed-out command must be discarded, not credited.
    let fake = FakeTransport::new();
    fake.push_stale(&long_frame(b"\x05"));
    let mut transport = transport_with(fake);

    let reply = transport
        .request(Request::new(Route::General, &hex("02328000")).timeout(DEFAULT_TIMEOUT))
        .expect("no transport error")
        .expect("a reply");
    assert!(reply.is_exactly(&[0x00]));
}

#[test]
fn a_short_frame_ends_a_request() {
    let mut transport = transport_with(ScriptedTransport::new(vec![
        // A short packet: route (general), length, payload, checksum.
        vec![0x00, 0x02, 0x80, 0x81],
    ]));
    let reply = transport
        .request(Request::new(Route::General, &[0x00, 0x00, 0x40, 0x00]).timeout(DEFAULT_TIMEOUT))
        .expect("no transport error")
        .expect("a reply");

    assert_eq!(reply.frame, FrameKind::Short);
    assert_eq!(reply.raw, vec![0x80]);
}

#[test]
fn two_chunks_in_one_read_are_assembled_without_a_second_read() {
    // A single read can carry both chunks, so the buffer is parsed again before
    // the next read. A second read is not needed and would stall when D2XX
    // answers an empty read with `None`.
    let first = b"\x80\x01\x02";
    let second = b"\x03\x04";
    let mut blob = build_long_chunk(Route::General, first, true, false);
    blob.extend_from_slice(&build_long_chunk(Route::General, second, false, true));

    let mut transport = transport_with(ScriptedTransport::new(vec![blob]));
    let reply = transport
        .request(
            Request::new(Route::General, &[0x00, 0x00, 0x40, 0x00])
                .timeout(Duration::from_millis(100)),
        )
        .expect("no transport error")
        .expect("a reply");

    let mut expected = first.to_vec();
    expected.extend_from_slice(second);
    assert_eq!(reply.frame, FrameKind::Long);
    assert_eq!(reply.raw, expected);
}

#[test]
fn request_tells_silence_from_a_nak() {
    // A dead link and a refusal are different facts, even when both fail.
    let request = || Request::new(Route::General, b"\x00").timeout(Duration::from_millis(50));

    let mut silent = transport_with(ScriptedTransport::new(vec![]));
    assert!(
        silent
            .request(request())
            .expect("no transport error")
            .is_none()
    );

    let mut nak = transport_with(ScriptedTransport::new(vec![long_frame(b"\x05")]));
    let reply = nak
        .request(request())
        .expect("no transport error")
        .expect("a reply");
    assert_eq!(reply.raw, b"\x05");
    assert!(!reply.success());
}
