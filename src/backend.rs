//! USB backend, one per platform.
//!
//! Nothing here knows which device is being reached: the caller passes the
//! [`UsbDevice`] it wants. Adding a device means a new `UsbDevice` in that
//! device's module, not an edit here.
//!
//! - **Windows** — FTDI's D2XX driver, usually already installed. There is
//!   no libusb build here at all: libusb on Windows needs the chip rebound to
//!   WinUSB (Zadig), and that is a support problem, not a fallback.
//! - **macOS / Linux** — libusb via rusb, which claims the interface directly and
//!   detaches the kernel's FTDI shim.

#[cfg(not(target_os = "windows"))]
use std::time::Duration;

#[cfg(not(target_os = "windows"))]
use rusb::{Context, DeviceHandle, UsbContext};

use crate::errors::Error;

#[cfg(target_os = "windows")]
mod d2xx;

#[cfg(target_os = "windows")]
use d2xx::D2xxBackend;

/// Which USB device, and how to talk to its FTDI chip.
///
/// The stream is 8N1 with no flow control other than the one `flow` names;
/// every number here is the device's, not the transport's.
#[derive(Debug, Clone, Copy)]
pub struct UsbDevice {
    pub vid: u16,
    pub pid: u16,
    pub interface: u8,
    pub out_endpoint: u8,
    pub in_endpoint: u8,
    pub baud: u32,
    pub latency_ms: u8,
    /// FT_FLOW_RTS_CTS.
    pub flow: u16,
    /// The FTDI model serial this family reports; a model code, not a per-unit
    /// serial.
    pub serial: &'static str,
}

/// What a backend must provide: raw bytes, FTDI status header already stripped.
///
/// A `None` read is "nothing arrived before the timeout", never an error; the
/// transport relies on that distinction to tell a mute device from a refusal.
pub trait Backend {
    fn write(&mut self, data: &[u8]) -> Result<(), Error>;
    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, Error>;
    fn close(&mut self);
}

#[cfg(not(target_os = "windows"))]
fn map_error(error: rusb::Error) -> Error {
    match error {
        rusb::Error::Access => Error::DeviceUnavailable(
            "access denied — another program is using the interface (close any \
             other program using the interface), or run with elevated permissions"
                .to_owned(),
        ),
        rusb::Error::Busy => Error::DeviceUnavailable(
            "interface is busy — close any other program using it".to_owned(),
        ),
        rusb::Error::NoDevice | rusb::Error::NotFound => {
            Error::Usb("device disappeared — reconnect it".to_owned())
        }
        other => Error::Usb(other.to_string()),
    }
}

/// The libusb backend for macOS and Linux.
#[cfg(not(target_os = "windows"))]
pub struct LibusbBackend {
    handle: Option<DeviceHandle<Context>>,
    usb: UsbDevice,
    verbose: bool,
    /// Interfaces whose kernel driver we detached at open, to put back at close.
    detached: Vec<u8>,
}

#[cfg(not(target_os = "windows"))]
impl LibusbBackend {
    /// Open the MPVI, or `None` when no FTDI device reports the family serial.
    ///
    /// D2XX searches only FTDI chips; libusb has no such namespace, so the
    /// vendor id is the equivalent filter. The serial is the identity.
    pub fn open(usb: &UsbDevice, verbose: bool) -> Result<Option<Self>, Error> {
        let context = Context::new().map_err(map_error)?;
        let devices = context.devices().map_err(map_error)?;
        let mut first_open_error = None;
        let mut matched = None;
        for device in devices.iter() {
            let descriptor = match device.device_descriptor() {
                Ok(descriptor) => descriptor,
                Err(_) => continue,
            };
            if descriptor.vendor_id() != usb.vid {
                continue;
            }
            let handle = match device.open() {
                Ok(handle) => handle,
                Err(error) => {
                    first_open_error.get_or_insert_with(|| map_error(error));
                    continue;
                }
            };
            let Ok(languages) = handle.read_languages(Duration::from_millis(500)) else {
                continue;
            };
            let Some(&language) = languages.first() else {
                continue;
            };
            let serial = match handle.read_serial_number_string(
                language,
                &descriptor,
                Duration::from_millis(500),
            ) {
                Ok(serial) => serial,
                Err(_) => continue,
            };
            if verbose {
                eprintln!("  [libusb] FTDI serial: {serial:?}");
            }
            // D2XX appends the channel letter for a multi-channel part; the raw
            // USB string is the base code, "HPT00021" for the same chip D2XX
            // lists as "HPT00021B". Both name
            // the chip, and the protocol interface is chosen by number.
            let model = usb.serial;
            let base = model.strip_suffix('B').unwrap_or(model);
            if serial == model || serial == base {
                matched = Some((device, handle));
                break;
            }
        }
        let Some((device, handle)) = matched else {
            // An FTDI device that exists but will not open is a permission
            // error, not an absent device.
            return match first_open_error {
                Some(error) => Err(error),
                None => Ok(None),
            };
        };

        // A kernel driver (Linux hid/FTDI shim) has to go before the claim.
        let mut detached = Vec::new();
        for interface in 0..=usb.interface {
            if handle.kernel_driver_active(interface).unwrap_or(false)
                && handle.detach_kernel_driver(interface).is_ok()
            {
                detached.push(interface);
            }
        }
        if let Ok(configuration) = device.active_config_descriptor() {
            let _ = handle.set_active_configuration(configuration.number());
        }
        handle.claim_interface(usb.interface).map_err(map_error)?;

        let backend = Self {
            handle: Some(handle),
            usb: *usb,
            verbose,
            detached,
        };
        backend.init_ftdi();
        if verbose {
            backend.report_ftdi_latency();
        }
        Ok(Some(backend))
    }

    /// Read back the latency timer on each interface index, once, in verbose.
    ///
    /// FTDI's vendor requests carry the interface in `wIndex`; the readback is
    /// what proves where `init_ftdi`'s write landed instead of assuming it.
    /// Every failure is printed, never propagated: this is a diagnostic.
    /// Read back the latency timer on the protocol channel, once, in verbose.
    ///
    /// FTDI's vendor requests carry an interface index in `wIndex`. Writing
    /// index 0 or 1 moves both registers, so `init_ftdi`'s `wIndex=0` reaches
    /// channel B; index 2 is separate and
    /// untouched. The readback is what proves it instead of assuming it.
    fn report_ftdi_latency(&self) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        let mut buffer = [0u8; 1];
        // 0xC0: device-to-host, vendor, device recipient. 0x0A is FTDI's
        // GET_LATENCY_TIMER; `usb.interface` is the protocol channel.
        match handle.read_control(
            0xC0,
            0x0A,
            0,
            u16::from(self.usb.interface),
            &mut buffer,
            Duration::from_millis(200),
        ) {
            Ok(1) => eprintln!("  [libusb] latency timer: {} ms", buffer[0]),
            Ok(length) => eprintln!("  [libusb] latency timer: {length} bytes"),
            Err(error) => eprintln!("  [libusb] latency timer: unreadable ({error})"),
        }
    }

    /// Initialize via USB control transfers; a refused one is not fatal.
    fn init_ftdi(&self) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        let transfer = |request: u8, value: u16| {
            let _ = handle.write_control(0x40, request, value, 0, &[], Duration::from_millis(100));
        };
        transfer(0x00, 0); // reset
        transfer(0x00, 0x0001); // purge RX
        transfer(0x00, 0x0002); // purge TX
        transfer(0x09, u16::from(self.usb.latency_ms)); // latency timer
        // FTDI encodes 3 Mbaud as divisor 0; only D2XX takes the rate directly.
        transfer(0x03, 0);
        transfer(0x04, 0x0800); // 8N1
        transfer(0x02, self.usb.flow); // flow control

        if self.verbose {
            eprintln!(
                "  [libusb] FTDI init: {}kbaud, {}ms latency",
                self.usb.baud / 1000,
                self.usb.latency_ms
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl Backend for LibusbBackend {
    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(handle) = self.handle.as_ref() else {
            return Ok(());
        };
        handle
            .write_bulk(self.usb.out_endpoint, data, Duration::from_millis(1000))
            .map_err(map_error)?;
        // The transport logs every send with its frame type and route.
        Ok(())
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, Error> {
        let Some(handle) = self.handle.as_ref() else {
            return Ok(None);
        };
        let mut buffer = [0u8; 64];
        let read = match handle.read_bulk(
            self.usb.in_endpoint,
            &mut buffer,
            Duration::from_millis(u64::from(timeout_ms)),
        ) {
            Ok(read) => read,
            Err(rusb::Error::Timeout) => return Ok(None),
            Err(error) => return Err(map_error(error)),
        };
        // Strip the 2-byte FTDI status header.
        let data = if read > 2 {
            buffer[2..read].to_vec()
        } else {
            Vec::new()
        };
        if self.verbose && !data.is_empty() {
            eprintln!("  << {}", crate::framing::hex_preview(&data));
        }
        Ok(Some(data))
    }

    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.release_interface(self.usb.interface);
            // Reattach any driver displaced on open.
            for interface in std::mem::take(&mut self.detached) {
                let _ = handle.attach_kernel_driver(interface);
            }
            // Dropping the handle closes the device.
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl Drop for LibusbBackend {
    fn drop(&mut self) {
        // Dropping the handle releases the claim, but not the kernel driver we
        // detached above.
        <Self as Backend>::close(self);
    }
}

/// Create the backend for `usb`: `None` means the device is not plugged in.
///
/// A device that is present but inaccessible is an `Err(DeviceUnavailable)`,
/// never "no device".
#[cfg(target_os = "windows")]
pub fn create_backend(usb: &UsbDevice, verbose: bool) -> Result<Option<Box<dyn Backend>>, Error> {
    Ok(D2xxBackend::open(usb, verbose)?.map(|backend| Box::new(backend) as Box<dyn Backend>))
}

/// Create the backend for `usb`: `None` means the device is not plugged in.
///
/// A device that is present but inaccessible is an `Err(DeviceUnavailable)`,
/// never "no device".
#[cfg(not(target_os = "windows"))]
pub fn create_backend(usb: &UsbDevice, verbose: bool) -> Result<Option<Box<dyn Backend>>, Error> {
    Ok(LibusbBackend::open(usb, verbose)?.map(|backend| Box::new(backend) as Box<dyn Backend>))
}
