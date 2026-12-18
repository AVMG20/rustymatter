//! Secrets in the platform secret store: session tokens and E2EE identities.
//!
//! macOS: ONE Keychain item (service `Rustymatter`, account `secrets`) holds every secret as
//! JSON, read once per launch and cached. Each Keychain item asks for the login password again
//! after every update (an ad-hoc signed build has a new signature), so one item means one prompt
//! per update instead of one per secret. Secrets still in the old separate items
//! (`Rustymatter.mattermost-token`, `Rustymatter.e2ee-device`) move into it the first time they
//! are needed.
//!
//! Linux (Secret Service) and Windows (Credential Manager) don't prompt per build: one entry per
//! secret, service `Rustymatter.mattermost-token` (account = server URL) and
//! `Rustymatter.e2ee-device` (account = `<server url>|<user id>`).

use mm_api::SecretToken;

pub const TOKEN_SERVICE: &str = "Rustymatter.mattermost-token";
/// Service of the E2EE identity entries (and of the old macOS items).
pub const IDENTITY_SERVICE: &str = "Rustymatter.e2ee-device";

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

// ---- macOS: one Keychain item ---------------------------------------------------------------

#[cfg(any(target_os = "macos", test))]
/// The secrets of the single Keychain item.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Vault {
    /// Server URL → session token.
    #[serde(default)]
    tokens: std::collections::BTreeMap<String, String>,
    /// `<server url>|<user id>` → identity blob, hex.
    #[serde(default)]
    identities: std::collections::BTreeMap<String, String>,
}

#[cfg(any(target_os = "macos", test))]
/// Where the vault and the old items live; the Keychain in the app, memory in tests.
trait Backend: Send + Sync {
    /// `Ok(None)`: no such item. `Err`: there is one but it can't be read (access denied, …).
    fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, service: &str, account: &str, data: &[u8]) -> Result<(), String>;
    fn delete(&self, service: &str, account: &str);
}

#[cfg(any(target_os = "macos", test))]
const VAULT_SERVICE: &str = "Rustymatter";
#[cfg(any(target_os = "macos", test))]
const VAULT_ACCOUNT: &str = "secrets";

#[cfg(any(target_os = "macos", test))]
/// The vault, read from the backend at most once per process.
struct Store<B: Backend> {
    backend: B,
    /// `None` until the first use. `Some((vault, writable))`: `writable` is false when the item
    /// exists but couldn't be read, so a write never replaces secrets we failed to see.
    cache: std::sync::Mutex<Option<(Vault, bool)>>,
}

#[cfg(any(target_os = "macos", test))]
impl<B: Backend> Store<B> {
    fn new(backend: B) -> Self {
        Store { backend, cache: std::sync::Mutex::new(None) }
    }

    /// Runs `f` on the vault and saves it when `f` says it changed. Old items `f` lists in
    /// `moved` are deleted only once the vault holding their secret is saved.
    fn with<R>(&self, f: impl FnOnce(&mut Vault, &B, &mut Vec<(&'static str, String)>) -> (R, bool)) -> R {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let (vault, writable) = guard.get_or_insert_with(|| match self.backend.get(VAULT_SERVICE, VAULT_ACCOUNT) {
            Ok(Some(bytes)) => {
                let bytes = zeroize::Zeroizing::new(bytes);
                match serde_json::from_slice(&bytes) {
                    Ok(v) => (v, true),
                    Err(e) => {
                        log::warn!("keychain: the secrets item is unreadable ({e}); not overwriting it");
                        (Vault::default(), false)
                    }
                }
            }
            Ok(None) => (Vault::default(), true),
            Err(e) => {
                log::warn!("keychain: reading the secrets item failed: {e}");
                (Vault::default(), false)
            }
        });
        let mut moved = Vec::new();
        let (result, changed) = f(vault, &self.backend, &mut moved);
        if changed && *writable {
            let saved = match serde_json::to_vec(&*vault) {
                Ok(bytes) => {
                    let bytes = zeroize::Zeroizing::new(bytes);
                    match self.backend.set(VAULT_SERVICE, VAULT_ACCOUNT, &bytes) {
                        Ok(()) => true,
                        Err(e) => {
                            log::warn!("keychain: saving the secrets item failed: {e}");
                            false
                        }
                    }
                }
                Err(e) => {
                    log::warn!("keychain: {e}");
                    false
                }
            };
            if saved {
                for (service, account) in moved {
                    self.backend.delete(service, &account);
                }
            }
        }
        result
    }

    fn token(&self, url: &str) -> Option<String> {
        self.with(|v, b, moved| {
            if let Some(t) = v.tokens.get(url) {
                return (Some(t.clone()), false);
            }
            // Old separate item: move it in.
            match b.get(TOKEN_SERVICE, url) {
                Ok(Some(bytes)) => match String::from_utf8(bytes) {
                    Ok(t) if !t.is_empty() => {
                        v.tokens.insert(url.to_owned(), t.clone());
                        moved.push((TOKEN_SERVICE, url.to_owned()));
                        (Some(t), true)
                    }
                    _ => (None, false),
                },
                _ => (None, false),
            }
        })
    }

    fn set_token(&self, url: &str, token: &str) {
        self.with(|v, _, _| {
            let changed = v.tokens.get(url).map(String::as_str) != Some(token);
            v.tokens.insert(url.to_owned(), token.to_owned());
            ((), changed)
        })
    }

    fn delete_token(&self, url: &str) {
        self.with(|v, b, moved| {
            let _ = moved;
            b.delete(TOKEN_SERVICE, url);
            ((), v.tokens.remove(url).is_some())
        })
    }

    fn identity(&self, account: &str) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.with(|v, b, moved| {
            if let Some(h) = v.identities.get(account) {
                return (from_hex(h).map(zeroize::Zeroizing::new), false);
            }
            match b.get(IDENTITY_SERVICE, account) {
                Ok(Some(bytes)) if !bytes.is_empty() => {
                    let bytes = zeroize::Zeroizing::new(bytes);
                    v.identities.insert(account.to_owned(), to_hex(&bytes));
                    moved.push((IDENTITY_SERVICE, account.to_owned()));
                    (Some(bytes), true)
                }
                _ => (None, false),
            }
        })
    }

    fn set_identity(&self, account: &str, blob: &[u8]) {
        self.with(|v, _, _| {
            let hex = to_hex(blob);
            let changed = v.identities.get(account) != Some(&hex);
            v.identities.insert(account.to_owned(), hex);
            ((), changed)
        })
    }

    fn delete_identity(&self, account: &str) {
        self.with(|v, b, moved| {
            let _ = moved;
            b.delete(IDENTITY_SERVICE, account);
            ((), v.identities.remove(account).is_some())
        })
    }
}

#[cfg(any(target_os = "macos", test))]
fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(any(target_os = "macos", test))]
fn from_hex(s: &str) -> Option<Vec<u8>> {
    (s.len() % 2 == 0).then_some(())?;
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    pub struct Keychain;

    impl Backend for Keychain {
        fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            match get_generic_password(service, account) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }
        fn set(&self, service: &str, account: &str, data: &[u8]) -> Result<(), String> {
            set_generic_password(service, account, data).map_err(|e| e.to_string())
        }
        fn delete(&self, service: &str, account: &str) {
            let _ = delete_generic_password(service, account);
        }
    }

    pub fn store() -> &'static Store<Keychain> {
        static STORE: std::sync::OnceLock<Store<Keychain>> = std::sync::OnceLock::new();
        STORE.get_or_init(|| Store::new(Keychain))
    }
}

// ---- public API ---------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub fn token(server_url: &str) -> Option<SecretToken> {
    mac::store().token(server_url).map(SecretToken::new).filter(|t| !t.is_empty())
}

#[cfg(target_os = "macos")]
pub fn set_token(server_url: &str, token: &SecretToken) -> anyhow::Result<()> {
    mac::store().set_token(server_url, token.expose());
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn delete_token(server_url: &str) {
    mac::store().delete_token(server_url)
}

/// An E2EE identity blob (`account` = `<server url>|<user id>`). macOS only; elsewhere the
/// crypto crate keeps its own entries.
#[cfg(target_os = "macos")]
pub fn identity(account: &str) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    mac::store().identity(account)
}

#[cfg(target_os = "macos")]
pub fn set_identity(account: &str, blob: &[u8]) {
    mac::store().set_identity(account, blob)
}

#[cfg(target_os = "macos")]
pub fn delete_identity(account: &str) {
    mac::store().delete_identity(account)
}

#[cfg(not(target_os = "macos"))]
pub fn token(server_url: &str) -> Option<SecretToken> {
    imp::get(TOKEN_SERVICE, server_url)
}

#[cfg(not(target_os = "macos"))]
pub fn set_token(server_url: &str, token: &SecretToken) -> anyhow::Result<()> {
    imp::set(TOKEN_SERVICE, server_url, token)
}

#[cfg(not(target_os = "macos"))]
pub fn delete_token(server_url: &str) {
    imp::delete(TOKEN_SERVICE, server_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Mem {
        items: Mutex<HashMap<(String, String), Vec<u8>>>,
        reads: AtomicUsize,
        deny_vault: bool,
    }
    impl Backend for Mem {
        fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.deny_vault && service == VAULT_SERVICE {
                return Err("denied".into());
            }
            Ok(self.items.lock().unwrap().get(&(service.into(), account.into())).cloned())
        }
        fn set(&self, service: &str, account: &str, data: &[u8]) -> Result<(), String> {
            self.items.lock().unwrap().insert((service.into(), account.into()), data.to_vec());
            Ok(())
        }
        fn delete(&self, service: &str, account: &str) {
            self.items.lock().unwrap().remove(&(service.into(), account.into()));
        }
    }

    #[test]
    fn old_items_move_into_one_and_it_is_read_once() {
        let mem = Mem::default();
        mem.set(TOKEN_SERVICE, "https://a", b"tok").unwrap();
        mem.set(IDENTITY_SERVICE, "https://a|u1", &[1, 2, 255]).unwrap();
        let store = Store::new(mem);
        assert_eq!(store.token("https://a").as_deref(), Some("tok"));
        assert_eq!(store.identity("https://a|u1").as_deref().map(|v| v.as_slice()), Some(&[1u8, 2, 255][..]));
        let items = store.backend.items.lock().unwrap().clone();
        assert!(!items.contains_key(&(TOKEN_SERVICE.into(), "https://a".into())), "old token item removed");
        assert!(!items.contains_key(&(IDENTITY_SERVICE.into(), "https://a|u1".into())), "old identity item removed");
        assert!(items.contains_key(&(VAULT_SERVICE.into(), VAULT_ACCOUNT.into())));
        // A fresh process reads only the one item.
        let mem2 = Mem { items: Mutex::new(items), ..Mem::default() };
        let store2 = Store::new(mem2);
        assert_eq!(store2.token("https://a").as_deref(), Some("tok"));
        assert!(store2.identity("https://a|u1").is_some());
        assert_eq!(store2.backend.reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn set_and_delete() {
        let store = Store::new(Mem::default());
        store.set_token("https://b", "t2");
        store.set_identity("https://b|u", b"blob");
        assert_eq!(store.token("https://b").as_deref(), Some("t2"));
        store.delete_token("https://b");
        store.delete_identity("https://b|u");
        assert_eq!(store.token("https://b"), None);
        assert!(store.identity("https://b|u").is_none());
    }

    #[test]
    fn unreadable_vault_is_never_overwritten() {
        let mem = Mem { deny_vault: true, ..Mem::default() };
        mem.items.lock().unwrap().insert((VAULT_SERVICE.into(), VAULT_ACCOUNT.into()), b"{}".to_vec());
        let store = Store::new(mem);
        store.set_token("https://c", "t");
        assert_eq!(store.backend.items.lock().unwrap()[&(VAULT_SERVICE.into(), VAULT_ACCOUNT.into())], b"{}".to_vec());
    }

    #[test]
    fn old_item_stays_when_the_new_one_cannot_be_saved() {
        struct NoWrite(Mem);
        impl Backend for NoWrite {
            fn get(&self, s: &str, a: &str) -> Result<Option<Vec<u8>>, String> {
                self.0.get(s, a)
            }
            fn set(&self, _: &str, _: &str, _: &[u8]) -> Result<(), String> {
                Err("disk full".into())
            }
            fn delete(&self, s: &str, a: &str) {
                self.0.delete(s, a)
            }
        }
        let mem = Mem::default();
        mem.set(IDENTITY_SERVICE, "https://d|u", b"keys").unwrap();
        let store = Store::new(NoWrite(mem));
        assert!(store.identity("https://d|u").is_some());
        assert!(store.backend.0.items.lock().unwrap().contains_key(&(IDENTITY_SERVICE.into(), "https://d|u".into())));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(from_hex(&to_hex(&[0, 15, 16, 255])), Some(vec![0, 15, 16, 255]));
        assert_eq!(from_hex("abc"), None);
    }
}
