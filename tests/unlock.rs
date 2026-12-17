//! Segment table and security-unlock derivation.
//!
//! Vectors from `tests/test_protocol.py` and `tests/test_device.py`: the pairs
//! are the ones a live device accepted, so they pin the arithmetic.

mod support;

use mpvi_flash::api::FirmwareVersion;
use mpvi_flash::internals::session::{
    compute_unlock_response, get_security_level, pack_key, unpack_seed,
};

/// Known-good pairs for firmware 0120; the level advances only on the right key.
const LIVE_UNLOCKS: [(i64, u8, u16); 3] = [
    (0x9635, 1, 0xBE02),
    (0x427E, 2, 0xB44C),
    (0x8531, 3, 0xA8FE),
];

/// Known-good pairs for firmware 0121; the security constant is DA32 -> A9BC.
const LIVE_UNLOCKS_121: [(i64, u8, u16); 3] = [
    (0x36A8, 1, 0x78EC),
    (0x30FA, 2, 0xC43E),
    (0x9829, 3, 0x5A6C),
];

#[test]
fn live_unlock_pairs_at_120() {
    for (seed, level, key) in LIVE_UNLOCKS {
        assert_eq!(
            compute_unlock_response(seed, level, 120),
            key,
            "seed {seed:04x} level {level}"
        );
    }
}

#[test]
fn live_unlock_pairs_at_121() {
    for (seed, level, key) in LIVE_UNLOCKS_121 {
        assert_eq!(
            compute_unlock_response(seed, level, 121),
            key,
            "seed {seed:04x} level {level}"
        );
    }
}

#[test]
fn the_two_firmware_sides_disagree_only_above_level_zero() {
    // The constant changed at 0121; level 0 does not use it.
    let seed = 0xF53F;
    assert_eq!(
        compute_unlock_response(seed, 0, 120),
        compute_unlock_response(seed, 0, 121)
    );
    for level in 1..=3 {
        assert_ne!(
            compute_unlock_response(seed, level, 120),
            compute_unlock_response(seed, level, 121)
        );
    }
}

/// `(pending unlock reply, seed reply, seed, key)` — device frames, firmware
/// 0120. The reply carries the key at the array positions the device picks.
const UNLOCK_REPLIES: [(&str, &str, i64, u16); 3] = [
    (
        "1fc0084bb4610d3a26915443a91330a02df2f20cdff1630437904a183a3c93ed",
        "1fc0877ce22fccc8c80152f5e2c09513ff413fef234f6f215b6f7c0a41a545cb",
        0xF53F,
        0x260C,
    ),
    (
        "1fc0087c785120e8796d1f3a6f4d29d2930752ee27690a0dd8658040ce3c5c0d",
        "1fc08780d2d05e8492b73560c28d21ec80bdc93813cb406bfa45888960ca8569",
        0xC285,
        0x3A52,
    ),
    (
        "1fc0085c2bb58f4bead27a6630d6849688f2dc6969c0b2ef9d4f4dd96df06717",
        "1fc0871f9ad25bb16a83d55d7c5b86867b730fd60026eb841d50bf0fbcf59aec",
        0xD20F,
        0xD2DC,
    ),
];

#[test]
fn seed_extraction_matches_the_device_frame() {
    for (_, seed_reply, seed, _) in UNLOCK_REPLIES {
        // Drop the long-chunk header, the status byte and the checksum.
        let frame = support::hex(seed_reply);
        let payload = &frame[2..frame.len() - 1][1..];
        assert_eq!(unpack_seed(payload), Some(seed));
    }
}

#[test]
fn key_matches_device_unlock_reply() {
    for (reply, _, seed, key) in UNLOCK_REPLIES {
        let frame = support::hex(reply);
        // Strip the long-chunk header, the 0x08 command byte and the checksum.
        let array = &frame[2..frame.len() - 1][1..];
        let created = u16::try_from(unpack_seed(array).expect("key array")).expect("u16");
        // Firmware "0120" is below the 121 split.
        assert_eq!(compute_unlock_response(seed, 1, 120), created);
        assert_eq!(created, key);
    }
}

#[test]
fn packed_key_round_trips_through_the_seed_layout() {
    for first_byte in [0x00u8, 0x1F, 0xFF] {
        let mut array = [0xA5; 28];
        array[0] = first_byte;
        pack_key(0x260C, &mut array);
        assert_eq!(unpack_seed(&array), Some(0x260C), "{first_byte:#04x}");
    }
}

#[test]
fn firmware_versions_parse_like_the_device_formats() {
    // The unlock site is the one caller that falls back to 121.
    for (raw, expected) in [
        ("0120", 120),
        ("0121", 121),
        ("v0121", 121),
        ("1.21", 121),
        ("2.7", 207),
        ("12", 12),
        ("", 121),
    ] {
        assert_eq!(
            FirmwareVersion::parse(raw).number_or(121),
            expected,
            "{raw}"
        );
    }
}

#[test]
fn an_unreadable_version_has_no_number_to_guess_with() {
    for raw in ["", "v", "garbled", "fw 121"] {
        assert_eq!(FirmwareVersion::parse(raw).number(), None, "{raw}");
    }
    assert_eq!(FirmwareVersion::parse("v0121").number(), Some(121));
}

#[test]
fn security_level_is_none_without_six_bytes() {
    assert_eq!(get_security_level(b""), None);
    assert_eq!(get_security_level(b"\x00\x3f\x00\x81\x00"), None);
    assert_eq!(
        get_security_level(b"\x00\x3f\x00\x81\x00\x03\x00\x00\xff"),
        Some(3)
    );
}
