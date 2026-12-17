//! Public API: warnings, error codes, image loading, operator text.
//!
//! No device is touched: the plan is pure policy over a `DeviceInfo`, and the
//! image loader reads a synthetic file.

mod support;

use std::path::PathBuf;

use mpvi_flash::api::{self, Device, DeviceApi, DeviceInfo, FlashReport, ImagePlan};
use mpvi_flash::container::FirmwareImage;
use mpvi_flash::internals::session::connect_with;
use mpvi_flash::internals::wire::Backend;
use mpvi_flash::pipeline::{FlashEvent, FlashFailure, FlashResult, FlashStage};

use support::{
    ContainerOptions, FakeTransport, ScriptedTransport, build_container, device_from_backend,
    device_info, hex, temp_image,
};

fn image_file(name: &str, firmware_version: i32) -> PathBuf {
    let blob = build_container(
        &[(4, hex("023e4000"), vec![vec![0xaa; 8]])],
        ContainerOptions {
            firmware_version,
            ..ContainerOptions::default()
        },
    );
    temp_image(name, &blob)
}

/// Parse a synthetic image and remove its file; the loader's job is covered
/// separately, so most tests only need the parsed value.
fn parsed_image(name: &str, firmware_version: i32) -> FirmwareImage {
    let path = image_file(name, firmware_version);
    let image = api::load_image(&path).expect("parse");
    let _ = std::fs::remove_file(path);
    image
}

fn device_with(firmware: &str, hardware: &str, part_number: &str) -> DeviceInfo {
    device_info(firmware, hardware, part_number, Some(3))
}

/// The real connect path, over a factory backend.
fn connect_with_backend(backend: Box<dyn Backend>) -> Device {
    connect_with(device_from_backend(backend), false).expect("connect the fake device")
}

#[test]
fn load_image_wraps_bad_files() {
    let path = temp_image("api-junk.bin", b"\x00");
    let error = api::load_image(&path).expect_err("junk is refused");

    assert_eq!(error.code(), "FirmwareError");
    assert!(error.to_string().contains("api-junk.bin"), "{error}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn load_image_wraps_missing_files() {
    let error = api::load_image(std::path::Path::new("/nonexistent/mpvi.bin"))
        .expect_err("missing file is refused");
    assert_eq!(error.code(), "FirmwareError");
}

#[test]
fn load_image_wraps_truncated_container() {
    let path = image_file("api-truncated.bin", 120);
    let bytes = std::fs::read(&path).expect("read");
    std::fs::write(&path, &bytes[..bytes.len() - 4]).expect("truncate");

    let error = api::load_image(&path).expect_err("truncated is refused");
    assert_eq!(error.code(), "FirmwareError");
    let _ = std::fs::remove_file(path);
}

#[test]
fn load_image_reads_header() {
    let image = parsed_image("api-header.bin", 121);

    assert_eq!(image.header.firmware_version, 121);
    assert_eq!(image.segments[0].kind.name(), "OS1");
}

#[test]
fn plan_is_quiet_when_everything_matches() {
    let info = device_with("0119", "0121", "0000006220");
    let image = parsed_image("api-quiet.bin", 120);

    let plan = ImagePlan::new(Some(&info), &image);
    assert!(plan.warnings().is_empty());
    assert_eq!(plan.image().header.firmware_version, 120);
}

#[test]
fn plan_flags_hardware_mismatch_and_downgrade() {
    let info = device_with("0121", "0119", "0000006220");
    let image = parsed_image("api-downgrade.bin", 120);
    let plan = ImagePlan::new(Some(&info), &image);
    let kinds: Vec<&str> = plan.warnings().iter().map(|w| w.kind.as_str()).collect();

    assert!(kinds.contains(&"hardware-mismatch"), "{kinds:?}");
    assert!(kinds.contains(&"downgrade"), "{kinds:?}");
    assert!(plan.blocked(), "a hardware mismatch must refuse the flash");
}

#[test]
fn plan_flags_same_version() {
    let info = device_with("0120", "0121", "0000009999");
    let image = parsed_image("api-same.bin", 120);
    let plan = ImagePlan::new(Some(&info), &image);
    let warnings = plan.warnings();

    assert_eq!(
        warnings
            .iter()
            .find(|w| w.kind == "same-version")
            .expect("same-version warning")
            .message,
        "device already runs v120 (this is a reflash)"
    );
}

#[test]
fn bootloader_has_no_info() {
    // A mute device: no version answered, so nothing to compare an image to.
    let backend = Box::new(ScriptedTransport::new(vec![]));
    let device = Device::new(device_from_backend(backend), false);
    let image = parsed_image("api-bootloader.bin", 120);

    assert_eq!(device.state(), api::DeviceState::Silent);
    assert!(device.plan(&image).warnings().is_empty());
}

#[test]
fn hardware_mismatch_blocks_before_any_write() {
    let fake = FakeTransport::new();
    fake.identity("0120", "0119");
    let mut device = connect_with_backend(Box::new(fake.clone()));
    let image = parsed_image("api-blocked.bin", 120);

    let plan = device.plan(&image);
    assert!(plan.blocked());
    let report = device
        .flash(plan, None)
        .expect("a report, not a link error");

    assert!(!report.result.ok);
    assert_eq!(report.result.stage, FlashStage::Plan);
    assert_eq!(report.result.failure, Some(FlashFailure::ImageMismatch));
    assert!(fake.operations().is_empty(), "nothing may reach the device");
    let blocking: Vec<&str> = report
        .warnings
        .iter()
        .filter(|warning| warning.blocks())
        .map(|warning| warning.kind.as_str())
        .collect();
    assert_eq!(blocking, vec!["hardware-mismatch"]);
    assert!(api::describe_failure(&report).starts_with("The image does not match this device:"));
}

#[test]
fn same_version_and_downgrade_stay_advisory() {
    let image = parsed_image("api-advisory.bin", 120);

    let same_info = device_with("0120", "0121", "0000006220");
    let same = ImagePlan::new(Some(&same_info), &image);
    assert!(same.warnings().iter().any(|w| w.kind == "same-version"));
    assert!(!same.blocked());

    let downgrade_info = device_with("0121", "0121", "0000006220");
    let downgrade = ImagePlan::new(Some(&downgrade_info), &image);
    assert!(downgrade.warnings().iter().any(|w| w.kind == "downgrade"));
    assert!(!downgrade.blocked());
}

#[test]
fn describe_state_names_the_proven_state() {
    assert_eq!(
        api::describe_state(api::DeviceState::Running),
        "The device is running."
    );
    assert!(
        api::describe_state(api::DeviceState::Bootloader)
            .contains("the bootloader answered its challenge")
    );
    let silent = api::describe_state(api::DeviceState::Silent);
    assert!(silent.contains("not answering"));
    assert!(!silent.contains("bootloader mode"));
}

#[test]
fn connect_with_a_fake_device_reports_running() {
    let device = connect_with_backend(Box::new(FakeTransport::new()));

    assert_eq!(device.state(), api::DeviceState::Running);
    assert_eq!(device.info().expect("info").firmware.as_str(), "0120");
    assert_eq!(device.discarded_bytes(), 0);
}

#[test]
fn connect_with_a_mute_device_reports_silent_not_bootloader() {
    let device = connect_with_backend(Box::new(ScriptedTransport::new(vec![])));

    assert_eq!(device.state(), api::DeviceState::Silent);
    assert!(device.info().is_none());
    assert!(!api::describe_state(device.state()).contains("bootloader mode"));
}

#[test]
fn describe_event_names_the_segment() {
    let event = FlashEvent {
        stage: FlashStage::Erase,
        percent: 20,
        segment: Some("OS1".to_owned()),
    };
    assert_eq!(api::describe_event(&event), "Erasing OS1");

    let plain = FlashEvent {
        stage: FlashStage::Done,
        percent: 100,
        segment: None,
    };
    assert_eq!(api::describe_event(&plain), "Firmware update completed!");
}

#[test]
fn describe_failure_is_plain_english() {
    let report = FlashReport {
        result: FlashResult {
            ok: false,
            stage: FlashStage::Program,
            failure: Some(FlashFailure::NoAck),
            segment: Some("OS1".to_owned()),
            level: None,
            rom: None,
        },
        info: None,
        warnings: Vec::new(),
    };

    assert_eq!(
        api::describe_failure(&report),
        "The device did not acknowledge programming OS1."
    );
}

#[test]
fn an_unlock_rejection_tells_the_operator_to_power_cycle() {
    // A seed timeout leaves the device answering `info` but ignoring later
    // seeds until it is unplugged. The failure must say so, not say "re-flash".
    let report = FlashReport {
        result: FlashResult::failed(FlashStage::Unlock, FlashFailure::Unlock),
        info: None,
        warnings: Vec::new(),
    };

    let text = api::describe_failure(&report);
    assert!(text.contains("Unplug the MPVI"), "{text}");
}

#[test]
fn describe_failure_reports_the_level_it_saw() {
    let report = FlashReport {
        result: FlashResult {
            ok: false,
            stage: FlashStage::Reconnect,
            failure: Some(FlashFailure::NeverLevelZero),
            segment: None,
            level: Some(3),
            rom: None,
        },
        info: None,
        warnings: Vec::new(),
    };

    assert_eq!(
        api::describe_failure(&report),
        "The device answered at security level 3 after the reboot; \
         it did not restart the application."
    );
}

#[test]
fn info_json_matches_the_service_contract() {
    let info = device_info("0120", "0121", "0000006220", Some(0));
    let value = api::info_json(&info);

    assert_eq!(value["firmware"], "0120");
    assert_eq!(value["firmware_version"], 120);
    assert_eq!(value["hardware"], "0121");
    assert_eq!(value["hardware_version"], 121);
    assert_eq!(value["rom"], "8a");
    assert_eq!(value["security_level"], 0);
}
