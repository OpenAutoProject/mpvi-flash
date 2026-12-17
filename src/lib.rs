//! `mpvi-flash`: a USB flasher for the MPVI interface.
//!
//! The client surface is [`api`], [`container`], [`errors`], [`pipeline`] and
//! [`service`]; everything else is internal, reachable only through
//! [`internals`] for conformance tests and the CLI.
//!
//! `tests/` holds the conformance vectors as real device frames and the pinned
//! 7-erase/54-program sequence. Do not regenerate them from this code: that
//! turns a conformance test into a tautology.

pub mod api;
pub mod container;
pub mod errors;
pub mod pipeline;
pub mod service;

mod backend;
mod commands;
mod device;
mod flash;
mod framing;
mod rng;
mod security;
mod segments;
mod transport;
mod unlock;
mod version;

/// The internals seam: doc-hidden, not part of the client contract.
///
/// The binaries and the conformance tests need the wire vocabulary; ordinary
/// clients do not. Two doors keep that split obvious: `wire` is the bytes on
/// the cable, `session` is the device conversation above them.
#[doc(hidden)]
pub mod internals {
    /// Frames, backends, transport and command bytes.
    pub mod wire {
        pub use crate::backend::{Backend, UsbDevice, create_backend};
        pub use crate::commands::*;
        pub use crate::framing::*;
        pub use crate::transport::*;
    }

    /// The device conversation and the pieces it is built from.
    pub mod session {
        pub use crate::api::Device;
        pub use crate::device::{DeviceInfo, DeviceState, MPVI_USB, MpviDevice};
        pub use crate::flash::{
            BOUNDARY_STATUS_ATTEMPTS, EEPROM_ERASE_TIMEOUT, ERASE_TIMEOUT, FINAL_STATUS_ATTEMPTS,
            MpviFlash, PROGRAM_TIMEOUT, flash_firmware, mpvi_plan, mpvi_recovery_plan,
        };
        pub use crate::security::{read_seed, send_response, unlock};
        pub use crate::segments::SegmentKind;
        pub use crate::unlock::{
            compute_unlock_response, get_security_level, pack_key, unpack_seed,
        };
        pub use crate::version::FirmwareVersion;

        /// The production `connect` and every test cross here.
        ///
        /// `DeviceNotFound` when nothing is plugged in, `DeviceUnavailable` when
        /// it is plugged in but held by another program.
        pub fn connect_with(
            device: MpviDevice,
            verbose: bool,
        ) -> Result<Device, crate::errors::Error> {
            crate::api::connect_with(device, verbose)
        }
    }
}
