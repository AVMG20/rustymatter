//! The composer's lock button (DESIGN.md §5.8) and the per-conversation reveal switch.
//!
//! Rules (`docs/e2ee-format.md`, "Which conversations"): only direct and group messages; the
//! choice stored for the conversation (`encryptionChoice`) wins; without one a conversation is
//! encrypted when every member publishes keys, so DMs with people who use the format start
//! encrypted.
//!
//! The lock also decides how encrypted posts are shown: on = decrypted, off = their encrypted
//! form. Decryption keeps running in the background either way, so switching back is instant.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, AppContext as _, Entity, SharedString, Task};
use mm_api::models::{ChannelType, Post};

use super::engine::Engine;
use super::{Status, registry};
use crate::conversation::{EncryptionControl, LockState, SealedEdit};
use crate::session::{NewPost, Session, Sessions, UploadSource};

pub(crate) struct Control;

/// The session that knows `channel_id` (the active one first).
pub(crate) fn session_for_channel(channel_id: &str, cx: &App) -> Option<Entity<Session>> {
    let sessions = cx.try_global::<Sessions>()?;
    let active = sessions.list.get(sessions.active).into_iter();
    active
        .chain(sessions.list.iter())
        .find(|s| s.read(cx).state.channels.contains_key(channel_id))
        .cloned()
}

/// What the lock needs to know about a conversation.
struct Conversation {
    session: Entity<Session>,
    engine: Arc<Engine>,
    server_id: String,
    members: Vec<String>,
}

fn conversation(channel_id: &str, cx: &App) -> Option<Conversation> {
    let session = session_for_channel(channel_id, cx)?;
    let state = &session.read(cx).state;
    let channel = state.channels.get(channel_id)?;
    let members: Vec<String> = match channel.kind {
        ChannelType::Direct => {
            let mut ids: Vec<String> = channel.name.split("__").map(str::to_owned).collect();
            ids.dedup();
            ids
        }
        ChannelType::Group => {
            let mut ids: Vec<String> = state.channel_users.get(channel_id).cloned().unwrap_or_default();
            if !ids.contains(&state.me) {
                ids.push(state.me.clone());
            }
            // Members not loaded yet: no lock rather than a wrong one.
            if ids.len() < 3 {
                return None;
            }
            ids
        }
        _ => return None,
    };
    let server_id = state.server.id.clone();
    let registry = registry(cx)?;
    let account = registry.read(cx).account(&server_id)?;
    if !matches!(account.status, Status::Ready { .. }) || !account.engine.is_ready() {
        return None;
    }
    Some(Conversation { engine: account.engine.clone(), session, server_id, members })
}

fn names(session: &Entity<Session>, ids: &[String], cx: &App) -> String {
    let state = &session.read(cx).state;
    let names: Vec<String> = ids.iter().map(|id| state.display_name(id)).collect();
    match names.as_slice() {
        [] => "Someone".into(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [first, rest @ ..] => format!("{first} and {} others", rest.len()),
    }
}

/// Fetches unknown device lists in the background, once per user, then re-renders.
fn fetch_missing(conv: &Conversation, missing: &[String], cx: &App) {
    let Some(registry) = registry(cx) else { return };
    let busy: HashSet<String> =
        registry.read(cx).account(&conv.server_id).map(|a| a.fetching.clone()).unwrap_or_default();
    let todo: Vec<String> = missing.iter().filter(|id| !busy.contains(*id)).cloned().collect();
    if todo.is_empty() {
        return;
    }
    let engine = conv.engine.clone();
    let server_id = conv.server_id.clone();
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            if let Some(registry) = registry_entity(cx) {
                registry.update(cx, |r, _| {
                    if let Some(a) = r.accounts.iter_mut().find(|a| a.server_id == server_id) {
                        a.fetching.extend(todo.iter().cloned());
                    }
                });
            }
        });
        let ids = todo.clone();
        let result = cx.background_spawn(async move { engine.fetch_devices(&ids, false).map(|_| ()) }).await;
        if let Err(e) = result {
            log::warn!("e2ee: loading encryption keys: {e:#}");
        }
        cx.update(|cx| {
            if let Some(registry) = registry_entity(cx) {
                registry.update(cx, |r, cx| {
                    if let Some(a) = r.accounts.iter_mut().find(|a| a.server_id == server_id) {
                        for id in &todo {
                            a.fetching.remove(id);
                        }
                    }
                    cx.notify();
                });
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn registry_entity(cx: &App) -> Option<Entity<super::Registry>> {
    registry(cx)
}

/// Whether new messages in the conversation get encrypted: stored choice, else everyone has keys.
fn encrypting(conv: &Conversation, channel_id: &str) -> bool {
    conv.engine.choice(channel_id).unwrap_or_else(|| conv.engine.channel_keys(&conv.members).everyone_has_keys())
}

impl EncryptionControl for Control {
    fn state(&self, channel_id: &str, cx: &App) -> LockState {
        let Some(conv) = conversation(channel_id, cx) else { return LockState::Hidden };
        let keys = conv.engine.channel_keys(&conv.members);
        if !keys.unknown.is_empty() {
            fetch_missing(&conv, &keys.unknown, cx);
        }
        let on = encrypting(&conv, channel_id);
        let group = conv.members.len() > 2;
        if !keys.changed.is_empty() {
            let who = names(&conv.session, &keys.changed, cx);
            return LockState::Warning {
                tooltip: format!(
                    "{who}'s encryption keys changed. Compare keys from their profile before sending encrypted messages."
                )
                .into(),
            };
        }
        // Someone without keys: plain by default (no warning, nothing is wrong). Turned on
        // anyway, messages are encrypted to everyone who has keys; the others can't read them.
        if !keys.without_keys.is_empty() {
            let who = names(&conv.session, &keys.without_keys, cx);
            let verb = if keys.without_keys.len() == 1 { "doesn't" } else { "don't" };
            let them = if keys.without_keys.len() == 1 && !group { "they" } else { "those people" };
            return if on {
                LockState::On {
                    tooltip: format!(
                        "Encrypted, but {who} {verb} use end-to-end encryption, so {them} can't read new messages. Click to send unencrypted."
                    )
                    .into(),
                }
            } else {
                LockState::Off {
                    tooltip: format!(
                        "Not encrypted: {who} {verb} use end-to-end encryption. Click to encrypt anyway ({them} won't be able to read it)."
                    )
                    .into(),
                }
            };
        }
        if on {
            let base = if group {
                "End-to-end encrypted: only the people here can read new messages."
            } else {
                "End-to-end encrypted: only the two of you can read new messages."
            };
            let tooltip = if keys.verification_lapsed.is_empty() {
                format!("{base} Click to send unencrypted.")
            } else {
                let who = names(&conv.session, &keys.verification_lapsed, cx);
                format!("{base} {who}: keys changed since you verified them. Compare keys again from their profile.")
            };
            LockState::On { tooltip: tooltip.into() }
        } else {
            LockState::Off {
                tooltip: "New messages are sent as plain text and encrypted messages show as ciphertext. Click to turn encryption on."
                    .into(),
            }
        }
    }

    fn toggle(&self, channel_id: &str, cx: &mut App) {
        let Some(conv) = conversation(channel_id, cx) else { return };
        let next = !encrypting(&conv, channel_id);
        if conv.engine.set_choice(channel_id, next) {
            let engine = conv.engine.clone();
            cx.background_spawn(async move { engine.persist_trust() }).detach();
        }
        if let Some(registry) = registry(cx) {
            registry.update(cx, |_, cx| cx.notify());
        }
        cx.refresh_windows();
    }

    fn must_prepare(&self, channel_id: &str, cx: &App) -> bool {
        let Some(session) = session_for_channel(channel_id, cx) else { return false };
        let state = &session.read(cx).state;
        if !state.channels.get(channel_id).is_some_and(|c| c.kind.is_dm_or_gm()) {
            return false;
        }
        let account = registry(cx).and_then(|r| r.read(cx).account(&state.server.id).map(|a| (a.status.clone(), a.engine.choice(channel_id))));
        routes_through_prepare(account.as_ref().map(|(status, choice)| (status, *choice)))
    }

    fn likely_encrypted(&self, channel_id: &str, cx: &App) -> bool {
        if !self.must_prepare(channel_id, cx) {
            return false;
        }
        match conversation(channel_id, cx) {
            // Keys not known yet count as "has keys": a guess must fail closed.
            Some(conv) => conv.engine.choice(channel_id).unwrap_or_else(|| conv.engine.channel_keys(&conv.members).without_keys.is_empty()),
            // Starting, members loading, no keys on this device: the send would be refused.
            None => true,
        }
    }

    fn prepare(&self, new: NewPost, files: Vec<UploadSource>, cx: &mut App) -> Task<Result<NewPost>> {
        let session = session_for_channel(&new.channel_id, cx);
        let client = session.as_ref().map(|s| s.read(cx).client());
        let private = session.as_ref().and_then(|s| s.read(cx).state.channels.get(&new.channel_id).map(|c| c.kind.is_dm_or_gm()));
        let account = session.as_ref().and_then(|s| {
            let server_id = s.read(cx).state.server.id.clone();
            registry(cx)?.read(cx).account(&server_id).map(|a| (a.engine.clone(), a.status.clone()))
        });
        cx.background_spawn(async move {
            match (account, client, private) {
                (Some((engine, status)), _, _) => engine.prepare(new, &files).map_err(|e| explain_refusal(e, &status)),
                (None, Some(client), Some(false)) => plain_uploads(&client, new, &files),
                (None, _, Some(true)) => anyhow::bail!(
                    "Encryption is still starting on this {}, so the message wasn't sent. Try again in a moment.",
                    crate::ui::DEVICE
                ),
                (None, _, _) => anyhow::bail!("This conversation is not loaded."),
            }
        })
    }

    /// Edit of an encrypted post: resealed to the members'
    /// current devices whatever the lock says (an encrypted post stays encrypted).
    fn seal_edit(&self, post: &Post, text: String, cx: &mut App) -> Task<Result<SealedEdit>> {
        let engine = session_for_channel(&post.channel_id, cx).and_then(|session| {
            let server_id = session.read(cx).state.server.id.clone();
            let registry = registry(cx)?;
            let account = registry.read(cx).account(&server_id)?;
            (matches!(account.status, Status::Ready { .. }) && account.engine.is_ready()).then(|| account.engine.clone())
        });
        let post = post.clone();
        cx.background_spawn(async move {
            let engine = engine.ok_or_else(|| anyhow::anyhow!("encryption is not set up on this {}", crate::ui::DEVICE))?;
            let envelope = engine.seal_edit(&post, &text)?;
            let mut props = mm_api::models::JsonMap::new();
            props.insert(rustymatter_crypto::PROP_ENCRYPTED.into(), serde_json::Value::String(envelope));
            Ok(SealedEdit { message: rustymatter_crypto::PLACEHOLDER.to_owned(), props })
        })
    }
}

/// Whether sends in a direct or group conversation go through `prepare` (attachments held back,
/// the engine decides, no plaintext fallback). `account` is the account's status and the
/// conversation's explicit lock choice; `None` while encryption hasn't attached to the session.
/// Only "encryption not used on this device" and "lock explicitly off" send directly.
pub(crate) fn routes_through_prepare(account: Option<(&Status, Option<bool>)>) -> bool {
    match account {
        None => true,
        Some((Status::Disabled, _)) => false,
        Some((_, Some(false))) => false,
        Some(_) => true,
    }
}

/// The message for a send `prepare` refused, by why this device can't encrypt.
fn explain_refusal(err: anyhow::Error, status: &Status) -> anyhow::Error {
    if err.downcast_ref::<super::engine::NotReady>().is_none() {
        return err;
    }
    let device = crate::ui::DEVICE;
    match status {
        Status::Starting => anyhow::anyhow!("Encryption is still starting on this {device}, so the message wasn't sent. Try again in a moment."),
        Status::Failed(_) => anyhow::anyhow!(
            "Encryption couldn't start on this {device}, so the message wasn't sent unencrypted. Open Settings ▸ Encryption to fix it."
        ),
        _ => anyhow::anyhow!(
            "Encryption isn't set up on this {device}, so the message wasn't sent unencrypted. Set it up or paste your key in Settings ▸ Encryption."
        ),
    }
}

/// No encryption for this conversation: the held-back attachments go up as they are.
fn plain_uploads(client: &mm_api::Client, mut new: NewPost, files: &[UploadSource]) -> Result<NewPost> {
    for source in files {
        let info = Engine::upload_plain(client, &new.channel_id, source)?;
        new.file_ids.push(info.id);
    }
    Ok(new)
}

/// Whether encrypted posts in this conversation are shown decrypted: the lock's state (on =
/// decrypted, off = the encrypted form). `true` for conversations without encryption.
pub fn reveal_enabled(channel_id: &str, cx: &App) -> bool {
    match conversation(channel_id, cx) {
        Some(conv) => encrypting(&conv, channel_id),
        None => true,
    }
}

/// The encrypted form of an E2EE post for display while the lock is off: the envelope's
/// ciphertext (`c`, base64). `None` for ordinary posts.
pub fn encrypted_form(post: &Post) -> Option<SharedString> {
    #[derive(serde::Deserialize)]
    struct Peek {
        c: String,
    }
    let envelope = post.props.get(rustymatter_crypto::PROP_ENCRYPTED)?.as_str()?;
    serde_json::from_str::<Peek>(envelope).ok().map(|p| p.c.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::e2ee::engine::{NotReady, decide_send};

    #[test]
    fn sends_route_through_encryption_unless_plain_is_the_setting() {
        // Encryption not attached yet, starting, failed, or keys missing here: still routed, so
        // `prepare` can refuse instead of the composer sending plain text.
        assert!(routes_through_prepare(None));
        for status in [Status::Starting, Status::Failed("Keychain".into()), Status::NeedsChoice { other_devices: 1 }, Status::Ready { created: false }] {
            assert!(routes_through_prepare(Some((&status, None))), "{status:?}");
            assert!(routes_through_prepare(Some((&status, Some(true)))), "{status:?}");
            // The user turned the lock off for this conversation.
            assert!(!routes_through_prepare(Some((&status, Some(false)))), "{status:?}");
        }
        // Encryption not used on this device at all.
        assert!(!routes_through_prepare(Some((&Status::Disabled, Some(true)))));
    }

    #[test]
    fn a_send_that_should_be_encrypted_is_refused_never_downgraded() {
        let not_ready = |r: Result<bool>| r.err().is_some_and(|e| e.downcast_ref::<NotReady>().is_some());
        // Lock on (explicit or by default) without keys loaded on this device: refused.
        assert!(not_ready(decide_send(true, Some(true), false, || unreachable!())));
        assert!(not_ready(decide_send(true, None, false, || Ok(true))));
        // Ready: encrypted (changed keys then fail later, in `recipients`).
        assert!(decide_send(true, Some(true), true, || unreachable!()).unwrap());
        assert!(decide_send(true, None, true, || Ok(true)).unwrap());
        // Plain only when that is the setting: lock off, a member without keys by default, or
        // encryption switched off on this device.
        assert!(!decide_send(true, Some(false), false, || unreachable!()).unwrap());
        assert!(!decide_send(true, None, false, || Ok(false)).unwrap());
        assert!(!decide_send(false, Some(true), false, || unreachable!()).unwrap());
        // Can't tell whether everyone has keys (network down): refused, not plain.
        assert!(decide_send(true, None, true, || Err(anyhow::anyhow!("offline"))).is_err());
    }

    #[test]
    fn refusals_explain_the_device_state() {
        let starting = explain_refusal(NotReady.into(), &Status::Starting).to_string();
        assert!(starting.contains("still starting"), "{starting}");
        let setup = explain_refusal(NotReady.into(), &Status::NeedsChoice { other_devices: 1 }).to_string();
        assert!(setup.contains("Settings ▸ Encryption") && setup.contains("wasn't sent"), "{setup}");
        // Other errors (changed keys, network) pass through unchanged.
        let other = explain_refusal(anyhow::anyhow!("keys changed"), &Status::Ready { created: false }).to_string();
        assert_eq!(other, "keys changed");
    }
}
