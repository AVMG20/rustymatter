use super::*;
use crate::pins::{PinStatus, PinStore};
use crate::transfer::{
    KeyRequest, KeyTransfer, RequestKey, open_transfer, seal_transfer, transfer_code,
};

const VECTORS: &str = include_str!("../tests/cryptokit_vectors.json");

fn vector(name: &str) -> String {
    let all: BTreeMap<String, String> = serde_json::from_str(VECTORS).unwrap();
    all[name].clone()
}

fn ctx<'a>(channel_id: &'a str, user_id: &'a str, root_id: &'a str) -> PostContext<'a> {
    PostContext {
        channel_id,
        user_id,
        root_id,
    }
}

#[test]
fn wire_constants_are_the_formats() {
    // Byte-for-byte what other clients of the format send and expect.
    assert_eq!(
        PLACEHOLDER,
        "\u{1F512} Encrypted message. Open it in Swiftymost to read it."
    );
    assert_eq!(PROP_ENCRYPTED, "swiftymost_encrypted");
    assert_eq!(PROP_KEY_REQUEST, "swiftymost_key_request");
    assert_eq!(PROP_KEY_TRANSFER, "swiftymost_key_transfer");
    assert_eq!(wire::PROTOCOL, "swiftymost-e2ee-v1");
    assert_eq!(wire::MESSAGE_KEY_INFO, b"swiftymost-e2ee-v1 message key");
    assert_eq!(wire::TRANSFER_INFO, b"swiftymost-e2ee-v1 key transfer");
    assert_eq!(wire::TRANSFER_CODE_DOMAIN, "swiftymost-transfer-v1\n");
    assert_eq!(wire::SAFETY_DOMAIN, "swiftymost-safety-v1");
    assert_eq!(ENCRYPTED_FILE_NAME, "Encrypted file");
    assert_eq!(keychain::account("https://chat.example", "me"), "https://chat.example|me");
    assert_eq!(keychain::SERVICE, "Rustymatter.e2ee-device");
}

#[test]
fn generated_identity_shape() {
    let me = Identity::generate();
    let key = me.device_key();
    assert_eq!(key.id.len(), 22);
    assert_eq!(URL_SAFE_NO_PAD.decode(&key.id).unwrap().len(), 16);
    assert_ne!(key.id, Identity::generate().device_key().id);
}

#[test]
fn debug_does_not_leak_secrets() {
    let me = Identity::generate();
    let blob = String::from_utf8(me.to_blob()).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&blob).unwrap();
    let debug = format!("{me:?}");
    assert!(!debug.contains(stored["kx"].as_str().unwrap()));
    assert!(!debug.contains(stored["sk"].as_str().unwrap()));
    assert!(debug.contains(&me.device_key().id));
}

#[test]
fn blob_round_trip_keeps_keys_and_history() {
    let old = Identity::generate();
    let new = Identity::generate();
    let old_key = old.device_key();
    let merged = old.adopting(new.clone());
    assert_eq!(merged.device_key(), new.device_key());
    assert_eq!(merged.previous().len(), 1);

    let blob = merged.to_blob();
    let value: serde_json::Value = serde_json::from_slice(&blob).unwrap();
    // Sorted: in the app build serde_json's `preserve_order` is on (via gpui), so map order varies.
    let mut keys = value.as_object().unwrap().keys().collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, ["id", "kx", "previous", "sk"]);
    let back = Identity::from_blob(&blob).unwrap();
    assert_eq!(back.device_key(), new.device_key());
    assert_eq!(back.previous()[0].device_key(), old_key);

    // Without history there is no `previous` key at all.
    let plain: serde_json::Value = serde_json::from_slice(&new.to_blob()).unwrap();
    assert!(plain.get("previous").is_none());
    assert!(Identity::from_blob(b"{}").is_err());
    assert!(Identity::from_blob(br#"{"id":"x","kx":"AAAA","sk":"AAAA"}"#).is_err());
}

#[test]
fn seal_open_round_trip() {
    let alice = Identity::generate();
    let bob = Identity::generate();
    let carol = Identity::generate();
    let c = ctx("channel", "alice", "");
    let json = seal(
        "hi 👋",
        &[],
        &c,
        &[bob.device_key(), carol.device_key()],
        &alice,
    )
    .unwrap();

    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["v"], 1);
    assert_eq!(
        value["r"].as_object().unwrap().len(),
        3,
        "bob, carol and the sender itself"
    );
    for wrap in value["r"].as_object().unwrap().values() {
        assert_eq!(unb64(wrap.as_str().unwrap()).unwrap().len(), 80);
    }
    assert_eq!(unb64(value["s"].as_str().unwrap()).unwrap().len(), 64);
    // {"t":"hi 👋"} is 15 bytes; no "f" key without files.
    assert_eq!(
        unb64(value["c"].as_str().unwrap()).unwrap().len(),
        12 + 15 + 16
    );

    for reader in [&alice, &bob, &carol] {
        let opened = open(&json, &c, reader).unwrap();
        assert_eq!(opened.text, "hi 👋");
        assert!(opened.files.is_empty());
        assert_eq!(opened.sender, alice.device_key());
    }
    assert_eq!(peek_sender(&json).unwrap(), alice.device_key());
    assert_eq!(peek_recipients(&json).unwrap().len(), 3);
    assert_eq!(
        open(&json, &c, &Identity::generate()),
        Err(Error::NotForThisDevice)
    );
}

#[test]
fn context_is_bound() {
    let alice = Identity::generate();
    let bob = Identity::generate();
    let c = ctx("channel", "alice", "root");
    let json = seal("x", &[], &c, &[bob.device_key()], &alice).unwrap();
    assert!(open(&json, &c, &bob).is_ok());
    assert_eq!(
        open(&json, &ctx("other", "alice", "root"), &bob),
        Err(Error::BadSignature)
    );
    assert_eq!(
        open(&json, &ctx("channel", "mallory", "root"), &bob),
        Err(Error::BadSignature)
    );
    assert_eq!(
        open(&json, &ctx("channel", "alice", ""), &bob),
        Err(Error::BadSignature)
    );
}

#[test]
fn tampering_is_detected() {
    let alice = Identity::generate();
    let bob = Identity::generate();
    let mallory = Identity::generate();
    let c = ctx("channel", "alice", "");
    let json = seal("x", &[], &c, &[bob.device_key()], &alice).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();

    // Swapping the sender key.
    let mut forged = original.clone();
    forged["from"] = serde_json::to_value(mallory.device_key()).unwrap();
    assert_eq!(
        open(&forged.to_string(), &c, &bob),
        Err(Error::BadSignature)
    );

    // Dropping a recipient or changing the ciphertext breaks the signature.
    let mut forged = original.clone();
    forged["r"]
        .as_object_mut()
        .unwrap()
        .remove(alice.device_id());
    assert_eq!(
        open(&forged.to_string(), &c, &bob),
        Err(Error::BadSignature)
    );
    let mut forged = original.clone();
    forged["c"] = b64(&[0u8; 40]).into();
    assert_eq!(
        open(&forged.to_string(), &c, &bob),
        Err(Error::BadSignature)
    );

    // A validly signed envelope from someone else does not pass a pin.
    let theirs = seal("x", &[], &c, &[bob.device_key()], &mallory).unwrap();
    assert!(open(&theirs, &c, &bob).is_ok());
    assert_eq!(
        open_pinned(&theirs, &c, &bob, Some(&alice.device_key())),
        Err(Error::BadSignature)
    );
    assert!(open_pinned(&json, &c, &bob, Some(&alice.device_key())).is_ok());

    assert!(matches!(
        open("not json", &c, &bob),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn edit_envelope_reseals_with_fresh_key_and_keeps_files() {
    let alice = Identity::generate();
    let bob = Identity::generate();
    let (cipher, mut meta) = seal_file(b"attachment bytes", "a.txt", "text/plain").unwrap();
    meta.id = "file1".into();
    // A thread reply, so the root binding is exercised too.
    let c = ctx("channel", "alice", "root");
    let old = seal(
        "first",
        std::slice::from_ref(&meta),
        &c,
        &[bob.device_key()],
        &alice,
    )
    .unwrap();

    // Bob got a second device since the original was sent: the edit goes to the devices
    // known now, not to the old envelope's recipient list.
    let bob2 = Identity::generate();
    let edited = seal_edit(
        &old,
        "second",
        &c,
        &[bob.device_key(), bob2.device_key()],
        &alice,
    )
    .unwrap();

    let old_v: serde_json::Value = serde_json::from_str(&old).unwrap();
    let new_v: serde_json::Value = serde_json::from_str(&edited).unwrap();
    assert_eq!(new_v["v"], 1);
    assert_eq!(new_v["from"], old_v["from"], "same sending device");
    assert_ne!(new_v["c"], old_v["c"]);
    assert_ne!(new_v["s"], old_v["s"]);
    let old_r = old_v["r"].as_object().unwrap();
    let new_r = new_v["r"].as_object().unwrap();
    assert_eq!(new_r.len(), 3, "alice, bob and bob's new device");
    for (id, wrap) in old_r {
        assert_ne!(&new_r[id], wrap, "fresh message key, so every wrap is new");
    }

    for reader in [&alice, &bob, &bob2] {
        let opened = open(&edited, &c, reader).unwrap();
        assert_eq!(opened.text, "second");
        assert_eq!(opened.files, vec![meta.clone()], "attachments and their keys carry over");
        assert_eq!(open_file(&cipher, &opened.files[0]).unwrap(), b"attachment bytes");
    }
    // Still bound to the post's channel, author and thread.
    assert_eq!(open(&edited, &ctx("channel", "alice", ""), &bob), Err(Error::BadSignature));
    assert_eq!(open(&edited, &ctx("channel", "bob", "root"), &bob), Err(Error::BadSignature));
    // The new device cannot read the original.
    assert_eq!(open(&old, &c, &bob2), Err(Error::NotForThisDevice));
}

#[test]
fn edit_envelope_needs_a_readable_original() {
    let alice = Identity::generate();
    let bob = Identity::generate();
    let c = ctx("channel", "alice", "");
    // Sealed by bob for bob only: alice's device is not a recipient.
    let foreign = seal("x", &[], &c, &[], &bob);
    let foreign = foreign.unwrap();
    assert_eq!(
        seal_edit(&foreign, "y", &c, &[bob.device_key()], &alice),
        Err(Error::NotForThisDevice)
    );
    // Wrong context (another channel): the signature check refuses it.
    let mine = seal("x", &[], &c, &[bob.device_key()], &alice).unwrap();
    assert_eq!(
        seal_edit(&mine, "y", &ctx("other", "alice", ""), &[bob.device_key()], &alice),
        Err(Error::BadSignature)
    );
}

#[test]
fn previous_identity_still_reads() {
    let alice = Identity::generate();
    let old_bob = Identity::generate();
    let c = ctx("channel", "alice", "");
    let json = seal("old", &[], &c, &[old_bob.device_key()], &alice).unwrap();
    let bob = old_bob.adopting(Identity::generate());
    assert_eq!(open(&json, &c, &bob).unwrap().text, "old");
}

#[test]
fn files_round_trip() {
    let data = vec![7u8; 5000];
    let (sealed, mut meta) = seal_file(&data, "photo.png", "image/png").unwrap();
    assert_eq!(sealed.len(), data.len() + 28);
    assert_eq!(meta.size, 5000);
    assert_eq!(unb64(&meta.key).unwrap().len(), 32);
    assert_eq!(open_file(&sealed, &meta).unwrap(), data);
    let mut broken = sealed.clone();
    broken[100] ^= 1;
    assert_eq!(open_file(&broken, &meta), Err(Error::Undecryptable));
    assert_eq!(open_file(&sealed[..20], &meta), Err(Error::Undecryptable));

    meta.id = "fileid".into();
    meta.w = Some(640);
    meta.h = Some(480);
    let alice = Identity::generate();
    let bob = Identity::generate();
    let c = ctx("channel", "alice", "");
    let json = seal(
        "",
        std::slice::from_ref(&meta),
        &c,
        &[bob.device_key()],
        &alice,
    )
    .unwrap();
    let opened = open(&json, &c, &bob).unwrap();
    assert_eq!(opened.files, vec![meta.clone()]);
    assert_eq!(open_file(&sealed, &opened.files[0]).unwrap(), data);

    let (_, no_mime) = seal_file(b"x", "x", "").unwrap();
    assert!(!serde_json::to_string(&no_mime).unwrap().contains("mime"));
}

#[test]
fn opens_cryptokit_envelopes() {
    let bob = Identity::from_blob(vector("bob_blob").as_bytes()).unwrap();
    let alice = Identity::from_blob(vector("alice_blob").as_bytes()).unwrap();
    let alice_pub: DeviceKey = serde_json::from_str(&vector("alice_pub")).unwrap();
    let bob_pub: DeviceKey = serde_json::from_str(&vector("bob_pub")).unwrap();
    // Public keys derived from the raw private keys match CryptoKit's.
    assert_eq!(alice.device_key(), alice_pub);
    assert_eq!(bob.device_key(), bob_pub);

    let plain = vector("env_plain");
    for reader in [&alice, &bob] {
        let opened = open(&plain, &ctx("chan1", "alice_user", ""), reader).unwrap();
        assert_eq!(opened.text, "abc");
        assert_eq!(opened.sender, alice_pub);
    }
    assert_eq!(
        open(&plain, &ctx("chan1", "alice_user", "root1"), &bob),
        Err(Error::BadSignature)
    );

    let threaded = vector("env_thread_file");
    let opened = open(&threaded, &ctx("chan1", "alice_user", "root1"), &bob).unwrap();
    assert_eq!(opened.text, "Hallo Bob \u{1F44B} / test");
    assert_eq!(opened.files.len(), 1);
    let file = &opened.files[0];
    assert_eq!(
        (file.name.as_str(), file.mime.as_deref(), file.w, file.h),
        ("note.txt", Some("text/plain"), None, None)
    );
    let sealed = unb64(&vector("file_sealed")).unwrap();
    assert_eq!(
        open_file(&sealed, file).unwrap(),
        unb64(&vector("file_plain")).unwrap()
    );
    assert_eq!(file.size as usize + 28, sealed.len());
}

#[test]
fn opens_cryptokit_transfer() {
    let secret: [u8; 32] = unb64(&vector("request_secret"))
        .unwrap()
        .try_into()
        .unwrap();
    let key = RequestKey::from_secret_bytes(secret);
    let transfer = KeyTransfer::parse(&vector("transfer")).unwrap();
    assert_eq!(transfer.to, key.public_base64());
    let identity = open_transfer(&transfer, &key).unwrap();
    let alice_pub: DeviceKey = serde_json::from_str(&vector("alice_pub")).unwrap();
    assert_eq!(identity.device_key(), alice_pub);
}

#[test]
fn transfer_round_trip() {
    let old = Identity::generate();
    let me = old.adopting(Identity::generate());
    let key = RequestKey::generate();
    let request = key.request("Test Mac", 1_700_000_000.5);
    let parsed = KeyRequest::parse(&request.to_json()).unwrap();
    assert_eq!(parsed, request);
    assert!(request.to_json().contains("\"pub\":"));

    let transfer = seal_transfer(&me, &parsed.public).unwrap();
    assert_eq!(unb64(&transfer.enc).unwrap().len(), 32);
    let got = open_transfer(&KeyTransfer::parse(&transfer.to_json()).unwrap(), &key).unwrap();
    assert_eq!(got.device_key(), me.device_key());
    assert_eq!(got.previous().len(), 1);

    assert_eq!(
        open_transfer(&transfer, &RequestKey::generate()).err(),
        Some(Error::Undecryptable)
    );
    let mut redirected = transfer.clone();
    redirected.to = RequestKey::generate().public_base64();
    assert_eq!(
        open_transfer(&redirected, &key).err(),
        Some(Error::Undecryptable)
    );
    assert!(seal_transfer(&me, "not base64").is_err());
}

#[test]
fn transfer_code_shape() {
    let code = transfer_code("aq1UwGnFQmyaD67g5SehErxZwSwH0tDkViDDybqqm1M=");
    let groups: Vec<&str> = code.split(' ').collect();
    assert_eq!(groups.len(), 4);
    assert!(
        groups
            .iter()
            .all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit()))
    );
    assert_eq!(
        code,
        transfer_code("aq1UwGnFQmyaD67g5SehErxZwSwH0tDkViDDybqqm1M=")
    );
    assert_ne!(
        code,
        transfer_code("bq1UwGnFQmyaD67g5SehErxZwSwH0tDkViDDybqqm1M=")
    );
}

fn device(id: &str, kx: u8, sk: u8) -> DeviceKey {
    DeviceKey {
        id: id.into(),
        kx: [kx; 32],
        sk: [sk; 32],
    }
}

#[test]
fn device_key_json() {
    let key = device("abc", 1, 2);
    let json = serde_json::to_string(&key).unwrap();
    assert_eq!(
        json,
        r#"{"id":"abc","kx":"AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=","sk":"AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI="}"#
    );
    assert_eq!(serde_json::from_str::<DeviceKey>(&json).unwrap(), key);
    // Foundation escapes "/" as "\/"; that must parse.
    let published = Published::parse(
        r#"{"v":1,"devices":[{"kx":"K9ePCMclkcDG4Q9\/RthdW0i4c\/uxVdAnOVIZRcvi4wg=","sk":"EqTBt3XvvOVqcNT6T5qMvFL0yvBDy1tdOu6JxK8zf0Q=","id":"LtDpj-GuPw2Aa8omHIisKg"}]}"#,
    )
    .unwrap();
    assert_eq!(published.v, 1);
    assert_eq!(published.devices[0].id, "LtDpj-GuPw2Aa8omHIisKg");
    assert_eq!(Published::parse(&published.to_json()).unwrap(), published);
    assert!(Published::parse(r#"{"v":1,"devices":[{"id":"x","kx":"AAAA","sk":"AAAA"}]}"#).is_err());
    let more = published.clone().with_device(key.clone()).with_device(key);
    assert_eq!(more.devices.len(), 2);
}

#[test]
fn fingerprint_is_order_independent() {
    let a = device("a", 1, 2);
    let b = device("b", 3, 4);
    let fp = fingerprint(&[a.clone(), b.clone()]);
    assert_eq!(fp.len(), 64);
    assert!(
        fp.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_eq!(fp, fingerprint(&[b.clone(), a.clone()]));
    assert_ne!(fp, fingerprint(&[a]));
    // Known answer: sha256("a <sk> <kx>") with sk = 32x02, kx = 32x01.
    let line = format!("a {} {}", b64(&[2u8; 32]), b64(&[1u8; 32]));
    let expect: String = Sha256::digest(line.as_bytes())
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    assert_eq!(fingerprint(&[device("a", 1, 2)]), expect);
}

#[test]
fn safety_number_is_symmetric() {
    let a = [device("a", 1, 2)];
    let b = [device("b", 3, 4), device("c", 5, 6)];
    let n = safety_number(("user_a", &a), ("user_b", &b));
    assert_eq!(n.len(), 12);
    assert!(
        n.iter()
            .all(|g| g.len() == 5 && g.bytes().all(|c| c.is_ascii_digit()))
    );
    assert_eq!(n, safety_number(("user_b", &b), ("user_a", &a)));
    assert_ne!(n, safety_number(("user_a", &a), ("user_b", &b[..1])));
    // The first half only depends on the smaller user id and their keys (not device ids).
    let renamed = [device("zzz", 1, 2)];
    assert_eq!(
        n[..6],
        safety_number(("user_a", &renamed), ("user_c", &a))[..6]
    );
    // Known answer for one half.
    let text = format!(
        "swiftymost-safety-v1\nuser_a\n{} {}",
        b64(&[2u8; 32]),
        b64(&[1u8; 32])
    );
    let digest = Sha256::digest(text.as_bytes());
    let first = u64::from_be_bytes([
        0, 0, 0, digest[0], digest[1], digest[2], digest[3], digest[4],
    ]) % 100_000;
    assert_eq!(n[0], format!("{first:05}"));
}

#[test]
fn pins_follow_the_format_rules() {
    let mut store = PinStore::new();
    let a = device("a", 1, 2);
    let b = device("b", 3, 4);
    assert_eq!(store.check("u", std::slice::from_ref(&a)), PinStatus::New);
    assert!(store.pin("u", &a));
    assert_eq!(store.check("u", std::slice::from_ref(&a)), PinStatus::Same);
    // A new device id of a known user is accepted (and pinned on use).
    assert_eq!(store.check("u", &[a.clone(), b.clone()]), PinStatus::New);
    assert!(store.pin_all("u", "Uma", &[a.clone(), b.clone()]).is_ok());
    assert_eq!(store.devices_of("u").len(), 2);
    assert!(store.devices_of("uu").is_empty());
    // The same id with other keys is refused, and nothing gets pinned.
    let evil = device("a", 9, 9);
    let c = device("c", 5, 6);
    assert_eq!(
        store.check("u", &[c.clone(), evil.clone()]),
        PinStatus::Changed
    );
    assert!(!store.pin("u", &evil));
    assert_eq!(
        store.pin_all("u", "Uma", &[c.clone(), evil.clone()]),
        Err(Error::KeysChanged("Uma".into()))
    );
    assert_eq!(
        Error::KeysChanged("Uma".into()).to_string(),
        "Uma's encryption keys changed. Rustymatter won't use the new keys."
    );
    assert!(store.pinned("u", "c").is_none());
    // Pins are per user.
    assert_eq!(
        store.check("other", std::slice::from_ref(&evil)),
        PinStatus::New
    );

    store.set_verified("u", &[a.clone(), b.clone()], true);
    assert!(store.is_verified("u", &[b.clone(), a.clone()]));
    assert!(!store.is_verified("u", std::slice::from_ref(&a)));
    assert!(!store.is_verified("nobody", std::slice::from_ref(&a)));

    let whole: PinStore = serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
    assert_eq!(whole, store);

    store.repin("u", &evil);
    assert_eq!(store.check_device("u", &evil), PinStatus::Same);
    store.forget("u");
    assert!(store.pins.is_empty() && store.verified.is_empty());
}

#[test]
fn key_export_round_trip() {
    use crate::keyexport::{PREFIX, export, import};
    let old = Identity::generate();
    let me = old.clone().adopting(Identity::generate());
    let text = export(&me);
    assert!(text.starts_with(PREFIX));
    assert!(!text.contains('\n'));
    let back = import(&text).unwrap();
    assert_eq!(back.device_key(), me.device_key());
    assert_eq!(back.previous()[0].device_key(), old.device_key());
    // Wrapped across lines by a mail client.
    let wrapped: String = text.chars().enumerate().flat_map(|(i, c)| if i % 40 == 39 { vec![c, '\n'] } else { vec![c] }).collect();
    assert_eq!(import(&format!("  {wrapped}\n")).unwrap().device_key(), me.device_key());

    // The bare blob, as `security find-generic-password -w` prints a text item.
    let blob = String::from_utf8(me.to_blob()).unwrap();
    assert_eq!(import(&format!("{blob}\n")).unwrap().device_key(), me.device_key());
    // The blob as hex, as it prints data it doesn't consider text.
    let hex: String = me.to_blob().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(import(&hex).unwrap().device_key(), me.device_key());
    assert_eq!(import(&hex.to_uppercase()).unwrap().device_key(), me.device_key());
    // The test vectors' blobs (written by the CryptoKit implementation) import too.
    assert!(import(&vector("bob_blob")).is_ok());

    for bad in ["", "hello", "{}", "abc", "rustymatter-key-v1:!!", "rustymatter-key-v1:e30=", "zz"] {
        let err = import(bad).unwrap_err();
        assert_eq!(err, Error::Malformed("not an encryption key".into()));
    }
    // Errors never echo the input.
    let err = import(&format!("{}!", *text)).map(|_| ()).unwrap_err().to_string();
    assert!(!err.contains(&text[PREFIX.len()..PREFIX.len() + 16]));
}
