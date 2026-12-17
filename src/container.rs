//! Firmware container parsing.
//!
//! The format is positional: three int32, a .NET DateTime, a
//! length-prefixed label, then one record per segment. Nothing here touches a
//! device.

use std::fmt;
use std::path::Path;

use crate::segments::{FirmwareSegment, SegmentKind};

/// A refused container, naming the segment and the problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(pub String);

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageError {}

impl From<std::io::Error> for ImageError {
    fn from(error: std::io::Error) -> Self {
        ImageError(error.to_string())
    }
}

/// Sequential little-endian reader over the container bytes.
struct ByteReader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> ByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn read_i32(&mut self) -> Result<i32, ImageError> {
        Ok(i32::from_le_bytes(self.read_array()?))
    }

    fn read_i64(&mut self) -> Result<i64, ImageError> {
        Ok(i64::from_le_bytes(self.read_array()?))
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ImageError> {
        let mut value = [0u8; N];
        value.copy_from_slice(self.read(N as i32)?);
        Ok(value)
    }

    /// Read exactly `length` bytes; refuse to slice past the end.
    fn read(&mut self, length: i32) -> Result<&'a [u8], ImageError> {
        let start = self.offset;
        let end = usize::try_from(length)
            .ok()
            .and_then(|length| start.checked_add(length))
            .filter(|end| *end <= self.data.len());
        let Some(end) = end else {
            return Err(ImageError(format!(
                "truncated container: wanted {length} bytes at offset {start}, \
                 only {} left",
                self.data.len() - start
            )));
        };
        self.offset = end;
        Ok(&self.data[start..end])
    }

    fn read_string(&mut self) -> Result<String, ImageError> {
        let mut length: u64 = 0;
        let mut shift = 0;
        loop {
            let byte = self.read(1)?[0];
            length |= u64::from(byte & 0x7F) << shift;
            shift += 7;
            if byte & 0x80 == 0 || shift > 63 {
                break;
            }
        }
        // Lossy on purpose: a label is decoration, a segment is payload.
        Ok(String::from_utf8_lossy(self.read(length as i32)?).into_owned())
    }
}

/// Container header: three int32, a .NET DateTime, a length-prefixed label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageHeader {
    pub hardware_version: i32,
    pub firmware_version: i32,
    pub part_code: i32,
    pub built: Built,
    pub label: String,
}

/// The container's build date, kept as .NET ticks (100 ns from 0001-01-01).
///
/// No date crate: the only thing done with it is comparing it and printing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Built {
    pub ticks: i64,
}

const TICKS_PER_SECOND: i64 = 10_000_000;
const TICKS_PER_DAY: i64 = 86_400 * TICKS_PER_SECOND;
/// Days between 0001-01-01 (the .NET epoch) and 1970-01-01.
const EPOCH_DAYS: i64 = 719_162;

impl Built {
    /// The build date as ticks, from a civil date and time.
    pub fn from_civil(
        year: i64,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Self {
        let days = days_from_civil(year, month, day) + EPOCH_DAYS;
        let seconds = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
        Self {
            ticks: days * TICKS_PER_DAY + seconds * TICKS_PER_SECOND,
        }
    }

    fn civil(&self) -> (i64, u32, u32, u32, u32, u32) {
        let days = self.ticks.div_euclid(TICKS_PER_DAY) - EPOCH_DAYS;
        let rest = self.ticks.rem_euclid(TICKS_PER_DAY) / TICKS_PER_SECOND;
        let (year, month, day) = civil_from_days(days);
        let (hour, minute, second) = (rest / 3600, (rest / 60) % 60, rest % 60);
        (year, month, day, hour as u32, minute as u32, second as u32)
    }

    /// ISO 8601 with microseconds when there are any — the shape `image.load`
    /// reports and the GUI can hand to a date parser.
    pub fn iso8601(&self) -> String {
        let (year, month, day, hour, minute, second) = self.civil();
        let micros = self.ticks.rem_euclid(TICKS_PER_SECOND) / 10;
        let base = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
        if micros == 0 {
            base
        } else {
            format!("{base}.{micros:06}")
        }
    }
}

impl fmt::Display for Built {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day, hour, minute, second) = self.civil();
        write!(
            f,
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
        )
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date for a day count since 1970-01-01 (Hinnant's inverse).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn read_header_from(cursor: &mut ByteReader<'_>) -> Result<ImageHeader, ImageError> {
    let hardware_version = cursor.read_i32()?;
    let firmware_version = cursor.read_i32()?;
    let part_code = cursor.read_i32()?;
    let ticks = cursor.read_i64()? & 0x3FFF_FFFF_FFFF_FFFF;
    Ok(ImageHeader {
        hardware_version,
        firmware_version,
        part_code,
        built: Built { ticks },
        label: cursor.read_string()?,
    })
}

pub fn read_header(data: &[u8]) -> Result<ImageHeader, ImageError> {
    read_header_from(&mut ByteReader::new(data))
}

/// One parsed image: its header and the segments the pipeline writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareImage {
    pub header: ImageHeader,
    pub segments: Vec<FirmwareSegment>,
}

impl FirmwareImage {
    pub fn total_size(&self) -> usize {
        self.segments.iter().map(FirmwareSegment::total_size).sum()
    }
}

/// Parse container bytes: header plus segments.
///
/// Fails closed: an unknown or duplicate segment type, a negative length, a
/// truncated read or an empty container is refused. A partial image must never
/// reach the flash pipeline. Trailing bytes are ignored.
pub fn load_image_bytes(data: &[u8]) -> Result<FirmwareImage, ImageError> {
    let mut cursor = ByteReader::new(data);
    let header = read_header_from(&mut cursor)?;

    let segment_count = cursor.read_i32()?;
    if segment_count <= 0 {
        return Err(ImageError(format!(
            "container has no segments (count {segment_count})"
        )));
    }

    let mut segments = Vec::with_capacity(segment_count as usize);
    let mut seen_types: Vec<SegmentKind> = Vec::new();
    for _ in 0..segment_count {
        let type_id = cursor.read_i32()?;
        let Some(kind) = SegmentKind::from_type_id(type_id) else {
            return Err(ImageError(format!("unknown segment type {type_id}")));
        };
        if kind.phase().is_none() {
            return Err(ImageError(format!(
                "segment type {type_id} ({}) is never flashed: the pipeline erases \
                 and programs blocks, OS and EEPROM only",
                kind.name()
            )));
        }
        if seen_types.contains(&kind) {
            return Err(ImageError(format!("duplicate segment type {type_id}")));
        }
        seen_types.push(kind);

        let erase_length = cursor.read_i32()?;
        if erase_length < 0 {
            return Err(ImageError(format!(
                "negative erase length for {}",
                kind.name()
            )));
        }
        let erase_payload = cursor.read(erase_length)?.to_vec();

        let block_count = cursor.read_i32()?;
        if block_count < 0 {
            return Err(ImageError(format!(
                "negative block count for {}",
                kind.name()
            )));
        }
        let mut blocks = Vec::new();
        for _ in 0..block_count {
            let block_length = cursor.read_i32()?;
            if block_length < 0 {
                return Err(ImageError(format!(
                    "negative block length for {}",
                    kind.name()
                )));
            }
            if block_length > 0 {
                blocks.push(cursor.read(block_length)?.to_vec());
            }
        }

        segments.push(FirmwareSegment {
            kind,
            erase_payload,
            program_blocks: blocks,
        });
    }

    Ok(FirmwareImage { header, segments })
}

pub fn load_image(path: &Path) -> Result<FirmwareImage, ImageError> {
    load_image_bytes(&std::fs::read(path)?)
}
