//! Security-unlock key derivation and ROM security-level parsing.

/// Compute the 16-bit security unlock key from a seed value.
///
/// The arithmetic is the derivation the device accepts: the masks matter, the
/// signed intermediates do not. Do not "simplify" it — the vectors in
/// `tests/unlock.rs` are pairs a live device accepted.
pub fn compute_unlock_response(seed: i64, level: u8, firmware_version: i64) -> u16 {
    let mut result: i64 = 0;
    if level == 0 {
        result = seed + 12873;
        let high_byte = (result & 0xFF00) >> 8;
        result = (result & 0xFF) * 256 + high_byte;
        result = (result & 0xFF) + ((result & 0xFF00) << 1 & 0xFF00);
        result = (result & 0xFF00) + ((result & 0xFF) >> 1 & 0xFF);
        result = (result & 0xFF) + (!result & 0xFF00);
    } else if (1..=3).contains(&level) {
        // Only the offset differs between firmware families.
        let offset = if firmware_version >= 121 {
            43452
        } else {
            55858
        };
        result = seed - offset;
        result = (result & 0xFF) + ((result & 0xFF00) >> 1 & 0xFF00);
        result = (result & 0xFF00) + ((result & 0xFF) >> 1 & 0xFF);
        let mixed = result;
        result = (mixed + (mixed & 0xFF) * 256) & 0xFFFF;
        result = (result << 1) & 0xFFFF;
    }
    (result & 0xFFFF) as u16
}

/// The seed the device offers, unpacked from its 28-byte array.
///
/// The array encodes two positions in byte 0; the seed's high and low bytes sit
/// at `1 + pos1` and `27 - pos2`, clamped to 12.
pub fn unpack_seed(data: &[u8]) -> Option<i64> {
    if data.len() != 28 {
        return None;
    }
    let first_index = usize::min(usize::from(data[0] & 0xF0) / 16, 12);
    let second_index = usize::min(usize::from(data[0] & 0x0F), 12);
    Some(i64::from(data[1 + first_index]) * 256 + i64::from(data[27 - second_index]))
}

/// Hide `key` in `array` and encode the chosen positions in byte 0.
pub fn pack_key(key: u16, array: &mut [u8; 28]) {
    let first_index = usize::min(usize::from(array[0] & 0xF0) / 16, 12);
    let second_index = usize::min(usize::from(array[0] & 0x0F), 12);
    array[0] = (first_index * 16 + second_index) as u8;
    array[1 + first_index] = (key >> 8) as u8;
    array[27 - second_index] = (key & 0xFF) as u8;
}

/// The security level from ROM info, or `None` when the ROM is too short.
pub fn get_security_level(rom_info: &[u8]) -> Option<u8> {
    if rom_info.len() >= 6 {
        Some(rom_info[5])
    } else {
        None
    }
}
