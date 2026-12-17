//! FTDI D2XX driver backend — the Windows path.
//!
//! Opens the device by its model serial: D2XX searches only FTDI chips, so no
//! VID/PID or description is used. Initialises reset, purge, latency, baud, 8N1
//! and flow. D2XX strips the FTDI status header, so the bytes here are already
//! what [`Backend`] promises.

use std::ffi::c_void;
use std::ptr;

use libloading::Library;

use super::{Backend, UsbDevice};
use crate::errors::Error;
use crate::framing::hex_preview;

type FtHandle = *mut c_void;
type FtStatus = u32;

/// The entry points this backend uses, resolved once per open.
struct Api {
    open: unsafe extern "C" fn(*mut c_void, u32, *mut FtHandle) -> FtStatus,
    close: unsafe extern "C" fn(FtHandle) -> FtStatus,
    reset: unsafe extern "C" fn(FtHandle) -> FtStatus,
    purge: unsafe extern "C" fn(FtHandle, u32) -> FtStatus,
    set_latency: unsafe extern "C" fn(FtHandle, u8) -> FtStatus,
    set_baud: unsafe extern "C" fn(FtHandle, u32) -> FtStatus,
    set_data: unsafe extern "C" fn(FtHandle, u8, u8, u8) -> FtStatus,
    set_flow: unsafe extern "C" fn(FtHandle, u16, u8, u8) -> FtStatus,
    set_timeouts: unsafe extern "C" fn(FtHandle, u32, u32) -> FtStatus,
    write: unsafe extern "C" fn(FtHandle, *const c_void, u32, *mut u32) -> FtStatus,
    read: unsafe extern "C" fn(FtHandle, *mut c_void, u32, *mut u32) -> FtStatus,
}

/// `FT_OPEN_BY_SERIAL_NUMBER`: open the FTDI device with this serial. FTDI's
/// header: serial 1, description 2, location 4 — the description flag with a
/// serial string answers `FT_DEVICE_NOT_FOUND`.
const FT_OPEN_BY_SERIAL_NUMBER: u32 = 1;
/// Purge RX and TX.
const FT_PURGE_RX_TX: u32 = 3;
const FT_STATUS_OK: FtStatus = 0;
/// Present but already opened: another program holds the interface.
const FT_DEVICE_NOT_OPENED: FtStatus = 3;

/// How long one `FT_Read` may wait, in ms. Each reply is shorter than the
/// 64-byte buffer, so a longer timeout costs the full budget per read; the
/// transport retries until its own deadline.
const READ_POLL_MS: u32 = 20;

/// A refused open: absent devices stay `Ok`; a claimed one is
/// `DeviceUnavailable`.
fn open_refusal(status: FtStatus, serial: &str) -> Result<(), Error> {
    if status == FT_DEVICE_NOT_OPENED {
        return Err(Error::DeviceUnavailable(format!(
            "another program is using the interface (serial {serial}); close it and retry"
        )));
    }
    Ok(())
}

fn library_names() -> &'static [&'static str] {
    if cfg!(target_os = "windows") {
        &["FTD2XX.dll", "ftd2xx.dll"]
    } else if cfg!(target_os = "macos") {
        &["libftd2xx.dylib", "libftd2xx.1.dylib"]
    } else {
        &["libftd2xx.so", "libftd2xx.so.1"]
    }
}

/// The first library that loads, or `None` when the driver is not installed.
pub fn load_library(names: &[&str]) -> Option<Library> {
    for name in names {
        // SAFETY: loading a shared library runs its initialisers; the driver is
        // already trusted to run in this process (it owns the USB interface).
        if let Ok(library) = unsafe { Library::new(name) } {
            return Some(library);
        }
    }
    None
}

fn status_error(action: &str, status: FtStatus) -> Error {
    Error::DeviceUnavailable(format!("D2XX {action} failed (status {status})"))
}

fn read_once(api: &Api, handle: FtHandle) -> Result<Option<Vec<u8>>, Error> {
    let mut buffer = [0u8; 64];
    let mut read: u32 = 0;
    let status = unsafe {
        (api.read)(
            handle,
            buffer.as_mut_ptr() as *mut c_void,
            buffer.len() as u32,
            &mut read,
        )
    };
    if status != FT_STATUS_OK {
        return Err(status_error("read", status));
    }
    if read == 0 {
        return Ok(None);
    }
    Ok(Some(buffer[..read as usize].to_vec()))
}

/// Initialize the chip: reset, purge, latency, baud, 8N1, flow.
///
/// A refused setup call is not fatal — the device is already open and the
/// defaults are usually right; the same leniency the Python backend had.
fn init_chip(api: &Api, handle: FtHandle, usb: &UsbDevice, verbose: bool) {
    unsafe {
        (api.reset)(handle);
        (api.purge)(handle, FT_PURGE_RX_TX);
        (api.set_latency)(handle, usb.latency_ms);
        (api.set_baud)(handle, usb.baud);
        (api.set_data)(handle, 8, 0, 0); // 8N1
        (api.set_flow)(handle, usb.flow, 0, 0);
        (api.set_timeouts)(handle, READ_POLL_MS, 0);
    }
    if verbose {
        eprintln!(
            "  [D2XX] init: {}kbaud, {}ms latency",
            usb.baud / 1000,
            usb.latency_ms
        );
    }
}

/// The D2XX backend.
pub struct D2xxBackend {
    // Kept only to keep the driver mapped; the API table points into it.
    _library: Library,
    api: Api,
    handle: Option<FtHandle>,
    usb: UsbDevice,
    verbose: bool,
}

impl D2xxBackend {
    /// Open the MPVI's protocol channel, or `None` when no device reports the
    /// family serial. D2XX searches only FTDI chips, so the serial alone
    /// selects the device.
    pub fn open(usb: &UsbDevice, verbose: bool) -> Result<Option<Self>, Error> {
        let Some(library) = load_library(library_names()) else {
            if verbose {
                eprintln!("  [D2XX] driver not installed");
            }
            return Ok(None);
        };
        let api = Api::resolve(&library)?;

        let mut serial: Vec<u8> = usb.serial.bytes().collect();
        serial.push(0);
        let mut handle: FtHandle = ptr::null_mut();
        let status = unsafe {
            (api.open)(
                serial.as_mut_ptr() as *mut c_void,
                FT_OPEN_BY_SERIAL_NUMBER,
                &mut handle,
            )
        };
        if status != FT_STATUS_OK {
            if verbose {
                eprintln!(
                    "  [D2XX] no device with serial {} (status {status})",
                    usb.serial
                );
            }
            open_refusal(status, usb.serial)?;
            return Ok(None);
        }
        if verbose {
            eprintln!("  [D2XX] opened serial {}", usb.serial);
        }
        init_chip(&api, handle, usb, verbose);

        Ok(Some(Self {
            _library: library,
            api,
            handle: Some(handle),
            usb: *usb,
            verbose,
        }))
    }

    fn usb(&self) -> &UsbDevice {
        &self.usb
    }
}

impl Api {
    fn resolve(library: &Library) -> Result<Self, Error> {
        /// Resolve one symbol, or say which one is missing.
        macro_rules! symbol {
            ($name:literal, $type:ty) => {
                // SAFETY: each name and signature below is FTDI's documented C
                // prototype for that function.
                unsafe { library.get::<$type>(concat!($name, "\0").as_bytes()) }.map_err(
                    |error| Error::DeviceUnavailable(format!("D2XX is missing {}: {error}", $name)),
                )?
            };
        }

        // Copy the function pointers out of the symbols: they stay valid while
        // `library` (owned by the backend) is alive, and no call outlives it.
        Ok(Self {
            open: *symbol!(
                "FT_OpenEx",
                unsafe extern "C" fn(*mut c_void, u32, *mut FtHandle) -> FtStatus
            ),
            close: *symbol!("FT_Close", unsafe extern "C" fn(FtHandle) -> FtStatus),
            reset: *symbol!("FT_ResetDevice", unsafe extern "C" fn(FtHandle) -> FtStatus),
            purge: *symbol!("FT_Purge", unsafe extern "C" fn(FtHandle, u32) -> FtStatus),
            set_latency: *symbol!(
                "FT_SetLatencyTimer",
                unsafe extern "C" fn(FtHandle, u8) -> FtStatus
            ),
            set_baud: *symbol!(
                "FT_SetBaudRate",
                unsafe extern "C" fn(FtHandle, u32) -> FtStatus
            ),
            set_data: *symbol!(
                "FT_SetDataCharacteristics",
                unsafe extern "C" fn(FtHandle, u8, u8, u8) -> FtStatus
            ),
            set_flow: *symbol!(
                "FT_SetFlowControl",
                unsafe extern "C" fn(FtHandle, u16, u8, u8) -> FtStatus
            ),
            set_timeouts: *symbol!(
                "FT_SetTimeouts",
                unsafe extern "C" fn(FtHandle, u32, u32) -> FtStatus
            ),
            write: *symbol!(
                "FT_Write",
                unsafe extern "C" fn(FtHandle, *const c_void, u32, *mut u32) -> FtStatus
            ),
            read: *symbol!(
                "FT_Read",
                unsafe extern "C" fn(FtHandle, *mut c_void, u32, *mut u32) -> FtStatus
            ),
        })
    }
}

impl Backend for D2xxBackend {
    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(handle) = self.handle else {
            return Ok(());
        };
        let mut written: u32 = 0;
        let status = unsafe {
            (self.api.write)(
                handle,
                data.as_ptr() as *const c_void,
                data.len() as u32,
                &mut written,
            )
        };
        if status != FT_STATUS_OK {
            return Err(status_error("write", status));
        }
        // The transport logs every send with its frame type and route.
        Ok(())
    }

    fn read(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        let Some(handle) = self.handle else {
            return Ok(None);
        };
        let data = read_once(&self.api, handle)?;
        if self.verbose
            && let Some(bytes) = data.as_ref()
        {
            eprintln!("  << {}", hex_preview(bytes));
        }
        Ok(data)
    }

    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            unsafe {
                (self.api.close)(handle);
            }
        }
    }
}

/// A dropped backend still releases the device.
impl Drop for D2xxBackend {
    fn drop(&mut self) {
        self.close();
    }
}

/// The library handle is only read through the API table.
impl std::fmt::Debug for D2xxBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("D2xxBackend")
            .field("open", &self.handle.is_some())
            .field("usb", self.usb())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Opening needs the driver and a device; these two do not.

    #[test]
    fn a_missing_driver_is_not_a_failure() {
        assert!(load_library(&["libdefinitely-not-ftdi.dylib"]).is_none());
    }

    /// Pins FTDI's header values.
    #[test]
    fn open_flags_match_the_ftdi_header() {
        assert_eq!(FT_OPEN_BY_SERIAL_NUMBER, 1);
        assert_eq!(FT_PURGE_RX_TX, 3);
    }

    #[test]
    fn a_claimed_device_is_unavailable_and_an_absent_one_is_not_found() {
        let claimed = open_refusal(FT_DEVICE_NOT_OPENED, "HPT00021B").unwrap_err();
        assert_eq!(claimed.code(), "DeviceUnavailable");
        assert!(claimed.to_string().contains("another program"), "{claimed}");
        assert!(open_refusal(2, "HPT00021B").is_ok());
    }

    #[test]
    fn a_refused_call_is_device_unavailable() {
        let error = status_error("write", 3);
        assert_eq!(error.code(), "DeviceUnavailable");
        assert!(error.to_string().contains("status 3"), "{error}");
    }
}
