//! The security unlock: seed in, key out, level by level to 3.
//!
//! The arithmetic lives in `unlock.rs`; this drives it against a device.

use crate::commands::CMD_SEED_REQUEST;
use crate::device::MpviDevice;
use crate::errors::Error;
use crate::framing::{Route, to_hex};
use crate::rng;
use crate::transport::{DEFAULT_TIMEOUT, Request};
use crate::unlock::{compute_unlock_response, get_security_level, pack_key, unpack_seed};

fn log(device: &MpviDevice, message: &str) {
    device.log(message);
}

pub fn read_seed(device: &mut MpviDevice) -> Result<Option<i64>, Error> {
    let Some(reply) = device
        .request(Request::new(Route::General, &[CMD_SEED_REQUEST]).timeout(DEFAULT_TIMEOUT))?
    else {
        log(device, "Seed request returned 0 bytes (expected 28)");
        return Ok(None);
    };
    if !reply.success() || reply.payload().len() != 28 {
        log(
            device,
            &format!(
                "Seed request returned {} bytes (expected 28)",
                reply.payload().len()
            ),
        );
        return Ok(None);
    }
    Ok(unpack_seed(reply.payload()))
}

/// Answer a seed with the key, hidden in a random 28-byte array.
///
/// The array is camouflage: the key sits at `1 + pos1` and `27 - pos2`, and the
/// device reads those two positions out of a byte-1 header.
pub fn send_response(device: &mut MpviDevice, key: u16) -> Result<bool, Error> {
    let mut response = [0u8; 28];
    rng::fill(&mut response);
    pack_key(key, &mut response);

    let mut payload = Vec::with_capacity(29);
    payload.push(crate::commands::CMD_UNLOCK_REPLY);
    payload.extend_from_slice(&response);

    let Some(reply) = device.request(
        Request::new(Route::General, &payload)
            .timeout(DEFAULT_TIMEOUT)
            .force_long(),
    )?
    else {
        return Ok(false);
    };
    Ok(reply.success() && reply.payload().len() >= 8)
}

/// Escalate one level at a time; a level that does not move is a failure.
pub fn unlock(device: &mut MpviDevice, target_level: u8) -> Result<bool, Error> {
    let rom = device.read_rom()?;
    let Some(mut current) = get_security_level(&rom) else {
        log(device, "Security unlock: failed to read ROM");
        return Ok(false);
    };
    log(device, &format!("Current security level: {current}"));

    if current >= target_level {
        log(device, &format!("Already at level {current}"));
        return Ok(true);
    }

    // An unreadable version falls back to 121, the side the derivation defaults
    // to; refusing the device over a garbled version string loses it for no gain.
    let firmware_version = device.firmware_version()?.number_or(121);

    while current < target_level {
        log(
            device,
            &format!("Escalating from level {current} to {}...", current + 1),
        );

        let Some(seed) = read_seed(device)? else {
            let late = device.resync();
            log(
                device,
                &format!("Security unlock: seed request failed ({late} bytes after the deadline)"),
            );
            return Ok(false);
        };

        let next_level = current + 1;
        let key = compute_unlock_response(seed, next_level, firmware_version);
        log(
            device,
            &format!(
                "seed={} level={next_level} firmware={firmware_version} key={}",
                to_hex(&(seed as u16).to_be_bytes()),
                to_hex(&key.to_be_bytes())
            ),
        );

        if !send_response(device, key)? {
            log(device, "Security unlock: unlock response failed");
            return Ok(false);
        }

        let rom = device.read_rom()?;
        let Some(new_level) = get_security_level(&rom) else {
            return Ok(false);
        };
        if new_level == current {
            log(
                device,
                &format!("Security unlock: level stuck at {current}"),
            );
            return Ok(false);
        }
        current = new_level;
    }

    log(device, &format!("Security unlock: reached level {current}"));
    Ok(true)
}
