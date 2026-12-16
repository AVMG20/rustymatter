//! Opt-in end-to-end test of the E2EE engine against the local Docker Mattermost
//! (`scripts/dev-server.sh`), with freshly generated test identities in a temp dir — never the
//! Keychain, never a real server:
//!
//! ```sh
//! RUSTYMATTER_E2EE_DEV_LIVE=1 cargo test --bin rustymatter e2ee::live_tests -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Covers: publishing, DM seal → open both ways, thread replies, encrypted attachments, edits,
//! own messages, TOFU pins and refusing changed keys, safety numbers, key transfer between two
//! "Macs" of the same user, and the "keep separate keys" path.

use std::path::PathBuf;
use std::sync::Arc;

use mm_api::models::Post;
use rustymatter_crypto::{PLACEHOLDER, PROP_ENCRYPTED};
use serde_json::json;

use super::engine::{Engine, Setup};
use super::storage::FileStorage;
use crate::session::{NewPost, PostCipher as _, Revealed, UploadSource};

const URL: &str = "http://127.0.0.1:8065";
const PASSWORD: &str = "Rustymatter-1"; // the local test server's documented test password

fn login(user: &str) -> (mm_api::Client, String) {
    let client = mm_api::Client::new(URL);
    let res = client.login(user, PASSWORD, "", "").expect("dev server login");
    let me = res.user.id.clone();
    (client.with_token(crate::session::SecretToken::new(&res.token)), me)
}

/// Removes published devices and pending transfers from a test user's profile.
fn clear_profile(client: &mm_api::Client) {
    let me = client.me().unwrap();
    let mut props: std::collections::BTreeMap<String, String> = me.props.into_iter().collect();
    for key in [PROP_ENCRYPTED, rustymatter_crypto::PROP_KEY_REQUEST, rustymatter_crypto::PROP_KEY_TRANSFER] {
        props.remove(key);
    }
    client.patch_me(&json!({ "props": props })).unwrap();
}

fn engine(client: &mm_api::Client, me: &str, dir: &PathBuf) -> Arc<Engine> {
    Arc::new(Engine::new(client.clone(), URL, me, Box::new(FileStorage::new(URL, me, dir))))
}

fn send(engine: &Engine, client: &mm_api::Client, new: NewPost, files: &[UploadSource]) -> Post {
    let sealed = engine.prepare(new, files).expect("prepare");
    let post = Post {
        channel_id: sealed.channel_id,
        root_id: sealed.root_id,
        message: sealed.message,
        file_ids: sealed.file_ids,
        props: sealed.props,
        ..Post::default()
    };
    client.create_post(&post).expect("create post")
}

fn text(revealed: Option<Revealed>) -> (String, usize) {
    match revealed {
        Some(Revealed::Text { text, files, .. }) => (text, files.len()),
        other => panic!("not revealed: {other:?}"),
    }
}

#[test]
#[ignore = "needs the local dev server; set RUSTYMATTER_E2EE_DEV_LIVE=1"]
fn two_test_identities_on_the_dev_server() {
    if std::env::var_os("RUSTYMATTER_E2EE_DEV_LIVE").is_none() {
        eprintln!("skipped: set RUSTYMATTER_E2EE_DEV_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("rustymatter-e2ee-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (ca, a) = login("bruno");
    let (cb, b) = login("dylan");
    clear_profile(&ca);
    clear_profile(&cb);

    // --- set up and publish ------------------------------------------------------------------
    let ea = engine(&ca, &a, &dir.join("a"));
    let eb = engine(&cb, &b, &dir.join("b"));
    assert!(matches!(ea.bootstrap().unwrap(), Setup::Ready { created: true, .. }));
    assert!(matches!(eb.bootstrap().unwrap(), Setup::Ready { created: true, .. }));
    let published = ca.me().unwrap().props.get(PROP_ENCRYPTED).cloned().expect("published");
    assert!(published.contains(&ea.device().unwrap().id));
    // A second bootstrap finds the stored identity and does not rewrite the profile.
    let before = ca.me().unwrap().update_at;
    assert!(matches!(ea.bootstrap().unwrap(), Setup::Ready { created: false, .. }));
    assert_eq!(ca.me().unwrap().update_at, before, "unchanged device list is not republished");
    println!("publish: ok");

    // --- DM both ways, with a file and a thread reply ----------------------------------------
    let dm = ca.create_direct_channel(&a, &b).unwrap();
    let members = vec![a.clone(), b.clone()];
    assert!(ea.should_encrypt(&dm.id, &members) || ea.channel_keys(&members).unknown.len() > 0);
    let png = {
        let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        p.extend_from_slice(&3u32.to_be_bytes());
        p.extend_from_slice(&2u32.to_be_bytes());
        p.extend_from_slice(&[0u8; 64]);
        p
    };
    let file = UploadSource::Bytes { name: "dot.png".into(), mime: "image/png".into(), data: Arc::new(png.clone()) };
    let root = send(
        &ea,
        &ca,
        NewPost { channel_id: dm.id.clone(), message: "hello dylan 🔐".into(), ..Default::default() },
        std::slice::from_ref(&file),
    );
    assert_eq!(root.message, PLACEHOLDER);
    assert_eq!(root.file_ids.len(), 1);
    let info = cb.file_info(&root.file_ids[0]).unwrap();
    assert_eq!(info.name, rustymatter_crypto::ENCRYPTED_FILE_NAME);
    assert_eq!(info.size, png.len() as i64 + 28);

    let seen_by_b = cb.post(&root.id).unwrap();
    assert_eq!(text(eb.reveal(&seen_by_b)), ("hello dylan 🔐".into(), 1));
    let cipher = cb.file_bytes(&root.file_ids[0]).unwrap();
    assert_eq!(eb.open_file(&root.file_ids[0], &cipher).unwrap().unwrap(), png);
    assert_eq!(text(ea.reveal(&ca.post(&root.id).unwrap())).0, "hello dylan 🔐", "own message readable");

    let reply = send(&eb, &cb, NewPost { channel_id: dm.id.clone(), root_id: root.id.clone(), message: "hi bruno".into(), ..Default::default() }, &[]);
    assert_eq!(text(ea.reveal(&ca.post(&reply.id).unwrap())).0, "hi bruno");
    println!("dm + file + thread reply: ok");

    // --- edits (reseal, PUT /posts/{id}/patch) ---------------------------------------------------
    let envelope = ea.seal_edit(&ca.post(&root.id).unwrap(), "hello again 🔐").unwrap();
    let edited = ca.patch_post(&root.id, &json!({ "message": PLACEHOLDER, "props": { PROP_ENCRYPTED: envelope } })).unwrap();
    assert_eq!(edited.message, PLACEHOLDER);
    // `message` is unchanged, so Mattermost leaves `edit_at` at 0 (docs/e2ee-format.md §10).
    assert!(edited.update_at >= root.update_at);
    assert_eq!(edited.file_ids, root.file_ids);
    assert_eq!(text(eb.reveal(&cb.post(&root.id).unwrap())), ("hello again 🔐".into(), 1), "attachment kept");
    assert!(eb.seal_edit(&cb.post(&root.id).unwrap(), "not mine").is_err(), "only own posts");
    let envelope = eb.seal_edit(&cb.post(&reply.id).unwrap(), "hi again").unwrap();
    cb.patch_post(&reply.id, &json!({ "message": PLACEHOLDER, "props": { PROP_ENCRYPTED: envelope } })).unwrap();
    assert_eq!(text(ea.reveal(&ca.post(&reply.id).unwrap())).0, "hi again", "reply stays bound to its thread");
    println!("edits: ok");

    // --- safety numbers ---------------------------------------------------------------------
    let sa = ea.safety_number(&b).unwrap().unwrap();
    let sb = eb.safety_number(&a).unwrap().unwrap();
    assert_eq!(sa, sb);
    assert_eq!(sa.len(), 12);
    eb.set_verified(&a, true).unwrap();
    assert!(eb.is_verified(&a));
    println!("safety number equal on both sides, verify: ok");

    // --- changed keys are refused --------------------------------------------------------------
    let mut forged = ea.device().unwrap();
    forged.kx = rustymatter_crypto::Identity::generate().device_key().kx;
    ca.patch_me(&json!({ "props": { PROP_ENCRYPTED: rustymatter_crypto::Published::new(vec![forged]).to_json() } })).unwrap();
    eb.fetch_devices(&[a.clone()], true).unwrap();
    assert_eq!(eb.channel_keys(&members).changed, vec![a.clone()]);
    assert!(eb.keys_changed(&a));
    let err = eb.prepare(NewPost { channel_id: dm.id.clone(), message: "x".into(), ..Default::default() }, &[]).unwrap_err();
    assert!(err.to_string().contains("keys changed"), "{err}");
    ea.publish().unwrap(); // restore A's real device
    eb.fetch_devices(&[a.clone()], true).unwrap();
    assert!(eb.channel_keys(&members).changed.is_empty());
    println!("changed keys refused: ok");

    // --- key transfer to a second "Mac" of bruno -----------------------------------------------
    let ea2 = engine(&ca, &a, &dir.join("a2"));
    assert!(matches!(ea2.bootstrap().unwrap(), Setup::NeedsChoice { other_devices: 1 }));
    let (key, code) = ea2.request_keys("Test Mac").unwrap();
    let me = ca.me().unwrap();
    let (request, code_seen) = ea.pending_request(&me, None).expect("request visible on the first Mac");
    assert_eq!(code, code_seen);
    assert!(ea2.pending_request(&me, Some(&key.public_base64())).is_none(), "own request not offered");
    ea.approve_request(&request).unwrap();
    assert!(ea2.poll_transfer(&key).unwrap());
    assert_eq!(ea2.device(), ea.device());
    assert_eq!(text(ea2.reveal(&ca.post(&root.id).unwrap())).0, "hello again 🔐");
    let props = ca.me().unwrap().props;
    assert!(!props.contains_key(rustymatter_crypto::PROP_KEY_REQUEST) && !props.contains_key(rustymatter_crypto::PROP_KEY_TRANSFER));
    println!("key transfer: ok");

    // --- Copy key… on the first "Mac", Paste key… into a fresh profile that has its own key ------
    let exported = rustymatter_crypto::keyexport::export(&ea.identity().unwrap());
    let ep = engine(&ca, &a, &dir.join("a-pasted"));
    assert!(matches!(ep.bootstrap().unwrap(), Setup::NeedsChoice { other_devices: 1 }));
    ep.create_identity().unwrap();
    let separate = ep.device().unwrap();
    eb.fetch_devices(&[a.clone()], true).unwrap();
    let to_separate = send(&eb, &cb, NewPost { channel_id: dm.id.clone(), message: "to the separate key".into(), ..Default::default() }, &[]);
    ep.import_identity(rustymatter_crypto::keyexport::import(&exported).unwrap()).unwrap();
    assert_eq!(ep.device(), ea.device());
    let devices = eb.fetch_devices(&[a.clone()], true).unwrap().remove(&a).unwrap();
    assert_eq!(devices, vec![ea.device().unwrap()], "pasted device published, the replaced one removed");
    assert!(!devices.contains(&separate));
    assert_eq!(text(ep.reveal(&ca.post(&root.id).unwrap())).0, "hello again 🔐", "older message to the pasted key");
    assert_eq!(text(ep.reveal(&ca.post(&to_separate.id).unwrap())).0, "to the separate key", "replaced key kept for reading");
    let from_pasted = send(&ep, &ca, NewPost { channel_id: dm.id.clone(), message: "from the pasted key".into(), ..Default::default() }, &[]);
    assert_eq!(text(eb.reveal(&cb.post(&from_pasted.id).unwrap())).0, "from the pasted key");
    let to_pasted = send(&eb, &cb, NewPost { channel_id: dm.id.clone(), message: "back to the pasted key".into(), ..Default::default() }, &[]);
    assert_eq!(text(ep.reveal(&ca.post(&to_pasted.id).unwrap())).0, "back to the pasted key");
    assert_eq!(text(ea.reveal(&ca.post(&to_pasted.id).unwrap())).0, "back to the pasted key", "first profile too");
    // After a restart the pasted key is loaded from storage.
    let restarted = engine(&ca, &a, &dir.join("a-pasted"));
    assert!(matches!(restarted.bootstrap().unwrap(), Setup::Ready { created: false }));
    assert_eq!(restarted.device(), ea.device());
    assert_eq!(text(restarted.reveal(&ca.post(&to_separate.id).unwrap())).0, "to the separate key");
    println!("copy key / paste key: ok");

    // --- separate keys on a third "Mac" ----------------------------------------------------------
    let ea3 = engine(&ca, &a, &dir.join("a3"));
    assert!(matches!(ea3.bootstrap().unwrap(), Setup::NeedsChoice { .. }));
    ea3.create_identity().unwrap();
    let devices = eb.fetch_devices(&[a.clone()], true).unwrap().remove(&a).unwrap();
    assert_eq!(devices.len(), 2);
    let both = send(&eb, &cb, NewPost { channel_id: dm.id.clone(), message: "to both Macs".into(), ..Default::default() }, &[]);
    let fetched = ca.post(&both.id).unwrap();
    assert_eq!(text(ea.reveal(&fetched)).0, "to both Macs");
    assert_eq!(text(ea3.reveal(&fetched)).0, "to both Macs");
    // Lapsed verification: B verified A's single device; now A has two.
    assert!(!eb.is_verified(&a));
    println!("separate keys: ok");

    // --- turning encryption off removes the device ---------------------------------------------
    assert_eq!(ea3.set_enabled(false).unwrap(), Setup::Disabled);
    let devices = eb.fetch_devices(&[a.clone()], true).unwrap().remove(&a).unwrap();
    assert_eq!(devices.len(), 1);
    println!("disable removes this device: ok");

    clear_profile(&ca);
    clear_profile(&cb);
    let _ = std::fs::remove_dir_all(&dir);
}
