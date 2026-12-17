//! Wire protocol tests.
//!
//! Vectors are real device frames, with the 2-byte FTDI status header stripped.
//! They are the oracle: do not regenerate them from this code.

mod support;

use mpvi_flash::internals::session::get_security_level;
use mpvi_flash::internals::wire::{
    CMD_ENTER_PROG, CMD_REBOOT, Route, build_long_chunk, build_short_packet, checksum, hex_preview,
    parse_long_frame, parse_response, parse_short_frame,
};

use support::hex;

// ── Device frames ───────────────────────────────────────────────────────

fn cap_seed_request() -> Vec<u8> {
    hex("03c007c9") // host asks for a seed
}

fn cap_seed_reply() -> Vec<u8> {
    hex("1fc0877ce22fccc8c80152f5e2c09513ff413fef234f6f215b6f7c0a41a545cb")
}

fn cap_rom(level: u8) -> Vec<u8> {
    let checksum = 0x14 + level;
    hex(&format!("0cc08a003f0081000{level}0000ff{checksum:02x}"))
}

fn cap_fw_version() -> Vec<u8> {
    hex("07c081303132300a") // status + "0120"
}

// ── Framing ─────────────────────────────────────────────────────────────

#[test]
fn checksum_of_seed_request() {
    assert_eq!(checksum(&hex("03c007")), 0xC9);
}

#[test]
fn one_byte_command_is_a_long_chunk() {
    // The device ignores a short packet carrying a one-byte payload; the
    // seed request is a long chunk.
    assert_eq!(
        build_long_chunk(Route::General, b"\x07", true, true),
        cap_seed_request()
    );
}

#[test]
fn enter_programming_mode_bytes() {
    assert_eq!(
        build_long_chunk(Route::Config, CMD_ENTER_PROG, true, true),
        hex("e8c07fa4fc4fca00df")
    );
}

#[test]
fn reboot_packet() {
    assert_eq!(
        build_short_packet(Route::General, CMD_REBOOT),
        hex("000507ff00ff09")
    );
}

#[test]
fn long_chunk_round_trip() {
    let data: Vec<u8> = (0..29u8).collect();
    let packet = build_long_chunk(Route::Config, &data, false, true);
    let (parsed, is_last, rest) = parse_long_frame(&packet, Route::Config).expect("parse");
    assert_eq!(parsed, &data[..]);
    assert!(is_last);
    assert!(rest.is_empty());
}

#[test]
fn short_packet_round_trip() {
    let packet = build_short_packet(Route::General, &[1, 2, 3, 4]);
    assert!(parse_short_frame(&packet, Route::General).is_some());
}

#[test]
fn parse_long_frames() {
    for frame in [cap_seed_reply(), cap_rom(0), cap_fw_version()] {
        let (data, is_last, rest) = parse_long_frame(&frame, Route::General).expect("parse");
        assert!(is_last);
        assert!(rest.is_empty());
        assert!(parse_response(data).2);
    }
}

#[test]
fn parse_seed_reply_payload() {
    let frame = cap_seed_reply();
    let (data, _, _) = parse_long_frame(&frame, Route::General).expect("parse");
    let (status, payload, ok) = parse_response(data);
    assert!(ok);
    assert_eq!(status, 0x07);
    assert_eq!(payload.len(), 28);
}

#[test]
fn parse_rejects_wrong_route_and_short_buffer() {
    let rom = cap_rom(0);
    assert!(parse_long_frame(&rom, Route::Config).is_none());
    assert!(parse_long_frame(&rom[..4], Route::General).is_none());
    assert!(parse_short_frame(&rom, Route::Config).is_none());
    assert!(parse_short_frame(b"\x00\x05", Route::General).is_none());
}

#[test]
fn parse_long_frame_rejects_impossible_chunk_size() {
    assert!(parse_long_frame(b"\x00\xc0", Route::General).is_none());
    assert!(parse_long_frame(b"\x01\xc0", Route::General).is_none());
}

#[test]
fn parse_response_success_bit() {
    assert_eq!(parse_response(b"\x87abc"), (0x07, &b"abc"[..], true));
    assert_eq!(parse_response(b"\x07abc"), (0x07, &b"abc"[..], false));
    assert_eq!(parse_response(b""), (0, &b""[..], false));
}

// ── ROM info / security level ───────────────────────────────────────────

#[test]
fn security_level_from_rom_info() {
    for level in 0..=3 {
        let frame = cap_rom(level);
        let (data, _, _) = parse_long_frame(&frame, Route::General).expect("parse");
        let (_, payload, ok) = parse_response(data);
        assert!(ok);
        assert_eq!(get_security_level(payload), Some(level));
    }
}

#[test]
fn security_level_is_unknown_without_rom() {
    assert_eq!(get_security_level(b""), None);
    assert_eq!(get_security_level(b"\x00\x3f\x00\x81\x00"), None);
}

#[test]
fn a_long_frame_logs_a_head_and_its_length() {
    // A 2 KB program block printed whole buries the trail; a short command still
    // prints complete so a conformance vector stays readable.
    assert_eq!(hex_preview(&[0x12, 0x34]), "1234");

    let block = vec![0xaa; 2072];
    let preview = hex_preview(&block);
    assert_eq!(preview, format!("{}... (2072 bytes)", "aa".repeat(16)));
}
