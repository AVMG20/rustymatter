//! Session tokens in the macOS Keychain (Linux: Secret Service, Windows: Credential Manager):
//! service `Rustymatter.mattermost-token`, account = server URL.

use mm_api::SecretToken;

pub const TOKEN_SERVICE: &str = "Rustymatter.mattermost-token";

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    pub fn get(service: &str, account: &str) -> Option<SecretToken> {
        let bytes = get_generic_password(service, account).ok()?;
        let s = String::from_utf8(bytes).ok()?;
        let t = SecretToken::new(s);
        (!t.is_empty()).then_some(t)
    }

    pub fn set(service: &str, account: &str, token: &SecretToken) -> anyhow::Result<()> {
        set_generic_password(service, account, token.expose().as_bytes())?;
        Ok(())
    }

    pub fn delete(service: &str, account: &str) {
        let _ = delete_generic_password(service, account);
    }
}

/// Linux: Secret Service (GNOME Keyring, KWallet, KeePassXC…). Windows: Credential Manager.
/// Same service and account as the macOS Keychain item.
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod imp {
    use super::*;

    pub fn get(service: &str, account: &str) -> Option<SecretToken> {
        let entry = keyring::Entry::new(service, account).ok()?;
        match entry.get_password() {
            Ok(s) => {
                let t = SecretToken::new(s);
                (!t.is_empty()).then_some(t)
            }
            Err(keyring::Error::NoEntry) => None,
            Err(e) => {
                log::warn!("secret store: reading the token failed: {e}");
                None
            }
        }
    }

    pub fn set(service: &str, account: &str, token: &SecretToken) -> anyhow::Result<()> {
        keyring::Entry::new(service, account)?.set_password(token.expose())?;
        Ok(())
    }

    pub fn delete(service: &str, account: &str) {
        if let Ok(entry) = keyring::Entry::new(service, account) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod imp {
    use super::*;
    pub fn get(_: &str, _: &str) -> Option<SecretToken> {
        None
    }
    pub fn set(_: &str, _: &str, _: &SecretToken) -> anyhow::Result<()> {
        anyhow::bail!("no secret store on this platform")
    }
    pub fn delete(_: &str, _: &str) {}
}

pub fn token(server_url: &str) -> Option<SecretToken> {
    imp::get(TOKEN_SERVICE, server_url)
}

pub fn set_token(server_url: &str, token: &SecretToken) -> anyhow::Result<()> {
    imp::set(TOKEN_SERVICE, server_url, token)
}

pub fn delete_token(server_url: &str) {
    imp::delete(TOKEN_SERVICE, server_url)
}
