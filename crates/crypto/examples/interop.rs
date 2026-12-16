//! Prints messages sealed by this crate with the throwaway identities from
//! `tests/cryptokit_vectors.json`, for `tests/cryptokit/check.swift` to open with CryptoKit.
//!
//! ```sh
//! cargo run -p rustymatter-crypto --example interop > /tmp/interop.json
//! cd crates/crypto/tests/cryptokit && swiftc -O -parse-as-library common.swift check.swift -o /tmp/check && /tmp/check /tmp/interop.json
//! ```

use std::collections::BTreeMap;

use base64::Engine;

use rustymatter_crypto::transfer::{RequestKey, seal_transfer};
use rustymatter_crypto::{DeviceKey, Identity, PostContext, seal, seal_file};

fn main() {
    let vectors: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../tests/cryptokit_vectors.json")).expect("vectors");
    let alice_pub: DeviceKey = serde_json::from_str(&vectors["alice_pub"]).expect("alice");
    let bob = Identity::from_blob(vectors["bob_blob"].as_bytes()).expect("bob");

    let (sealed, mut file) =
        seal_file("file from rust ✓".as_bytes(), "rust.txt", "text/plain").expect("file");
    file.id = "rustfileid".into();
    let ctx = PostContext {
        channel_id: "chan1",
        user_id: "bob_user",
        root_id: "root9",
    };
    let with_file = seal(
        "Hello from Rust 🦀 / \"quoted\"",
        std::slice::from_ref(&file),
        &ctx,
        std::slice::from_ref(&alice_pub),
        &bob,
    )
    .expect("seal");
    let ctx_plain = PostContext {
        channel_id: "chan1",
        user_id: "bob_user",
        root_id: "",
    };
    let plain = seal("plain", &[], &ctx_plain, &[alice_pub], &bob).expect("seal");

    // Key transfer of bob's identity to the request key from the vectors.
    let secret: [u8; 32] = base64_decode(&vectors["request_secret"])
        .try_into()
        .expect("32 bytes");
    let request = RequestKey::from_secret_bytes(secret);
    let transfer = seal_transfer(&bob, &request.public_base64()).expect("transfer");

    let out = serde_json::json!({
        "env_thread_file": with_file,
        "env_plain": plain,
        "file_sealed": base64_encode(&sealed),
        "transfer": transfer.to_json(),
        "transfer_code": rustymatter_crypto::transfer::transfer_code(&request.public_base64()),
        "fingerprint": rustymatter_crypto::fingerprint(&[bob.device_key(), serde_json::from_str(&vectors["alice_pub"]).unwrap()]),
        "safety_number": rustymatter_crypto::safety_number(
            ("bob_user", &[bob.device_key()]),
            ("alice_user", &[serde_json::from_str(&vectors["alice_pub"]).unwrap()]),
        ).join(" "),
    });
    println!("{out}");
}

fn base64_decode(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .expect("base64")
}

fn base64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}
