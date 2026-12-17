//! The E2EE logic for one account, without any GPUI: identity bootstrap, publishing device
//! keys, recipient lookup with trust-on-first-use pins, sealing (including attachments),
//! revealing, key transfer. Network calls are blocking; run them on a background thread.
//!
//! Protocol details are in `docs/e2ee-format.md`.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context as _, Result, anyhow, bail};
use mm_api::models::{ChannelType, FileInfo, Post, User};
use rustymatter_crypto::pins::PinStatus;
use rustymatter_crypto::transfer::{KeyRequest, KeyTransfer, RequestKey};
use rustymatter_crypto::{
    self as crypto, DeviceKey, ENCRYPTED_FILE_NAME, Identity, PLACEHOLDER, PROP_ENCRYPTED, PROP_KEY_REQUEST,
    PROP_KEY_TRANSFER, PostContext, Published, SealedFile,
};
use serde_json::{Value, json};

use super::sniff;
use super::storage::{Storage, TrustData};
use crate::session::{NewPost, PostCipher, RevealError, Revealed, Trust, UploadSource};

/// How long a fetched device list is used before asking the server again.
const DEVICE_TTL_MS: i64 = 5 * 60 * 1000;
/// Key requests older than this are ignored (as the format specifies).
pub const REQUEST_TTL_S: f64 = 600.0;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A send that has to be encrypted while this device can't encrypt (no identity loaded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotReady;

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "encryption isn't set up on this {}", crate::ui::DEVICE)
    }
}

impl std::error::Error for NotReady {}

/// Plain or encrypted for one send in a direct or group conversation (`true` = encrypt).
///
/// * Encryption switched off on this device: plain.
/// * Otherwise the conversation's explicit choice wins; without one, encrypted exactly when every
///   member publishes keys (`everyone_has_keys`, only asked when needed: it may hit the network).
/// * Encrypted but no identity here (starting, failed, not set up): [`NotReady`], never plain.
pub(crate) fn decide_send(
    enabled: bool,
    choice: Option<bool>,
    has_identity: bool,
    everyone_has_keys: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if !enabled {
        return Ok(false);
    }
    let wanted = match choice {
        Some(choice) => choice,
        None => everyone_has_keys()?,
    };
    if wanted && !has_identity {
        return Err(NotReady.into());
    }
    Ok(wanted)
}

/// Result of [`Engine::bootstrap`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// An identity is loaded and published.
    Ready { created: bool },
    /// No identity here, but the account already publishes devices: the user has to choose
    /// between getting the keys from another Mac and separate keys on this one.
    NeedsChoice { other_devices: usize },
    /// Encryption was turned off on this Mac.
    Disabled,
}

/// What is known about a conversation's ability to be encrypted, from the cache only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChannelKeys {
    /// Members whose device list has not been fetched yet (or is stale).
    pub unknown: Vec<String>,
    /// Members that publish no devices.
    pub without_keys: Vec<String>,
    /// Members with a device whose keys differ from the pinned ones.
    pub changed: Vec<String>,
    /// Members that were verified with other devices than they publish now.
    pub verification_lapsed: Vec<String>,
}

impl ChannelKeys {
    pub fn everyone_has_keys(&self) -> bool {
        self.unknown.is_empty() && self.without_keys.is_empty()
    }
}

#[derive(Clone)]
struct CachedDevices {
    devices: Vec<DeviceKey>,
    fetched_at: i64,
}

pub struct Engine {
    client: mm_api::Client,
    server_url: String,
    me: String,
    storage: Box<dyn Storage>,
    identity: RwLock<Option<Arc<Identity>>>,
    trust: Mutex<TrustData>,
    /// Held while saving trust data.
    saving: Mutex<()>,
    devices: Mutex<HashMap<String, CachedDevices>>,
    names: Mutex<HashMap<String, String>>,
    /// Mattermost file id -> metadata (with key) of encrypted attachments seen in opened posts.
    files: Mutex<HashMap<String, SealedFile>>,
}

impl Engine {
    /// Creates the engine and loads the trust data. No network, no Keychain access yet.
    pub fn new(client: mm_api::Client, server_url: &str, me: &str, storage: Box<dyn Storage>) -> Self {
        let trust = storage.load_trust().unwrap_or_else(|e| {
            log::warn!("e2ee: could not read trust data: {e:#}");
            TrustData::new()
        });
        Engine {
            client,
            server_url: server_url.to_owned(),
            me: me.to_owned(),
            storage,
            identity: RwLock::new(None),
            trust: Mutex::new(trust),
            saving: Mutex::new(()),
            devices: Mutex::new(HashMap::new()),
            names: Mutex::new(HashMap::new()),
            files: Mutex::new(HashMap::new()),
        }
    }

    pub fn me(&self) -> &str {
        &self.me
    }

    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    pub fn identity(&self) -> Option<Arc<Identity>> {
        self.identity.read().ok()?.clone()
    }

    pub fn device(&self) -> Option<DeviceKey> {
        self.identity().map(|i| i.device_key())
    }

    pub fn is_enabled(&self) -> bool {
        self.trust.lock().map(|t| t.enabled).unwrap_or(false)
    }

    /// Ready to encrypt and decrypt.
    pub fn is_ready(&self) -> bool {
        self.is_enabled() && self.identity().is_some()
    }

    /// Changes the trust data and saves it (file I/O, so call this off the main thread).
    fn with_trust<T>(&self, change: impl FnOnce(&mut TrustData) -> T) -> T {
        let (out, changed) = self.with_trust_local(change);
        if changed {
            self.persist_trust();
        }
        out
    }

    /// Changes the in-memory trust data only; returns whether anything changed. Pair with
    /// [`Self::persist_trust`] on a background thread.
    fn with_trust_local<T>(&self, change: impl FnOnce(&mut TrustData) -> T) -> (T, bool) {
        let mut trust = self.trust.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = trust.clone();
        let out = change(&mut trust);
        let changed = *trust != before;
        (out, changed)
    }

    /// Saves the current trust data. Serialized, and always saves the latest state, so saves
    /// from several threads cannot land out of order.
    pub fn persist_trust(&self) {
        let _guard = self.saving.lock().unwrap_or_else(|p| p.into_inner());
        let latest = self.trust.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Err(e) = self.storage.save_trust(&latest) {
            log::warn!("e2ee: could not save trust data: {e:#}");
        }
    }

    fn set_identity(&self, identity: Option<Identity>) {
        if let Ok(mut slot) = self.identity.write() {
            *slot = identity.map(Arc::new);
        }
    }

    fn display_name(&self, user_id: &str) -> String {
        if user_id == self.me {
            return "You".into();
        }
        self.names.lock().ok().and_then(|n| n.get(user_id).cloned()).unwrap_or_else(|| "Someone".into())
    }

    /// Lets the app supply nicer names than the engine can derive from profiles.
    /// Returns whether the name changed.
    pub fn set_display_name(&self, user_id: &str, name: &str) -> bool {
        match self.names.lock() {
            Ok(mut names) => names.insert(user_id.to_owned(), name.to_owned()).is_none_or(|old| old != name),
            Err(_) => false,
        }
    }

    // ---- identity ----------------------------------------------------------------------------

    /// Loads this device's identity from the secret store and makes sure it is published
    /// (republished only when the device is missing from the profile). When the account
    /// already publishes other devices the user chooses (another device's keys, a pasted key, or
    /// new keys); with no keys anywhere, new keys are generated and published right away.
    pub fn bootstrap(&self) -> Result<Setup> {
        // The session may still carry another account's user id from the cache: no keys are
        // loaded, created or published until the server confirms who is signed in. (Offline:
        // the cached id is all there is, and nothing is published anyway.)
        match self.client.me() {
            Ok(me) if me.id != self.me => bail!("signed in as a different user than these encryption keys belong to"),
            _ => {}
        }
        if !self.is_enabled() {
            return Ok(Setup::Disabled);
        }
        if let Some(identity) = self.storage.load_identity().context("reading the encryption keys")? {
            self.set_identity(Some(identity));
            self.publish()?;
            return Ok(Setup::Ready { created: false });
        }
        let published = self.fetch_devices(&[self.me.clone()], true)?.remove(&self.me).unwrap_or_default();
        if !published.is_empty() {
            return Ok(Setup::NeedsChoice { other_devices: published.len() });
        }
        self.create_identity()?;
        Ok(Setup::Ready { created: true })
    }

    /// Settings ▸ Paste key…: makes a pasted identity this device's key. The current one (if
    /// any) is kept as an earlier key for reading old messages, the pasted one is published
    /// in its place, and encryption is turned on.
    pub fn import_identity(&self, identity: Identity) -> Result<()> {
        self.with_trust(|trust| trust.enabled = true);
        if self.device().is_some_and(|d| d == identity.device_key()) {
            return self.publish();
        }
        self.adopt(identity)
    }

    /// Generates a new identity for this Mac and adds it to the published devices ("use
    /// separate keys on this Mac", or first-time setup).
    pub fn create_identity(&self) -> Result<()> {
        let identity = Identity::generate();
        self.storage.save_identity(&identity).context("saving the encryption keys")?;
        self.set_identity(Some(identity));
        self.publish()
    }

    /// Replaces this Mac's identity with one received from another Mac. The old one is kept
    /// for reading and removed from the published devices.
    pub fn adopt(&self, received: Identity) -> Result<()> {
        let old_device = self.device();
        let identity = match self.identity() {
            Some(current) => (*current).clone().adopting(received),
            None => received,
        };
        self.storage.save_identity(&identity).context("saving the encryption keys")?;
        let new_id = identity.device_id().to_owned();
        self.set_identity(Some(identity));
        self.update_published(|devices, mine| {
            if let Some(old) = &old_device
                && old.id != new_id
            {
                devices.retain(|d| d.id != old.id);
            }
            upsert(devices, mine);
        })
    }

    /// "Reset keys": throws this identity away, makes a new one and publishes only that.
    pub fn reset_identity(&self) -> Result<()> {
        let old = self.device();
        let identity = Identity::generate();
        self.storage.save_identity(&identity)?;
        self.set_identity(Some(identity));
        self.with_trust(|trust| trust.enabled = true);
        self.update_published(|devices, mine| {
            if let Some(old) = &old {
                devices.retain(|d| d.id != old.id);
            }
            upsert(devices, mine);
        })
    }

    /// Turns encryption on or off on this Mac. Off removes this device from the profile, so
    /// others stop encrypting to it; the keys stay in the Keychain for old messages.
    pub fn set_enabled(&self, enabled: bool) -> Result<Setup> {
        if enabled {
            self.with_trust(|trust| trust.enabled = true);
            return self.bootstrap();
        }
        if let Some(mine) = self.device() {
            self.update_published(|devices, _| devices.retain(|d| d.id != mine.id))?;
        }
        self.with_trust(|trust| trust.enabled = false);
        Ok(Setup::Disabled)
    }

    // ---- profile props -----------------------------------------------------------------------

    fn patch_props(&self, change: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<User> {
        let me = self.client.me().context("loading your profile")?;
        // The session may still carry the previous account's user id from the cache (another
        // user signed in with the same server entry): never publish one user's keys on
        // another user's profile.
        if me.id != self.me {
            bail!("signed in as a different user than these encryption keys belong to");
        }
        let mut props: BTreeMap<String, String> = me.props.into_iter().collect();
        let before = props.clone();
        change(&mut props);
        if props == before {
            return self.client.me().map_err(Into::into);
        }
        // Mattermost replaces the whole props map on patch, so everything is sent back.
        self.client.patch_me(&json!({ "props": props })).context("updating your profile")
    }

    fn update_published(&self, change: impl FnOnce(&mut Vec<DeviceKey>, DeviceKey)) -> Result<()> {
        let mine = self.device().ok_or_else(|| anyhow!("encryption is not set up on this Mac"))?;
        let user = self.patch_props(|props| {
            let mut devices = props
                .get(PROP_ENCRYPTED)
                .and_then(|json| Published::parse(json).ok())
                .map(|p| p.devices)
                .unwrap_or_default();
            let before = devices.clone();
            change(&mut devices, mine.clone());
            if devices != before {
                if devices.is_empty() {
                    props.remove(PROP_ENCRYPTED);
                } else {
                    props.insert(PROP_ENCRYPTED.into(), Published::new(devices).to_json());
                }
            }
        })?;
        self.remember_user(&user);
        self.with_trust(|trust| {
            trust.pins.repin(&self.me, &mine);
        });
        Ok(())
    }

    /// Makes sure this device is in the account's published devices. Does nothing (no write)
    /// when it already is, so an identity shared with other devices stays exactly as published.
    pub fn publish(&self) -> Result<()> {
        self.update_published(upsert)
    }

    fn remember_user(&self, user: &User) -> Vec<DeviceKey> {
        self.remember_user_changed(user).0
    }

    /// [`Self::remember_user`], also saying whether the cached device list changed (new or
    /// different), which is what the lock buttons and shields depend on.
    fn remember_user_changed(&self, user: &User) -> (Vec<DeviceKey>, bool) {
        let devices = user
            .props
            .get(PROP_ENCRYPTED)
            .and_then(|json| Published::parse(json).ok())
            .map(|p| p.devices)
            .unwrap_or_default();
        let mut changed = false;
        if let Ok(mut cache) = self.devices.lock() {
            let old = cache.insert(user.id.clone(), CachedDevices { devices: devices.clone(), fetched_at: now_ms() });
            changed = old.is_none_or(|old| old.devices != devices);
        }
        if let Ok(mut names) = self.names.lock() {
            names.entry(user.id.clone()).or_insert_with(|| {
                let full = format!("{} {}", user.first_name, user.last_name).trim().to_owned();
                if !user.nickname.is_empty() {
                    user.nickname.clone()
                } else if !full.is_empty() {
                    full
                } else {
                    user.username.clone()
                }
            });
        }
        (devices, changed)
    }

    /// Feeds profiles the app already has (e.g. from a `user_updated` event) into the cache.
    /// Returns whether any device list changed.
    pub fn note_users<'a>(&self, users: impl IntoIterator<Item = &'a User>) -> bool {
        let mut changed = false;
        for user in users {
            // Profiles from list endpoints carry props; an absent prop means "no devices".
            changed |= self.remember_user_changed(user).1;
        }
        changed
    }

    /// Published devices of users, from the cache when fresh, else from the server.
    pub fn fetch_devices(&self, user_ids: &[String], force: bool) -> Result<HashMap<String, Vec<DeviceKey>>> {
        let now = now_ms();
        let mut out = HashMap::new();
        let mut missing = Vec::new();
        {
            let cache = self.devices.lock().unwrap_or_else(|p| p.into_inner());
            for id in user_ids {
                match cache.get(id) {
                    Some(hit) if !force && now - hit.fetched_at < DEVICE_TTL_MS => {
                        out.insert(id.clone(), hit.devices.clone());
                    }
                    _ => missing.push(id.clone()),
                }
            }
        }
        for chunk in missing.chunks(100) {
            let users = self.client.users_by_ids(chunk).context("loading encryption keys")?;
            for user in &users {
                out.insert(user.id.clone(), self.remember_user(user));
            }
        }
        for id in missing {
            out.entry(id).or_default();
        }
        Ok(out)
    }

    /// Published devices of a user from the cache (`None` when unknown or stale). No network.
    pub fn devices_of(&self, user_id: &str) -> Option<Vec<DeviceKey>> {
        self.cached_devices(user_id)
    }

    /// Whether the user's trust state needs attention: a pinned device id with other keys, or
    /// a verification that no longer matches the published devices. Cache only.
    pub fn keys_changed(&self, user_id: &str) -> bool {
        let keys = self.channel_keys(&[user_id.to_owned()]);
        !keys.changed.is_empty() || !keys.verification_lapsed.is_empty()
    }

    fn cached_devices(&self, user_id: &str) -> Option<Vec<DeviceKey>> {
        let cache = self.devices.lock().ok()?;
        let hit = cache.get(user_id)?;
        (now_ms() - hit.fetched_at < DEVICE_TTL_MS).then(|| hit.devices.clone())
    }

    // ---- per-channel state -------------------------------------------------------------------

    /// The user's explicit choice for a channel, if they made one.
    pub fn choice(&self, channel_id: &str) -> Option<bool> {
        self.trust.lock().ok()?.choices.get(channel_id).copied()
    }

    /// Remembers the lock choice in memory (instant for the UI); returns whether it changed.
    /// Follow with [`Self::persist_trust`] off the main thread.
    pub fn set_choice(&self, channel_id: &str, encrypt: bool) -> bool {
        self.with_trust_local(|trust| {
            trust.choices.insert(channel_id.to_owned(), encrypt);
        })
        .1
    }

    /// What the cache says about the members of a conversation. No network.
    pub fn channel_keys(&self, member_ids: &[String]) -> ChannelKeys {
        let mut keys = ChannelKeys::default();
        let trust = self.trust.lock().unwrap_or_else(|p| p.into_inner());
        for id in member_ids {
            let Some(devices) = self.cached_devices(id) else {
                keys.unknown.push(id.clone());
                continue;
            };
            if devices.is_empty() {
                keys.without_keys.push(id.clone());
                continue;
            }
            if trust.pins.check(id, &devices) == PinStatus::Changed {
                keys.changed.push(id.clone());
            } else if trust.pins.verified.contains_key(id) && !trust.pins.is_verified(id, &devices) {
                keys.verification_lapsed.push(id.clone());
            }
        }
        keys
    }

    /// Whether new messages in this conversation get encrypted: the explicit choice, else on
    /// exactly when every member publishes keys.
    pub fn should_encrypt(&self, channel_id: &str, member_ids: &[String]) -> bool {
        if !self.is_ready() {
            return false;
        }
        match self.choice(channel_id) {
            Some(choice) => choice,
            None => !member_ids.is_empty() && self.channel_keys(member_ids).everyone_has_keys(),
        }
    }

    /// Member user ids of a direct or group conversation (including me). Empty for other channels.
    pub fn conversation_members(&self, channel_id: &str) -> Result<Vec<String>> {
        let channel = self.client.channel(channel_id).context("loading the conversation")?;
        match channel.kind {
            ChannelType::Direct => {
                let mut ids: Vec<String> = channel.name.split("__").map(str::to_owned).collect();
                ids.dedup();
                Ok(ids)
            }
            ChannelType::Group => {
                let users = self.client.users_in_channel(channel_id, 0, 200).context("loading the members")?;
                self.note_users(&users);
                Ok(users.into_iter().map(|u| u.id).collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    // ---- verification ------------------------------------------------------------------------

    /// The safety number with another user, from fresh device lists. `None` while either side
    /// publishes no devices.
    pub fn safety_number(&self, user_id: &str) -> Result<Option<Vec<String>>> {
        let devices = self.fetch_devices(&[self.me.clone(), user_id.to_owned()], true)?;
        let mine = devices.get(&self.me).cloned().unwrap_or_default();
        let theirs = devices.get(user_id).cloned().unwrap_or_default();
        if mine.is_empty() || theirs.is_empty() {
            return Ok(None);
        }
        Ok(Some(crypto::safety_number((&self.me, &mine), (user_id, &theirs))))
    }

    /// Whether the user is verified with the devices they publish now (cache only).
    pub fn is_verified(&self, user_id: &str) -> bool {
        let Some(devices) = self.cached_devices(user_id) else { return false };
        self.trust.lock().map(|t| t.pins.is_verified(user_id, &devices)).unwrap_or(false)
    }

    /// Marks a user verified (accepting their current devices) or not verified.
    pub fn set_verified(&self, user_id: &str, verified: bool) -> Result<()> {
        let devices = self.fetch_devices(&[user_id.to_owned()], false)?.remove(user_id).unwrap_or_default();
        self.with_trust(|trust| {
            if verified {
                // Comparing safety numbers is the out-of-band check that makes new keys acceptable.
                for device in &devices {
                    trust.pins.repin(user_id, device);
                }
            }
            trust.pins.set_verified(user_id, &devices, verified);
        });
        Ok(())
    }

    /// Fingerprint of this account's published devices (shown in settings).
    pub fn my_fingerprint(&self) -> Option<String> {
        let devices = self.cached_devices(&self.me)?;
        (!devices.is_empty()).then(|| crypto::fingerprint(&devices))
    }

    // ---- sending -----------------------------------------------------------------------------

    fn read_source(source: &UploadSource) -> Result<(String, String, Vec<u8>)> {
        match source {
            UploadSource::Path(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                let mut data = Vec::new();
                std::fs::File::open(path)
                    .and_then(|mut f| f.read_to_end(&mut data))
                    .with_context(|| format!("reading {name}"))?;
                let mime = sniff::mime_for(&name).to_owned();
                Ok((name, mime, data))
            }
            UploadSource::Bytes { name, mime, data } => {
                let mime = if mime.is_empty() { sniff::mime_for(name).to_owned() } else { mime.clone() };
                Ok((name.clone(), mime, data.as_ref().clone()))
            }
        }
    }

    /// Uploads an attachment unencrypted (conversations without encryption).
    pub fn upload_plain(client: &mm_api::Client, channel_id: &str, source: &UploadSource) -> Result<FileInfo> {
        let (name, mime, data) = Self::read_source(source)?;
        Self::upload_with(client, channel_id, &name, &mime, &data)
    }

    fn upload(&self, channel_id: &str, name: &str, mime: &str, bytes: &[u8]) -> Result<FileInfo> {
        Self::upload_with(&self.client, channel_id, name, mime, bytes)
    }

    fn upload_with(client: &mm_api::Client, channel_id: &str, name: &str, mime: &str, bytes: &[u8]) -> Result<FileInfo> {
        let cancel = AtomicBool::new(false);
        let mut reader = std::io::Cursor::new(bytes);
        let response = client
            .upload_file(channel_id, name, mime, &mut reader, bytes.len() as u64, "", &cancel, &mut |_, _| {})
            .with_context(|| format!("uploading {name}"))?;
        response.file_infos.into_iter().next().ok_or_else(|| anyhow!("the server did not accept {name}"))
    }

    /// Seals a post when encryption is on for its channel; otherwise returns it with the held
    /// back files uploaded as they are. Fails rather than sending something a member cannot read.
    pub fn prepare(&self, mut new: NewPost, files: &[UploadSource]) -> Result<NewPost> {
        let members = self.conversation_members(&new.channel_id)?;
        if members.is_empty() || !self.should_encrypt_fresh(&new.channel_id, &members)? {
            for source in files {
                let (name, mime, data) = Self::read_source(source)?;
                new.file_ids.push(self.upload(&new.channel_id, &name, &mime, &data)?.id);
            }
            return Ok(new);
        }
        let identity = self.identity().ok_or_else(|| anyhow!("encryption is not set up on this Mac"))?;
        let recipients = self.recipients(&members, self.choice(&new.channel_id) == Some(true))?;

        let mut sealed_files = Vec::with_capacity(files.len());
        let mut file_ids = Vec::with_capacity(files.len());
        for source in files {
            let (name, mime, data) = Self::read_source(source)?;
            let (cipher, mut meta) = crypto::seal_file(&data, &name, &mime)?;
            if let Some((w, h)) = sniff::image_size(&data) {
                meta.w = Some(i64::from(w));
                meta.h = Some(i64::from(h));
            }
            let info = self.upload(&new.channel_id, ENCRYPTED_FILE_NAME, "", &cipher)?;
            meta.id = info.id.clone();
            file_ids.push(info.id);
            sealed_files.push(meta);
        }
        if let Ok(mut known) = self.files.lock() {
            for file in &sealed_files {
                known.insert(file.id.clone(), file.clone());
            }
        }

        let ctx = PostContext { channel_id: &new.channel_id, user_id: &self.me, root_id: &new.root_id };
        let envelope = crypto::seal(&new.message, &sealed_files, &ctx, &recipients, &identity)?;
        new.message = PLACEHOLDER.to_owned();
        new.props.insert(PROP_ENCRYPTED.into(), Value::String(envelope));
        new.file_ids.extend(file_ids);
        Ok(new)
    }

    /// Every current device of every member, fetched fresh and pinned. Nobody may be left out
    /// silently: a member without devices or with changed keys fails the whole send, except
    /// that `skip_keyless` (the lock was turned on by hand, or an edit) leaves out other
    /// members who don't use encryption at all.
    fn recipients(&self, members: &[String], skip_keyless: bool) -> Result<Vec<DeviceKey>> {
        let devices = self.fetch_devices(members, true)?;
        let mut recipients = Vec::new();
        for member in members {
            let list = devices.get(member).cloned().unwrap_or_default();
            if list.is_empty() {
                if skip_keyless && *member != self.me {
                    continue;
                }
                bail!(crypto::Error::NoKeys(self.display_name(member)));
            }
            let name = self.display_name(member);
            self.with_trust(|trust| trust.pins.pin_all(member, &name, &list))?;
            recipients.extend(list);
        }
        Ok(recipients)
    }

    /// The new `props[PROP_ENCRYPTED]` for an edit of my encrypted post `post` to `text`,
    /// (`docs/e2ee-format.md`, "Edits"): sealed
    /// afresh to the members' current devices, attachments kept, independent of the lock. The
    /// caller patches the post with `message` = [`PLACEHOLDER`] and `props` = only this envelope.
    pub fn seal_edit(&self, post: &Post, text: &str) -> Result<String> {
        if post.user_id != self.me {
            bail!("only your own messages can be edited");
        }
        let old = post
            .props
            .get(PROP_ENCRYPTED)
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("this message is not encrypted"))?;
        let identity = self.identity().ok_or_else(|| anyhow!("encryption is not set up on this Mac"))?;
        let members = self.conversation_members(&post.channel_id)?;
        if members.is_empty() {
            bail!("encrypted messages exist only in direct and group messages");
        }
        // The post is already encrypted: anyone without keys couldn't read it before either.
        let recipients = self.recipients(&members, true)?;
        let ctx = PostContext { channel_id: &post.channel_id, user_id: &self.me, root_id: &post.root_id };
        Ok(crypto::seal_edit(old, text, &ctx, &recipients, &identity)?)
    }

    /// Whether a send in this conversation gets encrypted, after making sure the members' device
    /// lists are loaded. Never answers "plain" for a conversation that should be encrypted: when
    /// this device can't encrypt yet (keys still loading, not set up, Keychain refused) it fails
    /// with [`NotReady`] instead, so the composer refuses rather than downgrades.
    fn should_encrypt_fresh(&self, channel_id: &str, members: &[String]) -> Result<bool> {
        let has_identity = self.identity().is_some();
        decide_send(self.is_enabled(), self.choice(channel_id), has_identity, || {
            self.fetch_devices(members, false)?;
            Ok(self.channel_keys(members).everyone_has_keys())
        })
    }

    // ---- receiving ---------------------------------------------------------------------------

    /// Decrypts a downloaded attachment of an opened post. `None` when the file id is not a
    /// known encrypted attachment.
    pub fn open_file(&self, file_id: &str, cipher: &[u8]) -> Option<Result<Vec<u8>>> {
        let meta = self.files.lock().ok()?.get(file_id).cloned()?;
        Some(crypto::open_file(cipher, &meta).map_err(Into::into))
    }

    /// Whether a file id belongs to an encrypted attachment of an opened post.
    pub fn is_encrypted_file(&self, file_id: &str) -> bool {
        self.files.lock().map(|f| f.contains_key(file_id)).unwrap_or(false)
    }

    fn reveal_post(&self, post: &Post) -> Option<Revealed> {
        let envelope = post.props.get(PROP_ENCRYPTED)?.as_str()?;
        let Some(identity) = self.identity() else { return Some(Revealed::Failed(RevealError::NoIdentity)) };
        let Ok(sender) = crypto::peek_sender(envelope) else { return Some(Revealed::Failed(RevealError::Malformed)) };

        let pinned = self.trust.lock().ok().and_then(|t| t.pins.pinned(&post.user_id, &sender.id).cloned());
        if pinned.as_ref().is_some_and(|pin| *pin != sender) {
            let name = self.display_name(&post.user_id);
            return Some(Revealed::Failed(RevealError::Other(format!(
                "{name}'s encryption keys changed. Rustymatter won't use the new keys until you compare keys again."
            ))));
        }
        let ctx = PostContext { channel_id: &post.channel_id, user_id: &post.user_id, root_id: &post.root_id };
        let opened = match crypto::open_pinned(envelope, &ctx, &identity, pinned.as_ref()) {
            Ok(opened) => opened,
            Err(crypto::Error::NotForThisDevice) => return Some(Revealed::Failed(RevealError::NotForThisDevice)),
            Err(crypto::Error::Malformed(_)) => return Some(Revealed::Failed(RevealError::Malformed)),
            Err(crypto::Error::Undecryptable) => return Some(Revealed::Failed(RevealError::DecryptFailed)),
            Err(other) => return Some(Revealed::Failed(RevealError::Other(other.to_string()))),
        };

        // Trust on first use: remember the sender's device.
        let first_use = pinned.is_none();
        if first_use {
            self.with_trust(|trust| {
                trust.pins.pin(&post.user_id, &opened.sender);
            });
        }
        let verified = if self.is_verified(&post.user_id) || post.user_id == self.me {
            Trust::Verified
        } else {
            Trust::Trusted
        };

        let files = opened
            .files
            .iter()
            .map(|file| FileInfo {
                id: file.id.clone(),
                user_id: post.user_id.clone(),
                post_id: post.id.clone(),
                channel_id: post.channel_id.clone(),
                create_at: post.create_at,
                name: file.name.clone(),
                extension: file.name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default(),
                size: file.size,
                mime_type: file.mime.clone().unwrap_or_else(|| sniff::mime_for(&file.name).to_owned()),
                width: file.w.and_then(|w| u32::try_from(w).ok()).unwrap_or(0),
                height: file.h.and_then(|h| u32::try_from(h).ok()).unwrap_or(0),
                ..FileInfo::default()
            })
            .collect();
        if let Ok(mut known) = self.files.lock() {
            for file in opened.files {
                known.insert(file.id.clone(), file);
            }
        }
        Some(Revealed::Text { text: opened.text, files, verified })
    }

    // ---- key transfer ------------------------------------------------------------------------

    /// New Mac: publishes a key request. Show the returned code and keep the key for
    /// [`Self::poll_transfer`].
    pub fn request_keys(&self, device_name: &str) -> Result<(RequestKey, String)> {
        let key = RequestKey::generate();
        let at = now_ms() as f64 / 1000.0;
        let request = key.request(device_name, at);
        self.patch_props(|props| {
            props.insert(PROP_KEY_REQUEST.into(), request.to_json());
            props.remove(PROP_KEY_TRANSFER);
        })?;
        let code = crypto::transfer::transfer_code(&request.public);
        Ok((key, code))
    }

    /// New Mac: checks whether the other Mac answered. On success the identity is adopted and
    /// the request is cleared.
    pub fn poll_transfer(&self, key: &RequestKey) -> Result<bool> {
        let me = self.client.me()?;
        let Some(json) = me.props.get(PROP_KEY_TRANSFER) else { return Ok(false) };
        let Ok(transfer) = KeyTransfer::parse(json) else { return Ok(false) };
        if transfer.to != key.public_base64() {
            return Ok(false);
        }
        let identity = crypto::transfer::open_transfer(&transfer, key)?;
        self.adopt(identity)?;
        self.clear_transfer_props()?;
        Ok(true)
    }

    /// Removes a pending request / transfer from the profile.
    pub fn clear_transfer_props(&self) -> Result<()> {
        self.patch_props(|props| {
            props.remove(PROP_KEY_REQUEST);
            props.remove(PROP_KEY_TRANSFER);
        })
        .map(|_| ())
    }

    /// Existing Mac: a fresh key request in my own profile that still wants an answer, with its
    /// comparison code. `own_pending` is the public key of a request this Mac made itself.
    pub fn pending_request(&self, me: &User, own_pending: Option<&str>) -> Option<(KeyRequest, String)> {
        self.identity()?;
        let request = KeyRequest::parse(me.props.get(PROP_KEY_REQUEST)?).ok()?;
        let age = now_ms() as f64 / 1000.0 - request.at;
        if !(-60.0..REQUEST_TTL_S).contains(&age) || own_pending == Some(request.public.as_str()) {
            return None;
        }
        // Already answered?
        if me.props.get(PROP_KEY_TRANSFER).and_then(|json| KeyTransfer::parse(json).ok()).is_some_and(|t| t.to == request.public) {
            return None;
        }
        let code = crypto::transfer::transfer_code(&request.public);
        Some((request, code))
    }

    /// Existing Mac: sends this identity to the requesting Mac. Only after the user confirmed
    /// that both Macs show the same code.
    pub fn approve_request(&self, request: &KeyRequest) -> Result<()> {
        let identity = self.identity().ok_or_else(|| anyhow!("encryption is not set up on this Mac"))?;
        let transfer = crypto::transfer::seal_transfer(&identity, &request.public)?;
        self.patch_props(|props| {
            props.insert(PROP_KEY_TRANSFER.into(), transfer.to_json());
        })
        .map(|_| ())
    }

    /// Existing Mac: refuses a request.
    pub fn decline_request(&self) -> Result<()> {
        self.patch_props(|props| {
            props.remove(PROP_KEY_REQUEST);
        })
        .map(|_| ())
    }
}

fn upsert(devices: &mut Vec<DeviceKey>, mine: DeviceKey) {
    match devices.iter_mut().find(|d| d.id == mine.id) {
        Some(slot) => {
            if *slot != mine {
                *slot = mine;
            }
        }
        None => devices.push(mine),
    }
}

impl PostCipher for Engine {
    fn reveal(&self, post: &Post) -> Option<Revealed> {
        self.reveal_post(post)
    }
    fn open_file(&self, id: &str, b: &[u8]) -> Option<anyhow::Result<Vec<u8>>> {
        Engine::open_file(self, id, b)
    }
}
