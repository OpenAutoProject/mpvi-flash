//! Shared test support: synthetic containers, fake transports, a device with no
//! hardware behind it.
//!
//! No real firmware lives here: images never enter git.
//!
//! `FakeTransport` answers the frames the device sends, so it can back the whole
//! flash pipeline. `ScriptedTransport` answers whatever a test hands it, for the
//! commands whose replies must be exactly wrong. `bootloader_device` binds
//! either to a real `MpviDevice` without running discovery.

#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;

use mpvi_flash::api::{DeviceApi, DeviceInfo, DeviceState, FlashReport, ImagePlan};
use mpvi_flash::container::{Built, FirmwareImage, load_image_bytes};
use mpvi_flash::errors::Error;
use mpvi_flash::internals::session::MpviDevice;
use mpvi_flash::internals::wire::{Backend, Route, build_long_chunk};
use mpvi_flash::pipeline::{Clock, FlashEvent, FlashResult, FlashStage};

// ── Frame helpers ───────────────────────────────────────────────────────

/// Decode a hex string, panicking on a typo — test vectors are pasted, not typed.
pub fn hex(text: &str) -> Vec<u8> {
    assert!(
        text.len().is_multiple_of(2),
        "hex vector has an odd length: {text}"
    );
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("hex"))
        .collect()
}

/// One long chunk. The transport contract is post-FTDI-header.
pub fn long_frame(payload: &[u8]) -> Vec<u8> {
    build_long_chunk(Route::General, payload, true, true)
}

/// A long frame: status byte, then the payload the command returns.
fn with_status(status: u8, rest: &[u8]) -> Vec<u8> {
    let mut body = vec![status];
    body.extend_from_slice(rest);
    long_frame(&body)
}

fn route_of(byte: u8) -> Route {
    if byte & 0xE0 == Route::Config.byte() {
        Route::Config
    } else {
        Route::General
    }
}

// ── Container builder ───────────────────────────────────────────────────

/// One segment in the builder: type id, erase payload, program blocks.
pub type SegmentSpec = (i32, Vec<u8>, Vec<Vec<u8>>);

/// Everything the container header carries, with the reference defaults.
pub struct ContainerOptions {
    pub name: Vec<u8>,
    pub hardware_version: i32,
    pub firmware_version: i32,
    pub part_code: i32,
    pub built: Built,
}

impl Default for ContainerOptions {
    fn default() -> Self {
        Self {
            name: b"mpvi-fw".to_vec(),
            hardware_version: 121,
            firmware_version: 120,
            part_code: 6220,
            built: Built::from_civil(2015, 10, 1, 21, 42, 59),
        }
    }
}

fn varint(mut value: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Three int32, a .NET DateTime, a length-prefixed label, then segments.
pub fn build_container(segments: &[SegmentSpec], options: ContainerOptions) -> Vec<u8> {
    let mut blob = Vec::new();
    blob.extend_from_slice(&options.hardware_version.to_le_bytes());
    blob.extend_from_slice(&options.firmware_version.to_le_bytes());
    blob.extend_from_slice(&options.part_code.to_le_bytes());
    blob.extend_from_slice(&options.built.ticks.to_le_bytes());
    blob.extend(varint(options.name.len()));
    blob.extend_from_slice(&options.name);
    blob.extend_from_slice(&(segments.len() as i32).to_le_bytes());
    for (type_id, erase, blocks) in segments {
        blob.extend_from_slice(&type_id.to_le_bytes());
        blob.extend_from_slice(&(erase.len() as i32).to_le_bytes());
        blob.extend_from_slice(erase);
        blob.extend_from_slice(&(blocks.len() as i32).to_le_bytes());
        for block in blocks {
            blob.extend_from_slice(&(block.len() as i32).to_le_bytes());
            blob.extend_from_slice(block);
        }
    }
    blob
}

/// A file in the system temp dir, removed by the test that made it.
pub fn temp_image(name: &str, blob: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("mpvi-flash-rust-{}-{name}", std::process::id()));
    std::fs::write(&path, blob).expect("write temp image");
    path
}

/// A parsed image built from the synthetic container, for pipeline tests.
pub fn image_from(segments: &[SegmentSpec]) -> FirmwareImage {
    load_image_bytes(&build_container(segments, ContainerOptions::default()))
        .expect("synthetic image parses")
}

// ── Fake transports ─────────────────────────────────────────────────────

const ROM: &[u8] = b"\x00\x3f\x00\x81\x00";

/// The ROM-info block the fake device answers with at a security level.
pub fn rom_info(level: u8) -> Vec<u8> {
    let mut rom = ROM.to_vec();
    rom.push(level);
    rom.extend_from_slice(b"\x00\x00\xff");
    rom
}

struct FakeState {
    level: u8,
    max_level: u8,
    firmware: String,
    hardware: String,
    honour_reboot: bool,
    refuse_program: bool,
    /// Answer the status command with the 2-byte challenge of an app-erased
    /// unit until the key array arrives.
    challenged: bool,
    keyed: bool,
    writes: Vec<(Route, Vec<u8>)>,
    inbox: Vec<u8>,
    closed: bool,
}

/// Minimal MPVI stand-in: framing in, canned frames out.
#[derive(Clone)]
pub struct FakeTransport {
    state: Rc<RefCell<FakeState>>,
}

impl Default for FakeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTransport {
    pub fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(FakeState {
                level: 0,
                max_level: 0,
                firmware: "0120".to_owned(),
                hardware: "0121".to_owned(),
                honour_reboot: true,
                refuse_program: false,
                challenged: false,
                keyed: false,
                writes: Vec::new(),
                inbox: Vec::new(),
                closed: false,
            })),
        }
    }

    // ── knobs ────────────────────────────────────────────────────────

    /// What the device answers the firmware and hardware queries with.
    pub fn identity(&self, firmware: &str, hardware: &str) {
        let mut state = self.state.borrow_mut();
        state.firmware = firmware.to_owned();
        state.hardware = hardware.to_owned();
    }

    pub fn honour_reboot(&self, honour: bool) {
        self.state.borrow_mut().honour_reboot = honour;
    }

    pub fn refuse_program(&self, refuse: bool) {
        self.state.borrow_mut().refuse_program = refuse;
    }

    /// Behave like an app-erased unit: status answers the 2-byte challenge, the
    /// key array is accepted, and the ordinary flash order is then refused
    /// until the OS is erased.
    pub fn challenged(&self, challenged: bool) {
        self.state.borrow_mut().challenged = challenged;
    }

    /// Drop bytes the device "already sent", the way a late ack arrives.
    pub fn push_stale(&self, bytes: &[u8]) {
        self.state.borrow_mut().inbox.extend_from_slice(bytes);
    }

    pub fn level(&self) -> u8 {
        self.state.borrow().level
    }

    pub fn max_level(&self) -> u8 {
        self.state.borrow().max_level
    }

    pub fn closed(&self) -> bool {
        self.state.borrow().closed
    }

    /// Everything written to the device, in order.
    pub fn writes(&self) -> Vec<(Route, Vec<u8>)> {
        self.state.borrow().writes.clone()
    }

    /// What the device would hand back next, if anything.
    pub fn pending(&self) -> Option<Vec<u8>> {
        let mut state = self.state.borrow_mut();
        if state.inbox.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut state.inbox);
        Some(data)
    }

    /// `(kind, payload)` for erase/program frames, in order.
    pub fn operations(&self) -> Vec<(String, Vec<u8>)> {
        self.state
            .borrow()
            .writes
            .iter()
            .filter_map(|(_, payload)| {
                if payload.len() == 4 && payload[0] == 0x02 {
                    Some(("erase".to_owned(), payload.clone()))
                } else if payload[0] == 0x03 && payload.len() > 4 {
                    Some(("program".to_owned(), payload.clone()))
                } else if payload[0] == 0x00 && payload.len() == 4 {
                    Some(("status".to_owned(), payload.clone()))
                } else {
                    None
                }
            })
            .collect()
    }

    // ── protocol emulation ───────────────────────────────────────────

    fn decode(data: &[u8]) -> (Route, Vec<u8>) {
        let route = route_of(data[0]);
        if data[1] & 0xC0 == 0xC0 {
            // flags byte: long chunk
            let length = usize::from(data[0] & 0x1F) - 2;
            return (route, data[2..2 + length].to_vec());
        }
        let length = (usize::from(data[0] & 0x1F) << 8) | usize::from(data[1]);
        (route, data[2..2 + length - 1].to_vec())
    }

    fn answer(&self, route: Route, payload: &[u8]) {
        let mut state = self.state.borrow_mut();
        let level = state.level;
        let command = payload[0];

        // The app-erased unit answers only status, with a 2-byte challenge,
        // until its key array is accepted; then it reports P0002.
        let challenge_frame = [
            0x07, 0x50, 0x30, 0x30, 0x30, 0x32, 0x20, 0x3f, 0x00, 0xfd, 0x00,
        ];
        let challenged_status = state.challenged && payload == [0x00, 0x00, 0x40, 0x00];

        let frame: Option<Vec<u8>> = if challenged_status && !state.keyed {
            Some(long_frame(&[0x81, 0x32]))
        } else if challenged_status {
            Some(long_frame(&challenge_frame))
        } else if state.challenged && payload.len() == 22 {
            state.keyed = true;
            Some(long_frame(&challenge_frame))
        } else if route == Route::Config {
            // enter programming mode: status, five tag bytes ("R0002"), then
            // ROM[0..5].
            let mut body = vec![0x07, 0x52, 0x30, 0x30, 0x30, 0x32];
            body.extend_from_slice(&[0x00, 0x3f, 0x00, 0x81, 0x00]);
            Some(long_frame(&body))
        } else if payload.len() == 1 {
            let firmware = state.firmware.clone();
            let hardware = state.hardware.clone();
            match command {
                1 => Some(with_status(0x81, firmware.as_bytes())),
                2 => Some(with_status(0x82, hardware.as_bytes())),
                4 => Some(with_status(0x84, b"1234567890")),
                7 => {
                    let mut seed = vec![0u8; 28];
                    seed[0] = 0x00;
                    seed[1] = 0x12;
                    seed[27] = 0x34;
                    Some(with_status(0x87, &seed))
                }
                9 => Some(with_status(0x89, b"0000006220")),
                10 => Some(with_status(0x8a, &rom_info(level))),
                _ => None,
            }
        } else if command == 8 {
            // unlock reply: the fake trusts the host, like the real device does
            // when the key is right.
            state.level += 1;
            state.max_level = state.max_level.max(state.level);
            Some(with_status(0x88, &[0u8; 8]))
        } else if command == 0 {
            // status: 9-byte ROM info
            Some(with_status(0x80, &rom_info(state.level)))
        } else if command == 7 && payload.len() == 4 {
            // reboot
            if state.honour_reboot {
                state.level = 0;
            }
            None
        } else if state.refuse_program && command == 0x03 && payload.len() > 4 {
            Some(long_frame(b"\x05"))
        } else {
            // erase / program ack
            Some(long_frame(b"\x00"))
        };

        if let Some(frame) = frame {
            state.inbox.extend(frame);
        }
    }
}

impl Backend for FakeTransport {
    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        let (route, payload) = Self::decode(data);
        self.state
            .borrow_mut()
            .writes
            .push((route, payload.clone()));
        self.answer(route, &payload);
        Ok(())
    }

    fn read(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.pending())
    }

    fn close(&mut self) {
        self.state.borrow_mut().closed = true;
    }
}

/// Answer each write with the next scripted long frame; optional stale bytes.
#[derive(Clone)]
pub struct ScriptedTransport {
    replies: Vec<Vec<u8>>,
    inbox: Vec<u8>,
}

impl ScriptedTransport {
    pub fn new(replies: Vec<Vec<u8>>) -> Self {
        Self {
            replies,
            inbox: Vec::new(),
        }
    }

    pub fn with_stale(replies: Vec<Vec<u8>>, stale: &[u8]) -> Self {
        Self {
            replies,
            inbox: stale.to_vec(),
        }
    }
}

impl Backend for ScriptedTransport {
    fn write(&mut self, _data: &[u8]) -> Result<(), Error> {
        if !self.replies.is_empty() {
            let reply = self.replies.remove(0);
            self.inbox.extend(reply);
        }
        Ok(())
    }

    fn read(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        if self.inbox.is_empty() {
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut self.inbox)))
    }

    fn close(&mut self) {}
}

// ── Devices ─────────────────────────────────────────────────────────────

/// Never sleeps: the pipeline's order without real delays.
pub struct NoSleep;

impl Clock for NoSleep {
    fn sleep(&self, _duration: std::time::Duration) {}
}

/// A backend that can be handed to the factory more than once.
#[derive(Clone)]
struct SharedBackend(Rc<RefCell<Box<dyn Backend>>>);

impl Backend for SharedBackend {
    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0.borrow_mut().write(data)
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        self.0.borrow_mut().read(timeout_ms)
    }

    fn close(&mut self) {
        self.0.borrow_mut().close();
    }
}

/// A device whose factory returns a clone of the same backend on every open.
pub fn device_from_backend(backend: Box<dyn Backend>) -> MpviDevice {
    let shared = SharedBackend(Rc::new(RefCell::new(backend)));
    MpviDevice::with_factory(
        move |_, _| Ok(Some(Box::new(shared.clone()) as Box<dyn Backend>)),
        false,
    )
}

/// Skip discovery: these tests exercise commands on a mute device.
pub fn bootloader_device(backend: Box<dyn Backend>) -> MpviDevice {
    let mut device = device_from_backend(backend);
    device.open().expect("bind injected backend");
    device
}

// ── Service stub ────────────────────────────────────────────────────────

/// What a test wants to observe after the service used the stub.
#[derive(Default)]
pub struct StubState {
    pub closed: bool,
    pub flashes: usize,
    /// The outcome `flash` reports; `None` is a clean successful flash.
    pub outcome: Option<FlashResult>,
    /// Make `flash` fail as if the link dropped.
    pub fail_flash: bool,
}

/// A device identity, as the device layer reports one.
pub fn device_info(
    firmware: &str,
    hardware: &str,
    part_number: &str,
    security_level: Option<u8>,
) -> DeviceInfo {
    DeviceInfo {
        firmware: firmware.into(),
        hardware: hardware.into(),
        part_number: part_number.to_owned(),
        rom: b"\x8a".to_vec(),
        security_level,
        serial: String::new(),
    }
}

/// Answers like `api.Device` without a USB link behind it.
pub struct StubDevice {
    pub info: Option<DeviceInfo>,
    /// Running, bootloader (proven) or silent — never inferred from silence.
    pub device_state: DeviceState,
    pub state: Rc<RefCell<StubState>>,
}

impl StubDevice {
    pub fn new(info: Option<DeviceInfo>) -> Self {
        let device_state = if info.is_some() {
            DeviceState::Running
        } else {
            DeviceState::Silent
        };
        Self {
            info,
            device_state,
            state: Rc::new(RefCell::new(StubState::default())),
        }
    }

    /// The default outcome of a stub flash, and a handle to observe it.
    pub fn shared(info: Option<DeviceInfo>) -> (Self, Rc<RefCell<StubState>>) {
        let device = Self::new(info);
        let state = device.state.clone();
        (device, state)
    }
}

impl DeviceApi for StubDevice {
    fn info(&self) -> Option<&DeviceInfo> {
        self.info.as_ref()
    }

    fn state(&self) -> DeviceState {
        self.device_state
    }

    fn discarded_bytes(&self) -> usize {
        0
    }

    fn plan<'a>(&self, image: &'a FirmwareImage) -> ImagePlan<'a> {
        ImagePlan::new(self.info.as_ref(), image)
    }

    fn flash(
        &mut self,
        _plan: ImagePlan<'_>,
        on_event: Option<&mut dyn FnMut(&FlashEvent)>,
    ) -> Result<FlashReport, Error> {
        if self.state.borrow().fail_flash {
            return Err(Error::DeviceUnavailable("link dropped".to_owned()));
        }
        self.state.borrow_mut().flashes += 1;
        if let Some(callback) = on_event {
            callback(&FlashEvent {
                stage: FlashStage::Erase,
                percent: 30,
                segment: Some("OS1".to_owned()),
            });
            callback(&FlashEvent {
                stage: FlashStage::Done,
                percent: 100,
                segment: None,
            });
        }
        let result = self
            .state
            .borrow()
            .outcome
            .clone()
            .unwrap_or_else(|| FlashResult::succeeded(0, None));
        let info = if result.ok { self.info.clone() } else { None };
        Ok(FlashReport {
            result,
            info,
            warnings: Vec::new(),
        })
    }

    fn close(&mut self) {
        self.state.borrow_mut().closed = true;
    }
}
