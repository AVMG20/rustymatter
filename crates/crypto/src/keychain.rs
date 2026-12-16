//! Rustymatter's E2EE identity in the platform secret store: the macOS login keychain, the
//! Secret Service on Linux, the Credential Manager on Windows.
//!
//! One generic password per account: service `Rustymatter.e2ee-device`, account
//! `<server url>|<user id>`, data = the identity blob ([`Identity::to_blob`]).

use crate::{Error, Identity, Result};

/// Keychain service of Rustymatter's identity item.
pub const SERVICE: &str = "Rustymatter.e2ee-device";

/// The keychain account of an identity: `"<server url>|<user id>"`.
pub fn account(server_url: &str, user_id: &str) -> String {
    format!("{server_url}|{user_id}")
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
    use zeroize::Zeroizing;

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    pub fn load(server_url: &str, user_id: &str) -> Result<Option<Identity>> {
        match get_generic_password(SERVICE, &account(server_url, user_id)) {
            Ok(blob) => {
                let blob = Zeroizing::new(blob);
                Identity::from_blob(&blob).map(Some)
            }
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(Error::Keychain(e.to_string())),
        }
    }

    pub fn save(server_url: &str, user_id: &str, id: &Identity) -> Result<()> {
        let blob = Zeroizing::new(id.to_blob());
        set_generic_password(SERVICE, &account(server_url, user_id), &blob).map_err(|e| Error::Keychain(e.to_string()))
    }

    pub fn delete(server_url: &str, user_id: &str) -> Result<()> {
        match delete_generic_password(SERVICE, &account(server_url, user_id)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(Error::Keychain(e.to_string())),
        }
    }
}

/// Linux (Secret Service) and Windows (Credential Manager): same service, account and blob as
/// the macOS item.
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod imp {
    use super::*;
    use zeroize::Zeroizing;

    fn entry(account: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, account).map_err(|e| Error::Keychain(e.to_string()))
    }

    pub fn load(server_url: &str, user_id: &str) -> Result<Option<Identity>> {
        match entry(&account(server_url, user_id))?.get_secret() {
            Ok(blob) => {
                let blob = Zeroizing::new(blob);
                Identity::from_blob(&blob).map(Some)
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Keychain(e.to_string())),
        }
    }
    pub fn save(server_url: &str, user_id: &str, id: &Identity) -> Result<()> {
        let blob = Zeroizing::new(id.to_blob());
        entry(&account(server_url, user_id))?
            .set_secret(&blob)
            .map_err(|e| Error::Keychain(e.to_string()))
    }
    pub fn delete(server_url: &str, user_id: &str) -> Result<()> {
        match entry(&account(server_url, user_id))?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Keychain(e.to_string())),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod imp {
    use super::*;

    fn unsupported<T>() -> Result<T> {
        Err(Error::Keychain("no secret store on this platform".into()))
    }
    pub fn load(_: &str, _: &str) -> Result<Option<Identity>> {
        unsupported()
    }
    pub fn save(_: &str, _: &str, _: &Identity) -> Result<()> {
        unsupported()
    }
    pub fn delete(_: &str, _: &str) -> Result<()> {
        unsupported()
    }
}

/// Reads this account's identity. `Ok(None)` when there is none yet.
pub fn load(server_url: &str, user_id: &str) -> Result<Option<Identity>> {
    imp::load(server_url, user_id)
}

/// Stores (or replaces) this account's identity.
pub fn save(server_url: &str, user_id: &str, id: &Identity) -> Result<()> {
    imp::save(server_url, user_id, id)
}

/// Removes this account's identity. Fine if there is none.
pub fn delete(server_url: &str, user_id: &str) -> Result<()> {
    imp::delete(server_url, user_id)
}
