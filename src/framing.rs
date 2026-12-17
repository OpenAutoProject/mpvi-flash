//! MPVI wire framing — packet types, checksums and routes.
//!
//! This module is the only encoder and decoder for the byte layouts.

/// Virtual channel route bytes. Only these two carry traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    General = 0x00,
    Config = 0xE0,
}

impl Route {
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// Compute the MPVI packet checksum: `((sum(bytes) - 1) & 0xFF)`.
pub fn checksum(data: &[u8]) -> u8 {
    let sum: u32 = data.iter().map(|&b| u32::from(b)).sum();
    sum.wrapping_sub(1) as u8
}

/// Lower-case hex, the form every log line and vector in this crate uses.
pub fn to_hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Hex for a log line: a whole short frame, or a head and the length.
///
/// A program block is 2 KB; printing it whole buries every other line of the
/// trail. Commands are under 32 bytes, so those still print complete.
pub fn hex_preview(data: &[u8]) -> String {
    const HEAD: usize = 16;
    if data.len() <= 32 {
        to_hex(data)
    } else {
        format!("{}... ({} bytes)", to_hex(&data[..HEAD]), data.len())
    }
}

/// Build a short command packet (2-byte length header).
///
/// Used for: multi-byte commands (ROM read, reboot, erase payloads).
pub fn build_short_packet(route: Route, payload: &[u8]) -> Vec<u8> {
    let encoded_length = payload.len() + 1; // payload + checksum
    let high_byte = ((encoded_length >> 8) & 0x1F) as u8;
    let low_byte = (encoded_length & 0xFF) as u8;
    let mut body = vec![route.byte() | high_byte, low_byte];
    body.extend_from_slice(payload);
    let checksum = checksum(&body);
    body.push(checksum);
    body
}

/// Build a single long-data chunk (1-byte header, max 29 data bytes).
///
/// Used for: single-byte commands, flash data transfers.
pub fn build_long_chunk(route: Route, data: &[u8], first: bool, last: bool) -> Vec<u8> {
    let mut flags = 0u8;
    if first {
        flags |= 0x80;
    }
    if last {
        flags |= 0x40;
    }
    let chunk_size = data.len();
    let mut body = vec![route.byte() | (chunk_size as u8 + 2), flags];
    body.extend_from_slice(data);
    let checksum = checksum(&body);
    body.push(checksum);
    body
}

/// Parse a response payload from the device.
///
/// Returns `(status_byte, payload, success)`.
/// First byte: bit 7 = success, bits 0-6 = status/echo.
pub fn parse_response(data: &[u8]) -> (u8, &[u8], bool) {
    let Some((&status, payload)) = data.split_first() else {
        return (0, &[], false);
    };
    let success = (status & 0x80) != 0;
    let echo = status & 0x7F;
    (echo, payload, success)
}

/// Parse a short command frame from the buffer.
///
/// `[0]=route|len_hi, [1]=len_lo, [2..N-2]=payload, [N-1]=checksum`.
/// Returns `(payload, remaining_buffer)`. The payload keeps its status byte,
/// matching [`parse_long_frame`].
pub fn parse_short_frame(buffer: &[u8], expected_route: Route) -> Option<(&[u8], &[u8])> {
    if buffer.len() < 3 {
        return None;
    }
    let header = buffer[0];
    if header & 0xE0 != expected_route.byte() {
        return None;
    }
    let encoded_length = (usize::from(header & 0x1F) << 8) | usize::from(buffer[1]);
    if encoded_length < 1 {
        return None;
    }
    let payload_length = encoded_length - 1;
    let total = 2 + payload_length + 1;
    if buffer.len() < total {
        return None;
    }
    Some((&buffer[2..2 + payload_length], &buffer[total..]))
}

/// Parse a long-data chunk from the buffer.
///
/// `[0]=route|(chunk_size+2), [1]=flags, [2..N-2]=data, [N-1]=checksum`.
/// Returns `(data, is_last, remaining_buffer)`.
pub fn parse_long_frame(buffer: &[u8], expected_route: Route) -> Option<(&[u8], bool, &[u8])> {
    if buffer.len() < 3 {
        return None;
    }
    let header = buffer[0];
    if header & 0xE0 != expected_route.byte() {
        return None;
    }
    let encoded_size = header & 0x1F;
    if encoded_size < 2 {
        return None;
    }
    let chunk_size = usize::from(encoded_size) - 2;
    if chunk_size > 29 {
        return None;
    }
    let flags = buffer[1];
    let is_last = (flags & 0x40) != 0;
    let total = 1 + 1 + chunk_size + 1;
    if buffer.len() < total {
        return None;
    }
    Some((&buffer[2..2 + chunk_size], is_last, &buffer[total..]))
}
