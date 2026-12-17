//! MPVI commands: identity, security level, programming mode, bootloader.
//!
//! The wire is in `transport.rs` — this decides what to send and what an answer
//! means. The flash itself is `flash.rs`; the unlock handshake is
//! `security.rs`.

use crate::backend::{Backend, UsbDevice};
use crate::commands::{
    CMD_ENTER_PROG, CMD_FIRMWARE_VERSION, CMD_HARDWARE_VERSION, CMD_PART_NUMBER, CMD_REBOOT,
    CMD_ROM, CMD_SERIAL, CMD_STATUS,
};
use crate::errors::Error;
use crate::framing::{Route, to_hex};
use crate::rng;
use crate::security;
use crate::transport::{DEFAULT_TIMEOUT, FrameKind, MpviTransport, Reply, Request};
use crate::unlock::{compute_unlock_response, get_security_level};
use crate::version::FirmwareVersion;

/// A device that stopped answering is probably the bootloader: be patient.
pub const BOOTLOADER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The tested MPVI Pro is an FTDI FT2xxx: channel 1 carries the protocol stream,
/// channel 0 is the second interface. 3 Mbaud, 2 ms latency, RTS/CTS: the
/// interface throttles on CTS when its buffer is busy.
pub const MPVI_USB: UsbDevice = UsbDevice {
    vid: 0x0403,
    pid: 0xD018,
    interface: 1,
    out_endpoint: 0x04,
    in_endpoint: 0x83,
    baud: 3_000_000,
    latency_ms: 2,
    flow: 0x0100,
    // The FTDI serial every MPVI of this family reports. It is a model code, not
    // a per-unit serial, so it identifies the family and nothing finer.
    serial: "HPT00021B",
};

/// A device's identity as one value; the device module owns it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    pub firmware: FirmwareVersion,
    pub hardware: FirmwareVersion,
    pub part_number: String,
    pub rom: Vec<u8>,
    pub security_level: Option<u8>,
    pub serial: String,
}

impl DeviceInfo {
    /// The firmware version as a number, or `None` when the text carries none.
    pub fn firmware_number(&self) -> Option<i64> {
        self.firmware.number()
    }

    /// The hardware version as a number, or `None` when the text carries none.
    pub fn hardware_number(&self) -> Option<i64> {
        self.hardware.number()
    }
}

/// What the device is doing. A device that answers nothing is `Silent`; it is
/// `Bootloader` only when the bootloader answered a challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    /// Answers firmware and hardware queries: the application is running.
    Running,
    /// Mute to info queries, but the bootloader answered its status challenge.
    Bootloader,
    /// Mute to both: no firmware, no hardware version, no bootloader answer.
    Silent,
}

impl DeviceState {
    pub fn label(self) -> &'static str {
        match self {
            DeviceState::Running => "running",
            DeviceState::Bootloader => "bootloader",
            DeviceState::Silent => "silent",
        }
    }
}

/// A connected MPVI: the commands, over one USB link.
pub struct MpviDevice {
    transport: MpviTransport,
    verbose: bool,
    /// The one identity value: firmware, hardware, serial, part, ROM, level.
    info: DeviceInfo,
    /// What the device is doing, as `probe_state` last proved it.
    state: DeviceState,
    /// True when the recovered ROM's first byte selects the OS-first order,
    /// the rule the vendor tool uses (see `bootloader_needs_os_first`).
    bootloader_os_first: bool,
}

impl MpviDevice {
    fn with_transport(transport: MpviTransport, verbose: bool) -> Self {
        Self {
            transport,
            verbose,
            info: DeviceInfo::default(),
            state: DeviceState::Silent,
            bootloader_os_first: false,
        }
    }

    /// A device that opens the MPVI on `open()`; nothing is touched before it.
    pub fn new(verbose: bool) -> Self {
        Self::with_transport(MpviTransport::new(MPVI_USB, verbose), verbose)
    }

    /// A device that builds its backend with `factory` on every open.
    pub fn with_factory<F>(factory: F, verbose: bool) -> Self
    where
        F: FnMut(&UsbDevice, bool) -> Result<Option<Box<dyn Backend>>, Error> + 'static,
    {
        Self::with_transport(
            MpviTransport::with_factory(MPVI_USB, factory, verbose),
            verbose,
        )
    }

    // ── Connection ───────────────────────────────────────────────────

    /// Open the link. Nothing is asked of the device until `identify`.
    pub fn open(&mut self) -> Result<bool, Error> {
        let opened = self.transport.open()?;
        // A fresh handle means an unknown identity: a reopened device may run
        // new firmware, so nothing read before it is still evidence.
        self.info = DeviceInfo::default();
        self.state = DeviceState::Silent;
        self.bootloader_os_first = false;
        Ok(opened)
    }

    pub fn close(&mut self) {
        self.transport.close();
    }

    /// Bytes dropped to resynchronise; non-zero means a command timed out.
    pub fn discarded_bytes(&self) -> usize {
        self.transport.resync_bytes
    }

    /// Drain frames pending at a command boundary; returns bytes dropped.
    ///
    /// A late ack cannot be matched to its request, so a resync is the only
    /// recovery. The counter is what [`Self::discarded_bytes`] reports.
    pub fn resync(&mut self) -> usize {
        self.transport.resync()
    }

    /// The identity read so far; `None` when no info query answered.
    pub fn info(&self) -> Option<&DeviceInfo> {
        self.is_responsive().then_some(&self.info)
    }

    /// The ROM block last read; empty until one was read.
    pub fn rom(&self) -> &[u8] {
        &self.info.rom
    }

    /// Is there an identity to report? A mute device has none.
    fn is_responsive(&self) -> bool {
        !self.info.firmware.as_str().is_empty() || !self.info.hardware.as_str().is_empty()
    }

    /// What the device is doing, as last proven by `probe_state`.
    pub fn state(&self) -> DeviceState {
        self.state
    }

    /// What the device is doing, proven rather than inferred. A device that
    /// answers no info query is asked the bootloader's status challenge; no
    /// answer to either means `Silent`.
    pub(crate) fn probe_state(&mut self) -> Result<DeviceState, Error> {
        let state = if self.is_responsive() {
            DeviceState::Running
        } else if self.bootloader_answers()? {
            DeviceState::Bootloader
        } else {
            DeviceState::Silent
        };
        self.state = state;
        Ok(state)
    }

    /// Does the bootloader answer its status exchange?
    ///
    /// One round-trip, on the ordinary budget: this asks whether anything is
    /// there, not whether a device that just reset will come back — that is what
    /// the 5 s handshake budget is for.
    fn bootloader_answers(&mut self) -> Result<bool, Error> {
        // Only a bootloader replies to a status command with a 2-byte challenge
        // (or with an already-initialised info block).
        let Some(data) = self.bootloader_send_and_wait(CMD_STATUS, DEFAULT_TIMEOUT)? else {
            return Ok(false);
        };
        Ok(data.len() == 2 || data.len() >= 10)
    }

    /// ASCII with invalid bytes replaced and trailing NULs stripped.
    fn decode_ascii(data: &[u8]) -> String {
        String::from_utf8_lossy(data).trim_matches('\0').to_owned()
    }

    /// Verbose narration goes to stderr; stdout belongs to the CLI's facts.
    pub(crate) fn log(&self, message: &str) {
        if self.verbose {
            eprintln!("  {message}");
        }
    }

    // ── Commands ─────────────────────────────────────────────────────

    /// Send one command on GENERAL; its payload when the device acked.
    pub(crate) fn send_command(
        &mut self,
        command: &[u8],
        timeout: std::time::Duration,
    ) -> Result<Option<Vec<u8>>, Error> {
        let Some(reply) = self.request(Request::new(Route::General, command).timeout(timeout))?
        else {
            return Ok(None);
        };
        Ok(reply.payload_if_acked().map(|data| data.to_vec()))
    }

    /// The one wire exchange: a request in, its reply out.
    pub(crate) fn request(&mut self, request: Request<'_>) -> Result<Option<Reply>, Error> {
        self.transport.request(request)
    }

    /// Erase/program one payload; the ack is `0x00` in app and boot mode.
    pub fn flash_op(
        &mut self,
        payload: &[u8],
        timeout: std::time::Duration,
    ) -> Result<bool, Error> {
        let Some(reply) = self.request(Request::new(Route::General, payload).timeout(timeout))?
        else {
            return Ok(false);
        };
        let ack = reply.is_exactly(&[0x00]);
        if !ack && self.verbose {
            eprintln!("  [ack] expected 00, got {}", to_hex(&reply.raw));
        }
        Ok(ack)
    }

    /// One status round-trip: 4 bytes out, the device's state back.
    pub(crate) fn status(&mut self, timeout: std::time::Duration) -> Result<Option<Reply>, Error> {
        self.request(Request::new(Route::General, CMD_STATUS).timeout(timeout))
    }

    // ── ROM info and security ────────────────────────────────────────

    /// Read the firmware version string; empty when the device refuses.
    fn read_firmware_version(&mut self) -> Result<(), Error> {
        if let Some(data) = self.send_command(&[CMD_FIRMWARE_VERSION], DEFAULT_TIMEOUT)? {
            self.info.firmware = FirmwareVersion::parse(&Self::decode_ascii(&data));
        }
        Ok(())
    }

    /// The firmware version; reads the string first when none was.
    pub(crate) fn firmware_version(&mut self) -> Result<FirmwareVersion, Error> {
        if self.info.firmware.as_str().is_empty() {
            self.read_firmware_version()?;
        }
        Ok(self.info.firmware.clone())
    }

    /// Read the hardware version string; empty when the device refuses.
    fn read_hardware_version(&mut self) -> Result<(), Error> {
        if let Some(data) = self.send_command(&[CMD_HARDWARE_VERSION], DEFAULT_TIMEOUT)? {
            self.info.hardware = FirmwareVersion::parse(&Self::decode_ascii(&data));
        }
        Ok(())
    }

    /// Read the ROM info block and remember it; empty when refused.
    pub(crate) fn read_rom(&mut self) -> Result<Vec<u8>, Error> {
        let data = self.send_command(&[CMD_ROM], DEFAULT_TIMEOUT)?;
        let Some(data) = data.filter(|data| data.len() >= 5) else {
            return Ok(Vec::new());
        };
        self.remember_rom(data.clone());
        Ok(data)
    }

    /// Store a ROM block and derive the level when the block carries one.
    ///
    /// A 5-byte ROM tail has no level byte: keep the level already proven
    /// rather than clearing it. The ROM info block is 6+ bytes.
    fn remember_rom(&mut self, rom: Vec<u8>) {
        if let Some(level) = get_security_level(&rom) {
            self.info.security_level = Some(level);
        }
        self.info.rom = rom;
    }

    /// One ASCII command; "" when the device refuses.
    fn read_ascii(&mut self, command: u8) -> Result<String, Error> {
        Ok(match self.send_command(&[command], DEFAULT_TIMEOUT)? {
            Some(data) => Self::decode_ascii(&data),
            None => String::new(),
        })
    }

    /// Read ROM info and return the level, or `None` if the device is mute.
    pub(crate) fn read_security_level(&mut self) -> Result<Option<u8>, Error> {
        let rom = self.read_rom()?;
        Ok(get_security_level(&rom))
    }

    pub fn security_unlock(&mut self, target_level: u8) -> Result<bool, Error> {
        security::unlock(self, target_level)
    }

    // ── Device info ──────────────────────────────────────────────────

    /// Read the device's identity; `None` when it stays mute.
    ///
    /// One conversation: the two versions, serial, part number and ROM, then
    /// the proven state. `connect` and `refresh` both call this.
    pub fn identify(&mut self) -> Result<Option<DeviceInfo>, Error> {
        if self.info.firmware.as_str().is_empty() {
            self.read_firmware_version()?;
        }
        if self.info.hardware.as_str().is_empty() {
            self.read_hardware_version()?;
        }

        let serial = self.read_ascii(CMD_SERIAL)?;
        let part_number = self.read_ascii(CMD_PART_NUMBER)?;
        self.info.serial = serial;
        self.info.part_number = part_number;
        self.read_rom()?;

        self.probe_state()?;
        if self.info.firmware.as_str().is_empty() && self.info.hardware.as_str().is_empty() {
            return Ok(None);
        }
        Ok(Some(self.info.clone()))
    }

    // ── Programming mode ─────────────────────────────────────────────

    pub fn enter_programming_mode(&mut self) -> Result<bool, Error> {
        let request = Request::new(Route::Config, CMD_ENTER_PROG)
            .force_long()
            .reply_route(Route::General);
        let Some(reply) = self.transport.request(request)? else {
            self.log("Enter programming mode: timeout");
            return Ok(false);
        };

        match reply.frame {
            FrameKind::Long => {
                if reply.raw.len() < 9 {
                    return Ok(false);
                }
                // Long replies are status + tag + ROM tail: 11 bytes,
                // `07 "R0002" 00 3f 00 81 00`. A reply shorter than the tail
                // carries no ROM.
                let rom = if reply.raw.len() >= 11 {
                    reply.raw[reply.raw.len() - 5..].to_vec()
                } else {
                    Vec::new()
                };
                self.remember_rom(rom);
            }
            FrameKind::Short => {
                let payload = reply.payload();
                if payload.is_empty() {
                    return Ok(false);
                }
                if payload.len() < 5 {
                    return Ok(false);
                }
                self.remember_rom(payload[payload.len() - 5..].to_vec());
            }
        }

        self.log(&format!("Enter prog mode: ROM={}", to_hex(self.rom())));
        Ok(true)
    }

    // ── Bootloader ───────────────────────────────────────────────────

    /// Bootloader recovery: status, challenge, key array, status.
    pub fn bootloader_handshake(&mut self) -> Result<bool, Error> {
        let Some(data) = self.bootloader_send_and_wait(CMD_STATUS, BOOTLOADER_TIMEOUT)? else {
            self.log("Bootloader handshake failed (no response)");
            return Ok(false);
        };

        if data.len() >= 10 {
            self.log("Bootloader already initialized");
            self.remember_rom(Self::bootloader_rom_tail(&data).unwrap_or_default());
            // An already-initialized reply carries the tail flag and selects
            // the order the same way a challenge reply does.
            self.bootloader_os_first = self.bootloader_needs_os_first();
            return Ok(true);
        }
        if data.len() != 2 {
            self.log(&format!("Bootloader unexpected response: {}B", data.len()));
            return Ok(false);
        }

        let challenge = i64::from(data[0]) * 256 + i64::from(data[1]);
        self.log(&format!("Bootloader challenge: 0x{challenge:04x}"));
        let key = compute_unlock_response(challenge, 0, 0);
        let mut key_bytes = [0u8; 22];
        rng::fill(&mut key_bytes);
        key_bytes[10] = (key >> 8) as u8;
        key_bytes[21] = (key & 0xFF) as u8;

        let Some(data) = self.bootloader_send_and_wait(&key_bytes, BOOTLOADER_TIMEOUT)? else {
            self.log("Bootloader handshake failed (no response)");
            return Ok(false);
        };
        if data.len() < 10 {
            self.log("Bootloader handshake failed (no response)");
            return Ok(false);
        }
        self.remember_rom(Self::bootloader_rom_tail(&data).unwrap_or_default());
        self.bootloader_os_first = self.bootloader_needs_os_first();
        self.bootloader_send_and_wait(CMD_STATUS, BOOTLOADER_TIMEOUT)?;
        Ok(true)
    }

    /// The five ROM-tail bytes of a bootloader reply, or `None`. A `0x07` reply
    /// is status, five tag bytes (`P0002`/`R0002`) and the tail, so its tail
    /// starts at 6; any other reply of ten bytes or more uses `data[5..10]`.
    fn bootloader_rom_tail(data: &[u8]) -> Option<Vec<u8>> {
        match data.first()? {
            0x07 if data.len() >= 11 => Some(data[6..11].to_vec()),
            _ if data.len() >= 10 => Some(data[5..10].to_vec()),
            _ => None,
        }
    }

    /// The rule is a bit test, not a state machine: OS first when
    /// `(rom[0] & 0xA0) != 0 || (rom[0] & 0xF8) != 0`, blocks first otherwise.
    /// An app-erased unit's tail starts `0x20` and refuses a block erase
    /// until the OS is erased; a running unit starts `0x00`.
    fn bootloader_needs_os_first(&self) -> bool {
        self.info
            .rom
            .first()
            .is_some_and(|flag| flag & 0xA0 != 0 || flag & 0xF8 != 0)
    }

    pub fn bootloader_os_first(&self) -> bool {
        self.bootloader_os_first
    }

    fn bootloader_send_and_wait(
        &mut self,
        payload: &[u8],
        timeout: std::time::Duration,
    ) -> Result<Option<Vec<u8>>, Error> {
        let request = Request::new(Route::General, payload)
            .timeout(timeout)
            .max_read_ms(500);
        match self.transport.request(request)? {
            Some(Reply {
                raw,
                frame: FrameKind::Long,
            }) => Ok(Some(raw)),
            _ => Ok(None),
        }
    }

    // ── Reboot ───────────────────────────────────────────────────────

    pub fn reboot(&mut self) -> Result<(), Error> {
        self.transport.send(Route::General, CMD_REBOOT, false)
    }
}

#[cfg(test)]
mod tests {
    use super::MpviDevice;

    #[test]
    fn decode_ascii_strips_nuls_and_survives_invalid_bytes() {
        assert_eq!(MpviDevice::decode_ascii(b"0120\x00\x00"), "0120");
        assert_eq!(MpviDevice::decode_ascii(b"\xff"), "\u{fffd}");
    }
}
