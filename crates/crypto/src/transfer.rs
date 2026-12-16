//! "Send my keys to my other Mac": moving an [`Identity`] between two devices of one user.
//!
//! 1. The new device makes a [`RequestKey`], writes the [`KeyRequest`] JSON to its own user's
//!    [`PROP_KEY_REQUEST`](crate::PROP_KEY_REQUEST) prop and shows [`transfer_code`] of the request's `pub`.
//! 2. An existing device of that user reads the prop, shows the same code, and after the user
//!    confirmed the codes match writes [`seal_transfer`]'s result to
//!    [`PROP_KEY_TRANSFER`](crate::PROP_KEY_TRANSFER).
//! 3. The new device reads that prop, runs [`open_transfer`] and adopts the identity.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::{Error, Identity, Result, VERSION, b64, digit_groups, hpke, unb64};

use crate::wire::{TRANSFER_CODE_DOMAIN as CODE_DOMAIN, TRANSFER_INFO};

/// Value of the [`PROP_KEY_REQUEST`](crate::PROP_KEY_REQUEST) user prop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyRequest {
    pub v: u32,
    /// base64 X25519 public key of the requesting device (ephemeral, not its device key).
    #[serde(rename = "pub")]
    pub public: String,
    /// Human name of the requesting device (for example the computer's name, or "Another Mac").
    pub name: String,
    /// When the request was made, seconds since the Unix epoch.
    pub at: f64,
}

impl KeyRequest {
    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|e| Error::Malformed(e.to_string()))
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("key request serializes")
    }
}

/// Value of the [`PROP_KEY_TRANSFER`](crate::PROP_KEY_TRANSFER) user prop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyTransfer {
    pub v: u32,
    /// The request's `pub` this transfer answers (also the HPKE AAD).
    pub to: String,
    /// base64 HPKE encapsulated key (32 bytes).
    pub enc: String,
    /// base64 HPKE ciphertext of the identity blob.
    pub ct: String,
}

impl KeyTransfer {
    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|e| Error::Malformed(e.to_string()))
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("key transfer serializes")
    }
}

/// The requesting device's ephemeral private key. Keep it in memory until the transfer arrives.
pub struct RequestKey(StaticSecret);

impl std::fmt::Debug for RequestKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestKey")
            .field("public", &self.public_base64())
            .finish()
    }
}

impl RequestKey {
    pub fn generate() -> Self {
        RequestKey(StaticSecret::random_from_rng(rand::rngs::OsRng))
    }

    /// Restores a request key (e.g. to survive an app restart while waiting for the transfer).
    pub fn from_secret_bytes(bytes: [u8; 32]) -> Self {
        RequestKey(StaticSecret::from(bytes))
    }

    /// The raw private key. Secret; only for short-lived persistence.
    pub fn to_secret_bytes(&self) -> zeroize::Zeroizing<[u8; 32]> {
        zeroize::Zeroizing::new(self.0.to_bytes())
    }

    pub fn public_base64(&self) -> String {
        b64(PublicKey::from(&self.0).as_bytes())
    }

    /// The request to publish. `at` is the current time in seconds since the Unix epoch.
    pub fn request(&self, device_name: &str, at: f64) -> KeyRequest {
        KeyRequest {
            v: VERSION,
            public: self.public_base64(),
            name: device_name.to_owned(),
            at,
        }
    }
}

/// Encrypts `identity` (private keys, including its previous identities) to a key request.
/// Only call this after the user confirmed that both devices show the same [`transfer_code`].
pub fn seal_transfer(identity: &Identity, to_public_base64: &str) -> Result<KeyTransfer> {
    let recipient: [u8; 32] = unb64(to_public_base64)
        .and_then(|b| b.try_into().ok())
        .ok_or(Error::Undecryptable)?;
    let blob = zeroize::Zeroizing::new(identity.to_blob());
    let (enc, ct) = hpke::seal(
        &recipient,
        TRANSFER_INFO,
        to_public_base64.as_bytes(),
        &blob,
    )
    .map_err(|_| Error::Undecryptable)?;
    Ok(KeyTransfer {
        v: VERSION,
        to: to_public_base64.to_owned(),
        enc: b64(&enc),
        ct: b64(&ct),
    })
}

/// Decrypts a transfer addressed to `key`.
pub fn open_transfer(transfer: &KeyTransfer, key: &RequestKey) -> Result<Identity> {
    let enc: [u8; 32] = unb64(&transfer.enc)
        .and_then(|b| b.try_into().ok())
        .ok_or(Error::Undecryptable)?;
    let ct = unb64(&transfer.ct).ok_or(Error::Undecryptable)?;
    let blob = hpke::open(&key.0, &enc, TRANSFER_INFO, transfer.to.as_bytes(), &ct)
        .map_err(|_| Error::Undecryptable)?;
    Identity::from_blob(&blob).map_err(|_| Error::Undecryptable)
}

/// The confirmation code both devices show for a request: 4 groups of 5 digits, space-separated.
pub fn transfer_code(public_base64: &str) -> String {
    let digest = Sha256::digest(format!("{CODE_DOMAIN}{public_base64}").as_bytes());
    digit_groups(&digest, 4).join(" ")
}
