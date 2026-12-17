//! Firmware version parsing: every text shape the device reports.

use mpvi_flash::internals::session::FirmwareVersion;

#[test]
fn the_device_shapes_parse() {
    for (raw, expected) in [
        ("0120", 120),
        ("0121", 121),
        ("v0121", 121),
        ("1.21", 121),
        ("2.7", 207),
        ("12", 12),
    ] {
        assert_eq!(
            FirmwareVersion::parse(raw).number(),
            Some(expected),
            "{raw}"
        );
    }
}

#[test]
fn unreadable_text_has_no_number() {
    for raw in ["", "v", "garbled", "fw 121", "0121x"] {
        assert_eq!(FirmwareVersion::parse(raw).number(), None, "{raw}");
    }
}

#[test]
fn the_unlock_fallback_is_the_callers_choice() {
    assert_eq!(FirmwareVersion::parse("").number_or(121), 121);
    assert_eq!(FirmwareVersion::parse("v0120").number_or(121), 120);
}
