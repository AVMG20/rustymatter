//! Sync engine internals: background requests, change → event mapping, initial sync and
//! catch-up, WebSocket wiring, batched user fetches, timers that only exist while something is
//! pending (typing expiry, debounced writes), snapshot + draft persistence, E2EE reveal queue.

use super::*;
use gpui::Subscription;
use mm_api::models::{PostList, Status};
use mm_api::{ApiError, ApiResult, Client, PostsQuery, SocketEvent, SocketHandle};
use rustymatter_store::{Change, PAGE_SIZE, Page, SyncData};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// How often other people's statuses are refreshed (the official web app uses one minute).
const STATUS_POLL: Duration = Duration::from_secs(60);

pub(super) struct Outgoing {
    pub new: NewPost,
    pub tries: u32,
}

/// A post shown before encryption finished (`PostEntry::unsealed`): how to run `prepare` again on
/// Retry. Kept in memory only, never in `outgoing` (which holds sendable posts).
pub(super) struct Unsealed {
    pub prepare: PrepareFn,
    pub running: bool,
}

pub(super) struct Upload {
    pub draft: DraftKey,
    pub cancel: Arc<AtomicBool>,
}

pub(super) struct Runtime {
    pub offline: bool,
    pub dev: bool,
    pub db: Option<Arc<Db>>,
    /// Ordered writes (snapshot, search archive) go through this.
    pub writer: Option<super::writer::Writer>,
    pub cache_dir: PathBuf,
    pub socket: Option<SocketHandle>,
    pub socket_task: Option<Task<()>>,
    pub syncing: bool,
    pub synced: bool,
    pub resync_queued: bool,
    pub auth_expired: bool,
    /// Timelines loaded from the server during this connection (others came from the cache).
    pub fresh: HashSet<Id>,
    pub users_queued: HashSet<Id>,
    pub users_inflight: HashSet<Id>,
    pub users_unknown: HashSet<Id>,
    pub users_task: Option<Task<()>>,
    /// Refreshes everyone's status every `STATUS_POLL` (the server only pushes my own changes).
    pub status_poll: Option<Task<()>>,
    pub fetching_channels: HashSet<Id>,
    pub fetching_categories: HashSet<Id>,
    pub images: HashMap<ImageKey, ImageState>,
    pub typing_sent: HashMap<(Id, Id), i64>,
    pub typing_timer: Option<Task<()>>,
    pub outbox: VecDeque<Id>,
    pub outgoing: HashMap<Id, Outgoing>,
    /// Pending id of the `create_post` request under way.
    pub sending: Option<Id>,
    pub unsealed: HashMap<Id, Unsealed>,
    /// Generation of each pending post's send timer (`SEND_TIMEOUT_MS`); a retry restarts it.
    pub send_timers: HashMap<Id, u64>,
    pub send_timer_seq: u64,
    pub uploads: HashMap<String, Upload>,
    pub upload_seq: u64,
    pub dirty_drafts: HashSet<DraftKey>,
    pub drafts_timer: Option<Task<()>>,
    pub snapshot_timer: Option<Task<()>>,
    pub dirty_timelines: HashSet<Id>,
    pub view_timer: Option<Task<()>>,
    pub view_queue: HashSet<Id>,
    /// The user marked this (viewed) channel unread: don't auto-read it until they leave it.
    pub hold_unread: Option<Id>,
    pub reveal_queue: Vec<Id>,
    pub reveal_running: bool,
    /// Posts whose notification waits for their decryption.
    pub notify_after_reveal: HashMap<Id, bool>,
    pub totals_queue: HashSet<Id>,
    pub totals_timer: Option<Task<()>>,
    /// Debounced save of the `recent_emojis` preference.
    pub recent_emoji_timer: Option<Task<()>>,
    pub disconnected_at: Option<i64>,
    /// Collapsed-reply-threads mode the timelines were built with.
    pub crt: Option<bool>,
    pub ever_connected: bool,
    /// Search archive (decrypted posts in the database): posts to store (as they were when
    /// queued: they may be unloaded before the write), posts and channels to forget, written
    /// together after a short pause.
    pub archive_store: HashMap<Id, (Post, Revealed)>,
    /// Posts whose current content can't be read, to drop archived older versions of.
    pub archive_outdated: HashMap<Id, mm_api::models::JsonMap>,
    pub archive_forget: Vec<Id>,
    pub archive_forget_channels: Vec<Id>,
    pub archive_timer: Option<Task<()>>,
    /// What was last written to the archive per post (text and edit), to skip unchanged ones.
    pub archived: HashMap<Id, u64>,
    /// `note_for_archive` queued something: schedule a write after this batch of changes.
    pub archive_pending: bool,
    pub _quit: Option<Subscription>,
}

impl Runtime {
    pub fn new(db: Option<Arc<Db>>, writer: Option<super::writer::Writer>, cache_dir: PathBuf, dev: bool, offline: bool) -> Self {
        Runtime {
            offline,
            dev,
            db,
            writer,
            cache_dir,
            socket: None,
            socket_task: None,
            syncing: false,
            synced: false,
            resync_queued: false,
            auth_expired: false,
            fresh: HashSet::new(),
            users_queued: HashSet::new(),
            users_inflight: HashSet::new(),
            users_unknown: HashSet::new(),
            users_task: None,
            status_poll: None,
            fetching_channels: HashSet::new(),
            fetching_categories: HashSet::new(),
            images: HashMap::new(),
            typing_sent: HashMap::new(),
            typing_timer: None,
            outbox: VecDeque::new(),
            outgoing: HashMap::new(),
            sending: None,
            unsealed: HashMap::new(),
            send_timers: HashMap::new(),
            send_timer_seq: 0,
            uploads: HashMap::new(),
            upload_seq: 0,
            dirty_drafts: HashSet::new(),
            drafts_timer: None,
            snapshot_timer: None,
            dirty_timelines: HashSet::new(),
            view_timer: None,
            view_queue: HashSet::new(),
            hold_unread: None,
            reveal_queue: Vec::new(),
            reveal_running: false,
            notify_after_reveal: HashMap::new(),
            totals_queue: HashSet::new(),
            totals_timer: None,
            recent_emoji_timer: None,
            disconnected_at: None,
            crt: None,
            ever_connected: false,
            archive_store: HashMap::new(),
            archive_outdated: HashMap::new(),
            archive_forget: Vec::new(),
            archive_forget_channels: Vec::new(),
            archive_timer: None,
            archived: HashMap::new(),
            archive_pending: false,
            _quit: None,
        }
    }
}

/// Puts cached posts into a timeline at startup (marked stale: refreshed on open).
pub(super) fn restore_timeline(state: &mut ServerState, channel_id: &str, mut posts: Vec<(Post, Option<Revealed>)>) {
    if state.crt_enabled() {
        // Root posts only in collapsed-reply-threads mode (a cache from before a switch).
        posts.retain(|(p, _)| p.root_id.is_empty());
    }
    posts.retain(|(p, _)| !state.deleted.contains(&p.id) && !state.deleted.contains(&p.root_id));
    if posts.is_empty() {
        return;
    }
    let mut order = Vec::with_capacity(posts.len());
    let mut last = 0;
    for (p, revealed) in posts {
        last = last.max(p.update_at);
        order.push(p.id.clone());
        let id = p.id.clone();
        // From the cache: not seen from the server yet this session (it may have been deleted).
        state.unconfirmed.insert(id.clone());
        state.posts.insert(id, PostEntry { post: p, state: SendState::Sent, revealed, unsealed: false });
    }
    let tl = state.timelines.entry(channel_id.to_string()).or_default();
    tl.order = order;
    tl.loaded = true;
    tl.has_older = true;
    tl.last_sync_at = last;
}


impl Session {
    // ---------------------------------------------------------------- request helpers

    pub(super) fn bg<T: Send + 'static>(
        &self,
        cx: &mut Cx,
        f: impl FnOnce(&Client) -> ApiResult<T> + Send + 'static,
    ) -> Task<ApiResult<T>> {
        let client = self.client.clone();
        cx.background_spawn(async move { f(&client) })
    }

    /// Fire-and-forget request; `done` runs on the main thread. Skipped for offline sessions.
    pub(super) fn call<T: Send + 'static>(
        &mut self,
        cx: &mut Cx,
        f: impl FnOnce(&Client) -> ApiResult<T> + Send + 'static,
        done: impl FnOnce(&mut Session, ApiResult<T>, &mut Cx) + 'static,
    ) {
        if self.rt.offline {
            return;
        }
        let task = self.bg(cx, f);
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Err(e) = &r {
                    s.check_auth(e, cx);
                }
                done(s, r, cx)
            });
        })
        .detach();
    }

    /// Request the caller awaits; `done` merges the result into state first.
    pub(super) fn request<T: Send + 'static, R: 'static>(
        &mut self,
        cx: &mut Cx,
        f: impl FnOnce(&Client) -> ApiResult<T> + Send + 'static,
        done: impl FnOnce(&mut Session, T, &mut Cx) -> R + 'static,
    ) -> Task<Result<R>> {
        if self.rt.offline {
            return Task::ready(Err(anyhow!("Not connected to a server")));
        }
        let task = self.bg(cx, f);
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |s, cx| match r {
                Ok(v) => Ok(done(s, v, cx)),
                Err(e) => {
                    s.check_auth(&e, cx);
                    Err(anyhow::Error::new(e))
                }
            })?
        })
    }

    /// Fire-and-forget with an error toast (and an optional rollback).
    pub(super) fn call_or_toast<T: Send + 'static>(
        &mut self,
        cx: &mut Cx,
        what: &'static str,
        f: impl FnOnce(&Client) -> ApiResult<T> + Send + 'static,
        rollback: impl FnOnce(&mut Session, &mut Cx) + 'static,
    ) {
        self.call(cx, f, move |s, r, cx| {
            if let Err(e) = r {
                rollback(s, cx);
                s.toast_error(what, &e, cx);
            }
        });
    }

    pub(super) fn toast_error(&mut self, what: &str, e: &ApiError, cx: &mut Cx) {
        if e.is_auth() {
            return;
        }
        let text = if e.is_network() { format!("{what}: you're offline") } else { format!("{what}: {e}") };
        cx.emit(SessionEvent::Notify(Notice::error(text)));
    }

    pub(super) fn check_auth(&mut self, e: &ApiError, cx: &mut Cx) {
        if !e.is_auth() || self.rt.auth_expired {
            return;
        }
        // A 401 on an endpoint that needs extra permissions is not an expired session; only
        // `me`-style failures count. Verify once in the background.
        let client = self.client.clone();
        let check = cx.background_spawn(async move { client.me() });
        cx.spawn(async move |this, cx| {
            if let Err(e) = check.await {
                if e.is_auth() {
                    let _ = this.update(cx, |s, cx| s.session_expired(cx));
                }
            }
        })
        .detach();
    }

    pub(super) fn session_expired(&mut self, cx: &mut Cx) {
        if self.rt.auth_expired {
            return;
        }
        self.rt.auth_expired = true;
        self.rt.socket = None;
        self.rt.socket_task = None;
        self.state.connection = Connection::AuthExpired;
        cx.emit(SessionEvent::Connection);
        cx.emit(SessionEvent::AuthExpired);
        cx.notify();
    }

    // ---------------------------------------------------------------- changes → events

    pub(super) fn apply(&mut self, changes: Vec<Change>, cx: &mut Cx) {
        if changes.is_empty() {
            return;
        }
        let mut events: Vec<SessionEvent> = Vec::new();
        let mut users: Vec<Id> = Vec::new();
        let mut users_event = false;
        let (mut sidebar, mut connection, mut drafts) = (false, false, false);
        let mut fetch_users: Vec<Id> = Vec::new();
        for c in changes {
            match c {
                Change::Connection => connection = true,
                Change::Sidebar => sidebar = true,
                Change::Drafts => drafts = true,
                Change::Users(ids) => {
                    users_event = true;
                    for id in ids {
                        if let Some(ImageState::Ready(_) | ImageState::Failed) = self.rt.images.get(&ImageKey::Avatar(id.clone())) {
                            // Picture may have changed: re-resolve on next request.
                            if self.avatar_path(&id).is_some_and(|p| !p.exists()) {
                                self.rt.images.remove(&ImageKey::Avatar(id.clone()));
                            }
                        }
                        if !users.contains(&id) {
                            users.push(id);
                        }
                    }
                }
                Change::Posts { channel_id, change } => {
                    let order = (!matches!(change, PostsChange::Updated(_) | PostsChange::Removed(_))).then(|| self.state.timeline(&channel_id).map(|t| t.order.clone())).flatten();
                    self.note_for_archive(order.as_ref(), &change);
                    self.rt.dirty_timelines.insert(channel_id.clone());
                    let ev = SessionEvent::Posts { channel_id, change };
                    if !events.contains(&ev) {
                        events.push(ev);
                    }
                }
                Change::Thread { root_id, change } => {
                    let order = (!matches!(change, PostsChange::Updated(_) | PostsChange::Removed(_))).then(|| self.state.thread(&root_id).map(|t| t.order.clone())).flatten();
                    self.note_for_archive(order.as_ref(), &change);
                    let ev = SessionEvent::Thread { root_id, change };
                    if !events.contains(&ev) {
                        events.push(ev);
                    }
                }
                Change::Threads { team_id } => {
                    let ev = SessionEvent::Threads { team_id };
                    if !events.contains(&ev) {
                        events.push(ev);
                    }
                }
                Change::Typing { channel_id, root_id } => {
                    let ev = SessionEvent::Typing { channel_id, root_id };
                    if !events.contains(&ev) {
                        events.push(ev);
                    }
                }
                Change::NewPost { post_id, mentioned } => {
                    let waiting = self.state.post(&post_id).is_some_and(|e| e.post.is_encrypted() && e.revealed.is_none())
                        && self.cipher.is_some();
                    if waiting {
                        self.rt.notify_after_reveal.insert(post_id, mentioned);
                    } else {
                        crate::notify::post_arrived(&self.state, &post_id, mentioned, cx);
                    }
                }
                Change::FetchChannel(id) => self.fetch_channel(&id, cx),
                Change::FetchUsers(ids) => fetch_users.extend(ids),
                Change::FetchCategories(team) => self.fetch_categories(&team, cx),
                Change::FetchTeams => self.sync(false, cx),
                Change::FetchPrefs => self.fetch_prefs(cx),
                Change::FetchConfig => self.fetch_config(cx),
                Change::FetchThread(root) => {
                    if self.state.threads.get(&root).is_some_and(|t| t.loaded) {
                        self.open_thread(&root, cx);
                    }
                }
                Change::FetchThreadTotals(team) => self.queue_thread_totals(team, cx),
                Change::Reveal(id) => self.queue_reveal(id, cx),
                Change::Viewed(id) => self.queue_view(&id, cx),
                Change::Forget(ids) => {
                    for id in &ids {
                        self.rt.archived.remove(id);
                    }
                    // A deleted root takes its replies along.
                    self.unqueue_archive(|p| ids.contains(&p.id) || ids.contains(&p.root_id));
                    self.rt.archive_forget.extend(ids);
                    self.schedule_archive(cx);
                }
                Change::CheckArchive { channel_id, from, to } => self.check_archive(channel_id, from, to, cx),
                Change::ForgetChannel(id) => {
                    let gone: Vec<Id> = self.rt.archived.keys().filter(|p| self.state.post(p).is_none_or(|e| e.post.channel_id == id)).cloned().collect();
                    for p in gone {
                        self.rt.archived.remove(&p);
                    }
                    self.unqueue_archive(|p| p.channel_id == id);
                    self.rt.archive_forget_channels.push(id);
                    self.schedule_archive(cx);
                }
            }
        }
        if !fetch_users.is_empty() {
            self.ensure_users(&fetch_users, cx);
        }
        // Also for posts waiting for their conversation, which may be there now.
        if std::mem::take(&mut self.rt.archive_pending) || !self.rt.archive_store.is_empty() {
            self.schedule_archive(cx);
        }
        if connection {
            cx.emit(SessionEvent::Connection);
        }
        if sidebar {
            cx.emit(SessionEvent::Sidebar);
            crate::notify::refresh_badge_deferred(cx);
        }
        if users_event {
            cx.emit(SessionEvent::Users(users));
        }
        if drafts {
            cx.emit(SessionEvent::Drafts);
        }
        for ev in events {
            cx.emit(ev);
        }
        if sidebar || connection {
            cx.notify();
        }
        if sidebar {
            // Counts from the server (sync, member refetch, stale cache) may say the channel on
            // screen is unread: it is not.
            self.auto_read_viewing(cx);
        }
        self.check_crt_mode(cx);
        self.schedule_snapshot(cx);
    }

    /// Collapsed reply threads switched (server config or user preference): rebuild timelines,
    /// which hold root posts only while it is on.
    fn check_crt_mode(&mut self, cx: &mut Cx) {
        if !self.rt.synced {
            return;
        }
        let crt = self.state.crt_enabled();
        let before = self.rt.crt.replace(crt);
        if before.is_none_or(|b| b == crt) {
            return;
        }
        let channels: Vec<Id> = self.state.timelines.keys().cloned().collect();
        self.rt.fresh.clear();
        for ch in channels {
            let pending: Vec<Id> = self
                .state
                .timeline(&ch)
                .map(|t| t.order.iter().filter(|id| self.state.post(id).is_some_and(|e| e.state != SendState::Sent)).cloned().collect())
                .unwrap_or_default();
            if let Some(tl) = self.state.timelines.get_mut(&ch) {
                tl.order = pending;
                tl.loaded = false;
                tl.loading_newer = false;
                tl.loading_older = false;
                tl.has_newer = false;
            }
            self.rt.dirty_timelines.insert(ch.clone());
            cx.emit(SessionEvent::Posts { channel_id: ch.clone(), change: PostsChange::Reset });
            if self.state.viewing_channel.as_deref() == Some(ch.as_str()) {
                self.fetch_page(&ch, Page::Latest, cx);
            }
        }
    }

    // ---------------------------------------------------------------- startup

    pub(super) fn start(&mut self, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        self.rt._quit = Some(cx.on_app_quit(|this, cx| {
            this.flush_now(cx);
            // Plaintext temp copies (pasted images, opened attachments).
            crate::ui::safety::clear_private_temp();
            async {}
        }));
        self.start_socket(cx);
        self.sync(true, cx);
    }

    pub(super) fn start_socket(&mut self, cx: &mut Cx) {
        let Some(token) = self.client.token().cloned() else { return };
        match mm_api::ws::connect(self.client.base_url(), token, || {}) {
            Ok(handle) => {
                let rx = handle.events();
                self.rt.socket = Some(handle);
                self.rt.socket_task = Some(cx.spawn(async move |this, cx| {
                    while let Ok(ev) = rx.recv().await {
                        if this.update(cx, |s, cx| s.on_socket(ev, cx)).is_err() {
                            break;
                        }
                    }
                }));
            }
            Err(e) => log::warn!("websocket thread: {e}"),
        }
    }

    fn on_socket(&mut self, ev: SocketEvent, cx: &mut Cx) {
        match ev {
            SocketEvent::Connected { resumed, .. } => {
                let gap = self.rt.disconnected_at.take();
                self.state.connection = Connection::Online;
                cx.emit(SessionEvent::Connection);
                cx.notify();
                let first = !self.rt.ever_connected;
                self.rt.ever_connected = true;
                if first {
                    if !self.rt.synced && !self.rt.syncing {
                        self.sync(true, cx);
                    }
                } else if !resumed || gap.is_some_and(|at| now_ms() - at > 60 * 60 * 1000) {
                    self.rt.disconnected_at = gap;
                    // Events were missed; what arrives from now on is known to exist.
                    self.state.unconfirm_posts();
                    self.sync(false, cx);
                } else {
                    self.pump_outbox(cx);
                }
            }
            SocketEvent::Disconnected { reason, retry_in, attempt } => {
                log::info!("websocket disconnected ({reason}); attempt {attempt}");
                if self.rt.disconnected_at.is_none() {
                    self.rt.disconnected_at = Some(now_ms());
                }
                let retry_at_ms = now_ms() + retry_in.map(|d| d.as_millis() as i64).unwrap_or(0);
                self.state.connection = Connection::Reconnecting { attempt, retry_at_ms };
                cx.emit(SessionEvent::Connection);
                cx.notify();
            }
            SocketEvent::AuthFailed => self.session_expired(cx),
            SocketEvent::Event(mm_api::models::WsEvent::Call(ev)) => cx.emit(SessionEvent::Call(ev)),
            SocketEvent::Event(ev) => {
                let typing = matches!(ev, mm_api::models::WsEvent::Typing { .. });
                let follow_up = self.ws_follow_up(&ev);
                if let mm_api::models::WsEvent::PostUnread { channel_id, .. } = &ev {
                    if self.state.viewing_channel.as_ref() == Some(channel_id) {
                        self.rt.hold_unread = Some(channel_id.clone());
                    }
                }
                let changes = self.state.apply_ws(ev, now_ms());
                self.apply(changes, cx);
                if typing {
                    self.schedule_typing_expiry(cx);
                }
                if let Some(f) = follow_up {
                    self.run_ws_follow_up(f, cx);
                }
            }
        }
    }

    /// Full (`full`: + custom emoji) sync of teams, channels, members, prefs, categories, users.
    pub(super) fn sync(&mut self, full: bool, cx: &mut Cx) {
        if self.rt.offline || self.rt.auth_expired {
            return;
        }
        if self.rt.syncing {
            self.rt.resync_queued = true;
            return;
        }
        self.rt.syncing = true;
        let task = self.bg(cx, move |c| store::sync::fetch(c, full));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| s.sync_done(r, full, cx));
        })
        .detach();
    }

    fn sync_done(&mut self, r: ApiResult<SyncData>, full: bool, cx: &mut Cx) {
        self.rt.syncing = false;
        match r {
            Ok(data) => {
                let first = !self.rt.synced;
                self.rt.synced = true;
                if self.rt.status_poll.is_none() {
                    self.start_status_poll(cx);
                }
                if let Some(me) = &data.me {
                    if !self.state.me.is_empty() && self.state.me != me.id {
                        self.drop_foreign_cache(&me.id, cx);
                    }
                }
                let changes = self.state.apply_sync(data);
                if self.state.server.name.is_empty() || first {
                    self.state.server.name = self.state.server.config.site_name().to_string();
                }
                if let Some(db) = &self.rt.db {
                    if !self.rt.dev || true {
                        let _ = db.upsert_server(&self.state.server);
                    }
                }
                // Invalidate avatars whose pictures changed while we were away.
                self.apply(changes, cx);
                cx.emit(SessionEvent::Synced);
                if self.state.server.config.allow_synced_drafts() {
                    self.fetch_server_drafts(cx);
                }
                self.catch_up_timelines(first, cx);
                self.sweep_archive(cx);
                self.pump_outbox(cx);
                crate::notify::refresh_badge_deferred(cx);
            }
            Err(e) => {
                log::warn!("sync failed: {e}");
                self.check_auth(&e, cx);
                if e.is_network() && self.state.connection == Connection::Connecting {
                    self.state.connection = Connection::Offline;
                    cx.emit(SessionEvent::Connection);
                    cx.notify();
                }
            }
        }
        if self.rt.resync_queued {
            self.rt.resync_queued = false;
            self.sync(full, cx);
        }
    }

    /// A catch-up reports every change and deletion since the timeline was loaded or cached: what
    /// is left of it exists. Cached messages reach the archive here.
    pub(super) fn timeline_confirmed(&mut self, channel_id: &str, cx: &mut Cx) {
        let ids = self.state.timeline(channel_id).map(|t| t.order.clone()).unwrap_or_default();
        for id in &ids {
            self.state.unconfirmed.remove(id);
            self.note_post_for_archive(id);
        }
        if std::mem::take(&mut self.rt.archive_pending) {
            self.schedule_archive(cx);
        }
    }

    /// Asks the server about archived posts of a loaded stretch that didn't come with it.
    fn check_archive(&mut self, channel_id: Id, from: i64, to: i64, cx: &mut Cx) {
        let Some(db) = self.rt.db.clone().filter(|_| !self.rt.offline) else { return };
        let (server_id, owner) = (self.state.server.id.clone(), self.state.me.clone());
        cx.spawn(async move |this, cx| {
            let archived = cx.background_spawn(async move { db.archive_ids(&server_id, &owner, &channel_id, from, to).unwrap_or_default() }).await;
            let check = this.update(cx, |s, cx| {
                let missing = archived.into_iter().filter(|id| s.state.post(id).is_none() || s.state.unconfirmed.contains(id)).collect();
                s.verify_archived(missing, cx)
            });
            if let Ok(check) = check {
                check.await;
            }
        })
        .detach();
    }

    /// Checks archived posts with the server: ones it no longer has are forgotten and unloaded,
    /// edited ones decrypted again. Without an answer they stay as they are.
    pub(super) fn verify_archived(&self, ids: Vec<Id>, cx: &mut Cx) -> Task<()> {
        if ids.is_empty() || self.rt.offline {
            return Task::ready(());
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let asked = ids.clone();
            let answer = cx.background_spawn(async move { client.existing_posts(&asked) }).await;
            let _ = this.update(cx, |s, cx| match answer {
                Ok((posts, withheld_until)) => {
                    let live: Vec<Post> = posts.into_iter().filter(|p| p.delete_at == 0).collect();
                    let present: HashSet<&str> = live.iter().map(|p| p.id.as_str()).collect();
                    // Posts the server withholds (history limit) still exist.
                    let exists = |id: &Id| withheld_until > 0 && s.state.post(id).is_none_or(|e| e.post.create_at <= withheld_until);
                    let gone: Vec<Id> = ids.iter().filter(|id| !present.contains(id.as_str()) && !exists(id)).cloned().collect();
                    let mut changes = s.state.add_loose_posts(&live);
                    if !gone.is_empty() {
                        log::debug!("search archive: {} archived posts no longer exist", gone.len());
                        changes.extend(s.state.unload_deleted(&gone));
                        changes.push(Change::Forget(gone));
                    }
                    s.apply(changes, cx);
                }
                Err(e) => log::info!("search archive: couldn't check posts with the server: {e}"),
            });
        })
    }

    /// Forgets the archive of conversations I'm no longer in (left on another device, removed
    /// while the app was closed). The synced list alone doesn't decide: the server is asked about
    /// each one missing from it.
    fn sweep_archive(&mut self, cx: &mut Cx) {
        let Some(db) = self.rt.db.clone() else { return };
        let (server_id, owner) = (self.state.server.id.clone(), self.state.me.clone());
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let archived = cx.background_spawn(async move { db.archive_channels(&server_id, &owner).unwrap_or_default() }).await;
            let missing = this.update(cx, |s, _| archived.into_iter().filter(|c| !s.state.members.contains_key(c)).collect::<Vec<Id>>());
            let Some(missing) = missing.ok().filter(|m| !m.is_empty()) else { return };
            let gone: Vec<Id> = cx
                .background_spawn(async move {
                    // 404: not a member; 403: not allowed to see the channel at all.
                    let left = |e: &ApiError| matches!(e.status(), Some(403 | 404)) && !e.id().is_empty();
                    missing.into_iter().filter(|c| client.my_channel_member(c).is_err_and(|e| left(&e))).collect()
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                let changes: Vec<Change> = gone.into_iter().filter(|c| !s.state.members.contains_key(c)).map(Change::ForgetChannel).collect();
                s.apply(changes, cx);
            });
        })
        .detach();
    }

    /// The cache painted at start belongs to another user (dev database shared by QA instances
    /// when the per-user key could not be made): forget it before applying the sync.
    fn drop_foreign_cache(&mut self, me: &str, cx: &mut Cx) {
        log::warn!("the cached state belongs to another user; dropping it");
        let mut server = self.state.server.clone();
        server.user_id = me.to_string();
        server.last_team_id = None;
        let connection = self.state.connection.clone();
        let channels: Vec<Id> = self.state.timelines.keys().cloned().collect();
        let local_nicknames = std::mem::take(&mut self.state.local_nicknames);
        let previous = std::mem::take(&mut self.state.me);
        self.state = ServerState::new(server);
        self.state.connection = connection;
        if let Some(db) = &self.rt.db {
            if let Err(e) = db.switch_account(&self.state.server.id, &previous, me) {
                log::warn!("couldn't set the previous account's data aside: {e}");
            }
            self.state.drafts = db.drafts(&self.state.server.id).unwrap_or_default();
        }
        self.state.local_nicknames = local_nicknames;
        self.rt.dirty_drafts.clear();
        self.rt.dirty_timelines.clear();
        // Archive work queued for the other account (its rows stay theirs: reads are per account).
        self.rt.archive_store.clear();
        self.rt.archive_outdated.clear();
        self.rt.archived.clear();
        self.rt.crt = None;
        for channel_id in channels {
            cx.emit(SessionEvent::Posts { channel_id, change: PostsChange::Reset });
        }
        cx.emit(SessionEvent::Drafts);
    }

    /// After (re)connecting: refresh timelines and open threads.
    fn catch_up_timelines(&mut self, first: bool, cx: &mut Cx) {
        let gap = self.rt.disconnected_at.take().map(|at| now_ms() - at).unwrap_or(0);
        let viewing = self.state.viewing_channel.clone();
        let channels: Vec<Id> = self.state.timelines.iter().filter(|(_, t)| t.loaded).map(|(id, _)| id.clone()).collect();
        self.rt.fresh.clear();
        for ch in channels {
            let on_screen = viewing.as_deref() == Some(ch.as_str());
            if first {
                // Cached timelines: refresh the one on screen, the rest on open.
                if on_screen {
                    self.reload_channel(&ch, cx);
                }
                continue;
            }
            if !on_screen && gap > 60 * 60 * 1000 {
                self.state.timelines.remove(&ch);
                cx.emit(SessionEvent::Posts { channel_id: ch, change: PostsChange::Reset });
                continue;
            }
            self.fetch_since(&ch, cx);
        }
        if !first {
            if let Some(root) = self.state.viewing_thread.clone() {
                self.open_thread(&root, cx);
            }
            let teams: Vec<Id> = self.state.followed_threads.iter().filter(|(_, l)| l.loaded).map(|(t, _)| t.clone()).collect();
            for t in teams {
                self.load_threads(&t, false, cx);
            }
        }
    }

    /// Reloads a channel that came from the cache: the newest page, merged.
    pub(super) fn reload_channel(&mut self, channel_id: &str, cx: &mut Cx) {
        let has_unread_far = self.state.unread(channel_id).messages > PAGE_SIZE;
        if has_unread_far {
            self.load_around_unread(channel_id, cx);
        } else {
            self.fetch_page(channel_id, Page::Latest, cx);
        }
    }

    pub(super) fn fetch_since(&mut self, channel_id: &str, cx: &mut Cx) {
        let since = self.state.timeline(channel_id).map(|t| t.last_sync_at).unwrap_or(0);
        if since == 0 {
            self.fetch_page(channel_id, Page::Latest, cx);
            return;
        }
        log::debug!("fetch since {since} of {channel_id}");
        let ch = channel_id.to_string();
        let crt = self.state.crt_enabled();
        self.call(
            cx,
            move |c| c.posts(&ch, &PostsQuery { since: Some(since), collapsed_threads: crt, ..Default::default() }),
            {
                let ch = channel_id.to_string();
                move |s, r: ApiResult<PostList>, cx| match r {
                    Ok(list) if list.order.len() >= 1000 => {
                        s.state.timelines.remove(&ch);
                        s.fetch_page(&ch, Page::Latest, cx);
                    }
                    Ok(list) => {
                        s.rt.fresh.insert(ch.clone());
                        let changes = s.state.apply_page(&ch, &list, Page::Since, PAGE_SIZE);
                        s.apply(changes, cx);
                        s.timeline_confirmed(&ch, cx);
                    }
                    Err(e) => log::warn!("catch-up of {ch} failed: {e}"),
                }
            },
        );
    }

    /// Requests a page (`Latest`, `Older`, `Newer`) of a channel.
    pub(super) fn fetch_page(&mut self, channel_id: &str, page: Page, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        let crt = self.state.crt_enabled();
        let tl = self.state.timelines.entry(channel_id.to_string()).or_default();
        fn anchor_of<'a>(mut ids: impl Iterator<Item = &'a Id>, posts: &HashMap<Id, PostEntry>) -> Option<Id> {
            ids.find(|id| posts.get(*id).is_some_and(|e| e.state == SendState::Sent)).cloned()
        }
        let mut q = PostsQuery { per_page: PAGE_SIZE, collapsed_threads: crt, ..Default::default() };
        match page {
            Page::Latest => {
                if tl.loading_newer && tl.loading_older {
                    return;
                }
                tl.loading_newer = true;
                tl.loading_older = true;
            }
            Page::Older => {
                if tl.loading_older || !tl.has_older {
                    return;
                }
                let Some(before) = anchor_of(tl.order.iter(), &self.state.posts) else {
                    return self.fetch_page(channel_id, Page::Latest, cx);
                };
                let tl = self.state.timelines.get_mut(channel_id).unwrap();
                tl.loading_older = true;
                q.before = Some(before);
            }
            Page::Newer => {
                if tl.loading_newer || !tl.has_newer {
                    return;
                }
                let Some(after) = anchor_of(tl.order.iter().rev(), &self.state.posts) else {
                    return self.fetch_page(channel_id, Page::Latest, cx);
                };
                let tl = self.state.timelines.get_mut(channel_id).unwrap();
                tl.loading_newer = true;
                q.after = Some(after);
            }
            _ => return,
        }
        log::debug!("fetch {page:?} of {channel_id}");
        let ch = channel_id.to_string();
        let ch2 = ch.clone();
        self.call(cx, move |c| c.posts(&ch2, &q), move |s, r, cx| s.page_done(&ch, page, r, cx));
    }

    fn page_done(&mut self, channel_id: &str, page: Page, r: ApiResult<PostList>, cx: &mut Cx) {
        match r {
            Ok(list) => {
                if matches!(page, Page::Latest) {
                    self.rt.fresh.insert(channel_id.to_string());
                }
                let changes = self.state.apply_page(channel_id, &list, page, PAGE_SIZE);
                self.apply(changes, cx);
            }
            Err(e) => {
                if let Some(tl) = self.state.timelines.get_mut(channel_id) {
                    tl.loading_older = false;
                    tl.loading_newer = false;
                }
                cx.emit(SessionEvent::Posts { channel_id: channel_id.to_string(), change: PostsChange::Reset });
                self.toast_error("Couldn't load messages", &e, cx);
            }
        }
    }

    pub(super) fn load_around_unread(&mut self, channel_id: &str, cx: &mut Cx) {
        let ch = channel_id.to_string();
        let crt = self.state.crt_enabled();
        if let Some(tl) = self.state.timelines.get_mut(channel_id) {
            tl.loading_newer = true;
            tl.loading_older = true;
        }
        let ch2 = ch.clone();
        self.call(cx, move |c| c.posts_around_unread(&ch2, 30, 30, crt), move |s, r, cx| match r {
            Ok(list) => {
                s.rt.fresh.insert(ch.clone());
                let has_newer = !list.next_post_id.is_empty();
                let changes = s.state.apply_page(&ch, &list, Page::Around { has_newer }, PAGE_SIZE);
                if let Some(tl) = s.state.timelines.get_mut(&ch) {
                    tl.has_older = !list.prev_post_id.is_empty() || list.order.len() >= 30;
                }
                s.apply(changes, cx);
            }
            Err(e) => s.page_done(&ch, Page::Latest, Err(e), cx),
        });
    }

    // ---------------------------------------------------------------- single fetches

    pub(super) fn fetch_channel(&mut self, channel_id: &str, cx: &mut Cx) {
        if self.rt.offline || !self.rt.fetching_channels.insert(channel_id.to_string()) {
            return;
        }
        let ch = channel_id.to_string();
        self.call(
            cx,
            move |c| {
                let channel = c.channel(&ch)?;
                let member = c.my_channel_member(&ch).ok();
                let gm_users = if channel.kind == ChannelType::Group { c.users_in_channel(&ch, 0, 20).ok() } else { None };
                Ok((channel, member, gm_users))
            },
            {
                let ch = channel_id.to_string();
                move |s, r: ApiResult<(Channel, Option<ChannelMember>, Option<Vec<User>>)>, cx| {
                    s.rt.fetching_channels.remove(&ch);
                    match r {
                        Ok((channel, member, gm_users)) => {
                            let team = channel.team_id.clone();
                            let mut changes = s.state.upsert_channel(channel);
                            if let Some(users) = gm_users {
                                s.state.channel_users.insert(ch.clone(), users.iter().map(|u| u.id.clone()).collect());
                                changes.extend(s.state.add_users(users));
                            }
                            if let Some(m) = member {
                                changes.extend(s.state.upsert_member(m));
                                // The server files new channels into a category; fetch it.
                                let cat_team = if team.is_empty() {
                                    s.state.home_team().map(String::from)
                                } else {
                                    Some(team)
                                };
                                if let Some(t) = cat_team {
                                    if s.state.category_of(&ch).is_none() {
                                        changes.push(Change::FetchCategories(t));
                                    }
                                }
                            }
                            s.apply(changes, cx);
                        }
                        Err(e) => log::warn!("fetch channel {ch}: {e}"),
                    }
                }
            },
        );
    }

    pub(super) fn fetch_categories(&mut self, team_id: &str, cx: &mut Cx) {
        if self.rt.offline || !self.rt.fetching_categories.insert(team_id.to_string()) {
            return;
        }
        let t = team_id.to_string();
        let t2 = t.clone();
        self.call(cx, move |c| c.categories(&t2), move |s, r, cx| {
            s.rt.fetching_categories.remove(&t);
            if let Ok(cats) = r {
                let changes = s.state.set_categories(&t, cats);
                s.apply(changes, cx);
            }
        });
    }

    fn fetch_prefs(&mut self, cx: &mut Cx) {
        self.call(cx, |c| c.preferences(), |s, r, cx| {
            if let Ok(p) = r {
                let changes = s.state.set_prefs(p);
                s.apply(changes, cx);
            }
        });
    }

    fn fetch_config(&mut self, cx: &mut Cx) {
        self.call(cx, |c| c.client_config(), |s, r, cx| {
            if let Ok(cfg) = r {
                s.state.server.config = cfg;
                s.apply(vec![Change::Sidebar, Change::Connection], cx);
            }
        });
    }

    fn queue_thread_totals(&mut self, team: Id, cx: &mut Cx) {
        if self.rt.offline || team.is_empty() {
            return;
        }
        self.rt.totals_queue.insert(team);
        if self.rt.totals_timer.is_some() {
            return;
        }
        self.rt.totals_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = this.update(cx, |s, cx| {
                s.rt.totals_timer = None;
                let teams: Vec<Id> = s.rt.totals_queue.drain().collect();
                for t in teams {
                    let t2 = t.clone();
                    s.call(cx, move |c| c.user_thread_totals(&t2), move |s, r, cx| {
                        if let Ok(tt) = r {
                            let list = s.state.followed_threads.entry(t.clone()).or_default();
                            list.total = tt.total;
                            list.total_unread_threads = tt.total_unread_threads;
                            list.total_unread_mentions = tt.total_unread_mentions;
                            s.apply(vec![Change::Threads { team_id: t }, Change::Sidebar], cx);
                        }
                    });
                }
            });
        }));
    }

    // ---------------------------------------------------------------- users

    /// Queues profile (+ status) fetches; one batched request per frame.
    pub(super) fn queue_users(&mut self, ids: &[Id], cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        for id in ids {
            if id.is_empty()
                || self.rt.users_inflight.contains(id)
                || self.rt.users_unknown.contains(id)
                || (self.state.users.contains_key(id) && self.state.statuses.contains_key(id))
            {
                continue;
            }
            self.rt.users_queued.insert(id.clone());
        }
        if self.rt.users_queued.is_empty() || self.rt.users_task.is_some() {
            return;
        }
        self.rt.users_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(30)).await;
            let _ = this.update(cx, |s, cx| s.flush_user_queue(cx));
        }));
    }

    /// Mattermost sends `status_change` only to the user whose status changed, so other people's
    /// statuses are polled, like the official clients do.
    fn start_status_poll(&mut self, cx: &mut Cx) {
        self.rt.status_poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(STATUS_POLL).await;
            if this.update(cx, |s, cx| s.poll_statuses(cx)).is_err() {
                break;
            }
        }));
    }

    fn poll_statuses(&mut self, cx: &mut Cx) {
        if self.rt.offline || self.rt.auth_expired || !self.rt.synced {
            return;
        }
        let mut ids: Vec<Id> = self.state.statuses.keys().cloned().collect();
        if !self.state.me.is_empty() && !ids.contains(&self.state.me) {
            ids.push(self.state.me.clone());
        }
        self.call(
            cx,
            move |c| {
                let mut out: Vec<Status> = Vec::new();
                for chunk in ids.chunks(100) {
                    out.extend(c.statuses_by_ids(chunk)?);
                }
                Ok(out)
            },
            |s, r, cx| match r {
                Ok(statuses) => {
                    let changes = s.state.set_statuses(&statuses);
                    s.apply(changes, cx);
                }
                Err(e) => log::warn!("status refresh failed: {e}"),
            },
        );
    }

    fn flush_user_queue(&mut self, cx: &mut Cx) {
        self.rt.users_task = None;
        let ids: Vec<Id> = self.rt.users_queued.drain().collect();
        if ids.is_empty() {
            return;
        }
        self.rt.users_inflight.extend(ids.iter().cloned());
        let profiles: Vec<Id> = ids.iter().filter(|id| !self.state.users.contains_key(*id)).cloned().collect();
        let requested = ids.clone();
        self.call(
            cx,
            move |c| {
                let mut users = Vec::new();
                for chunk in profiles.chunks(100) {
                    users.extend(c.users_by_ids(chunk)?);
                }
                let mut statuses: Vec<Status> = Vec::new();
                for chunk in ids.chunks(100) {
                    statuses.extend(c.statuses_by_ids(chunk).unwrap_or_default());
                }
                Ok((users, statuses))
            },
            move |s, r, cx| {
                for id in &requested {
                    s.rt.users_inflight.remove(id);
                }
                match r {
                    Ok((users, statuses)) => {
                        for id in &requested {
                            if !s.state.users.contains_key(id) && !users.iter().any(|u| u.id == *id) {
                                s.rt.users_unknown.insert(id.clone());
                            }
                            if !statuses.iter().any(|st| st.user_id == *id) {
                                s.state.statuses.entry(id.clone()).or_insert(Presence::Offline);
                            }
                        }
                        let mut changes = s.state.add_users(users);
                        changes.extend(s.state.set_statuses(&statuses));
                        s.apply(changes, cx);
                    }
                    Err(e) => log::warn!("user fetch failed: {e}"),
                }
                if !s.rt.users_queued.is_empty() {
                    let q: Vec<Id> = s.rt.users_queued.drain().collect();
                    s.queue_users(&q, cx);
                }
            },
        );
    }

    // ---------------------------------------------------------------- typing

    pub(super) fn schedule_typing_expiry(&mut self, cx: &mut Cx) {
        if self.rt.typing_timer.is_some() {
            return;
        }
        self.rt.typing_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this
                    .update(cx, |s, cx| {
                        let (changes, next) = s.state.expire_typing(now_ms());
                        s.apply(changes, cx);
                        if next.is_none() {
                            s.rt.typing_timer = None;
                        }
                        next
                    })
                    .ok()
                    .flatten();
                let Some(next) = next else { break };
                let wait = (next - now_ms()).clamp(50, 60_000) as u64;
                cx.background_executor().timer(Duration::from_millis(wait + 20)).await;
            }
        }));
    }

    // ---------------------------------------------------------------- read state

    /// The channel on screen (key window, scrolled to the newest post) is read: mark it so
    /// locally at once (badges) and tell the server (debounced).
    pub(super) fn auto_read_viewing(&mut self, cx: &mut Cx) {
        let Some(ch) = self.state.viewing_channel.clone() else { return };
        if !self.state.reads_live(&ch) || self.rt.hold_unread.as_ref() == Some(&ch) {
            return;
        }
        let u = self.state.unread(&ch);
        if u.is_unread || u.messages > 0 || u.mentions > 0 {
            log::debug!("auto-read {ch}: {} unread, {} mentions", u.messages, u.mentions);
            self.mark_read_inner(&ch, cx);
        }
    }

    /// Tells the server a channel was viewed (debounced, batched).
    pub(super) fn queue_view(&mut self, channel_id: &str, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        self.rt.view_queue.insert(channel_id.to_string());
        if self.rt.view_timer.is_some() {
            return;
        }
        self.rt.view_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |s, cx| {
                s.rt.view_timer = None;
                let chans: Vec<Id> = s.rt.view_queue.drain().collect();
                for ch in chans {
                    log::debug!("view channel {ch}");
                    s.call(cx, move |c| c.view_channel(&ch, ""), |_, r, _| {
                        if let Err(e) = r {
                            log::warn!("view channel: {e}");
                        }
                    });
                }
            });
        }));
    }

    // ---------------------------------------------------------------- E2EE

    pub(super) fn queue_reveal(&mut self, post_id: Id, cx: &mut Cx) {
        if self.cipher.is_none() {
            return;
        }
        if !self.rt.reveal_queue.contains(&post_id) {
            self.rt.reveal_queue.push(post_id);
        }
        if self.rt.reveal_running {
            return;
        }
        self.rt.reveal_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                let job = this.update(cx, |s, _| {
                    let ids: Vec<Id> = std::mem::take(&mut s.rt.reveal_queue);
                    let posts: Vec<Post> = ids.iter().filter_map(|id| s.state.post(id).map(|e| e.post.clone())).collect();
                    if posts.is_empty() {
                        s.rt.reveal_running = false;
                        return None;
                    }
                    Some((s.cipher.clone()?, posts))
                });
                let Ok(Some((cipher, posts))) = job else {
                    let _ = this.update(cx, |s, _| s.rt.reveal_running = false);
                    break;
                };
                let results = cx
                    .background_spawn(async move {
                        posts.into_iter().map(|p| { let r = cipher.reveal(&p); (p, r) }).collect::<Vec<_>>()
                    })
                    .await;
                let _ = this.update(cx, |s, cx| s.reveal_done(results, cx));
            }
        })
        .detach();
    }

    fn reveal_done(&mut self, results: Vec<(Post, Option<Revealed>)>, cx: &mut Cx) {
        let mut changes = Vec::new();
        for (p, r) in results {
            let Some(e) = self.state.posts.get_mut(&p.id) else { continue };
            if e.post.message != p.message || e.post.props != p.props {
                continue; // edited meanwhile; a new reveal is queued
            }
            let same = e.revealed == r;
            e.revealed = r;
            // Also when it isn't in a timeline: an edit that can't be read must not leave the old
            // text findable. Nothing new about a post of the cache is archived until the server
            // has confirmed it: it may have been deleted.
            if !(same && self.state.unconfirmed.contains(&p.id)) {
                self.note_post_for_archive(&p.id);
            }
            if same {
                continue;
            }
            changes.push(Change::Posts { channel_id: p.channel_id.clone(), change: PostsChange::Updated(p.id.clone()) });
            if !p.root_id.is_empty() {
                changes.push(Change::Thread { root_id: p.root_id.clone(), change: PostsChange::Updated(p.id.clone()) });
            }
            if self.state.threads.contains_key(&p.id) {
                changes.push(Change::Thread { root_id: p.id.clone(), change: PostsChange::Updated(p.id.clone()) });
            }
            if let Some(mentioned) = self.rt.notify_after_reveal.remove(&p.id) {
                let mentioned = mentioned || self.state.mentions_me(self.state.post_text(&p.id));
                crate::notify::post_arrived(&self.state, &p.id, mentioned, cx);
            }
        }
        self.apply(changes, cx);
        if std::mem::take(&mut self.rt.archive_pending) {
            self.schedule_archive(cx);
        }
    }

    /// Lets the cipher learn the attachment keys of posts shown from a stored decryption (cache,
    /// search archive): it only knows those of posts it decrypted itself. What it reads is dropped.
    pub(super) fn learn_file_keys<'a>(&self, ids: impl IntoIterator<Item = &'a Id>, cx: &mut Cx) -> Task<()> {
        let Some(cipher) = self.cipher.clone() else { return Task::ready(()) };
        let posts: Vec<Post> = ids
            .into_iter()
            .filter_map(|id| self.state.post(id))
            .filter(|e| e.post.is_encrypted() && matches!(&e.revealed, Some(Revealed::Text { files, .. }) if !files.is_empty()))
            .map(|e| e.post.clone())
            .collect();
        if posts.is_empty() {
            return Task::ready(());
        }
        cx.background_spawn(async move {
            for p in &posts {
                let _ = cipher.reveal(p);
            }
        })
    }

    // ---------------------------------------------------------------- search archive

    pub(super) fn submit_write(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        match &self.rt.writer {
            Some(w) => w.submit(job),
            None => job(),
        }
    }

    fn submit_write_and_wait(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        match &self.rt.writer {
            Some(w) => w.submit_and_wait(job, Duration::from_secs(3)),
            None => job(),
        }
    }

    /// The server is being removed: nothing more of it may be written.
    pub(super) fn stop_writes(&mut self) {
        self.rt.archive_timer = None;
        self.rt.snapshot_timer = None;
        self.rt.archive_store.clear();
        self.rt.archive_outdated.clear();
        self.rt.archive_forget.clear();
        self.rt.archive_forget_channels.clear();
        self.rt.dirty_timelines.clear();
        self.rt.db = None;
    }

    /// "Keep decrypted history" changed. Off: forget what is queued (the purge clears the disk).
    /// On: store the decrypted messages that are loaded.
    pub(super) fn history_setting_changed(&mut self, keep: bool, cx: &mut Cx) {
        self.rt.archive_store.clear();
        self.rt.archived.clear();
        if keep {
            let ids: Vec<Id> = self.state.posts.keys().cloned().collect();
            for id in ids {
                self.note_post_for_archive(&id);
            }
            if std::mem::take(&mut self.rt.archive_pending) {
                self.schedule_archive(cx);
            }
        }
    }

    /// Queues the decrypted posts a timeline / thread change touched for the search archive
    /// (pages loaded, restored or scrolled back, sent, edited, decrypted), skipping ones stored
    /// unchanged before.
    fn note_for_archive(&mut self, order: Option<&Vec<Id>>, change: &PostsChange) {
        let ids: Vec<Id> = match (change, order) {
            (PostsChange::Updated(id), _) => vec![id.clone()],
            (PostsChange::Reset, Some(o)) => o.clone(),
            (PostsChange::Prepended(n), Some(o)) => o.iter().take(*n).cloned().collect(),
            (PostsChange::Appended(n), Some(o)) => o.iter().rev().take(*n).cloned().collect(),
            _ => return,
        };
        for id in ids {
            self.note_post_for_archive(&id);
        }
    }

    /// Queues one post for the archive if it is a readable encrypted post that changed since it
    /// was last stored. One that can't be read (or was edited to plain text) has an archived
    /// older version dropped instead.
    fn note_post_for_archive(&mut self, id: &str) {
        let Some(e) = self.state.posts.get(id) else { return };
        if e.state != SendState::Sent || e.unsealed || e.post.delete_at != 0 || e.post.is_ephemeral() {
            return;
        }
        let envelope = e.post.props.get(mm_api::models::E2EE_PROP);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let outdated = match &e.revealed {
            Some(Revealed::Text { text, files, verified }) if e.post.is_encrypted() => {
                let files: Vec<&Id> = files.iter().map(|f| &f.id).collect();
                std::hash::Hash::hash(&(text, files, *verified as u8, envelope.map(|v| v.to_string()), &e.post.root_id, &e.post.channel_id), &mut h);
                false
            }
            // Not decrypted yet: what is queued is the version before an edit.
            None if e.post.is_encrypted() => {
                self.rt.archive_store.remove(id);
                self.rt.archived.remove(id);
                return;
            }
            // A plain post that was never edited never was an encrypted one.
            _ if !e.post.is_encrypted() && e.post.edit_at == 0 => return,
            _ => {
                std::hash::Hash::hash(&("unreadable", envelope.map(|v| v.to_string())), &mut h);
                true
            }
        };
        let mark = std::hash::Hasher::finish(&h);
        if self.rt.archived.get(id) == Some(&mark) {
            return;
        }
        self.rt.archived.insert(id.to_string(), mark);
        if outdated {
            self.rt.archive_store.remove(id);
            self.rt.archive_outdated.insert(id.to_string(), e.post.props.clone());
        } else if let Some(r) = &e.revealed {
            self.rt.archive_outdated.remove(id);
            self.rt.archive_store.insert(id.to_string(), (e.post.clone(), r.clone()));
        }
        self.rt.archive_pending = true;
    }

    /// Takes posts out of what is queued to be stored.
    fn unqueue_archive(&mut self, gone: impl Fn(&Post) -> bool) {
        let archived = &mut self.rt.archived;
        self.rt.archive_store.retain(|id, (p, _)| {
            let drop = gone(p);
            if drop {
                archived.remove(id);
            }
            !drop
        });
    }

    /// Writes the archive changes after a short pause (they come in bursts: a page of posts).
    pub(super) fn schedule_archive(&mut self, cx: &mut Cx) {
        if self.rt.offline || self.rt.db.is_none() || self.rt.archive_timer.is_some() {
            return;
        }
        self.rt.archive_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            // Queued on the writer inside the update: clearing the timer drops this task.
            let _ = this.update(cx, |s, _| {
                s.rt.archive_timer = None;
                if let Some(job) = s.archive_job() {
                    s.submit_write(job);
                }
            });
        }));
    }

    /// The pending archive writes as a job for any thread. Removals go first: what is still
    /// queued to be stored was taken out of the queue when a removal covered it, so it is newer.
    pub(super) fn archive_job(&mut self) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        let db = self.rt.db.clone()?;
        let server_id = self.state.server.id.clone();
        // The archive belongs to the signed-in account.
        let owner = self.state.me.clone();
        let mut queued = std::mem::take(&mut self.rt.archive_store);
        if !super::keep_history() || owner.is_empty() {
            // Nothing decrypted goes to disk; what was queued is stored again if it's turned on.
            for id in queued.keys() {
                self.rt.archived.remove(id);
            }
            queued.clear();
        }
        // Only channels I'm in. Others stay queued: the first message of a new conversation can
        // arrive before the conversation does.
        let members = &self.state.members;
        let (store, waiting): (HashMap<_, _>, HashMap<_, _>) = queued.into_iter().partition(|(_, (p, _))| members.contains_key(&p.channel_id));
        self.rt.archive_store = waiting;
        let store: Vec<(Post, Revealed)> = store.into_values().collect();
        let outdated: Vec<_> = std::mem::take(&mut self.rt.archive_outdated).into_iter().collect();
        let forget: Vec<Id> = std::mem::take(&mut self.rt.archive_forget);
        let channels: Vec<Id> = std::mem::take(&mut self.rt.archive_forget_channels);
        if store.is_empty() && outdated.is_empty() && forget.is_empty() && channels.is_empty() {
            return None;
        }
        log::debug!("search archive: storing {}, forgetting {} posts and {} channels", store.len(), forget.len(), channels.len());
        Some(Box::new(move || {
            if let Err(e) = db.archive_drop_outdated(&server_id, &outdated) {
                log::warn!("search archive: {e}");
            }
            if let Err(e) = db.archive_delete(&server_id, &forget) {
                log::warn!("search archive: {e}");
            }
            for ch in channels {
                if let Err(e) = db.archive_delete_channel(&server_id, &owner, &ch) {
                    log::warn!("search archive: {e}");
                }
            }
            // Checked again when the write runs: turning the setting off queues a purge behind it.
            if super::keep_history() && !store.is_empty() {
                if let Err(e) = db.archive_upsert(&server_id, &owner, &store) {
                    log::warn!("search archive: {e}");
                }
            }
        }))
    }

    // ---------------------------------------------------------------- persistence

    pub(super) fn schedule_snapshot(&mut self, cx: &mut Cx) {
        if self.rt.offline || self.rt.db.is_none() || self.rt.snapshot_timer.is_some() || !self.rt.synced {
            return;
        }
        self.rt.snapshot_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            // Queued on the writer inside the update: clearing the timer drops this task (which
            // used to cancel the write it awaited).
            let _ = this.update(cx, |s, _| {
                s.rt.snapshot_timer = None;
                if let Some(job) = s.snapshot_job() {
                    s.submit_write(job);
                }
            });
        }));
    }

    /// Builds the write job on the main thread (cheap clones), runs it anywhere.
    fn snapshot_job(&mut self) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        let db = self.rt.db.clone()?;
        let server_id = self.state.server.id.clone();
        let t0 = std::time::Instant::now();
        let snap = Snapshot::from_state(&self.state);
        let cloned_in = t0.elapsed();
        if cloned_in > Duration::from_millis(4) {
            log::debug!("snapshot clone took {} ms on the main thread", cloned_in.as_millis());
        }
        let channels: Vec<Id> = self.rt.dirty_timelines.drain().collect();
        let mut posts = Vec::new();
        for ch in channels {
            let Some(tl) = self.state.timelines.get(&ch) else {
                posts.push((ch, Vec::new()));
                continue;
            };
            if tl.has_newer {
                continue; // a window into the past: keep the cached newest page
            }
            let list: Vec<(Post, Option<Revealed>)> = tl
                .order
                .iter()
                .rev()
                .filter_map(|id| self.state.posts.get(id))
                .filter(|e| e.state == SendState::Sent && !e.post.is_ephemeral())
                .take(store::db::POSTS_PER_CHANNEL)
                .map(|e| (e.post.clone(), e.revealed.clone()))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            posts.push((ch, list));
        }
        Some(Box::new(move || {
            // Read when the write runs: turning the setting off queues a purge behind this.
            let keep_revealed = super::keep_history();
            if let Err(e) = db.save_snapshot(&server_id, &snap) {
                log::warn!("snapshot: {e}");
            }
            for (ch, list) in posts {
                let r = if list.is_empty() { db.delete_channel_posts(&server_id, &ch) } else { db.save_posts(&server_id, &ch, &list, keep_revealed) };
                if let Err(e) = r {
                    log::warn!("cache posts: {e}");
                }
            }
        }))
    }

    /// Drafts changed: write them after 400 ms of quiet.
    pub(super) fn schedule_drafts(&mut self, cx: &mut Cx) {
        if self.rt.drafts_timer.is_some() {
            return;
        }
        self.rt.drafts_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = this.update(cx, |s, cx| {
                s.rt.drafts_timer = None;
                s.write_drafts(cx);
            });
        }));
    }

    pub(super) fn write_drafts(&mut self, cx: &mut Cx) {
        let keys: Vec<DraftKey> = self.rt.dirty_drafts.drain().collect();
        if keys.is_empty() {
            return;
        }
        let server_id = self.state.server.id.clone();
        let items: Vec<(DraftKey, Option<Draft>)> = keys.iter().map(|k| (k.clone(), self.state.drafts.get(k).cloned())).collect();
        if let Some(db) = self.rt.db.clone() {
            let items = items.clone();
            let sid = server_id.clone();
            cx.background_spawn(async move {
                for (k, d) in items {
                    if let Err(e) = db.save_draft(&sid, &k, d.as_ref()) {
                        log::warn!("draft: {e}");
                    }
                }
            })
            .detach();
        }
        if !self.rt.offline && self.state.server.config.allow_synced_drafts() {
            for (k, d) in items {
                self.push_server_draft(k, d, cx);
            }
        }
    }

    /// Server drafts: never for encrypted conversations (and not for DMs/GMs unless the composer
    /// explicitly chose "not encrypted").
    fn push_server_draft(&mut self, key: DraftKey, draft: Option<Draft>, cx: &mut Cx) {
        let dm = self.state.channels.get(&key.channel_id).is_some_and(|c| c.kind.is_dm_or_gm());
        match draft.filter(|d| !d.is_empty()) {
            Some(d) => {
                if d.encrypted == Some(true) || (dm && d.encrypted != Some(false)) {
                    return;
                }
                let file_ids: Vec<Id> = d.files.iter().filter_map(|f| f.file_id().map(String::from)).collect();
                let sd = mm_api::models::ServerDraft {
                    user_id: self.state.me.clone(),
                    channel_id: key.channel_id.clone(),
                    root_id: key.root_id.clone(),
                    message: d.text.clone(),
                    file_ids,
                    update_at: d.updated_at,
                    ..Default::default()
                };
                self.call(cx, move |c| c.upsert_draft(&sd), |_, r, _| {
                    if let Err(e) = r {
                        log::debug!("server draft: {e}");
                    }
                });
            }
            None => {
                if dm {
                    // Might have been synced while unencrypted; deleting is always safe.
                }
                self.call(cx, move |c| c.delete_draft(&key.channel_id, &key.root_id), |_, _, _| {});
            }
        }
    }

    fn fetch_server_drafts(&mut self, cx: &mut Cx) {
        let teams: Vec<Id> = self.state.teams.iter().map(|t| t.id.clone()).collect();
        self.call(
            cx,
            move |c| {
                let mut all = Vec::new();
                for t in teams {
                    if let Ok(d) = c.drafts(&t) {
                        all.extend(d);
                    }
                }
                Ok(all)
            },
            |s, r, cx| {
                if let Ok(drafts) = r {
                    let mut changes = Vec::new();
                    for d in drafts {
                        let key = DraftKey { channel_id: d.channel_id.clone(), root_id: d.root_id.clone() };
                        let c = s.state.apply_server_draft(&d);
                        if !c.is_empty() {
                            s.rt.dirty_drafts.insert(key);
                        }
                        changes.extend(c);
                    }
                    if let Some(db) = s.rt.db.clone() {
                        let sid = s.state.server.id.clone();
                        let items: Vec<(DraftKey, Option<Draft>)> =
                            s.rt.dirty_drafts.drain().map(|k| { let d = s.state.drafts.get(&k).cloned(); (k, d) }).collect();
                        cx.background_spawn(async move {
                            for (k, d) in items {
                                let _ = db.save_draft(&sid, &k, d.as_ref());
                            }
                        })
                        .detach();
                    }
                    s.apply(changes, cx);
                }
            },
        );
    }

    /// Writes drafts and the snapshot synchronously (quit / logout).
    pub(super) fn flush_now(&mut self, _cx: &mut Cx) {
        let Some(db) = self.rt.db.clone() else { return };
        let sid = self.state.server.id.clone();
        for k in self.rt.dirty_drafts.drain().collect::<Vec<_>>() {
            let _ = db.save_draft(&sid, &k, self.state.drafts.get(&k));
        }
        self.rt.drafts_timer = None;
        self.rt.archive_timer = None;
        // Behind (and waiting for) the writes already queued, so nothing older lands after these.
        if let Some(job) = self.archive_job() {
            self.submit_write_and_wait(job);
        }
        if self.rt.synced {
            self.rt.snapshot_timer = None;
            if let Some(job) = self.snapshot_job() {
                self.submit_write_and_wait(job);
            }
        }
    }
}
