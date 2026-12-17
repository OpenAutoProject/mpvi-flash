//! Device layer tests: version parsing, seed extraction, unlock reply encoding.
//!
//! The vectors are the same device frames used in `framing.rs`. No USB device is
//! touched.

mod support;

use mpvi_flash::api::{DeviceApi, DeviceInfo, DeviceState};
use mpvi_flash::internals::session::{self, MPVI_USB, read_seed, send_response};

use support::{
    FakeTransport, ScriptedTransport, bootloader_device, device_from_backend, hex, long_frame,
    rom_info,
};

#[test]
fn the_udev_rule_matches_the_device_ids() {
    // The packaged rule lets a Linux user open the interface; its ids must match
    // MPVI_USB.
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gui/resources/60-mpvi-flash.rules");
    let rule = std::fs::read_to_string(&path).expect("the udev rule ships with the repo");
    let expected = format!(
        "ATTR{{idVendor}}==\"{:04x}\", ATTR{{idProduct}}==\"{:04x}\"",
        MPVI_USB.vid, MPVI_USB.pid
    );
    assert!(
        rule.contains(&expected),
        "{} does not match MPVI_USB: {rule}",
        path.display()
    );
}

#[test]
fn a_mute_device_has_no_identity() {
    // A device that answers nothing: no number to branch on, so the unlock
    // site's 121 fallback is the only policy that applies.
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![])));
    assert!(device.identify().expect("no transport error").is_none());
    assert!(device.info().is_none());
}

#[test]
fn device_info_answers_its_own_versions() {
    let info = support::device_info("v0121", "0119", "0000006220", Some(3));

    assert_eq!(info.firmware_number(), Some(121));
    assert_eq!(info.hardware_number(), Some(119));
    assert_eq!(DeviceInfo::default().firmware_number(), None);
}

/// `(seed reply, expected seed)` — device frames, firmware 0120.
const SEED_REPLIES: [(&str, i64); 3] = [
    (
        "1fc0877ce22fccc8c80152f5e2c09513ff413fef234f6f215b6f7c0a41a545cb",
        0xF53F,
    ),
    (
        "1fc08780d2d05e8492b73560c28d21ec80bdc93813cb406bfa45888960ca8569",
        0xC285,
    ),
    (
        "1fc0871f9ad25bb16a83d55d7c5b86867b730fd60026eb841d50bf0fbcf59aec",
        0xD20F,
    ),
];

#[test]
fn seed_extraction() {
    for (seed_reply, seed) in SEED_REPLIES {
        let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![hex(seed_reply)])));
        assert_eq!(
            read_seed(&mut device).expect("no transport error"),
            Some(seed)
        );
    }
}

#[test]
fn unlock_reply_encoding_round_trip() {
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));

    assert!(send_response(&mut device, 0x260C).expect("no transport error"));

    let writes = fake.writes();
    let payload = &writes.last().expect("one write").1;
    assert_eq!(payload[0], 0x08);
    let array = &payload[1..];
    assert_eq!(array.len(), 28);
    let pos1 = usize::min(usize::from(array[0] & 0xF0) / 16, 12);
    let pos2 = usize::min(usize::from(array[0] & 0x0F), 12);
    assert_eq!(usize::from(array[0]), pos1 * 16 + pos2);
    assert_eq!(
        (u16::from(array[1 + pos1]) << 8) | u16::from(array[27 - pos2]),
        0x260C
    );
}

#[test]
fn seed_request_rejects_wrong_length() {
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(
        &[0u8; 27],
    )])));
    assert_eq!(read_seed(&mut device).expect("no transport error"), None);
}

#[test]
fn identify_returns_one_value() {
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));
    assert!(device.open().expect("open"));

    let info = device
        .identify()
        .expect("no transport error")
        .expect("an identity");

    assert_eq!(info.firmware.as_str(), "0120");
    assert_eq!(info.hardware.as_str(), "0121");
    assert_eq!(info.part_number, "0000006220");
    assert_eq!(info.serial, "1234567890");
    assert_eq!(info.rom, rom_info(0));
    assert_eq!(info.security_level, Some(0));
}

#[test]
fn reopening_rereads_a_changed_firmware_version() {
    // A cross-version flash must not leave the old version in place: a new
    // handle asks the device again instead of trusting what it said before.
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));
    let info = device
        .identify()
        .expect("no transport error")
        .expect("an identity");
    assert_eq!(info.firmware.as_str(), "0120");

    fake.identity("0121", "0121");
    assert!(device.open().expect("reopen"));

    let info = device
        .identify()
        .expect("no transport error")
        .expect("an identity");
    assert_eq!(info.firmware.as_str(), "0121");
}

#[test]
fn enter_programming_mode_reads_the_rom_from_the_reply() {
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));

    assert!(device.enter_programming_mode().expect("no transport error"));
    assert_eq!(device.rom(), vec![0x00, 0x3f, 0x00, 0x81, 0x00]);
}

#[test]
fn enter_programming_mode_takes_the_rom_tail_from_a_real_reply() {
    // A reply is status, five tag bytes ("R0002"), then ROM[0..5].
    let reply = hex("0dc0075230303032003f008100a7");
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![reply])));

    assert!(device.enter_programming_mode().expect("no transport error"));
    assert_eq!(device.rom(), hex("003f008100"));
}

#[test]
fn a_short_programming_mode_reply_reports_no_rom() {
    // Too short to hold the tail: an empty field, never the tag bytes.
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(&[
        0x07, 0x52, 0x30, 0x30, 0x30, 0x32, 0x00, 0x3f, 0x00,
    ])])));

    assert!(device.enter_programming_mode().expect("no transport error"));
    assert!(device.rom().is_empty());
}

#[test]
fn a_bootloader_challenge_is_bootloader_mode() {
    // Only the bootloader answers a status command with a 2-byte challenge.
    // Five mute info queries come first, then the challenge.
    let replies = vec![
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        long_frame(b"\x12\x34"),
    ];
    let device = session::connect_with(
        device_from_backend(Box::new(ScriptedTransport::new(replies))),
        false,
    )
    .expect("connect");
    assert_eq!(device.state(), DeviceState::Bootloader);
}

#[test]
fn silence_is_not_bootloader_mode() {
    // Nothing answers: that is "silent", never a claim about the device's mode.
    let device = session::connect_with(
        device_from_backend(Box::new(ScriptedTransport::new(vec![]))),
        false,
    )
    .expect("connect");
    assert_eq!(device.state(), DeviceState::Silent);
}

#[test]
fn a_rom_tail_keeps_the_level_it_cannot_report() {
    // The tail is 5 bytes and has no level byte. The level proven by identify
    // must survive the programming-mode reply, or a failed flash reports none.
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));
    let info = device
        .identify()
        .expect("no transport error")
        .expect("identity");
    assert_eq!(info.security_level, Some(0));

    assert!(device.enter_programming_mode().expect("no transport error"));

    assert_eq!(device.rom().len(), 5);
    assert_eq!(
        device.info().expect("still responsive").security_level,
        Some(0)
    );
}

#[test]
fn a_challenge_reply_tail_selects_the_os_first_recovery() {
    // The recovery rule: OS first when `(rom[0] & 0xA0) != 0`. The app-erased
    // unit's tail starts 0x20, after the five tag bytes.
    let reply = hex("0dc0075030303032203f00fd0041");
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![
        long_frame(b"\x12\x34"),
        reply,
        long_frame(b"\x00"),
    ])));

    assert!(device.bootloader_handshake().expect("no transport error"));
    assert_eq!(device.rom(), hex("203f00fd00"));
    assert!(device.bootloader_os_first());
}

#[test]
fn a_running_tail_keeps_the_blocks_first_order() {
    // A healthy unit's programming reply carries tail 00 3f 00 81 00, which
    // the recovery rule leaves on the ordinary order.
    let mut body = vec![0x07, 0x52, 0x30, 0x30, 0x30, 0x32];
    body.extend_from_slice(&hex("003f008100"));
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![
        long_frame(b"\x12\x34"),
        long_frame(&body),
        long_frame(b"\x00"),
    ])));

    assert!(device.bootloader_handshake().expect("no transport error"));
    assert_eq!(device.rom(), hex("003f008100"));
    assert!(!device.bootloader_os_first());
}

#[test]
fn an_initialized_reply_tail_selects_the_os_first_order() {
    // The app-erased unit that has already answered a key replies `P0002` to
    // the status command. Its tail decides the order here too, or the recovery
    // erases Block32 first and the unit NAKs it.
    let mut body = vec![0x07, 0x50, 0x30, 0x30, 0x30, 0x32];
    body.extend_from_slice(&hex("203f00fd00"));
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(&body)])));

    assert!(device.bootloader_handshake().expect("no transport error"));
    assert_eq!(device.rom(), hex("203f00fd00"));
    assert!(device.bootloader_os_first());
}

#[test]
fn an_initialized_running_tail_keeps_the_blocks_first_order() {
    let mut body = vec![0x07, 0x50, 0x30, 0x30, 0x30, 0x32];
    body.extend_from_slice(&hex("003f008100"));
    let mut device = bootloader_device(Box::new(ScriptedTransport::new(vec![long_frame(&body)])));

    assert!(device.bootloader_handshake().expect("no transport error"));
    assert!(!device.bootloader_os_first());
}

#[test]
fn unlock_walks_a_fake_device_to_level_three() {
    let fake = FakeTransport::new();
    let mut device = bootloader_device(Box::new(fake.clone()));

    assert!(device.security_unlock(3).expect("no transport error"));
    assert_eq!(fake.max_level(), 3);
}
