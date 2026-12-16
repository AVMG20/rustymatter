//! Trust-on-first-use pins and "verified" marks, as pure data. The app persists it.
//!
//! Every device seen is pinned, keyed `"<userId>/<deviceId>"`: the first key seen for a device
//! id is remembered, and the same id showing up with other keys is refused ("…'s encryption
//! keys changed."). A *new* device id of a known
//! user is accepted and pinned. Separately a user can be marked verified after comparing safety
//! numbers; that mark is the [`fingerprint`](crate::fingerprint) of their device list at that
//! time, so it lapses on its own when the list changes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{DeviceKey, Error, Result, fingerprint};

/// Result of comparing devices with the pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinStatus {
    /// At least one device id has never been seen for this user (and none conflicts).
    New,
    /// Every device is pinned with exactly these keys.
    Same,
    /// A pinned device id now has different keys. Do not encrypt to it, do not trust messages from it.
    Changed,
}

/// The pin store. `pins` has the JSON shape of the format's `e2eePins|<server>|<userId>`
/// preference, `verified` that of `verifiedKeys` (see `docs/e2ee-format.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinStore {
    /// `"<userId>/<deviceId>"` -> first key seen for that device.
    #[serde(default)]
    pub pins: BTreeMap<String, DeviceKey>,
    /// user id -> fingerprint of the device list the user verified.
    #[serde(default)]
    pub verified: BTreeMap<String, String>,
}

fn pin_key(user_id: &str, device_id: &str) -> String {
    format!("{user_id}/{device_id}")
}

impl PinStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The key pinned for a device id of a user, if any.
    pub fn pinned(&self, user_id: &str, device_id: &str) -> Option<&DeviceKey> {
        self.pins.get(&pin_key(user_id, device_id))
    }

    /// All pinned devices of a user.
    pub fn devices_of(&self, user_id: &str) -> Vec<&DeviceKey> {
        let prefix = format!("{user_id}/");
        self.pins
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .map(|(_, v)| v)
            .collect()
    }

    pub fn check_device(&self, user_id: &str, device: &DeviceKey) -> PinStatus {
        match self.pinned(user_id, &device.id) {
            None => PinStatus::New,
            Some(pin) if pin == device => PinStatus::Same,
            Some(_) => PinStatus::Changed,
        }
    }

    /// Compares a user's devices with the pins without changing anything.
    pub fn check(&self, user_id: &str, devices: &[DeviceKey]) -> PinStatus {
        let mut status = PinStatus::Same;
        for device in devices {
            match self.check_device(user_id, device) {
                PinStatus::Changed => return PinStatus::Changed,
                PinStatus::New => status = PinStatus::New,
                PinStatus::Same => {}
            }
        }
        status
    }

    /// Pins the device if its id is unknown. Returns `false` when the
    /// id is pinned with different keys (the caller then fails with [`Error::KeysChanged`]).
    pub fn pin(&mut self, user_id: &str, device: &DeviceKey) -> bool {
        match self.check_device(user_id, device) {
            PinStatus::Same => true,
            PinStatus::Changed => false,
            PinStatus::New => {
                self.pins
                    .insert(pin_key(user_id, &device.id), device.clone());
                true
            }
        }
    }

    /// Pins all devices, or pins nothing and fails with `KeysChanged(display_name)`.
    pub fn pin_all(
        &mut self,
        user_id: &str,
        display_name: &str,
        devices: &[DeviceKey],
    ) -> Result<()> {
        if self.check(user_id, devices) == PinStatus::Changed {
            return Err(Error::KeysChanged(display_name.to_owned()));
        }
        for device in devices {
            self.pin(user_id, device);
        }
        Ok(())
    }

    /// Deliberately accepts a changed key (after the user confirmed it out of band).
    pub fn repin(&mut self, user_id: &str, device: &DeviceKey) {
        self.pins
            .insert(pin_key(user_id, &device.id), device.clone());
    }

    /// Forgets all pins and the verified mark of a user.
    pub fn forget(&mut self, user_id: &str) {
        let prefix = format!("{user_id}/");
        self.pins.retain(|k, _| !k.starts_with(&prefix));
        self.verified.remove(user_id);
    }

    /// Whether the user was verified with exactly this device list.
    pub fn is_verified(&self, user_id: &str, devices: &[DeviceKey]) -> bool {
        !devices.is_empty()
            && self
                .verified
                .get(user_id)
                .is_some_and(|f| *f == fingerprint(devices))
    }

    /// Marks (or unmarks) the user as verified with this device list.
    pub fn set_verified(&mut self, user_id: &str, devices: &[DeviceKey], verified: bool) {
        if verified {
            self.verified
                .insert(user_id.to_owned(), fingerprint(devices));
        } else {
            self.verified.remove(user_id);
        }
    }
}
