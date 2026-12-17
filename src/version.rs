//! The firmware version a device reports as text. One parser handles every
//! shape the device sends: `0121`, `v0121`, `1.21`, `12`. The value keeps the
//! text and the number separate. [`FirmwareVersion::number`] returns `None`
//! when the text carries no number; `number_or` falls back, and only the
//! unlock derivation calls it.

/// A version string the device reports, with the number it carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirmwareVersion {
    text: String,
    number: Option<i64>,
}

impl FirmwareVersion {
    /// Parse the device's text. An empty or unreadable string keeps
    /// [`Self::number`] as `None`.
    pub fn parse(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            number: number_of(text),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The number the text carries, or `None` when it carries none.
    pub fn number(&self) -> Option<i64> {
        self.number
    }

    /// The number, or `fallback` when the text carries none.
    pub fn number_or(&self, fallback: i64) -> i64 {
        self.number.unwrap_or(fallback)
    }
}

impl std::fmt::Display for FirmwareVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl From<&str> for FirmwareVersion {
    fn from(text: &str) -> Self {
        Self::parse(text)
    }
}

impl From<String> for FirmwareVersion {
    fn from(text: String) -> Self {
        Self {
            number: number_of(&text),
            text,
        }
    }
}

/// The number a device version string carries.
///
/// "0121" and "v0121" are 121; "1.21" is 121 (major * 100 + minor); "12" is
/// 12 (major 0, minor 12 — the 4-digit split the device uses). No digits, or
/// text that parses as neither shape, is `None`: the caller decides whether to
/// guess.
fn number_of(text: &str) -> Option<i64> {
    if !text.chars().any(|character| character.is_ascii_digit()) {
        return None;
    }
    let version = text.replace('v', "");
    if version.contains('.') {
        let parts: Vec<i64> = version
            .split('.')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect();
        let major = *parts.first()?;
        return Some(major * 100 + parts.get(1).copied().unwrap_or(0));
    }
    let numbered: i64 = version.parse().ok()?;
    Some((numbered / 100) * 100 + numbered % 100)
}
