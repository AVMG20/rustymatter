//! Wire constants of the interoperable E2EE format (`docs/e2ee-format.md`).
//!
//! These are the format's field names, domain strings and fixed texts exactly as other clients
//! of the format put them on the wire. They carry the format's original name and must stay
//! byte-for-byte as they are: changing any of them breaks encrypted chat with those clients.

/// Protocol id; also the signing domain of an envelope.
pub const PROTOCOL: &str = "swiftymost-e2ee-v1";
/// HKDF info of the message key wrap.
pub const MESSAGE_KEY_INFO: &[u8] = b"swiftymost-e2ee-v1 message key";
/// HPKE info of a key transfer.
pub const TRANSFER_INFO: &[u8] = b"swiftymost-e2ee-v1 key transfer";
/// Domain of the key transfer confirmation code (with its trailing newline).
pub const TRANSFER_CODE_DOMAIN: &str = "swiftymost-transfer-v1\n";
/// Domain of the safety number.
pub const SAFETY_DOMAIN: &str = "swiftymost-safety-v1";

/// Post prop holding the envelope, and user prop holding the published devices.
pub const PROP_ENCRYPTED: &str = "swiftymost_encrypted";
/// User prop: a pending "send my keys to this new device" request.
pub const PROP_KEY_REQUEST: &str = "swiftymost_key_request";
/// User prop: the answer to a key request.
pub const PROP_KEY_TRANSFER: &str = "swiftymost_key_transfer";

/// The `message` of an encrypted post, shown by clients that cannot decrypt. Other clients
/// write and expect exactly this text (also on edits).
pub const PLACEHOLDER: &str = "🔒 Encrypted message. Open it in Swiftymost to read it.";
/// The upload file name of every encrypted attachment.
pub const ENCRYPTED_FILE_NAME: &str = "Encrypted file";
