//! End-to-end encryption in the `swiftymost-e2ee-v1` format, an existing Mattermost E2EE format
//! used by other clients, so their users and Rustymatter users can read each other's messages.
//!
//! The format is specified in `docs/e2ee-format.md`. In short:
//!
//! * every device has an id (16 random bytes, base64url), an X25519 key (`kx`) and an Ed25519 key (`sk`);
//! * a message is JSON (`{"t": text, "f": [files]}`) sealed with AES-256-GCM under a random key;
//! * that key is wrapped per recipient device with HPKE (X25519 / HKDF-SHA256 / ChaCha20-Poly1305);
//! * the sender signs channel id, author id, root id, its own device key, the ciphertext and all wraps.

mod hpke;
pub mod keyexport;
pub mod keychain;
pub mod pins;
pub mod transfer;
pub mod wire;

use std::collections::BTreeMap;
use std::fmt;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;
pub use zeroize::Zeroizing;

pub use wire::{ENCRYPTED_FILE_NAME, PLACEHOLDER, PROP_ENCRYPTED, PROP_KEY_REQUEST, PROP_KEY_TRANSFER};
/// Envelope / published-devices format version.
pub const VERSION: u32 = 1;

use wire::{MESSAGE_KEY_INFO, PROTOCOL as SIGN_DOMAIN, SAFETY_DOMAIN};
const GCM_NONCE: usize = 12;
const GCM_TAG: usize = 16;

/// Failures, with texts for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The envelope has no key wrap for this device (or any of its previous identities).
    #[error("This encrypted message wasn't sent to this Mac.")]
    NotForThisDevice,
    /// Signature invalid, or the sender is not the pinned device.
    #[error("Couldn't verify who sent this encrypted message.")]
    BadSignature,
    /// A pinned device id showed up with different keys. Payload: display name.
    #[error("{0}'s encryption keys changed. Rustymatter won't use the new keys.")]
    KeysChanged(String),
    /// A channel member has no published devices. Payload: display name.
    #[error("{0} doesn't use end-to-end encryption yet.")]
    NoKeys(String),
    /// Key unwrap, AEAD or content decoding failed.
    #[error("Couldn't decrypt this message.")]
    Undecryptable,
    /// Not valid `swiftymost-e2ee-v1` JSON / key material.
    #[error("Malformed encryption data: {0}")]
    Malformed(String),
    /// Keychain (secret store) access failed.
    #[error("Keychain: {0}")]
    Keychain(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn malformed(what: impl fmt::Display) -> Error {
    Error::Malformed(what.to_string())
}

/// JSON the way Swift's `JSONEncoder()` writes it by default: `/` escaped as `\/`. Only string
/// contents can contain `/` in JSON, so the replacement is exact.
pub(crate) fn swift_json(json: String) -> String {
    if json.contains('/') { json.replace('/', "\\/") } else { json }
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Strict standard base64 with padding, like `Data(base64Encoded:)` with no options.
pub(crate) fn unb64(s: &str) -> Option<Vec<u8>> {
    STANDARD.decode(s).ok()
}

fn unb64_32(s: &str) -> Option<[u8; 32]> {
    unb64(s)?.try_into().ok()
}

// ---------------------------------------------------------------------------------------------
// Device keys
// ---------------------------------------------------------------------------------------------

/// A device's public keys. JSON: `{"id": "...", "kx": base64(32), "sk": base64(32)}`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "RawDeviceKey", into = "RawDeviceKey")]
pub struct DeviceKey {
    /// 16 random bytes, base64url without padding.
    pub id: String,
    /// X25519 public key (key agreement).
    pub kx: [u8; 32],
    /// Ed25519 public key (signing).
    pub sk: [u8; 32],
}

impl DeviceKey {
    pub fn kx_base64(&self) -> String {
        b64(&self.kx)
    }
    pub fn sk_base64(&self) -> String {
        b64(&self.sk)
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("id", &self.id)
            .field("kx", &self.kx_base64())
            .field("sk", &self.sk_base64())
            .finish()
    }
}

/// The JSON shape of a device key: the base64 strings exactly as transmitted (they are what gets signed).
#[derive(Clone, Serialize, Deserialize)]
struct RawDeviceKey {
    id: String,
    kx: String,
    sk: String,
}

impl TryFrom<RawDeviceKey> for DeviceKey {
    type Error = String;
    fn try_from(raw: RawDeviceKey) -> std::result::Result<Self, String> {
        Ok(DeviceKey {
            kx: unb64_32(&raw.kx).ok_or("device kx is not 32 base64 bytes")?,
            sk: unb64_32(&raw.sk).ok_or("device sk is not 32 base64 bytes")?,
            id: raw.id,
        })
    }
}

impl From<DeviceKey> for RawDeviceKey {
    fn from(key: DeviceKey) -> Self {
        RawDeviceKey {
            kx: key.kx_base64(),
            sk: key.sk_base64(),
            id: key.id,
        }
    }
}

/// The value of a user's `swiftymost_encrypted` prop: `{"v":1,"devices":[DeviceKey]}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    pub v: u32,
    pub devices: Vec<DeviceKey>,
}

impl Published {
    pub fn new(devices: Vec<DeviceKey>) -> Self {
        Published {
            v: VERSION,
            devices,
        }
    }

    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(malformed)
    }

    pub fn to_json(&self) -> String {
        swift_json(serde_json::to_string(self).expect("published devices serialize"))
    }

    /// This list with `device` added, or replaced when the id is already present.
    pub fn with_device(mut self, device: DeviceKey) -> Self {
        match self.devices.iter_mut().find(|d| d.id == device.id) {
            Some(slot) => *slot = device,
            None => self.devices.push(device),
        }
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------------------------

/// A device identity: id + X25519 and Ed25519 private keys, plus older identities this device
/// can still read with (kept after adopting another device's keys by key transfer).
pub struct Identity {
    id: String,
    kx: StaticSecret,
    sk: SigningKey,
    previous: Vec<Identity>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("device", &self.device_key())
            .field(
                "previous",
                &self
                    .previous
                    .iter()
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("secrets", &"<redacted>")
            .finish()
    }
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        let seed = Zeroizing::new(self.sk.to_bytes());
        Identity {
            id: self.id.clone(),
            kx: self.kx.clone(),
            sk: SigningKey::from_bytes(&seed),
            previous: self.previous.clone(),
        }
    }
}

impl Drop for Identity {
    fn drop(&mut self) {
        // `StaticSecret` and `SigningKey` wipe themselves on drop; the id is public.
        self.id.zeroize();
    }
}

/// Stored identity blob (Keychain item data, key transfer plaintext): JSON with raw private keys
/// as base64.
#[derive(Serialize, Deserialize)]
struct Stored {
    id: String,
    kx: Zeroizing<String>,
    sk: Zeroizing<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<Vec<Stored>>,
}

impl Identity {
    /// A fresh identity with a random device id.
    pub fn generate() -> Self {
        let mut id = [0u8; 16];
        OsRng.fill_bytes(&mut id);
        let mut seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(&mut seed[..]);
        Identity {
            id: URL_SAFE_NO_PAD.encode(id),
            kx: StaticSecret::random_from_rng(OsRng),
            sk: SigningKey::from_bytes(&seed),
            previous: Vec::new(),
        }
    }

    pub fn device_id(&self) -> &str {
        &self.id
    }

    /// The public half, as published in the user's props and embedded in envelopes.
    pub fn device_key(&self) -> DeviceKey {
        DeviceKey {
            id: self.id.clone(),
            kx: PublicKey::from(&self.kx).to_bytes(),
            sk: self.sk.verifying_key().to_bytes(),
        }
    }

    /// Older identities that can still open old messages.
    pub fn previous(&self) -> &[Identity] {
        &self.previous
    }

    /// `other` becomes the current identity; `self` and its history are kept for reading.
    /// This is what happens when keys arrive from another Mac.
    pub fn adopting(mut self, mut other: Identity) -> Identity {
        if other.id == self.id {
            return other;
        }
        let mut history = std::mem::take(&mut self.previous);
        let mut theirs = std::mem::take(&mut other.previous);
        history.retain(|p| p.id != other.id);
        theirs.retain(|p| p.id != self.id && history.iter().all(|h| h.id != p.id));
        let mut previous = vec![self];
        previous.append(&mut history);
        previous.append(&mut theirs);
        other.previous = previous;
        other
    }

    /// Parses the stored identity blob of the format (also the plaintext of a key transfer).
    pub fn from_blob(bytes: &[u8]) -> Result<Self> {
        let stored: Stored = serde_json::from_slice(bytes)
            .map_err(|_| malformed("identity blob is not valid JSON"))?;
        Self::from_stored(stored)
    }

    fn from_stored(stored: Stored) -> Result<Self> {
        let key = |s: &str| -> Result<Zeroizing<[u8; 32]>> {
            let raw =
                Zeroizing::new(unb64(s).ok_or_else(|| malformed("identity key is not base64"))?);
            if raw.len() != 32 {
                return Err(malformed("identity key is not 32 bytes"));
            }
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&raw);
            Ok(out)
        };
        let kx = key(&stored.kx)?;
        let sk = key(&stored.sk)?;
        // Previous identities that cannot be parsed are dropped instead of failing.
        let previous = stored
            .previous
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| Self::from_stored(p).ok())
            .collect();
        Ok(Identity {
            id: stored.id,
            kx: StaticSecret::from(*kx),
            sk: SigningKey::from_bytes(&sk),
            previous,
        })
    }

    fn to_stored(&self) -> Stored {
        let seed = Zeroizing::new(self.sk.to_bytes());
        let scalar = Zeroizing::new(self.kx.to_bytes());
        Stored {
            id: self.id.clone(),
            kx: Zeroizing::new(b64(&scalar[..])),
            sk: Zeroizing::new(b64(&seed[..])),
            previous: (!self.previous.is_empty())
                .then(|| self.previous.iter().map(Identity::to_stored).collect()),
        }
    }

    /// Serializes to the format's stored identity blob. Contains private keys.
    pub fn to_blob(&self) -> Vec<u8> {
        // Built in a zeroizing buffer: it holds the private keys.
        let json = Zeroizing::new(serde_json::to_string(&self.to_stored()).expect("identity serializes"));
        let mut out = Vec::with_capacity(json.len() + 8);
        for ch in json.bytes() {
            if ch == b'/' {
                out.push(b'\\');
            }
            out.push(ch);
        }
        out
    }

    /// The identity (current or a previous one) an envelope was wrapped for, like `Identity.reading(_:)`.
    fn reading<'a>(&'a self, wraps: &BTreeMap<String, String>) -> &'a Identity {
        if wraps.contains_key(&self.id) {
            return self;
        }
        self.previous
            .iter()
            .find(|p| wraps.contains_key(&p.id))
            .unwrap_or(self)
    }
}

// ---------------------------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------------------------

/// What an envelope is bound to. All three values are signed, so a ciphertext cannot be replayed
/// into another channel, under another author or into another thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostContext<'a> {
    pub channel_id: &'a str,
    /// The post's author (`post.user_id`).
    pub user_id: &'a str,
    /// `post.root_id`, or `""` for a root post.
    pub root_id: &'a str,
}

/// An encrypted attachment's metadata. It travels inside the encrypted message content; the
/// file itself is uploaded as AES-256-GCM ciphertext named [`ENCRYPTED_FILE_NAME`].
/// `Debug` leaves the file key out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedFile {
    /// Mattermost file id of the uploaded ciphertext (set after upload; `""` before).
    pub id: String,
    /// Original file name.
    pub name: String,
    /// Original MIME type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Plaintext size in bytes.
    pub size: i64,
    /// Pixel width, for images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<i64>,
    /// Pixel height, for images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<i64>,
    /// base64 of the 32-byte AES-256-GCM file key.
    pub key: String,
}

impl std::fmt::Debug for SealedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedFile")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("mime", &self.mime)
            .field("key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// The plaintext of an envelope.
#[derive(Serialize, Deserialize)]
struct Content {
    t: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    f: Option<Vec<SealedFile>>,
}

/// The value of a post's `swiftymost_encrypted` prop.
#[derive(Serialize, Deserialize)]
struct Envelope {
    v: u32,
    from: RawDeviceKey,
    /// base64(nonce(12) || ciphertext || tag(16)), AES-256-GCM, no AAD.
    c: String,
    /// device id -> base64(HPKE enc(32) || HPKE ciphertext(48)) of the 32-byte message key.
    r: BTreeMap<String, String>,
    /// base64 Ed25519 signature over [`signing_input`].
    s: String,
}

/// A successfully opened message. `Debug` leaves the text out.
#[derive(Clone, PartialEq, Eq)]
pub struct Opened {
    pub text: String,
    pub files: Vec<SealedFile>,
    /// The sending device, as claimed by the envelope and proven by its signature. The caller
    /// must still check it against its pins / the author's published devices.
    pub sender: DeviceKey,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .field("files", &self.files)
            .field("sender", &self.sender)
            .finish()
    }
}

/// The exact bytes that get signed: newline-joined
/// `swiftymost-e2ee-v1`, channel id, author id, root id, sender device id, sender kx (base64 as
/// sent), sender sk (base64 as sent), `c`, then one `deviceId=wrap` line per recipient, sorted.
fn signing_input(
    ctx: &PostContext,
    from: &RawDeviceKey,
    c: &str,
    r: &BTreeMap<String, String>,
) -> Vec<u8> {
    let mut lines: Vec<String> = vec![
        SIGN_DOMAIN.into(),
        ctx.channel_id.into(),
        ctx.user_id.into(),
        ctx.root_id.into(),
        from.id.clone(),
        from.kx.clone(),
        from.sk.clone(),
        c.into(),
    ];
    lines.extend(r.iter().map(|(id, wrap)| format!("{id}={wrap}")));
    lines.join("\n").into_bytes()
}

fn gcm_seal(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; GCM_NONCE];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::Undecryptable)?;
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), plain)
        .map_err(|_| Error::Undecryptable)?;
    let mut out = Vec::with_capacity(GCM_NONCE + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn gcm_open(key: &[u8], combined: &[u8]) -> Result<Vec<u8>> {
    if combined.len() < GCM_NONCE + GCM_TAG {
        return Err(Error::Undecryptable);
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::Undecryptable)?;
    let (nonce, body) = combined.split_at(GCM_NONCE);
    cipher
        .decrypt(Nonce::from_slice(nonce), body)
        .map_err(|_| Error::Undecryptable)
}

/// Encrypts a message. Returns the JSON string to put in `props.swiftymost_encrypted`; the
/// post's `message` should be [`PLACEHOLDER`].
///
/// `to` must hold every device of every channel member (the caller decides whether to refuse
/// when a member has none); the sender's own device is always added. `ctx.user_id` must be the
/// sender's user id and `files` the uploaded attachments (ids filled in).
pub fn seal(
    text: &str,
    files: &[SealedFile],
    ctx: &PostContext,
    to: &[DeviceKey],
    me: &Identity,
) -> Result<String> {
    let mut key = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut key[..]);

    let content = Content {
        t: text.to_owned(),
        f: (!files.is_empty()).then(|| files.to_vec()),
    };
    let plain = Zeroizing::new(serde_json::to_vec(&content).map_err(malformed)?);
    let c = b64(&gcm_seal(&key, &plain)?);

    let mine = me.device_key();
    let mut recipients: BTreeMap<&str, &DeviceKey> =
        to.iter().map(|d| (d.id.as_str(), d)).collect();
    recipients.insert(mine.id.as_str(), &mine);

    let mut r = BTreeMap::new();
    for (id, device) in recipients {
        let (enc, wrapped) = hpke::seal(&device.kx, MESSAGE_KEY_INFO, b"", &key[..])
            .map_err(|_| malformed("recipient key is invalid"))?;
        let mut wrap = Vec::with_capacity(enc.len() + wrapped.len());
        wrap.extend_from_slice(&enc);
        wrap.extend_from_slice(&wrapped);
        r.insert(id.to_owned(), b64(&wrap));
    }

    let from = RawDeviceKey::from(mine);
    let s = b64(&me.sk.sign(&signing_input(ctx, &from, &c, &r)).to_bytes());
    serde_json::to_string(&Envelope {
        v: VERSION,
        from,
        c,
        r,
        s,
    })
    .map_err(malformed)
}

/// The new envelope for an edit of one of my own encrypted posts (`docs/e2ee-format.md`,
/// "Edits"): a fresh [`seal`] of
/// the new text (fresh message key, the recipients given now, i.e. the members' *current*
/// devices) that keeps the attachments of the old envelope, keys included. `ctx` is the edited
/// post's channel and root with my user id; the post's `message` stays [`PLACEHOLDER`] and the
/// returned JSON replaces `props.swiftymost_encrypted`.
///
/// Fails when this device cannot open `old_envelope` (resealing would lose the attachments
/// then; refusing is safer, and the UI only offers edits of readable posts).
pub fn seal_edit(
    old_envelope: &str,
    text: &str,
    ctx: &PostContext,
    to: &[DeviceKey],
    me: &Identity,
) -> Result<String> {
    let old = open(old_envelope, ctx, me)?;
    seal(text, &old.files, ctx, to, me)
}

/// Decrypts an envelope and verifies its signature against the key in `envelope.from`.
///
/// `ctx` comes from the post that carried the envelope. The caller must check `Opened::sender`
/// against its pin store (see [`pins`]) before trusting the author; use [`open_pinned`] to have
/// a known pin enforced.
pub fn open(envelope_json: &str, ctx: &PostContext, me: &Identity) -> Result<Opened> {
    open_pinned(envelope_json, ctx, me, None)
}

/// [`open`], additionally failing with [`Error::BadSignature`] when `pinned` is given and the
/// envelope's sender device is not exactly that key.
pub fn open_pinned(
    envelope_json: &str,
    ctx: &PostContext,
    me: &Identity,
    pinned: Option<&DeviceKey>,
) -> Result<Opened> {
    let envelope: Envelope = serde_json::from_str(envelope_json).map_err(malformed)?;

    if let Some(pin) = pinned
        && (pin.id != envelope.from.id
            || pin.kx_base64() != envelope.from.kx
            || pin.sk_base64() != envelope.from.sk)
    {
        return Err(Error::BadSignature);
    }

    // 1. Signature, before anything else.
    let sender_sk = unb64_32(&envelope.from.sk).ok_or(Error::BadSignature)?;
    let signature = unb64(&envelope.s).ok_or(Error::BadSignature)?;
    let signature =
        ed25519_dalek::Signature::from_slice(&signature).map_err(|_| Error::BadSignature)?;
    let verifying = VerifyingKey::from_bytes(&sender_sk).map_err(|_| Error::BadSignature)?;
    verifying
        .verify(
            &signing_input(ctx, &envelope.from, &envelope.c, &envelope.r),
            &signature,
        )
        .map_err(|_| Error::BadSignature)?;

    // 2. Our key wrap.
    let reader = me.reading(&envelope.r);
    let wrap = envelope.r.get(&reader.id).ok_or(Error::NotForThisDevice)?;
    let wrap = unb64(wrap).ok_or(Error::NotForThisDevice)?;
    if wrap.len() <= hpke::ENC_LEN {
        return Err(Error::Undecryptable);
    }
    let sealed = unb64(&envelope.c).ok_or(Error::Undecryptable)?;
    let (enc, wrapped) = wrap.split_at(hpke::ENC_LEN);
    let enc: [u8; 32] = enc.try_into().expect("split at ENC_LEN");
    let key = hpke::open(&reader.kx, &enc, MESSAGE_KEY_INFO, b"", wrapped)
        .map_err(|_| Error::Undecryptable)?;

    // 3. Content.
    let plain = Zeroizing::new(gcm_open(&key, &sealed)?);
    let content: Content = serde_json::from_slice(&plain).map_err(|_| Error::Undecryptable)?;
    let sender = DeviceKey::try_from(envelope.from).map_err(|_| Error::BadSignature)?;
    Ok(Opened {
        text: content.t,
        files: content.f.unwrap_or_default(),
        sender,
    })
}

/// The sender device an envelope claims, without verifying or decrypting anything.
pub fn peek_sender(envelope_json: &str) -> Result<DeviceKey> {
    #[derive(Deserialize)]
    struct Peek {
        from: DeviceKey,
    }
    serde_json::from_str::<Peek>(envelope_json)
        .map(|p| p.from)
        .map_err(malformed)
}

/// The device ids an envelope was sealed to (to tell "not for this Mac" apart up front).
pub fn peek_recipients(envelope_json: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Peek {
        r: BTreeMap<String, serde::de::IgnoredAny>,
    }
    serde_json::from_str::<Peek>(envelope_json)
        .map(|p| p.r.into_keys().collect())
        .map_err(malformed)
}

// ---------------------------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------------------------

/// Encrypts an attachment with a fresh key. Upload the returned bytes under the file name
/// [`ENCRYPTED_FILE_NAME`], put the resulting Mattermost file id in `SealedFile::id` (and `w`/`h`
/// for images), then pass the metadata to [`seal`].
pub fn seal_file(plain: &[u8], name: &str, mime: &str) -> Result<(Vec<u8>, SealedFile)> {
    let mut key = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut key[..]);
    let sealed = gcm_seal(&key, plain)?;
    let meta = SealedFile {
        id: String::new(),
        name: name.to_owned(),
        mime: (!mime.is_empty()).then(|| mime.to_owned()),
        size: plain.len() as i64,
        w: None,
        h: None,
        key: b64(&key[..]),
    };
    Ok((sealed, meta))
}

/// Decrypts a downloaded attachment with the key from its [`SealedFile`].
pub fn open_file(cipher: &[u8], meta: &SealedFile) -> Result<Vec<u8>> {
    let key = Zeroizing::new(unb64(&meta.key).ok_or(Error::Undecryptable)?);
    gcm_open(&key, cipher)
}

// ---------------------------------------------------------------------------------------------
// Fingerprints and safety numbers
// ---------------------------------------------------------------------------------------------

/// A stable fingerprint of a user's device list (lowercase hex SHA-256), stored per user as the
/// verified mark; a contact stays "verified" while the fingerprint of their current
/// devices equals the stored one.
pub fn fingerprint(devices: &[DeviceKey]) -> String {
    let mut lines: Vec<String> = devices
        .iter()
        .map(|d| format!("{} {} {}", d.id, d.sk_base64(), d.kx_base64()))
        .collect();
    lines.sort();
    Sha256::digest(lines.join("\n").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn digit_groups(digest: &[u8], groups: usize) -> Vec<String> {
    digest
        .as_chunks::<5>()
        .0
        .iter()
        .take(groups)
        .map(|chunk| {
            let n = chunk.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            format!("{:05}", n % 100_000)
        })
        .collect()
}

fn safety_half(user_id: &str, devices: &[DeviceKey]) -> Vec<String> {
    let mut keys: Vec<String> = devices
        .iter()
        .map(|d| format!("{} {}", d.sk_base64(), d.kx_base64()))
        .collect();
    keys.sort();
    let mut lines = vec![SAFETY_DOMAIN.to_owned(), user_id.to_owned()];
    lines.append(&mut keys);
    digit_groups(&Sha256::digest(lines.join("\n").as_bytes()), 6)
}

/// The "Compare keys" safety number of two users: 12 groups of 5 digits (6 per user, the user
/// with the smaller id first), identical on both sides, shown space-separated.
pub fn safety_number(a: (&str, &[DeviceKey]), b: (&str, &[DeviceKey])) -> Vec<String> {
    let (first, second) = if b.0 < a.0 { (b, a) } else { (a, b) };
    let mut groups = safety_half(first.0, first.1);
    groups.append(&mut safety_half(second.0, second.1));
    groups
}

#[cfg(test)]
mod tests;
