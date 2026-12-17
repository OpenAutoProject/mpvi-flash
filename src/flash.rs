//! Everything MPVI-specific about flashing: the plan, the numbers, the device.
//!
//! `pipeline.rs` owns the order; this file owns the answers. Which segment types
//! each phase takes, the timeouts and retry counts, what unlock and reboot are,
//! and what counts as a successful flash (security level 0 after the reboot).

use std::time::Duration;

use crate::device::{DeviceState, MpviDevice};
use crate::errors::Error;
use crate::framing::to_hex;
use crate::pipeline::{
    Clock, FirmwareSegment, FlashDevice, FlashFailure, FlashResult, FlashStage, Phase, PhaseKind,
    Plan, Progress, percent, run_after_prepare,
};
use crate::transport::DEFAULT_TIMEOUT;

// Erase acks: 2 s, except the EEPROM phase, which allows 30 s. Program acks:
// 1 s. Erase answers in 0.5-0.7 s and program acks in 60-100 ms, so both have
// margin without being guesses.
pub const ERASE_TIMEOUT: Duration = Duration::from_secs(2);
pub const PROGRAM_TIMEOUT: Duration = Duration::from_secs(1);
pub const EEPROM_ERASE_TIMEOUT: Duration = Duration::from_secs(30);

pub const MAX_ERASE_RETRIES: u32 = 10;
pub const MAX_PROGRAM_RETRIES: u32 = 10;
pub const UNLOCK_LEVEL: u8 = 3;

// Status exchanges. The one before the first block can take a second or more
// while the device commits OS; the final check gets five tries.
pub const BOUNDARY_STATUS_ATTEMPTS: u32 = 20;
pub const FINAL_STATUS_ATTEMPTS: u32 = 5;
pub const STATUS_RETRY_DELAY: Duration = Duration::from_millis(200);

pub const REBOOT_DELAY: Duration = Duration::from_millis(1500);
pub const MAX_RECONNECT_ATTEMPTS: u32 = 10;
pub const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// A phase with MPVI's usual timeouts and retry counts.
fn phase(
    name: &'static str,
    region: PhaseKind,
    erase: bool,
    program: bool,
    percent: (i32, i32),
) -> Phase {
    Phase {
        name,
        region,
        erase,
        program,
        erase_timeout: ERASE_TIMEOUT,
        program_timeout: PROGRAM_TIMEOUT,
        erase_retries: MAX_ERASE_RETRIES,
        program_retries: MAX_PROGRAM_RETRIES,
        percent,
        settle_after: 0,
        interleave: false,
    }
}

/// Four phases, one region class each, in this order:
///
/// 1. erase the blocks
/// 2. erase + program OS 1 and 2, then a status
/// 3. program the blocks, erasing one only after it refuses
/// 4. erase + program EEPROM, one segment at a time
///
/// The status after phase 2 is not decoration: without it the device NAKs
/// Block32, and no delay substitutes. Boot is in no phase — the container
/// refuses an image that carries it.
pub fn mpvi_plan() -> Plan {
    let mut os = phase("OS", PhaseKind::Os, true, true, (30, 55));
    os.settle_after = BOUNDARY_STATUS_ATTEMPTS;

    let mut eeprom = phase("EEPROM", PhaseKind::Eeprom, true, true, (88, 90));
    eeprom.erase_timeout = EEPROM_ERASE_TIMEOUT;
    eeprom.erase_retries = 1;
    eeprom.program_retries = 1;
    eeprom.interleave = true;

    Plan {
        phases: vec![
            phase("blocks", PhaseKind::Block, true, false, (15, 30)),
            os,
            phase("blocks", PhaseKind::Block, false, true, (55, 88)),
            eeprom,
        ],
        final_check: FINAL_STATUS_ATTEMPTS,
    }
}

/// The order an app-erased unit needs: OS erased before the blocks.
///
/// After the 2-byte challenge
/// is answered, the unit refuses an erase of Block32 and accepts OS1/OS2, then
/// the blocks. Same seven
/// erases and 54 programs as [`mpvi_plan`], in the order the unit accepts.
pub fn mpvi_recovery_plan() -> Plan {
    let mut os_erase = phase("OS", PhaseKind::Os, true, false, (15, 22));
    os_erase.settle_after = BOUNDARY_STATUS_ATTEMPTS;

    // The OS is written before the blocks are touched: the monitor refuses a
    // block erase until the OS image is there to write them. Block32 NAKed `05`
    // with the OS erased but not programmed.
    let mut os_program = phase("OS", PhaseKind::Os, false, true, (22, 40));
    os_program.settle_after = BOUNDARY_STATUS_ATTEMPTS;

    let mut blocks_erase = phase("blocks", PhaseKind::Block, true, false, (40, 48));
    blocks_erase.settle_after = BOUNDARY_STATUS_ATTEMPTS;

    let mut eeprom = phase("EEPROM", PhaseKind::Eeprom, true, true, (88, 90));
    eeprom.erase_timeout = EEPROM_ERASE_TIMEOUT;
    eeprom.erase_retries = 1;
    eeprom.program_retries = 1;
    eeprom.interleave = true;

    Plan {
        phases: vec![
            os_erase,
            os_program,
            blocks_erase,
            phase("blocks", PhaseKind::Block, false, true, (48, 88)),
            eeprom,
        ],
        final_check: FINAL_STATUS_ATTEMPTS,
    }
}

/// Binds an [`MpviDevice`] to the pipeline's device interface.
pub struct MpviFlash<'a> {
    device: &'a mut MpviDevice,
    clock: &'a dyn Clock,
}

impl<'a> MpviFlash<'a> {
    pub fn new(device: &'a mut MpviDevice, clock: &'a dyn Clock) -> Self {
        Self { device, clock }
    }

    /// The order this device needs, set from its ROM tail.
    ///
    /// An app-erased unit refuses a block erase until the OS is erased, and
    /// says so in its ROM flag byte; every other unit takes the ordinary order.
    pub fn plan(&self) -> Plan {
        if self.device.bootloader_os_first() {
            mpvi_recovery_plan()
        } else {
            mpvi_plan()
        }
    }
}

impl FlashDevice for MpviFlash<'_> {
    // ── Before the first erase ───────────────────────────────────────

    fn prepare(&mut self, progress: &mut Progress<'_>) -> Result<Option<FlashResult>, Error> {
        // Silence is not a state: ask the bootloader before claiming one.
        match self.device.probe_state()? {
            DeviceState::Bootloader => {
                progress.emit(FlashStage::Bootloader, 0, None);
                progress.log("device in bootloader mode — performing handshake");
                if !self.device.bootloader_handshake()? {
                    progress.log("bootloader handshake failed");
                    return Ok(Some(FlashResult::failed(
                        FlashStage::Bootloader,
                        FlashFailure::Handshake,
                    )));
                }
                progress.log(&format!(
                    "bootloader device info: {}",
                    to_hex(self.device.rom())
                ));
                progress.emit(FlashStage::Bootloader, 15, None);
                return Ok(None);
            }
            DeviceState::Silent => {
                progress.emit(FlashStage::Bootloader, 0, None);
                progress.log("device is not answering: no info, no bootloader challenge");
                return Ok(Some(FlashResult::failed(
                    FlashStage::Bootloader,
                    FlashFailure::Silent,
                )));
            }
            DeviceState::Running => {}
        }

        progress.emit(FlashStage::Unlock, 5, None);
        progress.log(&format!("security unlock to level {UNLOCK_LEVEL}"));
        if !self.device.security_unlock(UNLOCK_LEVEL)? {
            progress.log("security unlock failed");
            return Ok(Some(FlashResult::failed(
                FlashStage::Unlock,
                FlashFailure::Unlock,
            )));
        }
        progress.emit(FlashStage::Unlock, 10, None);

        progress.emit(FlashStage::ProgrammingMode, 10, None);
        progress.log("entering programming mode");
        if !self.device.enter_programming_mode()? {
            progress.log("enter programming mode failed");
            return Ok(Some(FlashResult::failed(
                FlashStage::ProgrammingMode,
                FlashFailure::ProgrammingMode,
            )));
        }
        progress.emit(FlashStage::ProgrammingMode, 15, None);
        Ok(None)
    }

    // ── During ───────────────────────────────────────────────────────

    fn erase(&mut self, segment: &FirmwareSegment, timeout: Duration) -> Result<bool, Error> {
        self.device.flash_op(&segment.erase_payload, timeout)
    }

    fn program(
        &mut self,
        _segment: &FirmwareSegment,
        block: &[u8],
        timeout: Duration,
    ) -> Result<bool, Error> {
        self.device.flash_op(block, timeout)
    }

    /// One status exchange, retried while the device commits a block.
    fn settle(
        &mut self,
        progress: &mut Progress<'_>,
        attempts: u32,
    ) -> Result<Option<Vec<u8>>, Error> {
        for _ in 0..attempts {
            if let Some(reply) = self.device.status(DEFAULT_TIMEOUT)?
                && (reply.success() || !reply.payload().is_empty())
            {
                return Ok(Some(reply.raw));
            }
            progress.log("status unanswered; waiting");
            self.clock.sleep(STATUS_RETRY_DELAY);
        }
        Ok(None)
    }

    // ── After the last program ───────────────────────────────────────

    fn reboot(&mut self) -> Result<(), Error> {
        self.device.reboot()?;
        self.clock.sleep(REBOOT_DELAY);
        Ok(())
    }

    /// USB present is not success: only level 0 means the app is running.
    fn await_application(&mut self, progress: &mut Progress<'_>) -> Result<FlashResult, Error> {
        let mut last_level = None;
        let mut last_rom: Option<Vec<u8>> = None;
        for attempt in 1..=MAX_RECONNECT_ATTEMPTS {
            progress.emit(
                FlashStage::Reconnect,
                percent(
                    usize::try_from(attempt - 1).unwrap_or(0),
                    MAX_RECONNECT_ATTEMPTS as usize,
                    96,
                    99,
                ),
                None,
            );
            self.clock.sleep(RECONNECT_DELAY);
            // A resetting device can refuse to open for a moment; that is not
            // an error, it is the next attempt.
            let opened = self.device.open().unwrap_or(false);
            if opened {
                let level = self.device.read_security_level()?;
                if level == Some(0) {
                    progress.emit(FlashStage::Done, 100, None);
                    let rom = if self.device.rom().is_empty() {
                        None
                    } else {
                        Some(self.device.rom().to_vec())
                    };
                    return Ok(FlashResult::succeeded(0, rom));
                }
                if level.is_some() {
                    last_level = level;
                    if !self.device.rom().is_empty() {
                        last_rom = Some(self.device.rom().to_vec());
                    }
                }
                progress.log(&format!(
                    "still in programming mode (level {level:?}); rebooting again"
                ));
                self.device.reboot()?;
                self.device.close();
            } else {
                progress.log(&format!(
                    "reconnect attempt {attempt}/{MAX_RECONNECT_ATTEMPTS}"
                ));
            }
        }

        let failure = if last_level.is_some() {
            FlashFailure::NeverLevelZero
        } else {
            FlashFailure::ReconnectTimeout
        };
        Ok(FlashResult {
            ok: false,
            stage: FlashStage::Reconnect,
            failure: Some(failure),
            segment: None,
            level: last_level,
            rom: last_rom,
        })
    }
}

/// Write an MPVI image. The only flash entry point.
pub fn flash_firmware(
    device: &mut MpviDevice,
    segments: &[FirmwareSegment],
    clock: &dyn Clock,
    progress: &mut Progress<'_>,
) -> Result<FlashResult, Error> {
    let mut adapter = MpviFlash::new(device, clock);
    if let Some(failure) = adapter.prepare(progress)? {
        return Ok(failure);
    }
    // One decision point: `prepare` read the ROM tail, so the order is known
    // before the first erase.
    let plan = adapter.plan();
    run_after_prepare(&mut adapter, segments, &plan, progress)
}
