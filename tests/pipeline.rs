//! The flash pipeline against a fake transport — phase order without hardware.
//!
//! The fake answers the frames the device sends; this asserts that segments are
//! erased and programmed in the pinned order.

mod support;

use std::time::Duration;

use mpvi_flash::container::FirmwareImage;
use mpvi_flash::internals::session::{
    EEPROM_ERASE_TIMEOUT, ERASE_TIMEOUT, FINAL_STATUS_ATTEMPTS, MpviDevice, MpviFlash,
    PROGRAM_TIMEOUT, flash_firmware, mpvi_plan, mpvi_recovery_plan,
};
use mpvi_flash::internals::wire::to_hex;
use mpvi_flash::pipeline::{
    FirmwareSegment, FlashDevice, FlashEvent, FlashFailure, FlashResult, FlashStage, Progress,
    SegmentKind, run,
};

use support::{
    ContainerOptions, FakeTransport, NoSleep, ScriptedTransport, SegmentSpec, bootloader_device,
    build_container, device_from_backend, hex, image_from, long_frame,
};

fn sample_segments() -> Vec<SegmentSpec> {
    vec![
        (
            32,
            hex("02328000"),
            vec![b"\x03page30".to_vec(), b"\x03page30b".to_vec()],
        ),
        (262144, hex("023d8000"), vec![b"\x03page3d".to_vec()]),
        (4, hex("023e4000"), vec![b"\x03opsys1".to_vec()]),
    ]
}

fn sample_image() -> FirmwareImage {
    image_from(&sample_segments())
}

fn program_hex(block: &[u8]) -> String {
    format!("03{}", to_hex(block))
}

fn open_fake(fake: &FakeTransport) -> MpviDevice {
    let mut device = device_from_backend(Box::new(fake.clone()));
    assert!(device.open().expect("open fake device"));
    // Mirror production: connect identifies before the flash pipeline probes.
    assert!(device.identify().expect("identify").is_some());
    device
}

fn run_flash(device: &mut MpviDevice, image: &FirmwareImage) -> FlashResult {
    let mut progress = Progress::new(None, false);
    flash_firmware(device, &image.segments, &NoSleep, &mut progress).expect("no transport error")
}

#[test]
fn flash_completes_with_fake_transport() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    assert!(run_flash(&mut device, &sample_image()).ok);
}

#[test]
fn phase_order_matches_hp() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    run_flash(&mut device, &sample_image());

    // Ground truth: four phases — erase blocks, then erase+program OS, then
    // program blocks. Each segment is touched once.
    let order: Vec<(String, String)> = fake
        .operations()
        .into_iter()
        .map(|(kind, payload)| (kind, to_hex(&payload)))
        .collect();
    assert_eq!(
        order,
        vec![
            ("erase".to_owned(), "02328000".to_owned()),
            ("erase".to_owned(), "023d8000".to_owned()),
            ("erase".to_owned(), "023e4000".to_owned()),
            ("program".to_owned(), program_hex(b"opsys1")),
            ("status".to_owned(), "00004000".to_owned()),
            ("program".to_owned(), program_hex(b"page30")),
            ("program".to_owned(), program_hex(b"page30b")),
            ("program".to_owned(), program_hex(b"page3d")),
            ("status".to_owned(), "00004000".to_owned()),
        ]
    );
}

#[test]
fn reference_shape_is_seven_erases_and_54_programs() {
    // The reference image: 5 blocks + 2 OS erases, 14 + 40 program frames.
    let block = {
        let mut block = vec![0x03];
        block.extend_from_slice(&[0u8; 28]);
        block
    };
    let mut shape: Vec<SegmentSpec> = vec![
        (4, hex("023e4000"), vec![block.clone(); 8]),
        (8, hex("023fc000"), vec![block.clone(); 6]),
    ];
    for block_type in [128, 256, 512, 1024, 2048] {
        shape.push((block_type, hex("02328000"), vec![block.clone(); 8]));
    }
    let image = mpvi_flash::container::load_image_bytes(&build_container(
        &shape,
        ContainerOptions::default(),
    ))
    .expect("reference image parses");

    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    assert!(run_flash(&mut device, &image).ok);

    let operations = fake.operations();
    let erases = operations
        .iter()
        .filter(|(kind, _)| kind == "erase")
        .count();
    let programs = operations
        .iter()
        .filter(|(kind, _)| kind == "program")
        .count();
    assert_eq!(erases, 7);
    assert_eq!(programs, 54);
}

#[test]
fn phases_cover_every_flashable_segment_type() {
    // A type the parser accepts but no phase takes would be skipped in silence.
    let plan = mpvi_plan();
    let covered: Vec<i32> = SegmentKind::ALL
        .iter()
        .filter(|kind| {
            plan.phases
                .iter()
                .any(|phase| kind.phase() == Some(phase.region))
        })
        .map(|kind| kind.type_id())
        .collect();
    let expected: Vec<i32> = SegmentKind::ALL
        .iter()
        .filter(|kind| kind.phase().is_some())
        .map(|kind| kind.type_id())
        .collect();
    assert_eq!(covered, expected);
}

#[test]
fn eeprom_is_erased_last_with_hp_30s_timeout() {
    // EEPROM has its own phase: last, 30 s erase, one attempt.
    let plan = mpvi_plan();
    let eeprom = plan.phases.last().expect("last phase");
    assert_eq!(eeprom.name, "EEPROM");
    assert_eq!(eeprom.erase_timeout, EEPROM_ERASE_TIMEOUT);
    assert_eq!(eeprom.erase_retries, 1);
    assert_eq!(eeprom.program_retries, 1);
    assert!(eeprom.interleave);
    assert_eq!(plan.final_check, FINAL_STATUS_ATTEMPTS);

    // The other phases keep the exact timeouts, not margins.
    let blocks = &plan.phases[0];
    assert_eq!(blocks.erase_timeout, ERASE_TIMEOUT);
    assert_eq!(blocks.program_timeout, PROGRAM_TIMEOUT);

    // Timeouts are what the pipeline hands the device, so record them there.
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    let mut recorder = TimeoutRecorder::new(&mut device);
    let shape = vec![
        (32, hex("02328000"), vec![b"\x03page".to_vec()]),
        (1, hex("04ee0400"), vec![b"\x03eeprom".to_vec()]),
    ];
    let image = image_from(&shape);
    let mut progress = Progress::new(None, false);
    run(&mut recorder, &image.segments, &plan, &mut progress).expect("no transport error");

    assert_eq!(
        recorder.calls,
        vec![
            (hex("02328000"), ERASE_TIMEOUT),        // phase 1: block erase
            (b"\x03page".to_vec(), PROGRAM_TIMEOUT), // phase 3: block program
            (hex("04ee0400"), EEPROM_ERASE_TIMEOUT), // phase 4: EEPROM last
            (b"\x03eeprom".to_vec(), PROGRAM_TIMEOUT),
        ]
    );
}

/// Records the payload and timeout the pipeline hands the device, then
/// delegates — so the timeouts are observable without a device.
struct TimeoutRecorder<'a> {
    inner: MpviFlash<'a>,
    calls: Vec<(Vec<u8>, Duration)>,
}

impl<'a> TimeoutRecorder<'a> {
    fn new(device: &'a mut MpviDevice) -> Self {
        Self {
            inner: MpviFlash::new(device, &NoSleep),
            calls: Vec::new(),
        }
    }
}

impl FlashDevice for TimeoutRecorder<'_> {
    fn prepare(
        &mut self,
        progress: &mut Progress<'_>,
    ) -> Result<Option<FlashResult>, mpvi_flash::errors::Error> {
        self.inner.prepare(progress)
    }

    fn erase(
        &mut self,
        segment: &FirmwareSegment,
        timeout: Duration,
    ) -> Result<bool, mpvi_flash::errors::Error> {
        self.calls.push((segment.erase_payload.clone(), timeout));
        self.inner.erase(segment, timeout)
    }

    fn program(
        &mut self,
        segment: &FirmwareSegment,
        block: &[u8],
        timeout: Duration,
    ) -> Result<bool, mpvi_flash::errors::Error> {
        self.calls.push((block.to_vec(), timeout));
        self.inner.program(segment, block, timeout)
    }

    fn settle(
        &mut self,
        progress: &mut Progress<'_>,
        attempts: u32,
    ) -> Result<Option<Vec<u8>>, mpvi_flash::errors::Error> {
        self.inner.settle(progress, attempts)
    }

    fn reboot(&mut self) -> Result<(), mpvi_flash::errors::Error> {
        self.inner.reboot()
    }

    fn await_application(
        &mut self,
        progress: &mut Progress<'_>,
    ) -> Result<FlashResult, mpvi_flash::errors::Error> {
        self.inner.await_application(progress)
    }
}

#[test]
fn mid_flash_status_between_os_and_blocks() {
    // A recovery session shows a status exchange at the non-block -> block gap.
    let ordered = vec![
        (
            4,
            hex("023e4000"),
            vec![b"\x03opsys1".to_vec(), b"\x03opsys2".to_vec()],
        ),
        (32, hex("02328000"), vec![b"\x03page".to_vec()]),
    ];
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    run_flash(&mut device, &image_from(&ordered));

    let order: Vec<(String, String)> = fake
        .operations()
        .into_iter()
        .map(|(kind, payload)| (kind, to_hex(&payload)))
        .collect();
    assert_eq!(
        order,
        vec![
            ("erase".to_owned(), "02328000".to_owned()),
            ("erase".to_owned(), "023e4000".to_owned()),
            ("program".to_owned(), program_hex(b"opsys1")),
            ("program".to_owned(), program_hex(b"opsys2")),
            ("status".to_owned(), "00004000".to_owned()),
            ("program".to_owned(), program_hex(b"page")),
            ("status".to_owned(), "00004000".to_owned()),
        ]
    );
}

#[test]
fn progress_is_typed_and_monotonic() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);

    let mut events: Vec<FlashEvent> = Vec::new();
    {
        let mut collect = |event: &FlashEvent| events.push(event.clone());
        let mut progress = Progress::new(Some(&mut collect), false);
        let image = sample_image();
        let result = flash_firmware(&mut device, &image.segments, &NoSleep, &mut progress)
            .expect("no transport error");
        assert!(result.ok);
    }

    assert_eq!(
        events.last(),
        Some(&FlashEvent {
            stage: FlashStage::Done,
            percent: 100,
            segment: None
        })
    );
    let percents: Vec<i32> = events.iter().map(|event| event.percent).collect();
    let mut sorted = percents.clone();
    sorted.sort_unstable();
    assert_eq!(percents, sorted);
    assert_eq!(events[0].stage, FlashStage::Unlock);

    let erased: Vec<&str> = events
        .iter()
        .filter(|event| event.stage == FlashStage::Erase)
        .filter_map(|event| event.segment.as_deref())
        .collect();
    assert_eq!(erased, vec!["Block30", "Block3D", "OS1"]);

    let programmed: Vec<String> = events
        .iter()
        .filter(|event| event.stage == FlashStage::Program)
        .filter_map(|event| event.segment.clone())
        .collect();
    assert!(programmed.contains(&"Block30".to_owned()));
    assert!(programmed.contains(&"Block3D".to_owned()));
    assert!(programmed.contains(&"OS1".to_owned()));
}

#[test]
fn each_segment_is_erased_exactly_once() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    run_flash(&mut device, &sample_image());

    let erases: Vec<Vec<u8>> = fake
        .operations()
        .into_iter()
        .filter(|(kind, _)| kind == "erase")
        .map(|(_, payload)| payload)
        .collect();
    let mut unique = erases.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(erases.len(), 3);
    assert_eq!(unique.len(), 3);
}

#[test]
fn unlock_escalates_to_level_three() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    run_flash(&mut device, &sample_image());

    assert_eq!(fake.max_level(), 3);
    assert_eq!(fake.level(), 0); // and the reboot dropped it back
}

#[test]
fn reboot_and_reconnect_happen_last() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    run_flash(&mut device, &sample_image());

    let payloads: Vec<String> = fake
        .writes()
        .iter()
        .map(|(_, payload)| to_hex(&payload[..payload.len().min(4)]))
        .collect();
    let reboot = payloads
        .iter()
        .position(|kind| kind == "07ff00ff")
        .expect("reboot sent");
    let status = payloads
        .iter()
        .position(|kind| kind == "00004000")
        .expect("status sent");
    assert!(reboot > status);
}

#[test]
fn failed_program_reports_stage_segment_and_reason() {
    // A rejected program ack is a typed failure, not a bare false.
    let fake = FakeTransport::new();
    fake.refuse_program(true);
    let mut device = open_fake(&fake);

    let result = run_flash(&mut device, &sample_image());
    assert!(!result.ok);
    assert_eq!(result.stage, FlashStage::Program);
    assert_eq!(result.failure, Some(FlashFailure::NoAck));
    assert_eq!(result.segment.as_deref(), Some("OS1")); // OS is programmed before blocks
}

#[test]
fn enter_programming_mode_drains_stale_frame() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    let stale = long_frame(b"\x05");
    fake.push_stale(&stale);

    assert!(device.enter_programming_mode().expect("no transport error"));
    assert_eq!(device.discarded_bytes(), stale.len());
}

#[test]
fn reboot_drains_stale_frame() {
    let fake = FakeTransport::new();
    let mut device = open_fake(&fake);
    let stale = long_frame(b"\x05");
    fake.push_stale(&stale);

    device.reboot().expect("no transport error");

    assert_eq!(device.discarded_bytes(), stale.len());
    assert!(fake.pending().is_none());
}

#[test]
fn bootloader_flash_op_accepts_only_00() {
    for (ack, expected) in [(0x00u8, true), (0x05, false)] {
        let mut device =
            bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(&[ack])])));
        assert_eq!(
            device
                .flash_op(&hex("02328000"), Duration::from_secs(1))
                .expect("no transport error"),
            expected,
            "ack {ack:02x}"
        );
    }
}

#[test]
fn bootloader_flash_op_drains_stale_frame() {
    let stale = long_frame(b"\x05");
    let mut device = bootloader_device(Box::new(ScriptedTransport::with_stale(
        vec![long_frame(b"\x00")],
        &stale,
    )));

    assert!(
        device
            .flash_op(&hex("02328000"), Duration::from_secs(1))
            .expect("no transport error")
    );
    assert_eq!(device.discarded_bytes(), stale.len());
}

#[test]
fn bootloader_handshake_solves_the_challenge() {
    let info = hex("00000000003f00810300");
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![
        long_frame(b"\x12\x34"),
        long_frame(&info),
        long_frame(b"\x00"),
    ])));

    assert!(device.bootloader_handshake().expect("no transport error"));
    assert_eq!(device.rom(), vec![0x3f, 0x00, 0x81, 0x03, 0x00]);
}

#[test]
fn bootloader_handshake_rejects_bad_response() {
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(
        b"\x01\x02\x03",
    )])));
    assert!(!device.bootloader_handshake().expect("no transport error"));
}

#[test]
fn a_mute_device_is_no_response_not_bootloader() {
    // A device that answers neither an info query nor the bootloader challenge
    // is a named failure, and the flash stops before the first erase.
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![])));
    let result = run_flash(&mut device, &sample_image());

    assert!(!result.ok);
    assert_eq!(result.stage, FlashStage::Bootloader);
    assert_eq!(result.failure, Some(FlashFailure::Silent));
    assert_eq!(
        result.failure.map(|failure| failure.label()),
        Some("no-response")
    );
}

#[test]
fn flash_fails_when_device_never_leaves_programming_mode() {
    // USB present is not success: level 3 after reboot means no reboot.
    let fake = FakeTransport::new();
    fake.honour_reboot(false);
    let mut device = open_fake(&fake);

    let result = run_flash(&mut device, &sample_image());
    assert!(!result.ok);
    assert_eq!(result.stage, FlashStage::Reconnect);
    assert_eq!(result.failure, Some(FlashFailure::NeverLevelZero));
    assert_eq!(result.level, Some(3));
}

#[test]
fn a_challenged_unit_erases_the_os_before_the_blocks() {
    // An app-erased unit NAKs the Block32 erase with 05 and accepts OS1 first.
    // Same seven erases, different order, selected by the ROM flag the tail
    // carries.
    let fake = FakeTransport::new();
    fake.challenged(true);
    let mut device = bootloader_device(Box::new(fake.clone()));

    run_flash(&mut device, &sample_image());

    let erases: Vec<Vec<u8>> = fake
        .operations()
        .into_iter()
        .filter(|(kind, _)| kind == "erase")
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(
        erases,
        vec![hex("023e4000"), hex("02328000"), hex("023d8000")],
        "OS1 must be erased before the blocks"
    );

    // And the OS is programmed before the first block erase: the monitor will
    // not accept a block erase until the OS image is there.
    let operations = fake.operations();
    let first_program = operations
        .iter()
        .position(|(kind, _)| kind == "program")
        .expect("the OS is programmed");
    let block_erase = operations
        .iter()
        .position(|(kind, payload)| kind == "erase" && payload == &hex("02328000"))
        .expect("a block is erased");
    assert!(first_program < block_erase, "{operations:?}");
}

#[test]
fn the_recovery_plan_is_os_first_and_otherwise_the_same() {
    let plan = mpvi_recovery_plan();
    let actions: Vec<(&str, bool, bool)> = plan
        .phases
        .iter()
        .map(|phase| (phase.name, phase.erase, phase.program))
        .collect();

    assert_eq!(
        actions,
        vec![
            ("OS", true, false),
            ("OS", false, true),
            ("blocks", true, false),
            ("blocks", false, true),
            ("EEPROM", true, true),
        ]
    );
    assert_eq!(plan.final_check, FINAL_STATUS_ATTEMPTS);
}
