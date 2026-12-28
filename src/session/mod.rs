//! `Session`: one GPUI entity per server (DESIGN.md §3.3). See `README.md` in this directory for
//! the API cheat-sheet.

mod account;
mod actions;
mod engine;
mod logger;
mod media;
mod wake;
mod writer;
#[cfg(test)]
mod archive_tests;

#[cfg(debug_assertions)]
mod selftest;

use anyhow::{Result, anyhow};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};
use rustymatter_store::{Db, Snapshot, cache, keychain};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use mm_api::SecretToken;
#[allow(unused_imports)]
pub use mm_api::models::{
    self, Channel, ChannelMember, ChannelType, ClientConfig, Command, CommandSuggestion, CustomEmoji,
    CustomStatus, Embed, FileInfo, Id, Post, Preference, Reaction, SidebarCategory, Team, User, UserThread,
};
pub use rustymatter_store as store;
#[allow(unused_imports)]
pub use rustymatter_store::{
    Connection, Draft, DraftKey, MentionKey, PendingFile, PostEntry, PostsChange, Prefs, Presence,
    ReactionGroup, RevealError, Revealed, SendState, ServerInfo, ServerState, SidebarFilter, SidebarSection,
    ThreadList, ThreadState, Timeline, Trust, Unread, UploadState, now_ms,
};

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// `state.connection` changed.
    Connection,
    /// Channels / categories / members / unreads / prefs / teams changed.
    Sidebar,
    Posts { channel_id: Id, change: PostsChange },
    Thread { root_id: Id, change: PostsChange },
    /// Followed thread list of a team changed.
    Threads { team_id: Id },
    Typing { channel_id: Id, root_id: Id },
    /// Profiles / presence / custom status changed.
    Users(Vec<Id>),
    /// A requested image finished downloading (or failed).
    Image(ImageKey),
    /// Upload progress / finished / failed; read `state.drafts[draft].files`.
    Upload { draft: DraftKey, client_id: String },
    /// A draft was created / removed.
    Drafts,
    /// Teams, channels, … were fetched: after connecting and after missed events.
    Synced,
    /// Something happened in a voice call (see `crate::calls`).
    Call(mm_api::calls::CallEvent),
    /// Toast for the UI.
    Notify(Notice),
    AuthExpired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Self { kind: NoticeKind::Info, text: text.into() }
    }
    pub fn success(text: impl Into<String>) -> Self {
        Self { kind: NoticeKind::Success, text: text.into() }
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self { kind: NoticeKind::Error, text: text.into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewPost {
    pub channel_id: Id,
    /// "" for a root post.
    pub root_id: Id,
    pub message: String,
    pub file_ids: Vec<Id>,
    pub props: models::JsonMap,
}

/// Turns a typed post into what is sent (`EncryptionControl::prepare`: sealed, or plain where the
/// conversation isn't encrypted). Called again when the user retries a post whose `prepare` failed.
pub type PrepareFn = std::rc::Rc<dyn Fn(&mut App) -> Task<anyhow::Result<NewPost>>>;

#[derive(Debug, Clone)]
pub enum UploadSource {
    Path(PathBuf),
    Bytes { name: String, mime: String, data: Arc<Vec<u8>> },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageKey {
    Avatar(Id),
    TeamIcon(Id),
    FileThumb(Id),
    FilePreview(Id),
    File(Id),
    CustomEmoji(Id),
    /// Any http(s) URL; fetched through the server's image proxy when it has one.
    External(String),
    /// An http(s) URL fetched directly, never through the server: GIF links in encrypted
    /// messages, which the server must not learn.
    Direct(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImageState {
    Ready(Arc<Path>),
    Loading,
    Failed,
}

/// Per-channel notification level (`set_notify_level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyLevel {
    /// Follow the account default.
    Default,
    All,
    Mention,
    None,
}

/// Decrypts E2EE posts. Called off the main thread for posts carrying the `PROP_ENCRYPTED` prop (`rustymatter_crypto::wire`).
pub trait PostCipher: Send + Sync {
    fn reveal(&self, post: &Post) -> Option<Revealed>;
    /// Decrypts a downloaded attachment. `None` = not an encrypted file the cipher knows (its
    /// key comes from a revealed post), so `bytes` are used as they are. Called off the main thread.
    fn open_file(&self, _file_id: &str, _bytes: &[u8]) -> Option<anyhow::Result<Vec<u8>>> {
        None
    }
}

pub struct Session {
    pub state: ServerState,
    client: mm_api::Client,
    cipher: Option<Arc<dyn PostCipher>>,
    rt: engine::Runtime,
}

impl EventEmitter<SessionEvent> for Session {}

type Cx<'a> = Context<'a, Session>;

/// Stable local id of a server (derived from its URL, so re-adding keeps the cache).
pub fn server_id_for(url: &str) -> String {
    format!("{:016x}", cache::fnv64(url))
}

impl Session {
    // ---- lifecycle -------------------------------------------------------------------------
    /// Creates the session, paints from the local cache, then syncs. Also registers it in `Sessions`
    /// (replacing an existing session for the same server).
    pub fn connect(mut server: ServerInfo, token: SecretToken, cx: &mut App) -> Entity<Session> {
        if let Some(url) = mm_api::normalize_server_url(&server.url) {
            server.url = url;
        }
        if server.id.is_empty() {
            server.id = server_id_for(&server.url);
        }
        let t0 = std::time::Instant::now();
        let env = Sessions::env(cx);
        let client = mm_api::Client::new(&server.url).with_token(token);
        if env.dev {
            // QA instances of different users share the dev database: key the cache (snapshot,
            // timelines, drafts) by user. A local test server answers in a few ms.
            match client.me() {
                Ok(me) => {
                    server.id = format!("{}-{}", server_id_for(&server.url), cache::safe_name(&me.id));
                    server.user_id = me.id;
                }
                Err(e) => log::warn!("dev: /users/me failed ({e}); the cache may belong to another user until sync"),
            }
        }
        let mut state = ServerState::new(server.clone());
        let mut cached_timelines = Vec::new();
        let mut had_snapshot = false;
        if let Some(db) = &env.db {
            if let Some(saved) = db.servers().ok().and_then(|l| l.into_iter().find(|s| s.id == server.id)) {
                if state.server.last_team_id.is_none() {
                    state.server.last_team_id = saved.last_team_id;
                }
                if state.server.user_id.is_empty() {
                    state.server.user_id = saved.user_id.clone();
                    state.me = saved.user_id;
                }
                if state.server.config.0.is_empty() {
                    state.server.config = saved.config;
                }
            }
            // Signed in as someone else than the cache is of: nothing of that account is shown,
            // searched or written to.
            let snap = db.snapshot(&server.id);
            let foreign = snap.as_ref().is_some_and(|s| !s.me.is_empty() && !state.me.is_empty() && s.me != state.me);
            match snap {
                Some(snap) if foreign => {
                    if let Err(e) = db.switch_account(&server.id, &snap.me, &state.me) {
                        log::warn!("couldn't set the previous account's data aside: {e}");
                    }
                }
                Some(snap) => {
                    snap.restore_into(&mut state);
                    had_snapshot = true;
                }
                None => {}
            }
            state.drafts = db.drafts(&server.id).unwrap_or_default();
            state.local_nicknames = db.local_nicknames(&server.id);
            // Only the ids here: parsing every cached post (up to 60 per channel) is left to a
            // background task, so a large cache doesn't hold up the first frame.
            cached_timelines = db.cached_channels(&server.id).unwrap_or_default().into_iter().filter(|ch| state.channels.contains_key(ch)).collect();
        }
        // Cached timelines were built in the collapsed-reply-threads mode of the snapshot; if the
        // first sync finds another mode (changed on another device), they are rebuilt.
        let cached_crt = had_snapshot.then(|| state.crt_enabled());
        state.connection = Connection::Connecting;
        log::info!(
            "{}: restored {} channels from the cache in {} ms ({} cached timelines load in the background)",
            server.host(),
            state.channels.len(),
            t0.elapsed().as_millis(),
            cached_timelines.len()
        );
        #[cfg(debug_assertions)]
        if std::env::var("RUSTYMATTER_SELFTEST").is_ok() {
            eprintln!("cache restore: {} ms", t0.elapsed().as_millis());
        }
        let cache_dir = env.cache_root.join(cache::safe_name(&server.id));
        let keep_decrypted = env.db.as_ref().and_then(|db| db.setting("e2ee.keep_history")).is_none_or(|v| v != "0" && v != "false");
        if !keep_decrypted {
            let dir = cache_dir.join(media::E2EE_DIR);
            cx.background_spawn(async move {
                let _ = std::fs::remove_dir_all(dir);
            })
            .detach();
        }
        let entity = cx.new(|cx| {
            let mut s = Session {
                state,
                client,
                cipher: None,
                rt: engine::Runtime::new(env.db.clone(), Some(env.writer.clone()), cache_dir, env.dev, false),
            };
            s.rt.crt = cached_crt;
            s.start(cx);
            s
        });
        if let (Some(db), false) = (env.db.clone(), cached_timelines.is_empty()) {
            restore_cached_timelines(&entity, db, server.id.clone(), cached_timelines, cx);
        }
        Sessions::add(entity.clone(), cx);
        entity
    }

    /// A session without network (demo data, previews): actions update `state` optimistically.
    pub fn offline(state: ServerState, cx: &mut App) -> Entity<Session> {
        let client = mm_api::Client::new(&state.server.url);
        cx.new(|_| Session {
            state,
            client,
            cipher: None,
            rt: engine::Runtime::new(None, None, std::env::temp_dir().join("rustymatter-offline"), true, true),
        })
    }

    /// Validates a server address typed by the user: normalizes it, pings it and returns its
    /// client config (site name, login methods).
    pub fn probe(input: &str, cx: &mut App) -> Task<Result<(String, ClientConfig)>> {
        let Some(url) = mm_api::normalize_server_url(input) else {
            return Task::ready(Err(anyhow!("That doesn't look like a server address.")));
        };
        cx.background_spawn(async move {
            let client = mm_api::Client::new(&url);
            client.ping().map_err(anyhow::Error::new)?;
            let config = client.client_config().map_err(anyhow::Error::new)?;
            Ok((url, config))
        })
    }

    /// Password login. On success the token is stored in the Keychain and the session connects.
    /// Errors are `mm_api::ApiError`s inside the `anyhow::Error` (`e.downcast_ref::<ApiError>()`,
    /// `needs_mfa()` → ask for the MFA code and call again with `mfa`).
    pub fn login(url: &str, login_id: &str, password: &str, mfa: &str, cx: &mut App) -> Task<Result<Entity<Session>>> {
        let Some(url) = mm_api::normalize_server_url(url) else {
            return Task::ready(Err(anyhow!("That doesn't look like a server address.")));
        };
        let (login_id, password, mfa) = (login_id.to_string(), password.to_string(), mfa.to_string());
        cx.spawn(async move |cx| {
            let url2 = url.clone();
            let (token, user, config) = cx
                .background_spawn(async move {
                    let client = mm_api::Client::new(&url2);
                    let res = client.login(&login_id, &password, &mfa, "").map_err(anyhow::Error::new)?;
                    let config = client.client_config().unwrap_or_default();
                    anyhow::Ok((SecretToken::new(&res.token), res.user, config))
                })
                .await?;
            Ok(cx.update(|cx| Session::finish_login(url, token, user, config, cx)))
        })
    }

    /// Personal access token / SSO token login (verifies the token first).
    pub fn with_token(url: &str, token: SecretToken, cx: &mut App) -> Task<Result<Entity<Session>>> {
        let Some(url) = mm_api::normalize_server_url(url) else {
            return Task::ready(Err(anyhow!("That doesn't look like a server address.")));
        };
        cx.spawn(async move |cx| {
            let (url2, token2) = (url.clone(), token.clone());
            let (user, config) = cx
                .background_spawn(async move {
                    let client = mm_api::Client::new(&url2).with_token(token2);
                    let user = client.me().map_err(anyhow::Error::new)?;
                    let config = client.client_config().unwrap_or_default();
                    anyhow::Ok((user, config))
                })
                .await?;
            Ok(cx.update(|cx| Session::finish_login(url, token, user, config, cx)))
        })
    }

    fn finish_login(url: String, token: SecretToken, user: User, config: ClientConfig, cx: &mut App) -> Entity<Session> {
        let env = Sessions::env(cx);
        if !env.dev {
            if let Err(e) = keychain::set_token(&url, &token) {
                log::warn!("keychain: could not store the token: {e}");
            }
        }
        let position = cx.try_global::<Sessions>().map(|s| s.list.len() as i64).unwrap_or(0);
        let server = ServerInfo {
            id: server_id_for(&url),
            name: config.site_name().to_string(),
            url,
            user_id: user.id.clone(),
            config,
            last_team_id: None,
            position,
        };
        if let Some(db) = &env.db {
            let _ = db.upsert_server(&server);
        }
        Session::connect(server, token, cx)
    }

    /// Revokes the session on the server, closes the socket and deletes the Keychain token.
    pub fn logout(&mut self, cx: &mut Cx) {
        self.rt.socket = None;
        self.rt.socket_task = None;
        if !self.rt.offline {
            let client = self.client.clone();
            cx.background_spawn(async move {
                let _ = client.logout();
            })
            .detach();
            if !self.rt.dev {
                keychain::delete_token(&self.state.server.url);
            }
        }
        self.flush_now(cx);
        // Signed out (not offline): the server can be signed in to again.
        self.state.connection = Connection::AuthExpired;
        self.rt.auth_expired = true;
        cx.emit(SessionEvent::Connection);
    }

    /// The user's "Sign out": [`logout`](Self::logout), then back to the sign-in screen.
    pub fn sign_out(&mut self, cx: &mut Cx) {
        self.logout(cx);
        cx.emit(SessionEvent::AuthExpired);
    }

    pub fn client(&self) -> mm_api::Client {
        self.client.clone()
    }

    pub fn set_cipher(&mut self, c: Arc<dyn PostCipher>, cx: &mut Cx) {
        self.cipher = Some(c);
        let ids: Vec<Id> = self
            .state
            .posts
            .iter()
            .filter(|(_, e)| e.post.is_encrypted() && e.revealed.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.queue_reveal(id, cx);
        }
        // Ones restored with their stored decryption.
        self.learn_file_keys(self.state.posts.keys(), cx).detach();
    }

    /// Re-run the cipher for one post (e.g. after keys were accepted).
    pub fn reveal_again(&mut self, post_id: &str, cx: &mut Cx) {
        self.queue_reveal(post_id.to_string(), cx);
    }

    /// "Retry now" / ⌘R: reconnect the socket immediately and resync.
    pub fn reconnect(&mut self, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        if self.rt.auth_expired {
            return;
        }
        match &self.rt.socket {
            Some(sock) => sock.retry_now(),
            None => self.start_socket(cx),
        }
        self.sync(false, cx);
    }

    /// Woke from sleep / network changed: verify the socket now (ping with a short grace, or
    /// skip the reconnect backoff); a reconnect catches up. Retries a failed initial sync.
    pub(crate) fn check_connection(&mut self, cx: &mut Cx) {
        if self.rt.offline || self.rt.auth_expired {
            return;
        }
        match &self.rt.socket {
            Some(sock) => sock.retry_now(),
            None => self.start_socket(cx),
        }
        if !self.rt.synced {
            self.sync(true, cx);
        }
    }

    pub fn permalink(&self, post_id: &str) -> String {
        self.state.permalink(post_id)
    }

    /// True when this session runs without a server (demo).
    pub fn is_offline_session(&self) -> bool {
        self.rt.offline
    }
}

/// All connected servers.
#[derive(Default)]
pub struct Sessions {
    pub list: Vec<Entity<Session>>,
    pub active: usize,
    env: Option<Arc<Env>>,
}

impl Global for Sessions {}

/// App-wide storage locations shared by all sessions.
pub(crate) struct Env {
    pub db: Option<Arc<Db>>,
    /// Ordered background writes to `db` (see `writer.rs`).
    pub writer: writer::Writer,
    pub cache_root: PathBuf,
    /// Dev override (`RUSTYMATTER_DEV_SERVER`): no Keychain, separate DB and cache.
    pub dev: bool,
}

impl Sessions {
    pub(crate) fn env(cx: &mut App) -> Arc<Env> {
        if let Some(env) = cx.try_global::<Sessions>().and_then(|s| s.env.clone()) {
            return env;
        }
        let env = Arc::new(open_env(dev_override().is_some()));
        cx.default_global::<Sessions>().env = Some(env.clone());
        env
    }

    /// The shared database (None if it could not be opened).
    pub fn db(cx: &mut App) -> Option<Arc<Db>> {
        Self::env(cx).db.clone()
    }

    pub fn add(session: Entity<Session>, cx: &mut App) {
        let server = session.read(cx).state.server.clone();
        let env = Self::env(cx);
        let existing = cx
            .try_global::<Sessions>()
            .and_then(|s| s.list.iter().position(|e| e.read(cx).state.server.id == server.id));
        // Signed in again (maybe as someone else): the old session writes nothing more.
        if let Some(old) = existing.map(|i| cx.global::<Sessions>().list[i].clone()).filter(|old| *old != session) {
            old.update(cx, |s, _| s.stop_writes());
        }
        let s = cx.default_global::<Sessions>();
        if let Some(i) = existing {
            s.list[i] = session;
            s.active = i;
        } else {
            s.list.push(session);
            s.active = s.list.len() - 1;
        }
        if let Some(db) = &env.db {
            if !server.url.is_empty() {
                let _ = db.upsert_server(&server);
            }
        }
        crate::notify::refresh_badge(cx);
    }

    /// Logout + delete token + cache.
    pub fn remove(server_id: &str, cx: &mut App) {
        let env = Self::env(cx);
        let Some(s) = cx.try_global::<Sessions>() else { return };
        let Some(ix) = s.list.iter().position(|e| e.read(cx).state.server.id == server_id) else { return };
        let session = s.list[ix].clone();
        let url = session.read(cx).state.server.url.clone();
        if !session.read(cx).rt.auth_expired {
            session.update(cx, |s, cx| s.logout(cx));
        }
        if !env.dev {
            keychain::delete_token(&url);
        }
        let s = cx.default_global::<Sessions>();
        s.list.remove(ix);
        if s.active >= s.list.len() {
            s.active = s.list.len().saturating_sub(1);
        }
        // Nothing of this server may be written after its data is deleted: drop what is queued,
        // and delete behind any write already on the writer.
        session.update(cx, |s, _| s.stop_writes());
        let server_id = server_id.to_string();
        let dir = env.cache_root.join(cache::safe_name(&server_id));
        let db = env.db.clone();
        env.writer.submit(Box::new(move || {
            if let Some(db) = db {
                let _ = db.delete_server(&server_id);
            }
            let _ = std::fs::remove_dir_all(dir);
        }));
        crate::notify::refresh_badge(cx);
    }

    pub fn activate(index: usize, cx: &mut App) {
        let s = cx.default_global::<Sessions>();
        if index < s.list.len() {
            s.active = index;
        }
    }

    pub fn by_server_id(server_id: &str, cx: &App) -> Option<Entity<Session>> {
        cx.try_global::<Sessions>()?.list.iter().find(|s| s.read(cx).state.server.id == server_id).cloned()
    }
}

/// Dev override: `RUSTYMATTER_DEV_SERVER` (connected here, in `init`) or `RUSTYMATTER_DEV_URL`
/// (connected by `main.rs`), plus `RUSTYMATTER_DEV_TOKEN`. Either one switches to the dev
/// database/cache and keeps the Keychain out of it.
fn dev_override() -> Option<(String, String)> {
    let var = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
    let url = var("RUSTYMATTER_DEV_SERVER").or_else(|| var("RUSTYMATTER_DEV_URL"))?;
    Some((url, var("RUSTYMATTER_DEV_TOKEN")?))
}

fn open_env(dev: bool) -> Env {
    let path = store::db::app_support_dir(dev).join(if dev { "rustymatter-dev.db" } else { "rustymatter.db" });
    let db = match Db::open(&path) {
        Ok(db) => Some(Arc::new(db)),
        Err(e) => {
            log::error!("could not open the database at {}: {e}", path.display());
            None
        }
    };
    Env { db, writer: writer::Writer::new(), cache_root: cache::cache_root(dev), dev }
}

/// Parses the cached posts of `channels` off the main thread, then puts them into timelines
/// that nothing has loaded (or started loading) meanwhile.
fn restore_cached_timelines(session: &Entity<Session>, db: Arc<Db>, server_id: String, channels: Vec<Id>, cx: &mut App) {
    let weak = session.downgrade();
    cx.spawn(async move |cx| {
        let t0 = std::time::Instant::now();
        let loaded = cx
            .background_spawn(async move { channels.into_iter().map(|ch| { let posts = db.posts(&server_id, &ch).unwrap_or_default(); (ch, posts) }).collect::<Vec<_>>() })
            .await;
        let parsed_in = t0.elapsed();
        weak.update(cx, |s, cx| {
            let mut restored = 0;
            for (ch, posts) in loaded {
                if s.state.timelines.contains_key(&ch) || !s.state.channels.contains_key(&ch) {
                    continue; // loaded, or left according to a sync that was faster
                }
                // Encrypted posts without a stored decryption go through the cipher (if it is
                // already installed; otherwise `set_cipher` picks them up).
                let sealed: Vec<Id> = posts.iter().filter(|(p, r)| p.is_encrypted() && r.is_none()).map(|(p, _)| p.id.clone()).collect();
                let readable: Vec<Id> = posts.iter().filter(|(_, r)| r.is_some()).map(|(p, _)| p.id.clone()).collect();
                engine::restore_timeline(&mut s.state, &ch, posts);
                s.learn_file_keys(&readable, cx).detach();
                if s.cipher.is_some() {
                    for id in sealed {
                        s.reveal_again(&id, cx);
                    }
                }
                restored += 1;
                cx.emit(SessionEvent::Posts { channel_id: ch, change: PostsChange::Reset });
            }
            log::info!("restored {restored} cached timelines (parsed off the main thread in {} ms)", parsed_in.as_millis());
        })
        .ok();
    })
    .detach();
}

/// "Keep decrypted history": whether decrypted text may be written to disk. Changed on the main
/// thread before a purge is queued and read by each write when it runs (on the writer, behind
/// the purge), so nothing decrypted lands after the purge.
static KEEP_HISTORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn keep_history() -> bool {
    KEEP_HISTORY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Turning "Keep decrypted history" off deletes what is already stored: decrypted texts in the
/// database (cached posts and the search archive) and decrypted attachments in every server's
/// cache. Turning it back on stores the loaded decrypted messages again.
fn watch_keep_history(env: Arc<Env>, cx: &mut App) {
    let mut keep = crate::settings::settings(cx).keep_decrypted_history;
    KEEP_HISTORY.store(keep, std::sync::atomic::Ordering::SeqCst);
    cx.observe_global::<crate::settings::AppSettings>(move |cx| {
        let now = crate::settings::settings(cx).keep_decrypted_history;
        if now == keep {
            return;
        }
        keep = now;
        KEEP_HISTORY.store(now, std::sync::atomic::Ordering::SeqCst);
        let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
        for s in sessions {
            s.update(cx, |s, cx| s.history_setting_changed(now, cx));
        }
        if !now {
            let (db, root) = (env.db.clone(), env.cache_root.clone());
            env.writer.submit(Box::new(move || purge_decrypted_history(db.as_deref(), &root)));
        }
    })
    .detach();
}

fn purge_decrypted_history(db: Option<&Db>, cache_root: &std::path::Path) {
    if let Some(db) = db {
        match db.clear_revealed() {
            Ok(n) => log::info!("forgot {n} stored decrypted messages"),
            Err(e) => log::warn!("could not forget decrypted messages: {e}"),
        }
    }
    if let Ok(servers) = std::fs::read_dir(cache_root) {
        for dir in servers.flatten() {
            let _ = std::fs::remove_dir_all(dir.path().join(media::E2EE_DIR));
        }
    }
}

pub fn active_session(cx: &App) -> Option<Entity<Session>> {
    let s = cx.try_global::<Sessions>()?;
    s.list.get(s.active).cloned()
}

/// Opens the database, registers globals and restores every saved server. Call once at startup.
pub fn init(cx: &mut App) {
    if cx.try_global::<Sessions>().is_some_and(|s| s.env.is_some()) {
        return;
    }
    logger::install();
    let env = Sessions::env(cx);
    crate::notify::init(cx);
    wake::install(cx);
    watch_keep_history(env.clone(), cx);
    let root = env.cache_root.clone();
    cx.background_spawn(async move {
        // Caches of older builds were world-readable; plaintext temp copies of a previous run go.
        cache::make_private(&root);
        if let Ok(servers) = std::fs::read_dir(&root) {
            for dir in servers.flatten() {
                cache::make_private(&dir.path());
                cache::make_private(&dir.path().join(media::E2EE_DIR));
            }
        }
        crate::ui::safety::clear_private_temp();
        cache::prune(&root, cache::MAX_BYTES)
    })
    .detach();
    if let Some((url, token)) = dev_override() {
        if std::env::var("RUSTYMATTER_DEV_SERVER").is_err() {
            return; // RUSTYMATTER_DEV_URL: main.rs connects.
        }
        let url = mm_api::normalize_server_url(&url).unwrap_or(url);
        let server = ServerInfo { id: server_id_for(&url), name: String::new(), url, ..Default::default() };
        let session = Session::connect(server, SecretToken::new(token), cx);
        Sessions::activate(0, cx);
        #[cfg(debug_assertions)]
        if std::env::var("RUSTYMATTER_SELFTEST").is_ok_and(|v| v == "1") {
            selftest::run(session, cx);
        }
        #[cfg(not(debug_assertions))]
        let _ = session;
        return;
    }
    let Some(db) = env.db.clone() else { return };
    for server in db.servers().unwrap_or_default() {
        match keychain::token(&server.url) {
            Some(token) => {
                Session::connect(server, token, cx);
            }
            None => log::info!("no token for {}; sign in again", server.host()),
        }
    }
    Sessions::activate(0, cx);
}

/// True if at least one session was restored; false = show the login view.
pub fn restore_or_login_needed(cx: &mut App) -> bool {
    cx.try_global::<Sessions>().map(|s| !s.list.is_empty()).unwrap_or(false)
}
