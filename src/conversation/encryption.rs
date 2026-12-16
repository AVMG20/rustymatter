//! Composer ↔ E2EE seam (DESIGN.md §3.4, §5.8). `src/e2ee` implements the trait.
use anyhow::Result;
use gpui::{App, Global, SharedString, Task};
use mm_api::models::{JsonMap, Post};
use std::rc::Rc;

use crate::session::{NewPost, UploadSource};

/// What the lock button next to "+" shows for a channel.
#[derive(Clone, Debug, PartialEq)]
pub enum LockState {
    /// Not a DM/GM, or encryption is not set up: no button.
    Hidden,
    /// Muted open lock.
    Off { tooltip: SharedString },
    /// Accent closed lock: new messages are sealed.
    On { tooltip: SharedString },
    /// Warning lock (keys changed since verification …). Sending goes through `prepare`, which
    /// encrypts or refuses; it never falls back to plain text.
    Warning { tooltip: SharedString },
}

impl LockState {
    /// Whether the lock shows as on (placeholder text). Not a send decision: sends follow
    /// [`EncryptionControl::must_prepare`].
    pub fn is_on(&self) -> bool {
        matches!(self, LockState::On { .. })
    }
}

pub trait EncryptionControl {
    fn state(&self, channel_id: &str, cx: &App) -> LockState;
    fn toggle(&self, channel_id: &str, cx: &mut App);
    /// Whether sends in this conversation must go through [`Self::prepare`]: attachments are held
    /// back (never uploaded in plain form on attach) and the message is encrypted or refused.
    /// Independent of what the lock shows, so a warning, a hidden lock while keys load, or a
    /// device without keys can't turn a send into plain text.
    fn must_prepare(&self, channel_id: &str, cx: &App) -> bool {
        !matches!(self.state(channel_id, cx), LockState::Hidden | LockState::Off { .. })
    }
    /// Best guess (UI thread, cache only) whether a message sent now would be encrypted or
    /// refused rather than sent as plain text. Used for things that can't be encrypted at all,
    /// such as server slash commands.
    fn likely_encrypted(&self, channel_id: &str, cx: &App) -> bool {
        self.must_prepare(channel_id, cx)
    }
    /// Seals text + files when encryption is on for `new.channel_id`; otherwise returns `new`
    /// unchanged. `files` are attachments the composer held back (not uploaded in plaintext).
    fn prepare(&self, new: NewPost, files: Vec<UploadSource>, cx: &mut App) -> Task<Result<NewPost>>;
    /// Whether decrypted text is shown in this conversation. When false (lock toggled off) E2EE
    /// posts render in their encrypted form (muted monospace ciphertext with an open lock).
    fn reveal_enabled(&self, _channel_id: &str, _cx: &App) -> bool {
        true
    }
    /// The sealed form of an edit of my encrypted post `post` to `text`: what
    /// `PUT /posts/{id}/patch` sends (see `docs/e2ee-format.md`, "Edits").
    fn seal_edit(&self, _post: &Post, _text: String, _cx: &mut App) -> Task<Result<SealedEdit>> {
        Task::ready(Err(anyhow::anyhow!("encryption is not available")))
    }
}

/// An edit of an encrypted post: the placeholder `message` and `props` holding only the new
/// envelope (Mattermost replaces the post's props with these).
#[derive(Debug, Clone)]
pub struct SealedEdit {
    pub message: String,
    pub props: JsonMap,
}

struct ControlGlobal(Rc<dyn EncryptionControl>);
impl Global for ControlGlobal {}

/// Registers the E2EE control (absent ⇒ no lock button anywhere).
pub fn set_encryption_control(control: Rc<dyn EncryptionControl>, cx: &mut App) {
    cx.set_global(ControlGlobal(control));
    cx.refresh_windows();
}

pub fn encryption_control(cx: &App) -> Option<Rc<dyn EncryptionControl>> {
    cx.try_global::<ControlGlobal>().map(|g| g.0.clone())
}

/// Whether E2EE posts of this channel show their decrypted text (true without a control).
pub fn reveal_enabled(channel_id: &str, cx: &App) -> bool {
    encryption_control(cx).is_none_or(|c| c.reveal_enabled(channel_id, cx)) && crate::e2ee::reveal_enabled(channel_id, cx)
}

/// Lock state for a channel (`Hidden` when no control is registered).
pub fn lock_state(channel_id: &str, cx: &App) -> LockState {
    encryption_control(cx).map_or(LockState::Hidden, |c| c.state(channel_id, cx))
}

/// Whether sends in this channel go through the control's `prepare` (false without a control).
pub fn must_prepare(channel_id: &str, cx: &App) -> bool {
    encryption_control(cx).is_some_and(|c| c.must_prepare(channel_id, cx))
}

/// Whether a message sent now in this channel would be encrypted (or refused), not plain.
pub fn likely_encrypted(channel_id: &str, cx: &App) -> bool {
    encryption_control(cx).is_some_and(|c| c.likely_encrypted(channel_id, cx))
}
