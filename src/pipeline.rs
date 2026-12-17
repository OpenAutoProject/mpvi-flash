//! The generic flash pipeline: a device, a list of phases, and the order.
//!
//! Nothing here knows a command byte or a timeout. The segment vocabulary lives
//! in `segments`; this module runs a plan over it:
//!
//! ```text
//! prepare  ->  one phase per region class  ->  final check  ->  reboot
//!          ->  wait for the application
//! ```
//!
//! An image supplies segments; a phase says which of them it takes, whether it
//! erases, programs or both, with what timeouts and how many retries; the device
//! does the talking. A new device is a new plan and a new device adapter — not a
//! new pipeline. MPVI's plan and adapter live in `flash.rs`.

use std::time::Duration;

use crate::errors::Error;
pub use crate::segments::{FirmwareSegment, PhaseKind, SegmentKind};

/// Where a flash is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashStage {
    /// Refused before any device write: the image does not match this device.
    Plan,
    Bootloader,
    Unlock,
    ProgrammingMode,
    Erase,
    Program,
    Verify,
    Reboot,
    Reconnect,
    Done,
}

impl FlashStage {
    /// The wire/JSON label, e.g. `programming-mode`.
    pub fn label(self) -> &'static str {
        match self {
            FlashStage::Plan => "plan",
            FlashStage::Bootloader => "bootloader",
            FlashStage::Unlock => "unlock",
            FlashStage::ProgrammingMode => "programming-mode",
            FlashStage::Erase => "erase",
            FlashStage::Program => "program",
            FlashStage::Verify => "verify",
            FlashStage::Reboot => "reboot",
            FlashStage::Reconnect => "reconnect",
            FlashStage::Done => "done",
        }
    }
}

/// Why a flash stopped. The stage says where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashFailure {
    /// The image does not match this device; nothing was written.
    ImageMismatch,
    Handshake,
    Unlock,
    ProgrammingMode,
    NoAck,
    NeverLevelZero,
    ReconnectTimeout,
    /// The device answered nothing at all: no info query and no bootloader
    /// challenge. Distinct from `Handshake`, which is a refused challenge.
    Silent,
}

impl FlashFailure {
    /// The wire/JSON label, e.g. `never-level-zero`.
    pub fn label(self) -> &'static str {
        match self {
            FlashFailure::ImageMismatch => "image-mismatch",
            FlashFailure::Handshake => "handshake-failed",
            FlashFailure::Unlock => "unlock-rejected",
            FlashFailure::ProgrammingMode => "programming-mode-rejected",
            FlashFailure::NoAck => "no-ack",
            FlashFailure::NeverLevelZero => "never-level-zero",
            FlashFailure::ReconnectTimeout => "reconnect-timeout",
            FlashFailure::Silent => "no-response",
        }
    }
}

/// One progress update. No prose: the client renders the wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashEvent {
    pub stage: FlashStage,
    pub percent: i32,
    pub segment: Option<String>,
}

/// What the pipeline learned, including the level-0 evidence.
///
/// A device operation also returns this when it stops the flash early, so
/// "prepare failed" and "program failed" are the same shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashResult {
    pub ok: bool,
    pub stage: FlashStage,
    pub failure: Option<FlashFailure>,
    pub segment: Option<String>,
    pub level: Option<u8>,
    pub rom: Option<Vec<u8>>,
}

impl FlashResult {
    /// A flash that stopped without a segment to blame.
    pub fn failed(stage: FlashStage, failure: FlashFailure) -> Self {
        Self {
            ok: false,
            stage,
            failure: Some(failure),
            segment: None,
            level: None,
            rom: None,
        }
    }

    /// A flash that stopped while writing `segment`.
    pub fn failed_at(stage: FlashStage, failure: FlashFailure, segment: &str) -> Self {
        Self {
            ok: false,
            stage,
            failure: Some(failure),
            segment: Some(segment.to_owned()),
            level: None,
            rom: None,
        }
    }

    /// A flash the device itself confirmed.
    pub fn succeeded(level: u8, rom: Option<Vec<u8>>) -> Self {
        Self {
            ok: true,
            stage: FlashStage::Done,
            failure: None,
            segment: None,
            level: Some(level),
            rom,
        }
    }
}

/// One pass over the segments of a kind, in image order.
///
/// `region` is the class this phase takes. `interleave` is
/// for a phase that erases and programs one segment at a time; without it the
/// whole class is erased first, then programmed.
#[derive(Debug, Clone)]
pub struct Phase {
    pub name: &'static str,
    pub region: PhaseKind,
    pub erase: bool,
    pub program: bool,
    pub erase_timeout: Duration,
    pub program_timeout: Duration,
    pub erase_retries: u32,
    pub program_retries: u32,
    pub percent: (i32, i32),
    pub settle_after: u32,
    pub interleave: bool,
}

impl Phase {
    /// What this phase does, for the log line and the CLI's plan table.
    pub fn action(&self) -> &'static str {
        match (self.erase, self.program) {
            (true, true) => "erase + program",
            (true, false) => "erase",
            (false, true) => "program",
            (false, false) => "nothing",
        }
    }
}

/// A device family's whole instruction to the pipeline.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The order.
    pub phases: Vec<Phase>,
    /// How many times to ask the device to prove it is alive at the end.
    pub final_check: u32,
}

/// Sleeps for the given duration. Production uses [`RealClock`]; a test can
/// pass one that returns immediately.
pub trait Clock {
    fn sleep(&self, duration: Duration);
}

/// Real time.
pub struct RealClock;

impl Clock for RealClock {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Progress and diagnostics for one flash. The bar never moves backwards.
pub struct Progress<'a> {
    on_event: Option<&'a mut dyn FnMut(&FlashEvent)>,
    verbose: bool,
    percent: i32,
}

impl<'a> Progress<'a> {
    pub fn new(on_event: Option<&'a mut dyn FnMut(&FlashEvent)>, verbose: bool) -> Self {
        Self {
            on_event,
            verbose,
            percent: 0,
        }
    }

    pub fn emit(&mut self, stage: FlashStage, percent: i32, segment: Option<&str>) {
        self.percent = self.percent.max(percent);
        if let Some(on_event) = self.on_event.as_mut() {
            on_event(&FlashEvent {
                stage,
                percent: self.percent,
                segment: segment.map(str::to_owned),
            });
        }
    }

    pub fn log(&self, message: &str) {
        if self.verbose {
            eprintln!("  [flash] {message}");
        }
    }
}

/// What the pipeline asks of a device. One exchange at a time.
///
/// `Err` is for a link that failed outright (`DeviceUnavailable` and friends):
/// that aborts the flash instead of pretending a block was refused.
pub trait FlashDevice {
    /// Unlock, enter programming mode or handshake. `None` means ready.
    fn prepare(&mut self, progress: &mut Progress<'_>) -> Result<Option<FlashResult>, Error>;

    /// Send this segment's erase payload; true only on the exact ack.
    fn erase(&mut self, segment: &FirmwareSegment, timeout: Duration) -> Result<bool, Error>;

    /// Send one program block; true only on the exact ack.
    fn program(
        &mut self,
        segment: &FirmwareSegment,
        block: &[u8],
        timeout: Duration,
    ) -> Result<bool, Error>;

    /// Ask the device to prove it is alive; retried while it commits.
    fn settle(
        &mut self,
        progress: &mut Progress<'_>,
        attempts: u32,
    ) -> Result<Option<Vec<u8>>, Error>;

    fn reboot(&mut self) -> Result<(), Error>;

    /// Wait for the device to come back, and decide whether the flash won.
    fn await_application(&mut self, progress: &mut Progress<'_>) -> Result<FlashResult, Error>;
}

/// Where `done` of `total` work units sits inside a percent band.
pub fn percent(done: usize, total: usize, low: i32, high: i32) -> i32 {
    if total == 0 {
        return high;
    }
    let span = f64::from(high - low) * done as f64 / total as f64;
    low + span.round() as i32
}

/// Write `segments` in the order `plan.phases` gives.
///
/// Every stop returns a typed [`FlashResult`]; the only way to come back `ok` is
/// the device's own word in `await_application`.
pub fn run<D: FlashDevice + ?Sized>(
    device: &mut D,
    segments: &[FirmwareSegment],
    plan: &Plan,
    progress: &mut Progress<'_>,
) -> Result<FlashResult, Error> {
    if let Some(failure) = device.prepare(progress)? {
        return Ok(failure);
    }
    run_after_prepare(device, segments, plan, progress)
}

/// The phases, the final check, the reboot and the wait, with a prepared device.
///
/// Split from [`run`] so a device adapter can read what `prepare` learned and
/// pick its plan before any erase: an app-erased unit takes a different order.
pub fn run_after_prepare<D: FlashDevice + ?Sized>(
    device: &mut D,
    segments: &[FirmwareSegment],
    plan: &Plan,
    progress: &mut Progress<'_>,
) -> Result<FlashResult, Error> {
    for phase in &plan.phases {
        if let Some(failure) = run_phase(device, segments, phase, progress)? {
            return Ok(failure);
        }
        if phase.settle_after > 0 {
            device.settle(progress, phase.settle_after)?;
        }
    }

    // The last ack can arrive before the device has finished committing it, so
    // ask the device rather than rebooting into a busy part.
    progress.emit(FlashStage::Verify, 90, None);
    progress.log("final check");
    device.settle(progress, plan.final_check)?;
    progress.emit(FlashStage::Verify, 93, None);

    progress.emit(FlashStage::Reboot, 93, None);
    progress.log("rebooting");
    device.reboot()?;
    progress.emit(FlashStage::Reboot, 96, None);

    device.await_application(progress)
}

// ── Phases ────────────────────────────────────────────────────────────────

fn run_phase<D: FlashDevice + ?Sized>(
    device: &mut D,
    segments: &[FirmwareSegment],
    phase: &Phase,
    progress: &mut Progress<'_>,
) -> Result<Option<FlashResult>, Error> {
    let selected: Vec<&FirmwareSegment> = segments
        .iter()
        .filter(|segment| segment.kind.phase() == Some(phase.region))
        .collect();
    if selected.is_empty() {
        return Ok(None);
    }
    let action = phase.action();
    progress.log(&format!("phase {}: {action}", phase.name));

    if phase.interleave {
        for segment in selected {
            if let Some(failure) = erase_phase(device, &[segment], phase, progress)? {
                return Ok(Some(failure));
            }
            if let Some(failure) = program_phase(device, &[segment], phase, progress)? {
                return Ok(Some(failure));
            }
        }
        return Ok(None);
    }

    if phase.erase
        && let Some(failure) = erase_phase(device, &selected, phase, progress)?
    {
        return Ok(Some(failure));
    }
    if phase.program {
        return program_phase(device, &selected, phase, progress);
    }
    Ok(None)
}

fn erase_phase<D: FlashDevice + ?Sized>(
    device: &mut D,
    segments: &[&FirmwareSegment],
    phase: &Phase,
    progress: &mut Progress<'_>,
) -> Result<Option<FlashResult>, Error> {
    let total = segments
        .iter()
        .filter(|segment| !segment.erase_payload.is_empty())
        .count();
    let mut done = 0;
    for segment in segments {
        if segment.erase_payload.is_empty() {
            continue;
        }
        progress.emit(
            FlashStage::Erase,
            percent(done, total, phase.percent.0, phase.percent.1),
            Some(segment.kind.name()),
        );
        done += 1;
        if !retry_erase(device, segment, phase, progress)? {
            return Ok(Some(FlashResult::failed_at(
                FlashStage::Erase,
                FlashFailure::NoAck,
                segment.kind.name(),
            )));
        }
    }
    Ok(None)
}

fn program_phase<D: FlashDevice + ?Sized>(
    device: &mut D,
    segments: &[&FirmwareSegment],
    phase: &Phase,
    progress: &mut Progress<'_>,
) -> Result<Option<FlashResult>, Error> {
    let total: usize = segments
        .iter()
        .map(|segment| segment.program_blocks.len())
        .sum();
    let mut done = 0;
    for segment in segments {
        if !retry_program(device, segment, phase, progress, done, total)? {
            return Ok(Some(FlashResult::failed_at(
                FlashStage::Program,
                FlashFailure::NoAck,
                segment.kind.name(),
            )));
        }
        done += segment.program_blocks.len();
    }
    Ok(None)
}

// ── Retries ───────────────────────────────────────────────────────────────

fn retry_erase<D: FlashDevice + ?Sized>(
    device: &mut D,
    segment: &FirmwareSegment,
    phase: &Phase,
    progress: &mut Progress<'_>,
) -> Result<bool, Error> {
    for attempt in 1..=phase.erase_retries {
        if device.erase(segment, phase.erase_timeout)? {
            return Ok(true);
        }
        progress.log(&format!(
            "erase {} attempt {attempt}/{} failed",
            segment.kind.name(),
            phase.erase_retries
        ));
    }
    Ok(false)
}

/// Program a segment; a retry re-erases it first.
fn retry_program<D: FlashDevice + ?Sized>(
    device: &mut D,
    segment: &FirmwareSegment,
    phase: &Phase,
    progress: &mut Progress<'_>,
    done: usize,
    total: usize,
) -> Result<bool, Error> {
    let mut erased = false;
    for attempt in 1..=phase.program_retries {
        if erased
            && !segment.erase_payload.is_empty()
            && !device.erase(segment, phase.erase_timeout)?
        {
            continue;
        }
        if program_segment(device, segment, phase, progress, done, total)? {
            return Ok(true);
        }
        erased = true;
        progress.log(&format!(
            "program {} attempt {attempt}/{} failed",
            segment.kind.name(),
            phase.program_retries
        ));
    }
    Ok(false)
}

fn program_segment<D: FlashDevice + ?Sized>(
    device: &mut D,
    segment: &FirmwareSegment,
    phase: &Phase,
    progress: &mut Progress<'_>,
    done: usize,
    total: usize,
) -> Result<bool, Error> {
    for (index, block) in segment.program_blocks.iter().enumerate() {
        progress.emit(
            FlashStage::Program,
            percent(done + index, total, phase.percent.0, phase.percent.1),
            Some(segment.kind.name()),
        );
        if !device.program(segment, block, phase.program_timeout)? {
            progress.log(&format!(
                "{} block {index}/{} ({}B) failed",
                segment.kind.name(),
                segment.program_blocks.len(),
                block.len()
            ));
            return Ok(false);
        }
    }
    Ok(true)
}
