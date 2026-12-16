//! Minimal RFC 9180 HPKE, base mode, single-shot, for the one suite the E2EE format uses:
//! `CryptoKit.HPKE.Ciphersuite.Curve25519_SHA256_ChachaPoly`
//! = DHKEM(X25519, HKDF-SHA256) / HKDF-SHA256 / ChaCha20-Poly1305.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Length of the encapsulated key (an X25519 public key).
pub const ENC_LEN: usize = 32;

const KEM_SUITE: &[u8] = b"KEM\x00\x20";
const HPKE_SUITE: &[u8] = b"HPKE\x00\x20\x00\x01\x00\x03";

#[derive(Debug, PartialEq, Eq)]
pub struct HpkeError;

fn labeled_extract(suite: &[u8], salt: &[u8], label: &[u8], ikm: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut input = Zeroizing::new(Vec::with_capacity(
        7 + suite.len() + label.len() + ikm.len(),
    ));
    input.extend_from_slice(b"HPKE-v1");
    input.extend_from_slice(suite);
    input.extend_from_slice(label);
    input.extend_from_slice(ikm);
    let (prk, _) = Hkdf::<Sha256>::extract(Some(salt), &input);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&prk);
    out
}

fn labeled_expand(suite: &[u8], prk: &[u8; 32], label: &[u8], info: &[u8], out: &mut [u8]) {
    let mut full = Vec::with_capacity(9 + suite.len() + label.len() + info.len());
    full.extend_from_slice(&(out.len() as u16).to_be_bytes());
    full.extend_from_slice(b"HPKE-v1");
    full.extend_from_slice(suite);
    full.extend_from_slice(label);
    full.extend_from_slice(info);
    Hkdf::<Sha256>::from_prk(prk)
        .expect("prk is 32 bytes")
        .expand(&full, out)
        .expect("output length is valid for HKDF-SHA256");
}

/// DHKEM ExtractAndExpand + the HPKE key schedule (mode_base). Returns (key, base_nonce).
fn schedule(
    dh: &[u8; 32],
    enc: &[u8; 32],
    pk_r: &[u8; 32],
    info: &[u8],
) -> (Zeroizing<[u8; 32]>, [u8; 12]) {
    let eae_prk = labeled_extract(KEM_SUITE, b"", b"eae_prk", dh);
    let mut kem_context = [0u8; 64];
    kem_context[..32].copy_from_slice(enc);
    kem_context[32..].copy_from_slice(pk_r);
    let mut shared = Zeroizing::new([0u8; 32]);
    labeled_expand(
        KEM_SUITE,
        &eae_prk,
        b"shared_secret",
        &kem_context,
        &mut shared[..],
    );

    let psk_id_hash = labeled_extract(HPKE_SUITE, b"", b"psk_id_hash", b"");
    let info_hash = labeled_extract(HPKE_SUITE, b"", b"info_hash", info);
    let mut ks_context = [0u8; 65];
    ks_context[1..33].copy_from_slice(&psk_id_hash[..]);
    ks_context[33..].copy_from_slice(&info_hash[..]);
    let secret = labeled_extract(HPKE_SUITE, &shared[..], b"secret", b"");
    let mut key = Zeroizing::new([0u8; 32]);
    labeled_expand(HPKE_SUITE, &secret, b"key", &ks_context, &mut key[..]);
    let mut nonce = [0u8; 12];
    labeled_expand(HPKE_SUITE, &secret, b"base_nonce", &ks_context, &mut nonce);
    (key, nonce)
}

/// Seals `plaintext` to `recipient` with a caller-supplied ephemeral key (deterministic; used by tests).
pub fn seal_with(
    ephemeral: &StaticSecret,
    recipient: &[u8; 32],
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; ENC_LEN], Vec<u8>), HpkeError> {
    let enc = PublicKey::from(ephemeral).to_bytes();
    let dh = ephemeral.diffie_hellman(&PublicKey::from(*recipient));
    if !dh.was_contributory() {
        return Err(HpkeError);
    }
    let (key, nonce) = schedule(dh.as_bytes(), &enc, recipient, info);
    let ct = ChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| HpkeError)?;
    Ok((enc, ct))
}

/// Single-shot HPKE seal (first message of a fresh sender context). Returns (encapsulated key, ciphertext).
pub fn seal(
    recipient: &[u8; 32],
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; ENC_LEN], Vec<u8>), HpkeError> {
    let ephemeral = StaticSecret::random_from_rng(rand::rngs::OsRng);
    seal_with(&ephemeral, recipient, info, aad, plaintext)
}

/// Single-shot HPKE open (first message of a fresh recipient context).
pub fn open(
    recipient: &StaticSecret,
    enc: &[u8; ENC_LEN],
    info: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, HpkeError> {
    let dh = recipient.diffie_hellman(&PublicKey::from(*enc));
    if !dh.was_contributory() {
        return Err(HpkeError);
    }
    let pk_r = PublicKey::from(recipient).to_bytes();
    let (key, nonce) = schedule(dh.as_bytes(), enc, &pk_r, info);
    ChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| HpkeError)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h32(s: &str) -> [u8; 32] {
        hex::decode(s).unwrap().try_into().unwrap()
    }

    /// RFC 9180 appendix A.2.1: DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20Poly1305, base mode, seq 0.
    #[test]
    fn rfc9180_a2_1() {
        let info = hex::decode("4f6465206f6e2061204772656369616e2055726e").unwrap();
        let sk_e = StaticSecret::from(h32(
            "f4ec9b33b792c372c1d2c2063507b684ef925b8c75a42dbcbf57d63ccd381600",
        ));
        let sk_r = StaticSecret::from(h32(
            "8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb",
        ));
        let pk_r = h32("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a");
        let aad = hex::decode("436f756e742d30").unwrap();
        let pt = hex::decode("4265617574792069732074727574682c20747275746820626561757479").unwrap();
        assert_eq!(PublicKey::from(&sk_r).to_bytes(), pk_r);
        let (enc, ct) = seal_with(&sk_e, &pk_r, &info, &aad, &pt).unwrap();
        assert_eq!(
            hex::encode(enc),
            "1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a"
        );
        assert_eq!(
            hex::encode(&ct),
            "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db21993c62ce81883d2dd1b51a28"
        );
        assert_eq!(&open(&sk_r, &enc, &info, &aad, &ct).unwrap()[..], &pt[..]);
        assert!(open(&sk_r, &enc, &info, b"x", &ct).is_err());
    }
}
