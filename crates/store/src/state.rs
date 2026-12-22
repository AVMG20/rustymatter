//! `ServerState`: the normalized in-memory state of one server (DESIGN.md §3.2) and its read helpers.
//! Mutations live in `reduce.rs`, sidebar building in `sidebar.rs`, local search in `search.rs`.

use mm_api::models::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerInfo {
    /// Local id (stable per saved server).
    pub id: String,
    /// Normalized base URL, e.g. `https://chat.example.com` (no trailing slash).
    pub url: String,
    pub name: String,
    pub user_id: Id,
    pub config: ClientConfig,
    pub last_team_id: Option<Id>,
    pub position: i64,
}

impl ServerInfo {
    pub fn host(&self) -> &str {
        let s = self.url.split("://").nth(1).unwrap_or(&self.url);
        s.split('/').next().unwrap_or(s)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    Online,
    Reconnecting { attempt: u32, retry_at_ms: i64 },
    Offline,
    AuthExpired,
}

impl Connection {
    pub fn is_online(self) -> bool {
        self == Connection::Online
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Presence {
    Online,
    Away,
    Dnd,
    #[default]
    Offline,
}

impl Presence {
    pub fn parse(s: &str) -> Presence {
        match s {
            "online" => Presence::Online,
            "away" => Presence::Away,
            "dnd" => Presence::Dnd,
            _ => Presence::Offline,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Presence::Online => "online",
            Presence::Away => "away",
            Presence::Dnd => "dnd",
            Presence::Offline => "offline",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Presence::Online => "Online",
            Presence::Away => "Away",
            Presence::Dnd => "Do not disturb",
            Presence::Offline => "Offline",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum SendState {
    #[default]
    Sent,
    Pending,
    Failed(String),
}

/// `SendState::Failed` reason of a post the server still hasn't confirmed [`SEND_TIMEOUT_MS`]
/// after Enter. Its request may still be under way: it turns into a normal post when it succeeds.
pub const NOT_SENT_YET: &str = "Not sent yet";
/// How long a send (encryption plus request) may stay unconfirmed before it shows as failed
/// ([`NOT_SENT_YET`]). Until then it shows as sending (muted); errors fail it at once.
pub const SEND_TIMEOUT_MS: u64 = 30_000;

/// How much the sender of a decrypted post is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trust {
    /// Signature valid and the sender's keys were compared and marked verified by the user.
    Verified,
    /// Signature valid, keys match the pinned (trust-on-first-use) device list.
    Trusted,
    /// Decrypted, but the sender could not be verified (unknown/changed keys or bad signature).
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevealError {
    /// Encryption is not set up on this Mac.
    NoIdentity,
    /// The message was not encrypted for this device.
    NotForThisDevice,
    /// The envelope could not be parsed.
    Malformed,
    /// Decryption failed (wrong key / tampered).
    DecryptFailed,
    Other(String),
}

impl std::fmt::Display for RevealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            RevealError::NoIdentity => "Encrypted message. Set up encryption on this Mac to read it.",
            RevealError::NotForThisDevice => "This message was not encrypted for this Mac.",
            RevealError::Malformed => "Couldn't read this encrypted message.",
            RevealError::DecryptFailed => "Couldn't decrypt this message.",
            RevealError::Other(s) => s,
        })
    }
}

/// Result of the `PostCipher` hook for an E2EE post. `Debug` leaves the decrypted text out.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Revealed {
    Text { text: String, files: Vec<FileInfo>, verified: Trust },
    Failed(RevealError),
}

impl std::fmt::Debug for Revealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Revealed::Text { text, files, verified } => f
                .debug_struct("Text")
                .field("text", &format_args!("<{} bytes>", text.len()))
                .field("files", &files.len())
                .field("verified", verified)
                .finish(),
            Revealed::Failed(e) => f.debug_tuple("Failed").field(e).finish(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostEntry {
    pub post: Post,
    pub state: SendState,
    pub revealed: Option<Revealed>,
    /// My optimistic post whose `post` still holds what I typed, before encryption (`prepare`)
    /// finished. It must never be sent as it is: only [`ServerState::seal_pending`] clears this,
    /// and [`ServerState::sendable`] refuses it.
    pub unsealed: bool,
}

impl PostEntry {
    pub fn sent(post: Post) -> Self {
        Self { post, state: SendState::Sent, revealed: None, unsealed: false }
    }
    /// Revealed text for E2EE posts, else the message.
    /// The text to show: the decrypted text of an E2EE post, "Encrypted message" while it is
    /// not (or cannot be) decrypted (never the format's placeholder `message`), else `message`.
    pub fn text(&self) -> &str {
        match &self.revealed {
            Some(Revealed::Text { text, .. }) => text,
            _ if self.post.is_encrypted() => "Encrypted message",
            _ => &self.post.message,
        }
    }
    /// Files to show: decrypted placeholders for E2EE posts, else `metadata.files`.
    pub fn files(&self) -> &[FileInfo] {
        match &self.revealed {
            Some(Revealed::Text { files, .. }) if !files.is_empty() => files,
            _ => &self.post.metadata.files,
        }
    }
    pub fn is_pending(&self) -> bool {
        self.state == SendState::Pending
    }
    pub fn is_failed(&self) -> bool {
        matches!(self.state, SendState::Failed(_))
    }
}

/// A contiguous window of a channel's posts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    /// Ascending by `create_at`; roots and replies.
    pub order: Vec<Id>,
    pub has_older: bool,
    /// The window does not reach the live end (opened around an old post).
    pub has_newer: bool,
    pub loading_older: bool,
    pub loading_newer: bool,
    pub loaded: bool,
    /// Position of the "New messages" divider (`last_viewed_at` when the channel was opened).
    pub new_messages_from: Option<i64>,
    /// Largest `update_at` seen; used for `posts?since=`.
    pub last_sync_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadState {
    /// Root first, then replies ascending.
    pub order: Vec<Id>,
    pub loaded: bool,
    pub following: bool,
    pub reply_count: i64,
    pub unread_replies: i64,
    pub unread_mentions: i64,
    pub last_viewed_at: i64,
    pub last_reply_at: i64,
    pub channel_id: Id,
    pub participants: Vec<Id>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadList {
    /// Root post ids, most recent reply first.
    pub order: Vec<Id>,
    pub total: i64,
    pub total_unread_threads: i64,
    pub total_unread_mentions: i64,
    pub loaded: bool,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DraftKey {
    pub channel_id: Id,
    /// "" for the channel composer, else the thread root.
    pub root_id: Id,
}

impl DraftKey {
    pub fn channel(channel_id: impl Into<Id>) -> Self {
        Self { channel_id: channel_id.into(), root_id: String::new() }
    }
    pub fn thread(channel_id: impl Into<Id>, root_id: impl Into<Id>) -> Self {
        Self { channel_id: channel_id.into(), root_id: root_id.into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    pub files: Vec<PendingFile>,
    /// Inline reply target (post id) of the channel composer.
    pub reply_to: Option<Id>,
    /// Explicit encryption choice made while composing.
    pub encrypted: Option<bool>,
    pub updated_at: i64,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingFile {
    /// Local id of the upload (returned by `Session::upload`).
    pub client_id: String,
    pub name: String,
    pub size: i64,
    pub mime_type: String,
    /// Source path when uploaded from disk (for previews / retry).
    pub path: Option<PathBuf>,
    pub state: UploadState,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum UploadState {
    #[default]
    Queued,
    Uploading { sent: u64, total: u64 },
    Done(FileInfo),
    Failed(String),
}

impl PendingFile {
    pub fn file_id(&self) -> Option<&str> {
        match &self.state {
            UploadState::Done(info) => Some(&info.id),
            _ => None,
        }
    }
    pub fn is_uploading(&self) -> bool {
        matches!(self.state, UploadState::Queued | UploadState::Uploading { .. })
    }
    /// 0.0..=1.0
    pub fn progress(&self) -> f32 {
        match &self.state {
            UploadState::Queued => 0.0,
            UploadState::Uploading { sent, total } if *total > 0 => *sent as f32 / *total as f32,
            UploadState::Uploading { .. } => 0.0,
            UploadState::Done(_) => 1.0,
            UploadState::Failed(_) => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unread {
    pub messages: u32,
    pub mentions: u32,
    pub muted: bool,
    /// Render bold / count towards team dots.
    pub is_unread: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarFilter {
    /// Only unread channels (plus `active_channel`).
    pub unreads_only: bool,
    /// Put all unread channels in a synthetic "Unreads" section at the top.
    pub unreads_first: bool,
    /// Always kept visible (the open channel).
    pub active_channel: Option<Id>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarSection {
    pub category: SidebarCategory,
    /// Channel ids to render (already honours collapse: a collapsed category lists only unread channels).
    pub rows: Vec<Id>,
    /// Number of channels in the category before collapse/filter.
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReactionGroup {
    pub emoji: String,
    pub users: Vec<Id>,
    pub mine: bool,
    pub first_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MentionKey {
    pub key: String,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostsChange {
    /// Rebuild the list from `order`.
    Reset,
    /// `n` posts were inserted at the start of `order`.
    Prepended(usize),
    /// `n` posts were appended at the end of `order`.
    Appended(usize),
    /// One post changed in place (content, reactions, send state, reveal result).
    Updated(Id),
    /// The post was removed from `order` (deleted, or a pending id replaced: then `Reset` is sent instead).
    Removed(Id),
}

/// A stretch of a channel (or of one thread) as the server has it now, for
/// [`Change::Reconcile`]: everything from `from` to `to` (`create_at`, inclusive) is in `keep`.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchiveWindow {
    pub channel_id: Id,
    /// Only this thread's replies (a loaded thread); otherwise the channel's posts.
    pub root_id: Option<Id>,
    /// Only root posts are in the stretch (collapsed reply threads: channel pages have no replies).
    pub roots_only: bool,
    pub from: i64,
    pub to: i64,
    pub keep: Vec<Id>,
}

impl ArchiveWindow {
    /// `post` lies in the stretch but the server doesn't have it (any more).
    pub fn drops(&self, post: &Post) -> bool {
        let in_scope = match &self.root_id {
            Some(root) => post.root_id == *root,
            None => post.channel_id == self.channel_id && !(self.roots_only && !post.root_id.is_empty()),
        };
        in_scope && (self.from..=self.to).contains(&post.create_at) && !self.keep.contains(&post.id)
    }
}

/// What a reducer changed; `Session` maps these to `SessionEvent`s and follow-up fetches.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Connection,
    Sidebar,
    Posts { channel_id: Id, change: PostsChange },
    Thread { root_id: Id, change: PostsChange },
    Threads { team_id: Id },
    Typing { channel_id: Id, root_id: Id },
    Users(Vec<Id>),
    Drafts,
    /// A post arrived live (for notifications). `mentioned` = the server says it mentions me.
    NewPost { post_id: Id, mentioned: bool },
    // --- requests for the sync engine ---
    FetchChannel(Id),
    FetchUsers(Vec<Id>),
    FetchCategories(Id),
    FetchTeams,
    FetchPrefs,
    FetchConfig,
    /// Refetch a loaded thread (root id).
    FetchThread(Id),
    /// Refetch the followed-thread totals of a team (badge counts).
    FetchThreadTotals(Id),
    /// Decrypt this post through the `PostCipher`.
    Reveal(Id),
    /// An encrypted post may have become a plain one: drop its archived old text.
    Outdated(Id),
    /// These posts were deleted: drop them (and a deleted root's replies) from the search archive.
    Forget(Vec<Id>),
    /// I left this channel (or it is gone): drop its posts from the search archive.
    ForgetChannel(Id),
    /// A complete stretch of posts came from the server: archived posts in it that the server no
    /// longer has (deleted while the app wasn't listening) are dropped from the search archive.
    Reconcile(ArchiveWindow),
    /// A live post was read on arrival (channel on screen): tell the server the channel was viewed.
    Viewed(Id),
}

/// Raw preferences with typed getters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prefs {
    pub list: Vec<Preference>,
}

pub mod pref {
    pub const DIRECT_SHOW: &str = "direct_channel_show";
    pub const GROUP_SHOW: &str = "group_channel_show";
    pub const DISPLAY: &str = "display_settings";
    pub const SIDEBAR: &str = "sidebar_settings";
    pub const FLAGGED: &str = "flagged_post";
    pub const FAVORITE: &str = "favorite_channel";
    pub const TEAMS_ORDER: &str = "teams_order";
    pub const CHANNEL_OPEN_TIME: &str = "channel_open_time";
    pub const CHANNEL_APPROX_VIEW_TIME: &str = "channel_approximate_view_time";
    pub const NOTIFICATIONS: &str = "notifications";
    pub const EMOJI: &str = "emoji";
    /// Name = the user's id; value = JSON (see `recent_emoji`).
    pub const RECENT_EMOJIS: &str = "recent_emojis";
}

impl Prefs {
    pub fn get(&self, category: &str, name: &str) -> Option<&str> {
        self.list.iter().find(|p| p.category == category && p.name == name).map(|p| p.value.as_str())
    }
    pub fn flag(&self, category: &str, name: &str) -> Option<bool> {
        self.get(category, name).map(|v| v == "true")
    }
    pub fn in_category<'a>(&'a self, category: &'a str) -> impl Iterator<Item = &'a Preference> + 'a {
        self.list.iter().filter(move |p| p.category == category)
    }
    /// Inserts or replaces preferences. Returns true if anything changed.
    pub fn upsert(&mut self, prefs: &[Preference]) -> bool {
        let mut changed = false;
        for p in prefs {
            match self.list.iter_mut().find(|e| e.category == p.category && e.name == p.name) {
                Some(e) if e.value == p.value => {}
                Some(e) => {
                    e.value = p.value.clone();
                    changed = true;
                }
                None => {
                    self.list.push(p.clone());
                    changed = true;
                }
            }
        }
        changed
    }
    pub fn remove(&mut self, prefs: &[Preference]) -> bool {
        let before = self.list.len();
        self.list.retain(|e| !prefs.iter().any(|p| p.category == e.category && p.name == e.name));
        before != self.list.len()
    }
    pub fn teammate_name_display(&self) -> Option<&str> {
        self.get(pref::DISPLAY, "name_format")
    }
    /// User preference for collapsed reply threads ("on" / "off"), if set.
    pub fn collapsed_reply_threads(&self) -> Option<bool> {
        self.get(pref::DISPLAY, "collapsed_reply_threads").map(|v| v == "on")
    }
    pub fn use_military_time(&self) -> bool {
        self.flag(pref::DISPLAY, "use_military_time").unwrap_or(false)
    }
    pub fn dm_visible(&self, user_id: &str) -> Option<bool> {
        self.flag(pref::DIRECT_SHOW, user_id)
    }
    pub fn gm_visible(&self, channel_id: &str) -> Option<bool> {
        self.flag(pref::GROUP_SHOW, channel_id)
    }
    /// "Number of direct messages to show" (default 40; 10000 = all).
    pub fn dm_limit(&self) -> usize {
        self.get(pref::SIDEBAR, "limit_visible_dms_gms").and_then(|v| v.parse().ok()).unwrap_or(40)
    }
    pub fn unreads_on_top(&self) -> bool {
        self.flag(pref::SIDEBAR, "show_unread_section").unwrap_or(false)
    }
    pub fn teams_order(&self) -> Vec<Id> {
        self.get(pref::TEAMS_ORDER, "")
            .map(|v| v.split(',').filter(|s| !s.is_empty()).map(String::from).collect())
            .unwrap_or_default()
    }
    pub fn saved_posts(&self) -> HashSet<Id> {
        self.in_category(pref::FLAGGED).filter(|p| p.value == "true").map(|p| p.name.clone()).collect()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServerState {
    pub server: ServerInfo,
    pub me: Id,
    pub connection: Connection,
    pub users: HashMap<Id, User>,
    pub statuses: HashMap<Id, Presence>,
    pub teams: Vec<Team>,
    pub team_unreads: HashMap<Id, TeamUnread>,
    pub channels: HashMap<Id, Channel>,
    pub members: HashMap<Id, ChannelMember>,
    pub categories: HashMap<Id, Vec<SidebarCategory>>,
    pub prefs: Prefs,
    pub posts: HashMap<Id, PostEntry>,
    /// Posts known only from this device (the search archive or the startup cache), not yet seen
    /// from the server in this session: they may have been deleted meanwhile.
    pub unconfirmed: HashSet<Id>,
    /// Posts deleted in this session: an answer sent before the deletion (or a search in the
    /// archive before it is written) must not bring them back.
    pub deleted: HashSet<Id>,
    /// Posts being deleted by me: taken off the screen, not confirmed by the server yet.
    pub deleting: HashSet<Id>,
    /// Channels joined since the running sync started, which its list may not have yet.
    pub joined: HashSet<Id>,
    pub timelines: HashMap<Id, Timeline>,
    pub threads: HashMap<Id, ThreadState>,
    pub followed_threads: HashMap<Id, ThreadList>,
    pub typing: HashMap<(Id, Id), Vec<(Id, i64)>>,
    pub drafts: HashMap<DraftKey, Draft>,
    pub custom_emoji: HashMap<String, CustomEmoji>,
    pub commands: HashMap<Id, Vec<Command>>,
    pub saved_posts: HashSet<Id>,
    // --- additions to the contract ---
    /// Lowercased username → user id.
    pub usernames: HashMap<String, Id>,
    /// DM peer user id → channel id.
    pub dm_by_user: HashMap<Id, Id>,
    /// Known member ids per channel (filled lazily: GM members, `Session::channel_members`).
    pub channel_users: HashMap<Id, Vec<Id>>,
    /// Member counts from channel stats.
    pub member_counts: HashMap<Id, i64>,
    /// Channel currently on screen in the key window (suppresses unread growth + notifications).
    pub viewing_channel: Option<Id>,
    pub viewing_thread: Option<Id>,
    /// The main window is key (with `viewing_channel`: new posts there count as read).
    pub window_active: bool,
    /// The viewed conversation is scrolled away from its newest post (new posts stay unread).
    pub viewing_scrolled_up: bool,
    /// Team shown in the sidebar (`None` = Home).
    pub selected_team: Option<Id>,
    /// My manual status "dnd"/"ooo" etc. is in `statuses[me]`; DND end time for my own status.
    pub my_dnd_end_time: i64,
    /// Local nicknames (user id → nickname) the user gave people. Stored only on this device
    /// (`Db::local_nicknames`), never sent to the server; they win over every name format.
    pub local_nicknames: HashMap<Id, String>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Parses the subset of RFC 3339 Mattermost uses for custom status expiry into epoch ms.
pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    // YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut millis = 0i64;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        let padded = format!("{:0<3}", &frac[..frac.len().min(3)]);
        millis = padded.parse().ok()?;
    }
    let offset_s = match b.get(i)? {
        b'Z' | b'z' => 0,
        sign @ (b'+' | b'-') => {
            let oh = num(i + 1..i + 3)?;
            let om = num(i + 4..i + 6)?;
            let v = oh * 3600 + om * 60;
            if *sign == b'-' { -v } else { v }
        }
        _ => return None,
    };
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + hh * 3600 + mm * 60 + ss - offset_s) * 1000 + millis)
}

impl ServerState {
    pub fn new(server: ServerInfo) -> Self {
        let me = server.user_id.clone();
        Self { server, me, ..Default::default() }
    }

    pub fn user(&self, id: &str) -> Option<&User> {
        self.users.get(id)
    }

    pub fn me(&self) -> Option<&User> {
        self.users.get(&self.me)
    }

    pub fn user_by_username(&self, username: &str) -> Option<&User> {
        let key = username.trim_start_matches('@').to_lowercase();
        self.usernames.get(&key).and_then(|id| self.users.get(id))
    }

    pub fn config(&self) -> &ClientConfig {
        &self.server.config
    }

    /// username | nickname_full_name | full_name
    pub fn name_format(&self) -> &str {
        let cfg = self.server.config.teammate_name_display();
        if self.server.config.lock_teammate_name_display() {
            return cfg;
        }
        self.prefs.teammate_name_display().unwrap_or(cfg)
    }

    /// Local nickname first, then teammate_name_display + nickname; "Someone" if unknown.
    pub fn display_name(&self, user_id: &str) -> String {
        match self.users.get(user_id) {
            Some(u) => self.format_user(u),
            None => self.local_nickname(user_id).map(str::to_string).unwrap_or_else(|| "Someone".to_string()),
        }
    }

    /// The nickname only this device shows for `user_id` (None if unset).
    pub fn local_nickname(&self, user_id: &str) -> Option<&str> {
        self.local_nicknames.get(user_id).map(|s| s.trim()).filter(|s| !s.is_empty())
    }

    /// Sets (or with an empty value removes) a local nickname. Returns true if it changed.
    pub fn set_local_nickname(&mut self, user_id: &str, nickname: &str) -> bool {
        let nickname = nickname.trim();
        if nickname.is_empty() {
            self.local_nicknames.remove(user_id).is_some()
        } else if self.local_nickname(user_id) == Some(nickname) {
            false
        } else {
            self.local_nicknames.insert(user_id.to_string(), nickname.to_string());
            true
        }
    }

    /// The name shown for a user: their local nickname if set, else `real_name`.
    pub fn format_user(&self, u: &User) -> String {
        match self.local_nickname(&u.id) {
            Some(n) => n.to_string(),
            None => self.real_name(u),
        }
    }

    /// The name by the server's teammate_name_display rules, ignoring local nicknames.
    pub fn real_name(&self, u: &User) -> String {
        let full = u.full_name();
        let name = match self.name_format() {
            "nickname_full_name" => {
                if !u.nickname.trim().is_empty() {
                    u.nickname.trim().to_string()
                } else {
                    full
                }
            }
            "full_name" => full,
            _ => String::new(),
        };
        if !name.is_empty() {
            name
        } else if !u.username.is_empty() {
            u.username.clone()
        } else {
            "Someone".to_string()
        }
    }

    pub fn presence(&self, user_id: &str) -> Presence {
        self.statuses.get(user_id).copied().unwrap_or_default()
    }

    /// None if unset or expired.
    pub fn custom_status(&self, user_id: &str) -> Option<CustomStatus> {
        self.custom_status_at(user_id, now_ms())
    }

    pub fn custom_status_at(&self, user_id: &str, now: i64) -> Option<CustomStatus> {
        let cs = self.users.get(user_id)?.custom_status_raw()?;
        if !cs.expires_at.is_empty() && !cs.expires_at.starts_with("0001-") {
            if let Some(exp) = parse_rfc3339_ms(&cs.expires_at) {
                if exp <= now {
                    return None;
                }
            }
        }
        Some(cs)
    }

    /// The other user's id of a DM channel (my own id for notes-to-self).
    pub fn dm_peer_id(&self, channel_id: &str) -> Option<&str> {
        let ch = self.channels.get(channel_id)?;
        if ch.kind != ChannelType::Direct {
            return None;
        }
        let mut parts = ch.name.split("__");
        let (a, b) = (parts.next()?, parts.next()?);
        Some(if a == self.me { b } else { a })
    }

    pub fn dm_peer(&self, channel_id: &str) -> Option<&User> {
        self.users.get(self.dm_peer_id(channel_id)?)
    }

    /// Members of a group DM, without me (as far as their profiles are known).
    pub fn gm_members(&self, channel_id: &str) -> Vec<&User> {
        let mut v: Vec<&User> = self
            .channel_users
            .get(channel_id)
            .map(|ids| ids.iter().filter(|id| **id != self.me).filter_map(|id| self.users.get(id)).collect())
            .unwrap_or_default();
        v.sort_by_key(|u| self.format_user(u).to_lowercase());
        v
    }

    /// DM: peer display name ("You" for notes-to-self), GM: comma list without me, else display_name.
    pub fn channel_name(&self, channel_id: &str) -> String {
        let Some(ch) = self.channels.get(channel_id) else {
            return String::new();
        };
        match ch.kind {
            ChannelType::Direct => match self.dm_peer_id(channel_id) {
                Some(peer) if peer == self.me => "You".to_string(),
                Some(peer) => self.display_name(peer),
                None => ch.display_name.clone(),
            },
            ChannelType::Group => {
                let members = self.gm_members(channel_id);
                if members.is_empty() {
                    // Server display name is a comma list of usernames including me.
                    let my_username = self.me().map(|u| u.username.as_str()).unwrap_or("");
                    let names: Vec<String> = ch
                        .display_name
                        .split(',')
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty() && *s != my_username)
                        // Known people keep their local nickname here too.
                        .map(|s| match self.user_by_username(s) {
                            Some(u) if self.local_nickname(&u.id).is_some() => self.format_user(u),
                            _ => s.to_string(),
                        })
                        .collect();
                    if names.is_empty() { ch.display_name.clone() } else { names.join(", ") }
                } else {
                    members.iter().map(|u| self.format_user(u)).collect::<Vec<_>>().join(", ")
                }
            }
            _ => ch.display_name.clone(),
        }
    }

    pub fn is_member(&self, channel_id: &str) -> bool {
        self.members.contains_key(channel_id)
    }

    pub fn team(&self, team_id: &str) -> Option<&Team> {
        self.teams.iter().find(|t| t.id == team_id)
    }

    /// Effective collapsed-reply-threads state (server config + user preference).
    pub fn crt_enabled(&self) -> bool {
        match self.server.config.collapsed_threads() {
            "always_on" => true,
            "default_on" => self.prefs.collapsed_reply_threads().unwrap_or(true),
            "default_off" => self.prefs.collapsed_reply_threads().unwrap_or(false),
            _ => false,
        }
    }

    /// The channel was archived (`delete_at > 0`): read-only, hidden from the sidebar unless open.
    pub fn is_archived(&self, channel_id: &str) -> bool {
        self.channels.get(channel_id).is_some_and(|c| c.delete_at > 0)
    }

    pub fn is_muted(&self, channel_id: &str) -> bool {
        self.members
            .get(channel_id)
            .map(|m| m.notify_props.get("mark_unread").map(|v| v == "mention").unwrap_or(false))
            .unwrap_or(false)
    }

    pub fn unread(&self, channel_id: &str) -> Unread {
        let (Some(ch), Some(m)) = (self.channels.get(channel_id), self.members.get(channel_id)) else {
            return Unread::default();
        };
        if ch.delete_at > 0 {
            return Unread::default();
        }
        let crt = self.crt_enabled();
        let (total, seen, mentions) = if crt {
            (ch.total_msg_count_root, m.msg_count_root, m.mention_count_root)
        } else {
            (ch.total_msg_count, m.msg_count, m.mention_count)
        };
        let messages = (total - seen).max(0) as u32;
        let mentions = mentions.max(0) as u32;
        let muted = self.is_muted(channel_id);
        Unread { messages, mentions, muted, is_unread: mentions > 0 || (messages > 0 && !muted) }
    }

    /// Badge for a team icon: sum over the team's channels (DMs/GMs excluded) plus followed threads.
    pub fn team_badge(&self, team_id: &str) -> Unread {
        let mut out = Unread::default();
        for ch in self.channels.values() {
            if ch.team_id != team_id || ch.kind.is_dm_or_gm() {
                continue;
            }
            let u = self.unread(&ch.id);
            if u.muted {
                continue;
            }
            out.messages += u.messages;
            out.mentions += u.mentions;
            out.is_unread |= u.is_unread;
        }
        if self.crt_enabled() {
            if let Some(list) = self.followed_threads.get(team_id).filter(|l| l.loaded) {
                out.mentions += list.total_unread_mentions.max(0) as u32;
                out.is_unread |= list.total_unread_threads > 0;
            } else if let Some(tu) = self.team_unreads.get(team_id) {
                out.mentions += tu.thread_mention_count.max(0) as u32;
                out.is_unread |= tu.thread_count > 0;
            }
        }
        out
    }

    /// Badge for Home: all DMs and GMs. Every unread DM message counts as a mention.
    pub fn dm_badge(&self) -> Unread {
        let mut out = Unread::default();
        for ch in self.channels.values() {
            if !ch.kind.is_dm_or_gm() {
                continue;
            }
            let u = self.unread(&ch.id);
            if u.muted {
                continue;
            }
            out.messages += u.messages;
            out.mentions += u.mentions;
            out.is_unread |= u.is_unread;
        }
        out
    }

    /// Dock badge: mentions in all teams + DM/GM mentions.
    pub fn total_mentions(&self) -> u32 {
        let mut n = self.dm_badge().mentions;
        for t in &self.teams {
            n += self.team_badge(&t.id).mentions;
        }
        n
    }

    pub fn has_unreads(&self) -> bool {
        self.dm_badge().is_unread || self.teams.iter().any(|t| self.team_badge(&t.id).is_unread)
    }

    pub fn post(&self, id: &str) -> Option<&PostEntry> {
        self.posts.get(id)
    }

    /// Revealed text if E2EE, else the message.
    pub fn post_text(&self, id: &str) -> &str {
        self.posts.get(id).map(|p| p.text()).unwrap_or("")
    }

    pub fn timeline(&self, channel_id: &str) -> Option<&Timeline> {
        self.timelines.get(channel_id)
    }

    pub fn thread(&self, root_id: &str) -> Option<&ThreadState> {
        self.threads.get(root_id)
    }

    pub fn reactions(&self, post_id: &str) -> Vec<ReactionGroup> {
        let Some(entry) = self.posts.get(post_id) else {
            return Vec::new();
        };
        let mut groups: Vec<ReactionGroup> = Vec::new();
        for r in &entry.post.metadata.reactions {
            match groups.iter_mut().find(|g| g.emoji == r.emoji_name) {
                Some(g) => {
                    if !g.users.contains(&r.user_id) {
                        g.users.push(r.user_id.clone());
                    }
                    g.first_at = g.first_at.min(r.create_at);
                    g.mine |= r.user_id == self.me;
                }
                None => groups.push(ReactionGroup {
                    emoji: r.emoji_name.clone(),
                    users: vec![r.user_id.clone()],
                    mine: r.user_id == self.me,
                    first_at: r.create_at,
                }),
            }
        }
        groups.sort_by_key(|g| g.first_at);
        groups
    }

    pub fn typing_in(&self, channel_id: &str, root_id: &str, now_ms: i64) -> Vec<Id> {
        self.typing
            .get(&(channel_id.to_string(), root_id.to_string()))
            .map(|v| v.iter().filter(|(u, exp)| *exp > now_ms && *u != self.me).map(|(u, _)| u.clone()).collect())
            .unwrap_or_default()
    }

    pub fn can_edit(&self, post_id: &str) -> bool {
        let Some(e) = self.posts.get(post_id) else {
            return false;
        };
        let p = &e.post;
        if p.user_id != self.me || p.is_system() || e.state != SendState::Sent || p.delete_at > 0 {
            return false;
        }
        if self.channels.get(&p.channel_id).map(|c| c.delete_at > 0).unwrap_or(false) {
            return false;
        }
        match self.server.config.post_edit_time_limit() {
            -1 => true,
            0 => false,
            secs => now_ms() - p.create_at <= secs * 1000,
        }
    }

    pub fn can_delete(&self, post_id: &str) -> bool {
        let Some(e) = self.posts.get(post_id) else {
            return false;
        };
        let p = &e.post;
        if e.state != SendState::Sent {
            return p.user_id == self.me;
        }
        if p.is_ephemeral() {
            return true;
        }
        if self.channels.get(&p.channel_id).map(|c| c.delete_at > 0).unwrap_or(false) {
            return false;
        }
        p.user_id == self.me || self.me().map(|u| u.is_system_admin()).unwrap_or(false)
    }

    pub fn mention_keys(&self) -> Vec<MentionKey> {
        let Some(me) = self.me() else {
            return Vec::new();
        };
        let mut keys = vec![MentionKey { key: format!("@{}", me.username), case_sensitive: false }];
        let np = &me.notify_props;
        if let Some(list) = np.get("mention_keys") {
            for k in list.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                if !keys.iter().any(|e| e.key.eq_ignore_ascii_case(k)) {
                    keys.push(MentionKey { key: k.to_string(), case_sensitive: false });
                }
            }
        }
        if np.get("first_name").map(|v| v == "true").unwrap_or(false) && !me.first_name.is_empty() {
            keys.push(MentionKey { key: me.first_name.clone(), case_sensitive: true });
        }
        if np.get("channel").map(|v| v == "true").unwrap_or(true) {
            for k in ["@channel", "@all", "@here"] {
                keys.push(MentionKey { key: k.to_string(), case_sensitive: false });
            }
        }
        keys
    }

    /// Does `text` mention me according to `mention_keys` (word-boundary match)?
    pub fn mentions_me(&self, text: &str) -> bool {
        let keys = self.mention_keys();
        let lower = text.to_lowercase();
        keys.iter().any(|k| {
            if k.case_sensitive {
                contains_word(text, &k.key)
            } else {
                contains_word(&lower, &k.key.to_lowercase())
            }
        })
    }

    pub fn is_saved(&self, post_id: &str) -> bool {
        self.saved_posts.contains(post_id)
    }

    pub fn draft(&self, key: &DraftKey) -> Option<&Draft> {
        self.drafts.get(key)
    }

    pub fn has_draft(&self, channel_id: &str) -> bool {
        self.drafts.iter().any(|(k, d)| k.channel_id == channel_id && !d.is_empty())
    }

    /// Drafts with content, newest first.
    pub fn draft_list(&self) -> Vec<(&DraftKey, &Draft)> {
        let mut v: Vec<_> = self.drafts.iter().filter(|(_, d)| !d.is_empty()).collect();
        v.sort_by(|a, b| b.1.updated_at.cmp(&a.1.updated_at).then_with(|| a.0.cmp(b.0)));
        v
    }

    /// Team a channel belongs to ("" for DMs/GMs).
    pub fn channel_team(&self, channel_id: &str) -> &str {
        self.channels.get(channel_id).map(|c| c.team_id.as_str()).unwrap_or("")
    }

    /// `{server}/{team}/pl/{post}`; uses the channel's team, or the first team for DMs.
    pub fn permalink(&self, post_id: &str) -> String {
        let team_id = self.posts.get(post_id).map(|e| self.channel_team(&e.post.channel_id)).unwrap_or("");
        let team = self
            .team(team_id)
            .or_else(|| self.server.last_team_id.as_deref().and_then(|t| self.team(t)))
            .or(self.teams.first())
            .map(|t| t.name.as_str())
            .unwrap_or("_redirect");
        format!("{}/{}/pl/{}", self.server.url, team, post_id)
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '.'
}

/// `needle` occurs in `hay` delimited by non-word characters (trailing punctuation allowed).
pub(crate) fn contains_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = hay[start..].find(needle) {
        let i = start + pos;
        let end = i + needle.len();
        let before_ok = hay[..i].chars().next_back().map(|c| !is_word_char(c) && c != '@').unwrap_or(true);
        let after = hay[end..].trim_start_matches(['.', '-', '_']);
        let after_ok = after.chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        start = i + hay[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    false
}
