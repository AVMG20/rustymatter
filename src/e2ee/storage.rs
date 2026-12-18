//! Where an account's E2EE identity and trust data are kept.
//!
//! Real servers use [`PlatformStorage`]: Rustymatter's own identity in the platform secret store
//! (macOS login keychain, Secret Service, Credential Manager; service `Rustymatter.e2ee-device`,
//! account `<server>|<user id>`, see [`keychain`]) and the trust data (pins, verified marks,
//! per-conversation choices: public data only) in a `0600` JSON file in the app's data
//! directory. Keys are created only when the user asks.
//!
//! The dev server and tests use [`FileStorage`]: `0600` files, never the secret store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use rustymatter_crypto::pins::PinStore;
use rustymatter_crypto::{Identity, keychain};
use serde::{Deserialize, Serialize};

/// Everything persisted per account besides the identity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrustData {
    #[serde(default)]
    pub pins: PinStore,
    /// Channel id -> the user's explicit choice to encrypt or not.
    #[serde(default)]
    pub choices: BTreeMap<String, bool>,
    /// `false` after "Turn off encryption on this Mac".
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl TrustData {
    pub fn new() -> Self {
        TrustData { enabled: true, ..Default::default() }
    }
}

/// Persistence for one account. Implementations are called from background threads.
pub trait Storage: Send + Sync {
    fn load_identity(&self) -> Result<Option<Identity>>;
    fn save_identity(&self, identity: &Identity) -> Result<()>;
    fn delete_identity(&self) -> Result<()>;
    fn load_trust(&self) -> Result<TrustData>;
    fn save_trust(&self, data: &TrustData) -> Result<()>;
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // Windows: the per-user profile directory's ACL already keeps other users out.
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_trust(path: &Path) -> Result<TrustData> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            // Never overwrite pins silently: keep the unreadable file next to the new one.
            let aside = path.with_extension(format!("corrupt-{}", std::process::id()));
            let kept = std::fs::rename(path, &aside).is_ok();
            log::warn!("e2ee: trust data unreadable ({e}); starting fresh{}", if kept { ", old file kept aside" } else { "" });
            TrustData::new()
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TrustData::new()),
        Err(e) => Err(e.into()),
    }
}

fn file_name(server_url: &str, user_id: &str) -> String {
    let host: String = server_url
        .split("://")
        .nth(1)
        .unwrap_or(server_url)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    // The user id comes from the server: never let it add path components.
    let user: String = user_id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("{host}-{user}")
}

/// Rustymatter's own identity in the platform secret store (`Rustymatter.e2ee-device`, account
/// `<server>|<user id>`) and the trust data in a `0600` JSON file.
pub struct PlatformStorage {
    server_url: String,
    user_id: String,
    trust_path: PathBuf,
}

impl PlatformStorage {
    pub fn new(server_url: &str, user_id: &str, dir: &Path) -> Self {
        PlatformStorage {
            server_url: server_url.to_owned(),
            user_id: user_id.to_owned(),
            trust_path: dir.join("e2ee").join(format!("{}.json", file_name(server_url, user_id))),
        }
    }
}

impl Storage for PlatformStorage {
    // macOS: in the app's single Keychain item (`rustymatter_store::keychain`), so an update asks
    // for the password once, not once per secret.
    #[cfg(target_os = "macos")]
    fn load_identity(&self) -> Result<Option<Identity>> {
        let account = keychain::account(&self.server_url, &self.user_id);
        match rustymatter_store::keychain::identity(&account) {
            Some(blob) => Ok(Some(Identity::from_blob(&blob)?)),
            None => Ok(None),
        }
    }
    #[cfg(target_os = "macos")]
    fn save_identity(&self, identity: &Identity) -> Result<()> {
        let blob = zeroize::Zeroizing::new(identity.to_blob());
        rustymatter_store::keychain::set_identity(&keychain::account(&self.server_url, &self.user_id), &blob);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    fn delete_identity(&self) -> Result<()> {
        rustymatter_store::keychain::delete_identity(&keychain::account(&self.server_url, &self.user_id));
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    fn load_identity(&self) -> Result<Option<Identity>> {
        Ok(keychain::load(&self.server_url, &self.user_id)?)
    }
    #[cfg(not(target_os = "macos"))]
    fn save_identity(&self, identity: &Identity) -> Result<()> {
        Ok(keychain::save(&self.server_url, &self.user_id, identity)?)
    }
    #[cfg(not(target_os = "macos"))]
    fn delete_identity(&self) -> Result<()> {
        Ok(keychain::delete(&self.server_url, &self.user_id)?)
    }
    fn load_trust(&self) -> Result<TrustData> {
        read_trust(&self.trust_path)
    }
    fn save_trust(&self, data: &TrustData) -> Result<()> {
        write_private(&self.trust_path, &serde_json::to_vec(data)?)
    }
}

/// Everything in files under one directory, nothing in the secret store. For the dev server
/// (`RUSTYMATTER_DEV_SERVER`) and tests.
pub struct FileStorage {
    identity_path: PathBuf,
    trust_path: PathBuf,
}

impl FileStorage {
    pub fn new(server_url: &str, user_id: &str, dir: &Path) -> Self {
        let name = file_name(server_url, user_id);
        FileStorage {
            identity_path: dir.join("e2ee").join(format!("{name}.identity")),
            trust_path: dir.join("e2ee").join(format!("{name}.json")),
        }
    }
}

impl Storage for FileStorage {
    fn load_identity(&self) -> Result<Option<Identity>> {
        match std::fs::read(&self.identity_path) {
            Ok(bytes) => Ok(Some(Identity::from_blob(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn save_identity(&self, identity: &Identity) -> Result<()> {
        write_private(&self.identity_path, &identity.to_blob())
    }
    fn delete_identity(&self) -> Result<()> {
        match std::fs::remove_file(&self.identity_path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
    fn load_trust(&self) -> Result<TrustData> {
        read_trust(&self.trust_path)
    }
    fn save_trust(&self, data: &TrustData) -> Result<()> {
        write_private(&self.trust_path, &serde_json::to_vec(data)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_user_ids_stay_in_the_directory() {
        assert_eq!(file_name("https://chat.example.test", "abc123"), "chat.example.test-abc123");
        let name = file_name("https://chat.example.test", "../../x/y");
        assert!(!name.contains('/') && !name.contains(".."), "{name}");
    }

    #[test]
    fn unreadable_trust_data_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("rustymatter-trust-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(read_trust(&path).unwrap(), TrustData::new());
        let kept = std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("corrupt"));
        assert!(kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_storage_round_trip() {
        let dir = std::env::temp_dir().join(format!("rustymatter-e2ee-test-{}", std::process::id()));
        let storage = FileStorage::new("http://127.0.0.1:8065", "user1", &dir);
        assert!(storage.load_identity().unwrap().is_none());
        assert_eq!(storage.load_trust().unwrap(), TrustData::new());

        let identity = Identity::generate();
        storage.save_identity(&identity).unwrap();
        assert_eq!(storage.load_identity().unwrap().unwrap().device_key(), identity.device_key());

        let mut trust = TrustData::new();
        trust.pins.pin("friend", &identity.device_key());
        trust.choices.insert("channel".into(), false);
        storage.save_trust(&trust).unwrap();
        assert_eq!(storage.load_trust().unwrap(), trust);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&storage.identity_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        storage.delete_identity().unwrap();
        storage.delete_identity().unwrap();
        assert!(storage.load_identity().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("https://chat.example.com", "abc"), "chat.example.com-abc");
        assert_eq!(file_name("http://127.0.0.1:8065/sub", "abc"), "127.0.0.1_8065_sub-abc");
    }

    #[test]
    fn trust_defaults_to_enabled() {
        let parsed: TrustData = serde_json::from_str("{}").unwrap();
        assert!(parsed.enabled);
        // Unknown fields (from other versions) are ignored.
        let old: TrustData = serde_json::from_str(r#"{"enabled":false,"some_old_flag":true}"#).unwrap();
        assert!(!old.enabled);
    }
}
