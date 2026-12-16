//! Copying a device identity between installs as text (Settings ▸ Encryption ▸ Copy key… /
//! Paste key…).
//!
//! The export is `rustymatter-key-v1:` followed by the standard base64 of the identity blob
//! ([`Identity::to_blob`], including earlier keys kept for reading old messages). Import also
//! takes the bare blob (JSON) and the blob as hex, which is how macOS's
//! `security find-generic-password -w` prints an item whose data it doesn't treat as text.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use zeroize::Zeroizing;

use crate::{Error, Identity, Result};

/// Prefix of an exported key.
pub const PREFIX: &str = "rustymatter-key-v1:";

/// The identity as one line of text. Contains private keys.
pub fn export(identity: &Identity) -> Zeroizing<String> {
    let blob = Zeroizing::new(identity.to_blob());
    let mut out = Zeroizing::new(String::with_capacity(PREFIX.len() + blob.len() * 4 / 3 + 4));
    out.push_str(PREFIX);
    STANDARD.encode_string(&*blob, &mut out);
    out
}

fn not_a_key() -> Error {
    Error::Malformed("not an encryption key".into())
}

fn unhex(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    let mut out = Zeroizing::new(Vec::with_capacity(bytes.len() / 2));
    for pair in bytes.chunks(2) {
        out.push(digit(pair[0])? << 4 | digit(pair[1])?);
    }
    Some(out)
}

/// Parses pasted key text: an [`export`], the bare identity blob, or the blob as hex.
/// Never puts the text in the error.
pub fn import(text: &str) -> Result<Identity> {
    let text = text.trim();
    if text.starts_with('{') {
        return Identity::from_blob(text.as_bytes()).map_err(|_| not_a_key());
    }
    // Line breaks a mail or chat client may have added do not matter.
    let compact: Zeroizing<String> = Zeroizing::new(text.chars().filter(|c| !c.is_whitespace()).collect());
    let blob = if let Some(b64) = compact.strip_prefix(PREFIX) {
        Zeroizing::new(STANDARD.decode(b64).map_err(|_| not_a_key())?)
    } else {
        unhex(&compact).ok_or_else(not_a_key)?
    };
    Identity::from_blob(&blob).map_err(|_| not_a_key())
}
