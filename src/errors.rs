//! Shared errors, each carrying the client-facing `code` the NDJSON service
//! answers with.

use std::fmt;

/// An error a client is expected to handle, with the code the service sends.
#[derive(Debug)]
pub enum Error {
    /// The interface is present but this process cannot talk to it.
    ///
    /// Another program holds the interface, or the driver is claimed and cannot
    /// be detached. Maps to `DeviceUnavailable`, never `DeviceNotFound`.
    DeviceUnavailable(String),
    /// Nothing matching the USB ids is plugged in.
    DeviceNotFound(String),
    /// The image file is missing, truncated or malformed.
    Firmware(String),
    /// A client-visible refusal that is not one of the above.
    Api(String),
    /// The request itself was wrong (missing field, unknown token).
    InvalidRequest(String),
    /// No handler for the method.
    UnknownMethod(String),
    /// The device disappeared or a transfer failed.
    Usb(String),
    /// Anything on the local side (image file, pipe).
    Io(std::io::Error),
}

impl Error {
    /// The stable code the NDJSON service reports.
    pub fn code(&self) -> &'static str {
        match self {
            // A failed transfer is the interface refusing us, not a fresh
            // "no device".
            Error::DeviceUnavailable(_) | Error::Usb(_) => "DeviceUnavailable",
            Error::DeviceNotFound(_) => "DeviceNotFound",
            Error::Firmware(_) => "FirmwareError",
            Error::Api(_) => "ApiError",
            Error::InvalidRequest(_) => "InvalidRequest",
            Error::UnknownMethod(_) => "UnknownMethod",
            Error::Io(_) => "InternalError",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::DeviceUnavailable(message)
            | Error::DeviceNotFound(message)
            | Error::Firmware(message)
            | Error::Api(message)
            | Error::InvalidRequest(message)
            | Error::UnknownMethod(message)
            | Error::Usb(message) => write!(f, "{message}"),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}
