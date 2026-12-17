//! Known MPVI command bytes.

/// Single-byte commands on GENERAL channel.
/// Firmware version, 4 ASCII digits ("0120").
pub const CMD_FIRMWARE_VERSION: u8 = 1;
/// Hardware version, 4 ASCII digits ("0121").
pub const CMD_HARDWARE_VERSION: u8 = 2;
/// Device serial number, 10 ASCII digits.
pub const CMD_SERIAL: u8 = 4;
/// Security unlock seed (28 bytes).
pub const CMD_SEED_REQUEST: u8 = 7;
/// Part number, 10 ASCII digits ("0000006220").
pub const CMD_PART_NUMBER: u8 = 9;
/// ROM info (9 bytes, byte 5 = security level).
pub const CMD_ROM: u8 = 10;

/// Multi-byte payload commands on GENERAL channel.
pub const CMD_REBOOT: &[u8] = &[7, 255, 0, 255];
/// One status round-trip.
pub const CMD_STATUS: &[u8] = &[0, 0, 64, 0];

/// CONFIG channel: enter programming mode.
pub const CMD_ENTER_PROG: &[u8] = &[127, 164, 252, 79, 202, 0];

/// The unlock reply is a 28-byte array preceded by this command byte.
pub const CMD_UNLOCK_REPLY: u8 = 8;
