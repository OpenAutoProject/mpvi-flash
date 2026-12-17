//! Public API — the only surface clients should import.
//!
//! Nothing here writes to stdout: the CLI renders, the NDJSON service
//! serialises, and the GUI does neither. Errors are typed and carry a stable
//! code, so a cross-process client can switch on them.

use std::path::Path;

use serde_json::{Value, json};

use crate::container::{FirmwareImage, ImageHeader, load_image as parse_image};
use crate::device::MpviDevice;
pub use crate::device::{DeviceInfo, DeviceState};
use crate::errors::Error;
use crate::flash::flash_firmware;
use crate::framing::to_hex;
use crate::pipeline::{
    Clock, FlashEvent, FlashFailure, FlashResult, FlashStage, Plan, Progress, RealClock,
};
pub use crate::version::FirmwareVersion;

/// How much an image warning matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Worth knowing; the flash proceeds.
    Note,
    /// Worth knowing; the flash proceeds.
    Warning,
    /// The flash is refused before the first device write.
    Blocking,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Note => "note",
            Severity::Warning => "warning",
            Severity::Blocking => "blocking",
        }
    }
}

/// Something the operator should see before flashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageWarning {
    pub kind: String,
    pub message: String,
    pub severity: Severity,
}

impl ImageWarning {
    /// True when this warning stops the flash before any device write.
    pub fn blocks(&self) -> bool {
        self.severity == Severity::Blocking
    }
}

/// The plan for one image on one device: the warnings and whether any blocks
/// the flash. Carries the image it was computed from.
#[derive(Debug, Clone)]
pub struct ImagePlan<'a> {
    image: &'a FirmwareImage,
    warnings: Vec<ImageWarning>,
}

impl<'a> ImagePlan<'a> {
    /// Everything the operator should see before writing: pure policy over an
    /// identity and an image. Never blocks: the client decides what to do.
    ///
    /// A device that answered no info query has nothing to compare against, so
    /// it gets no warnings; the flash itself reports the silence.
    pub fn new(info: Option<&DeviceInfo>, image: &'a FirmwareImage) -> Self {
        let mut warnings = Vec::new();
        if let Some(info) = info {
            let header = &image.header;

            if let Some(device_hardware) = info.hardware_number()
                && device_hardware != i64::from(header.hardware_version)
            {
                warnings.push(ImageWarning {
                    kind: "hardware-mismatch".to_owned(),
                    message: format!(
                        "image is for hardware v{}, device reports v{device_hardware}",
                        header.hardware_version
                    ),
                    severity: Severity::Blocking,
                });
            }

            if let Some(device_firmware) = info.firmware_number() {
                if device_firmware == i64::from(header.firmware_version) {
                    warnings.push(ImageWarning {
                        kind: "same-version".to_owned(),
                        message: format!(
                            "device already runs v{device_firmware} (this is a reflash)"
                        ),
                        severity: Severity::Note,
                    });
                } else if device_firmware > i64::from(header.firmware_version) {
                    warnings.push(ImageWarning {
                        kind: "downgrade".to_owned(),
                        message: format!(
                            "downgrading v{device_firmware} -> v{}",
                            header.firmware_version
                        ),
                        severity: Severity::Warning,
                    });
                }
            }
        }
        Self { image, warnings }
    }

    pub fn image(&self) -> &'a FirmwareImage {
        self.image
    }

    pub fn warnings(&self) -> &[ImageWarning] {
        &self.warnings
    }

    /// True when a warning refuses the flash before any device write.
    ///
    /// The part number is not compared at all: one image serves every part
    /// number in the family, so the container's part code is display only.
    /// Guide the operator, do not nanny them.
    pub fn blocked(&self) -> bool {
        self.warnings.iter().any(ImageWarning::blocks)
    }
}

/// A flash outcome plus the operator warnings and post-flash info.
///
/// `result` is the pipeline's own outcome: `stage` is where the flash ended
/// (`Done` on success, the failed phase otherwise) and `failure` is the
/// machine-readable reason.
#[derive(Debug, Clone)]
pub struct FlashReport {
    pub result: FlashResult,
    pub info: Option<DeviceInfo>,
    pub warnings: Vec<ImageWarning>,
}

/// What the service asks of a connected interface.
///
/// The seam exists so a test can put a stub behind the service: the NDJSON
/// shape is then tested without a USB link or a flash.
pub trait DeviceApi {
    fn info(&self) -> Option<&DeviceInfo>;
    /// Running, bootloader (proven by a challenge) or silent. Silence maps to
    /// `Silent`, never `Bootloader`.
    fn state(&self) -> DeviceState;
    /// Bytes dropped to resynchronise; non-zero means a command timed out.
    fn discarded_bytes(&self) -> usize;
    /// What the operator should see, and whether it refuses the flash.
    fn plan<'a>(&self, image: &'a FirmwareImage) -> ImagePlan<'a>;
    /// Write the planned image; the plan is consumed.
    fn flash(
        &mut self,
        plan: ImagePlan<'_>,
        on_event: Option<&mut dyn FnMut(&FlashEvent)>,
    ) -> Result<FlashReport, Error>;
    fn close(&mut self);
}

/// A connected interface, with the device's identity behind one seam.
pub struct Device {
    device: MpviDevice,
    verbose: bool,
    clock: Box<dyn Clock>,
}

impl Device {
    /// A device on real time. `connect_with` calls `identify` before returning.
    pub fn new(device: MpviDevice, verbose: bool) -> Self {
        Self {
            device,
            verbose,
            clock: Box::new(RealClock),
        }
    }

    /// Re-read device info and re-establish the state (a successful flash
    /// already does this).
    pub fn refresh(&mut self) -> Result<Option<DeviceInfo>, Error> {
        self.device.identify()
    }
}

impl DeviceApi for Device {
    fn info(&self) -> Option<&DeviceInfo> {
        self.device.info()
    }

    /// What the device is doing, as last established.
    fn state(&self) -> DeviceState {
        self.device.state()
    }

    /// Bytes dropped to resynchronise; non-zero means a command timed out.
    fn discarded_bytes(&self) -> usize {
        self.device.discarded_bytes()
    }

    /// Everything the operator should see before writing. Never blocks: policy
    /// lives in the client.
    fn plan<'a>(&self, image: &'a FirmwareImage) -> ImagePlan<'a> {
        ImagePlan::new(self.device.info(), image)
    }

    /// Write the planned image. `Err` means the link dropped, not that the
    /// device refused a block.
    fn flash(
        &mut self,
        plan: ImagePlan<'_>,
        on_event: Option<&mut dyn FnMut(&FlashEvent)>,
    ) -> Result<FlashReport, Error> {
        let ImagePlan { image, warnings } = plan;
        if warnings.iter().any(ImageWarning::blocks) {
            // Refuses before any device write.
            return Ok(FlashReport {
                result: FlashResult::failed(FlashStage::Plan, FlashFailure::ImageMismatch),
                info: None,
                warnings,
            });
        }
        let result = {
            let mut progress = Progress::new(on_event, self.verbose);
            flash_firmware(
                &mut self.device,
                &image.segments,
                self.clock.as_ref(),
                &mut progress,
            )?
        };
        // A proven level-0 flash stays a success; a failed identity re-read
        // only leaves `info` empty instead of turning the flash into an error.
        let info = if result.ok {
            self.refresh()
                .ok()
                .and_then(|_| self.device.info().cloned())
        } else {
            None
        };
        Ok(FlashReport {
            result,
            info,
            warnings,
        })
    }

    fn close(&mut self) {
        self.device.close();
    }
}

/// Open the interface: `connect_with` on a device that finds its own USB link.
pub fn connect(verbose: bool) -> Result<Device, Error> {
    connect_with(MpviDevice::new(verbose), verbose)
}

/// Open a specific device. The test seam; clients call [`connect`].
///
/// `DeviceNotFound` when nothing is plugged in, `DeviceUnavailable` when it is
/// plugged in but held by another program.
pub(crate) fn connect_with(mut device: MpviDevice, verbose: bool) -> Result<Device, Error> {
    if !device.open()? {
        return Err(Error::DeviceNotFound("no MPVI device found".to_owned()));
    }
    device.identify()?;
    Ok(Device::new(device, verbose))
}

/// Parse a firmware container. `FirmwareError` on a bad file.
pub fn load_image(path: &Path) -> Result<FirmwareImage, Error> {
    parse_image(path).map_err(|error| Error::Firmware(format!("{}: {error}", path.display())))
}

/// The MPVI plan the pipeline runs: the CLI's `--dry-run` table.
pub fn flash_plan() -> Plan {
    crate::flash::mpvi_plan()
}

/// Lower-case hex, the form the logs and JSON use.
pub fn hex(data: &[u8]) -> String {
    to_hex(data)
}

// ── Operator text ───────────────────────────────────────────────────────

/// The one place progress text is written.
pub fn describe_event(event: &FlashEvent) -> String {
    let label = match event.stage {
        FlashStage::Plan => "Checking the image...",
        FlashStage::Bootloader => "Bootloader handshake...",
        FlashStage::Unlock => "Setting security level...",
        FlashStage::ProgrammingMode => "Entering programming mode...",
        FlashStage::Erase => "Erasing",
        FlashStage::Program => "Programming",
        FlashStage::Verify => "Final check...",
        FlashStage::Reboot => "Rebooting device...",
        FlashStage::Reconnect => "Waiting for device to reconnect...",
        FlashStage::Done => "Firmware update completed!",
    };
    match (&event.segment, event.stage) {
        (Some(segment), FlashStage::Erase | FlashStage::Program) => {
            format!("{label} {segment}")
        }
        _ => label.to_owned(),
    }
}

/// Plain English for the device's proven state. Silence is never "bootloader".
pub fn describe_state(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Running => "The device is running.",
        DeviceState::Bootloader => {
            "The device is in bootloader mode: the bootloader answered its challenge."
        }
        DeviceState::Silent => {
            "The device is not answering: no firmware, hardware or bootloader reply."
        }
    }
}

/// Plain English for the operator; machines switch on `report.result.failure`.
pub fn describe_failure(report: &FlashReport) -> String {
    let result = &report.result;
    match result.failure {
        Some(FlashFailure::ImageMismatch) => {
            let reasons: Vec<&str> = report
                .warnings
                .iter()
                .filter(|warning| warning.blocks())
                .map(|warning| warning.message.as_str())
                .collect();
            if reasons.is_empty() {
                "The image does not match this device.".to_owned()
            } else {
                format!(
                    "The image does not match this device: {}.",
                    reasons.join("; ")
                )
            }
        }
        Some(FlashFailure::NoAck) => {
            let action = if result.stage == FlashStage::Erase {
                "erasing"
            } else {
                "programming"
            };
            match result.segment.as_deref() {
                Some(segment) => format!("The device did not acknowledge {action} {segment}."),
                None => format!("The device did not acknowledge {action}."),
            }
        }
        Some(FlashFailure::Handshake) => {
            "The device did not answer the bootloader handshake.".to_owned()
        }
        Some(FlashFailure::Unlock) => "The device refused the security unlock. Unplug the \
             MPVI for five seconds, plug it back in, then retry."
            .to_owned(),
        Some(FlashFailure::ProgrammingMode) => {
            "The device did not enter programming mode.".to_owned()
        }
        Some(FlashFailure::NeverLevelZero) => match result.level {
            Some(level) => format!(
                "The device answered at security level {level} after the reboot; \
                 it did not restart the application."
            ),
            None => "The device did not restart into the application after the reboot.".to_owned(),
        },
        Some(FlashFailure::ReconnectTimeout) => {
            "The device did not reconnect after the reboot.".to_owned()
        }
        Some(FlashFailure::Silent) => "The device is not answering: no firmware, no \
             hardware version and no bootloader challenge."
            .to_owned(),
        None => "The flash failed.".to_owned(),
    }
}

// ── JSON shapes ─────────────────────────────────────────────────────────

/// The header fields every image summary exposes.
pub fn header_summary(header: &ImageHeader) -> Value {
    json!({
        "hardware_version": header.hardware_version,
        "firmware_version": header.firmware_version,
        "part_code": header.part_code,
        "built": header.built.iso8601(),
        "label": header.label,
    })
}

/// What `image.load` answers with, minus the id the service assigns.
pub fn image_summary(image: &FirmwareImage) -> Value {
    let segments: Vec<Value> = image
        .segments
        .iter()
        .map(|segment| {
            json!({
                "name": segment.kind.name(),
                "type_id": segment.kind.type_id(),
                "blocks": segment.program_blocks.len(),
                "bytes": segment.total_size(),
                "erase": !segment.erase_payload.is_empty(),
            })
        })
        .collect();
    let mut summary = header_summary(&image.header);
    summary["segments"] = Value::Array(segments);
    summary["total_size"] = json!(image.total_size());
    summary
}

/// What `device.connect` and `device.info` answer with, per device.
pub fn info_json(info: &DeviceInfo) -> Value {
    json!({
        "firmware": info.firmware.as_str(),
        "firmware_version": info.firmware.number(),
        "hardware": info.hardware.as_str(),
        "hardware_version": info.hardware.number(),
        "serial": info.serial,
        "part_number": info.part_number,
        "rom": to_hex(&info.rom),
        "security_level": info.security_level,
    })
}
