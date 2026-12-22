//! SQLite persistence (DESIGN.md §5.14): saved servers, app settings, per-server key/value,
//! drafts, a state snapshot for instant startup and the newest posts of recently opened channels.
//!
//! `Db` is `Send + Sync` (one connection behind a mutex); the app reads it once on the main
//! thread at startup and writes from background tasks.

use crate::state::*;
use anyhow::Result;
use mm_api::models::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

/// Everything needed to paint a server without the network.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub me: Id,
    pub config: ClientConfig,
    pub users: Vec<User>,
    pub statuses: Vec<(Id, Presence)>,
    pub teams: Vec<Team>,
    pub team_unreads: Vec<TeamUnread>,
    pub channels: Vec<Channel>,
    pub members: Vec<ChannelMember>,
    pub categories: Vec<(Id, Vec<SidebarCategory>)>,
    pub prefs: Vec<Preference>,
    pub custom_emoji: Vec<CustomEmoji>,
    pub channel_users: Vec<(Id, Vec<Id>)>,
}

impl Snapshot {
    pub fn from_state(s: &ServerState) -> Self {
        // Only users that something refers to, to keep the snapshot small.
        let mut wanted: std::collections::HashSet<&str> = std::collections::HashSet::new();
        wanted.insert(&s.me);
        for id in s.channels.keys() {
            if let Some(p) = s.dm_peer_id(id) {
                wanted.insert(p);
            }
        }
        for ids in s.channel_users.values() {
            wanted.extend(ids.iter().map(|x| x.as_str()));
        }
        for tl in s.timelines.values() {
            for id in tl.order.iter().rev().take(POSTS_PER_CHANNEL) {
                if let Some(e) = s.posts.get(id) {
                    wanted.insert(&e.post.user_id);
                }
            }
        }
        Snapshot {
            me: s.me.clone(),
            config: s.server.config.clone(),
            users: s.users.values().filter(|u| wanted.contains(u.id.as_str())).cloned().collect(),
            statuses: s.statuses.iter().filter(|(k, _)| wanted.contains(k.as_str())).map(|(k, v)| (k.clone(), *v)).collect(),
            teams: s.teams.clone(),
            team_unreads: s.team_unreads.values().cloned().collect(),
            channels: s.channels.iter().filter(|(id, _)| s.members.contains_key(*id)).map(|(_, c)| c.clone()).collect(),
            members: s.members.values().cloned().collect(),
            categories: s.categories.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            prefs: s.prefs.list.clone(),
            custom_emoji: s.custom_emoji.values().cloned().collect(),
            channel_users: s.channel_users.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    /// Fills a fresh state (does not emit changes; the caller resets the views).
    pub fn restore_into(self, s: &mut ServerState) {
        if !self.me.is_empty() {
            s.me = self.me;
        }
        if !self.config.0.is_empty() {
            s.server.config = self.config;
        }
        s.prefs.list = self.prefs;
        s.saved_posts = s.prefs.saved_posts();
        s.add_users(self.users);
        s.statuses = self.statuses.into_iter().collect();
        s.set_teams(self.teams);
        s.team_unreads = self.team_unreads.into_iter().map(|u| (u.team_id.clone(), u)).collect();
        s.set_channels(self.channels, self.members);
        s.categories = self.categories.into_iter().collect();
        s.custom_emoji = self.custom_emoji.into_iter().map(|e| (e.name.clone(), e)).collect();
        s.channel_users = self.channel_users.into_iter().collect();
    }
}

/// `kv` key of the local nicknames JSON object.
const LOCAL_NICKNAMES_KEY: &str = "local_nicknames";

/// A lookup in the search archive. `phrase` / `exclude` are compared with
/// [`crate::search::find_text`]'s form of the text; `from` (inclusive) / `to` (exclusive) bound
/// `create_at`; `channels` / `users` narrow it when given (empty = nothing).
#[derive(Debug, Clone, Default)]
pub struct ArchiveQuery<'a> {
    pub phrase: &'a str,
    pub exclude: &'a [String],
    pub channels: Option<&'a [Id]>,
    pub users: Option<&'a [Id]>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub limit: usize,
}

/// Posts kept per channel in the cache.
pub const POSTS_PER_CHANNEL: usize = 60;

/// `~/Library/Application Support/dev.rustymatter.app` (`…-dev` for the dev override).
/// Linux: `$XDG_DATA_HOME` (`~/.local/share`), Windows: `%APPDATA%`.
pub fn app_support_dir(dev: bool) -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    base.join(if dev { "dev.rustymatter.app-dev" } else { "dev.rustymatter.app" })
}

impl Db {
    /// Opens (creating) the database. The file is `0600` before SQLite opens it (so it is
    /// never briefly readable by others); SQLite gives the `-wal` and `-shm` files the same
    /// mode. The directory is made `0700`.
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            crate::cache::create_private_dir(dir)?;
            crate::cache::make_private(dir);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let p = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
                if p.exists()
                    && let Err(e) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
                {
                    log::warn!("could not make {} private: {e}", p.display());
                }
            }
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Db> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS servers(id TEXT PRIMARY KEY, url TEXT NOT NULL, name TEXT NOT NULL DEFAULT '',
                 user_id TEXT NOT NULL DEFAULT '', position INTEGER NOT NULL DEFAULT 0, last_team_id TEXT);
             CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS kv(server_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
                 PRIMARY KEY(server_id, key));
             CREATE TABLE IF NOT EXISTS drafts(server_id TEXT NOT NULL, channel_id TEXT NOT NULL, root_id TEXT NOT NULL,
                 json TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(server_id, channel_id, root_id));
             CREATE TABLE IF NOT EXISTS snapshot(server_id TEXT NOT NULL, kind TEXT NOT NULL, id TEXT NOT NULL,
                 json TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(server_id, kind, id));
             CREATE TABLE IF NOT EXISTS posts(server_id TEXT NOT NULL, channel_id TEXT NOT NULL, id TEXT NOT NULL,
                 create_at INTEGER NOT NULL, json TEXT NOT NULL, revealed_json TEXT,
                 PRIMARY KEY(server_id, id));
             CREATE INDEX IF NOT EXISTS posts_by_channel ON posts(server_id, channel_id, create_at);
             DROP TABLE IF EXISTS search_posts;
             CREATE TABLE IF NOT EXISTS search_archive(server_id TEXT NOT NULL, owner TEXT NOT NULL, id TEXT NOT NULL,
                 channel_id TEXT NOT NULL, root_id TEXT NOT NULL, user_id TEXT NOT NULL, create_at INTEGER NOT NULL,
                 text TEXT NOT NULL, json TEXT NOT NULL, revealed_json TEXT NOT NULL, PRIMARY KEY(server_id, owner, id));
             CREATE INDEX IF NOT EXISTS search_archive_by_channel ON search_archive(server_id, owner, channel_id, create_at);
             CREATE INDEX IF NOT EXISTS search_archive_by_time ON search_archive(server_id, channel_id, create_at);
             CREATE INDEX IF NOT EXISTS search_archive_by_root ON search_archive(server_id, root_id);
             CREATE INDEX IF NOT EXISTS search_archive_by_id ON search_archive(server_id, id);
             CREATE TABLE IF NOT EXISTS e2ee(server_id TEXT NOT NULL, key TEXT NOT NULL, json TEXT NOT NULL,
                 PRIMARY KEY(server_id, key));",
        )?;
        let db = Db { conn: Mutex::new(conn) };
        db.migrate_search_archive();
        Ok(db)
    }

    /// Before the search archive existed, decrypted texts were only kept with the cached newest
    /// posts: copy those into it once, for the account the server entry belongs to (skipped when
    /// that isn't known).
    fn migrate_search_archive(&self) {
        const KEY: &str = "search_archive.migrated";
        if self.setting(KEY).is_some() {
            return;
        }
        let keep = self.setting("e2ee.keep_history").map(|v| v != "0" && v != "false").unwrap_or(true);
        let rows: Vec<(String, String, Post, Revealed)> = if !keep {
            Vec::new()
        } else {
            let conn = self.conn();
            let Ok(mut st) = conn.prepare(
                "SELECT p.server_id, s.user_id, p.json, p.revealed_json FROM posts p JOIN servers s ON s.id = p.server_id
                 WHERE p.revealed_json IS NOT NULL AND s.user_id != ''",
            ) else {
                return;
            };
            let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))
            else {
                return;
            };
            rows.flatten()
                .filter_map(|(server, owner, json, rev): (String, String, String, String)| {
                    Some((server, owner, serde_json::from_str::<Post>(&json).ok()?, serde_json::from_str::<Revealed>(&rev).ok()?))
                })
                .collect()
        };
        let mut by_account: HashMap<(String, String), Vec<(Post, Revealed)>> = HashMap::new();
        for (server, owner, post, revealed) in rows {
            if post.is_encrypted() {
                by_account.entry((server, owner)).or_default().push((post, revealed));
            }
        }
        for ((server, owner), list) in by_account {
            if let Err(e) = self.archive_upsert(&server, &owner, &list) {
                log::warn!("search archive migration: {e}");
                return;
            }
        }
        let _ = self.set_setting(KEY, Some("1"));
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- servers ---------------------------------------------------------------------------

    pub fn servers(&self) -> Result<Vec<ServerInfo>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT id, url, name, user_id, position, last_team_id FROM servers ORDER BY position, rowid")?;
        let rows = st.query_map([], |r| {
            Ok(ServerInfo {
                id: r.get(0)?,
                url: r.get(1)?,
                name: r.get(2)?,
                user_id: r.get(3)?,
                position: r.get(4)?,
                last_team_id: r.get(5)?,
                config: ClientConfig::default(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn upsert_server(&self, s: &ServerInfo) -> Result<()> {
        self.conn().execute(
            "INSERT INTO servers(id, url, name, user_id, position, last_team_id) VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET url=?2, name=?3, user_id=?4, position=?5, last_team_id=?6",
            params![s.id, s.url, s.name, s.user_id, s.position, s.last_team_id],
        )?;
        Ok(())
    }

    /// Removes the server and everything cached for it.
    pub fn delete_server(&self, server_id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for table in ["servers", "kv", "drafts", "snapshot", "posts", "search_archive", "e2ee"] {
            let col = if table == "servers" { "id" } else { "server_id" };
            tx.execute(&format!("DELETE FROM {table} WHERE {col} = ?1"), params![server_id])?;
        }
        // Drafts set aside for other accounts.
        tx.execute("DELETE FROM drafts WHERE substr(server_id, 1, length(?1) + 1) = ?1 || '#'", params![server_id])?;
        tx.commit()?;
        Self::truncate_wal(&conn);
        Ok(())
    }

    /// Another account signed in to this server: the cached state and posts (with their
    /// decrypted texts) of the previous one go, and its drafts are set aside until it returns.
    pub fn switch_account(&self, server_id: &str, from: &str, to: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for table in ["snapshot", "posts"] {
            tx.execute(&format!("DELETE FROM {table} WHERE server_id = ?1"), params![server_id])?;
        }
        tx.execute("UPDATE OR REPLACE drafts SET server_id = ?1 || '#' || ?2 WHERE server_id = ?1", params![server_id, from])?;
        tx.execute("UPDATE OR REPLACE drafts SET server_id = ?1 WHERE server_id = ?1 || '#' || ?2", params![server_id, to])?;
        // Whose data this is from now on, also if the app stops before the first sync.
        let snap = serde_json::to_string(&Snapshot { me: to.to_string(), ..Default::default() })?;
        tx.execute("INSERT INTO snapshot(server_id, kind, id, json, updated_at) VALUES(?1, 'state', '', ?2, ?3)", params![server_id, snap, now_ms()])?;
        tx.commit()?;
        Ok(())
    }

    // ---- settings / kv ---------------------------------------------------------------------

    pub fn setting(&self, key: &str) -> Option<String> {
        self.conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.conn().execute(
                "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![key, v],
            )?,
            None => self.conn().execute("DELETE FROM settings WHERE key = ?1", params![key])?,
        };
        Ok(())
    }

    pub fn kv(&self, server_id: &str, key: &str) -> Option<String> {
        self.conn()
            .query_row("SELECT value FROM kv WHERE server_id = ?1 AND key = ?2", params![server_id, key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_kv(&self, server_id: &str, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.conn().execute(
                "INSERT INTO kv(server_id, key, value) VALUES(?1, ?2, ?3)
                 ON CONFLICT(server_id, key) DO UPDATE SET value = ?3",
                params![server_id, key, v],
            )?,
            None => self.conn().execute("DELETE FROM kv WHERE server_id = ?1 AND key = ?2", params![server_id, key])?,
        };
        Ok(())
    }

    /// Local nicknames (user id → nickname) of a server; never sent to the server.
    pub fn local_nicknames(&self, server_id: &str) -> HashMap<Id, String> {
        self.kv(server_id, LOCAL_NICKNAMES_KEY).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
    }

    pub fn save_local_nicknames(&self, server_id: &str, nicknames: &HashMap<Id, String>) -> Result<()> {
        if nicknames.is_empty() {
            return self.set_kv(server_id, LOCAL_NICKNAMES_KEY, None);
        }
        let sorted: std::collections::BTreeMap<&Id, &String> = nicknames.iter().collect();
        self.set_kv(server_id, LOCAL_NICKNAMES_KEY, Some(&serde_json::to_string(&sorted)?))
    }

    // ---- drafts ----------------------------------------------------------------------------

    pub fn drafts(&self, server_id: &str) -> Result<HashMap<DraftKey, Draft>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT channel_id, root_id, json FROM drafts WHERE server_id = ?1")?;
        let rows = st.query_map(params![server_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (channel_id, root_id, json) = row?;
            if let Ok(mut d) = serde_json::from_str::<Draft>(&json) {
                // Uploads do not survive a restart; finished ones do.
                d.files.retain(|f| matches!(f.state, UploadState::Done(_)));
                out.insert(DraftKey { channel_id, root_id }, d);
            }
        }
        Ok(out)
    }

    pub fn save_draft(&self, server_id: &str, key: &DraftKey, draft: Option<&Draft>) -> Result<()> {
        match draft.filter(|d| !d.is_empty()) {
            Some(d) => {
                let json = serde_json::to_string(d)?;
                self.conn().execute(
                    "INSERT INTO drafts(server_id, channel_id, root_id, json, updated_at) VALUES(?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(server_id, channel_id, root_id) DO UPDATE SET json = ?4, updated_at = ?5",
                    params![server_id, key.channel_id, key.root_id, json, d.updated_at],
                )?;
            }
            None => {
                self.conn().execute(
                    "DELETE FROM drafts WHERE server_id = ?1 AND channel_id = ?2 AND root_id = ?3",
                    params![server_id, key.channel_id, key.root_id],
                )?;
            }
        }
        Ok(())
    }

    // ---- snapshot --------------------------------------------------------------------------

    pub fn save_snapshot(&self, server_id: &str, snap: &Snapshot) -> Result<()> {
        let json = serde_json::to_string(snap)?;
        self.conn().execute(
            "INSERT INTO snapshot(server_id, kind, id, json, updated_at) VALUES(?1, 'state', '', ?2, ?3)
             ON CONFLICT(server_id, kind, id) DO UPDATE SET json = ?2, updated_at = ?3",
            params![server_id, json, now_ms()],
        )?;
        Ok(())
    }

    pub fn snapshot(&self, server_id: &str) -> Option<Snapshot> {
        let json: String = self
            .conn()
            .query_row(
                "SELECT json FROM snapshot WHERE server_id = ?1 AND kind = 'state' AND id = ''",
                params![server_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()?;
        serde_json::from_str(&json).ok()
    }

    // ---- posts -----------------------------------------------------------------------------

    /// Replaces the cached posts of a channel with (at most `POSTS_PER_CHANNEL` of) these.
    pub fn save_posts(&self, server_id: &str, channel_id: &str, posts: &[(Post, Option<Revealed>)], keep_revealed: bool) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM posts WHERE server_id = ?1 AND channel_id = ?2", params![server_id, channel_id])?;
        {
            let mut st = tx.prepare(
                "INSERT OR REPLACE INTO posts(server_id, channel_id, id, create_at, json, revealed_json) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let start = posts.len().saturating_sub(POSTS_PER_CHANNEL);
            for (p, revealed) in &posts[start..] {
                let json = serde_json::to_string(p)?;
                let rev = if keep_revealed { revealed.as_ref().and_then(|r| serde_json::to_string(r).ok()) } else { None };
                st.execute(params![server_id, channel_id, p.id, p.create_at, json, rev])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Cached posts of a channel, ascending.
    pub fn posts(&self, server_id: &str, channel_id: &str) -> Result<Vec<(Post, Option<Revealed>)>> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT json, revealed_json FROM posts WHERE server_id = ?1 AND channel_id = ?2 ORDER BY create_at",
        )?;
        let rows = st.query_map(params![server_id, channel_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (json, rev) = row?;
            if let Ok(p) = serde_json::from_str::<Post>(&json) {
                out.push((p, rev.and_then(|r| serde_json::from_str(&r).ok())));
            }
        }
        Ok(out)
    }

    /// Channels with cached posts.
    pub fn cached_channels(&self, server_id: &str) -> Result<Vec<Id>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT DISTINCT channel_id FROM posts WHERE server_id = ?1")?;
        let rows = st.query_map(params![server_id], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets every stored decrypted text ("Keep decrypted history" turned off), including the
    /// search archive.
    pub fn clear_revealed(&self) -> Result<usize> {
        let conn = self.conn();
        let n = conn.execute("UPDATE posts SET revealed_json = NULL WHERE revealed_json IS NOT NULL", [])?;
        let m = conn.execute("DELETE FROM search_archive", [])?;
        // Pages freed before `secure_delete` was on may still hold old texts: rewrite the file.
        if n + m > 0 {
            if let Err(e) = conn.execute_batch("VACUUM") {
                log::warn!("couldn't compact the database: {e}");
            }
        }
        Self::truncate_wal(&conn);
        Ok(n + m)
    }

    /// Empties the write-ahead log, which still holds what was just deleted.
    fn truncate_wal(conn: &Connection) {
        if let Err(e) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            log::warn!("couldn't truncate the write-ahead log: {e}");
        }
    }

    // ---- search archive ----------------------------------------------------------------------
    //
    // Decrypted messages kept for finding them later (the server can't search encrypted ones):
    // every decrypted post, not only the cached newest page. Rows belong to one account
    // (`owner`, the signed-in user's id) and are only ever read for it. They are replaced when a
    // post is decrypted again (edits) and removed when it is deleted or its channel is left;
    // removals apply to every account of the server (a deleted post is gone for everyone).

    /// Stores (or replaces) decrypted posts of `owner`. Only `Revealed::Text`, undeleted posts
    /// are kept.
    pub fn archive_upsert(&self, server_id: &str, owner: &str, posts: &[(Post, Revealed)]) -> Result<()> {
        if owner.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut st = tx.prepare(
                "INSERT INTO search_archive(server_id, owner, id, channel_id, root_id, user_id, create_at, text, json, revealed_json)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(server_id, owner, id) DO UPDATE SET channel_id = ?4, root_id = ?5, user_id = ?6, create_at = ?7,
                     text = ?8, json = ?9, revealed_json = ?10",
            )?;
            for (p, revealed) in posts {
                let Revealed::Text { text, .. } = revealed else { continue };
                if p.id.is_empty() || p.delete_at != 0 {
                    continue;
                }
                st.execute(params![
                    server_id,
                    owner,
                    p.id,
                    p.channel_id,
                    p.root_id,
                    p.user_id,
                    p.create_at,
                    crate::search::find_text(text),
                    serde_json::to_string(p)?,
                    serde_json::to_string(revealed)?
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes deleted posts and, for a deleted thread root, its replies: also from the cached
    /// pages, from where they would be archived again.
    pub fn archive_delete(&self, server_id: &str, ids: &[Id]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut st = tx.prepare("DELETE FROM search_archive WHERE server_id = ?1 AND (id = ?2 OR root_id = ?2)")?;
            let mut cached = tx.prepare("DELETE FROM posts WHERE server_id = ?1 AND (id = ?2 OR json_extract(json, '$.root_id') = ?2)")?;
            for id in ids {
                st.execute(params![server_id, id])?;
                cached.execute(params![server_id, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drops archived versions of posts whose content is now something else (`props` as given) but
    /// can't be read: an edit not encrypted for this device, or one no longer encrypted. Rows
    /// of the same envelope stay (its key may only be missing for now).
    pub fn archive_drop_outdated(&self, server_id: &str, posts: &[(Id, JsonMap)]) -> Result<()> {
        if posts.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, props) in posts {
            let stored: Vec<String> = tx
                .prepare_cached("SELECT json FROM search_archive WHERE server_id = ?1 AND id = ?2")?
                .query_map(params![server_id, id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let same = |json: &String| serde_json::from_str::<Post>(json).is_ok_and(|p| p.props.get(E2EE_PROP) == props.get(E2EE_PROP));
            if stored.iter().any(|json| !same(json)) {
                tx.execute("DELETE FROM search_archive WHERE server_id = ?1 AND id = ?2", params![server_id, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drops archived posts in a stretch the server sent completely (`window`) that aren't in it:
    /// deleted while the app wasn't listening.
    pub fn archive_reconcile(&self, server_id: &str, window: &ArchiveWindow) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let stale: Vec<String> = {
            let (sql, scope) = match &window.root_id {
                Some(root) => ("SELECT DISTINCT id, root_id FROM search_archive WHERE server_id = ?1 AND root_id = ?2 AND create_at BETWEEN ?3 AND ?4", root.as_str()),
                None => (
                    "SELECT DISTINCT id, root_id FROM search_archive WHERE server_id = ?1 AND channel_id = ?2 AND create_at BETWEEN ?3 AND ?4",
                    window.channel_id.as_str(),
                ),
            };
            let mut st = tx.prepare(sql)?;
            let rows = st.query_map(params![server_id, scope, window.from, window.to], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let keep: std::collections::HashSet<&str> = window.keep.iter().map(|s| s.as_str()).collect();
            rows.flatten()
                .filter(|(id, root)| !(window.roots_only && !root.is_empty()) && !keep.contains(id.as_str()))
                .map(|(id, _)| id)
                .collect()
        };
        {
            let mut del = tx.prepare("DELETE FROM search_archive WHERE server_id = ?1 AND (id = ?2 OR root_id = ?2)")?;
            for id in &stale {
                del.execute(params![server_id, id])?;
            }
        }
        tx.commit()?;
        Ok(stale.len())
    }

    /// Forgets `owner`'s archived posts of a channel (left it, or it was deleted).
    pub fn archive_delete_channel(&self, server_id: &str, owner: &str, channel_id: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM search_archive WHERE server_id = ?1 AND owner = ?2 AND channel_id = ?3",
            params![server_id, owner, channel_id],
        )?;
        Ok(())
    }

    /// The channels `owner` has archived posts of.
    pub fn archive_channels(&self, server_id: &str, owner: &str) -> Result<Vec<Id>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT DISTINCT channel_id FROM search_archive WHERE server_id = ?1 AND owner = ?2")?;
        let rows = st.query_map(params![server_id, owner], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `owner`'s archived posts matching `q`, newest first.
    pub fn archive_search(&self, server_id: &str, owner: &str, q: &ArchiveQuery) -> Result<Vec<(Post, Revealed)>> {
        if owner.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from("SELECT json, revealed_json FROM search_archive WHERE server_id = ? AND owner = ?");
        let mut args: Vec<rusqlite::types::Value> = vec![server_id.to_string().into(), owner.to_string().into()];
        if !q.phrase.is_empty() {
            sql.push_str(" AND instr(text, ?) > 0");
            args.push(q.phrase.to_string().into());
        }
        for word in q.exclude.iter().filter(|w| !w.is_empty()) {
            sql.push_str(" AND instr(text, ?) = 0");
            args.push(word.clone().into());
        }
        for (col, list) in [("channel_id", q.channels), ("user_id", q.users)] {
            if let Some(list) = list {
                if list.is_empty() {
                    return Ok(Vec::new());
                }
                sql.push_str(&format!(" AND {col} IN ({})", vec!["?"; list.len()].join(",")));
                args.extend(list.iter().map(|v| v.clone().into()));
            }
        }
        if let Some(from) = q.from {
            sql.push_str(" AND create_at >= ?");
            args.push(from.into());
        }
        if let Some(to) = q.to {
            sql.push_str(" AND create_at < ?");
            args.push(to.into());
        }
        sql.push_str(&format!(" ORDER BY create_at DESC LIMIT {}", q.limit));
        let conn = self.conn();
        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (json, rev) = row?;
            if let (Ok(p), Ok(r)) = (serde_json::from_str(&json), serde_json::from_str(&rev)) {
                out.push((p, r));
            }
        }
        Ok(out)
    }

    pub fn delete_channel_posts(&self, server_id: &str, channel_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM posts WHERE server_id = ?1 AND channel_id = ?2", params![server_id, channel_id])?;
        Ok(())
    }

    // ---- e2ee --------------------------------------------------------------------------------

    pub fn e2ee_get(&self, server_id: &str, key: &str) -> Option<String> {
        self.conn()
            .query_row("SELECT json FROM e2ee WHERE server_id = ?1 AND key = ?2", params![server_id, key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn e2ee_set(&self, server_id: &str, key: &str, json: Option<&str>) -> Result<()> {
        match json {
            Some(v) => self.conn().execute(
                "INSERT INTO e2ee(server_id, key, json) VALUES(?1, ?2, ?3) ON CONFLICT(server_id, key) DO UPDATE SET json = ?3",
                params![server_id, key, v],
            )?,
            None => self.conn().execute("DELETE FROM e2ee WHERE server_id = ?1 AND key = ?2", params![server_id, key])?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_nicknames_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        assert!(db.local_nicknames("s1").is_empty());
        let mut st = ServerState::default();
        st.set_local_nickname("u2", "  Brunster ");
        st.set_local_nickname("u3", "Cleo C");
        db.save_local_nicknames("s1", &st.local_nicknames).unwrap();
        let back = db.local_nicknames("s1");
        assert_eq!(back, st.local_nicknames);
        assert_eq!(back["u2"], "Brunster");
        // Per server.
        assert!(db.local_nicknames("s2").is_empty());
        // Removing the last one clears the row.
        st.set_local_nickname("u2", "");
        st.set_local_nickname("u3", "   ");
        assert!(st.local_nicknames.is_empty());
        db.save_local_nicknames("s1", &st.local_nicknames).unwrap();
        assert!(db.kv("s1", LOCAL_NICKNAMES_KEY).is_none());
        assert!(db.local_nicknames("s1").is_empty());
    }

    #[test]
    fn roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let s = ServerInfo { id: "s1".into(), url: "http://x".into(), name: "X".into(), ..Default::default() };
        db.upsert_server(&s).unwrap();
        assert_eq!(db.servers().unwrap()[0].url, "http://x");

        let key = DraftKey::channel("c1");
        let d = Draft { text: "hello".into(), updated_at: 5, ..Default::default() };
        db.save_draft("s1", &key, Some(&d)).unwrap();
        assert_eq!(db.drafts("s1").unwrap()[&key].text, "hello");
        db.save_draft("s1", &key, None).unwrap();
        assert!(db.drafts("s1").unwrap().is_empty());

        let mut st = ServerState::new(s.clone());
        st.me = "me".into();
        st.add_users(vec![User { id: "me".into(), username: "alex".into(), ..Default::default() }]);
        db.save_snapshot("s1", &Snapshot::from_state(&st)).unwrap();
        let mut st2 = ServerState::new(s);
        db.snapshot("s1").unwrap().restore_into(&mut st2);
        assert_eq!(st2.user_by_username("alex").map(|u| u.id.as_str()), Some("me"));

        let posts: Vec<(Post, Option<Revealed>)> = (0..70)
            .map(|i| (Post { id: format!("p{i}"), channel_id: "c1".into(), create_at: i, ..Default::default() }, None))
            .collect();
        db.save_posts("s1", "c1", &posts, true).unwrap();
        let back = db.posts("s1", "c1").unwrap();
        assert_eq!(back.len(), POSTS_PER_CHANNEL);
        assert_eq!(back.last().unwrap().0.id, "p69");
        db.delete_server("s1").unwrap();
        assert!(db.servers().unwrap().is_empty());
        assert!(db.posts("s1", "c1").unwrap().is_empty());
    }

    fn enc(id: &str, channel: &str, user: &str, root: &str, at: i64) -> Post {
        let mut props = JsonMap::new();
        props.insert(E2EE_PROP.into(), serde_json::Value::String("envelope".into()));
        Post { id: id.into(), channel_id: channel.into(), user_id: user.into(), root_id: root.into(), create_at: at, props, ..Default::default() }
    }

    fn text(t: &str) -> Revealed {
        Revealed::Text { text: t.into(), files: Vec::new(), verified: Trust::Trusted }
    }

    fn search(db: &Db, server: &str, phrase: &str, channels: Option<&[Id]>, users: Option<&[Id]>, limit: usize) -> Result<Vec<(Post, Revealed)>> {
        db.archive_search(server, "me", &ArchiveQuery { phrase, channels, users, limit, ..Default::default() })
    }

    fn ids(found: Vec<(Post, Revealed)>) -> Vec<String> {
        found.into_iter().map(|(p, _)| p.id).collect()
    }

    #[test]
    fn archive_finds_decrypted_text_like_find_on_a_page() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert(
            "s1",
            "me",
            &[
                (enc("p1", "dm", "u2", "", 10), text("Oh I have  AMPER\nchannels")),
                (enc("p2", "dm", "me", "", 20), text("heb je wel rust geinstalleerd")),
                (enc("p3", "c1", "me", "", 30), text("rustig aan")),
                // Not text: never stored.
                (enc("p4", "dm", "u2", "", 40), Revealed::Failed(RevealError::Malformed)),
            ],
        )
        .unwrap();
        // Case, runs of whitespace and parts of words, newest first.
        assert_eq!(ids(search(&db, "s1", "amper channels", None, None, 10).unwrap()), vec!["p1"]);
        assert_eq!(ids(search(&db, "s1", "rust", None, None, 10).unwrap()), vec!["p3", "p2"]);
        // Narrowed to channels / authors; an empty list finds nothing.
        assert_eq!(ids(search(&db, "s1", "rust", Some(&["dm".into()]), None, 10).unwrap()), vec!["p2"]);
        assert_eq!(ids(search(&db, "s1", "", None, Some(&["u2".into()]), 10).unwrap()), vec!["p1"]);
        assert!(search(&db, "s1", "rust", Some(&[]), None, 10).unwrap().is_empty());
        // Limit and per server.
        assert_eq!(search(&db, "s1", "", None, None, 2).unwrap().len(), 2);
        assert!(search(&db, "s2", "rust", None, None, 10).unwrap().is_empty());
        // The stored post and decryption come back as they were.
        let (p, r) = search(&db, "s1", "amper", None, None, 1).unwrap().remove(0);
        assert_eq!(p.user_id, "u2");
        assert_eq!(r, text("Oh I have  AMPER\nchannels"));
    }

    #[test]
    fn archive_follows_edits_deletes_and_left_channels() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert(
            "s1",
            "me",
            &[
                (enc("root", "dm", "u2", "", 10), text("thread about rust")),
                (enc("reply", "dm", "me", "root", 20), text("reply about rust")),
                (enc("other", "dm", "me", "", 30), text("more rust")),
                (enc("chan", "c1", "me", "", 40), text("rust in a channel")),
            ],
        )
        .unwrap();
        // An edit replaces the text: the old words are no longer found.
        db.archive_upsert("s1", "me", &[(enc("other", "dm", "me", "", 30), text("something else"))]).unwrap();
        assert!(ids(search(&db, "s1", "more rust", None, None, 10).unwrap()).is_empty());
        assert_eq!(ids(search(&db, "s1", "else", None, None, 10).unwrap()), vec!["other"]);
        // A deleted post never comes back through an upsert of its tombstone.
        let mut gone = enc("other", "dm", "me", "", 30);
        gone.delete_at = 50;
        db.archive_upsert("s1", "me", &[(gone, text("something else"))]).unwrap();
        assert_eq!(ids(search(&db, "s1", "else", None, None, 10).unwrap()), vec!["other"]);
        db.archive_delete("s1", &["other".into()]).unwrap();
        assert!(search(&db, "s1", "else", None, None, 10).unwrap().is_empty());
        // Deleting a thread root takes its replies too.
        db.save_posts("s1", "dm", &[(enc("root", "dm", "u2", "", 10), None), (enc("reply", "dm", "me", "root", 20), None), (enc("x", "dm", "me", "", 30), None)], true).unwrap();
        db.archive_delete("s1", &["root".into()]).unwrap();
        assert_eq!(db.posts("s1", "dm").unwrap().into_iter().map(|(p, _)| p.id).collect::<Vec<_>>(), vec!["x"]);
        assert_eq!(ids(search(&db, "s1", "rust", None, None, 10).unwrap()), vec!["chan"]);
        // Leaving a channel forgets its posts.
        db.archive_delete_channel("s1", "someone-else", "c1").unwrap();
        assert_eq!(db.archive_channels("s1", "me").unwrap(), vec!["c1"]);
        db.archive_delete_channel("s1", "me", "c1").unwrap();
        assert!(search(&db, "s1", "", None, None, 10).unwrap().is_empty());
    }

    #[test]
    fn archive_is_cleared_with_decrypted_history_and_servers() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert("s1", "me", &[(enc("a", "dm", "u2", "", 10), text("secret"))]).unwrap();
        db.archive_upsert("s2", "me", &[(enc("b", "dm", "u2", "", 10), text("secret"))]).unwrap();
        db.delete_server("s2").unwrap();
        assert!(search(&db, "s2", "secret", None, None, 10).unwrap().is_empty());
        assert_eq!(search(&db, "s1", "secret", None, None, 10).unwrap().len(), 1);
        db.clear_revealed().unwrap();
        assert!(search(&db, "s1", "secret", None, None, 10).unwrap().is_empty());
    }

    #[test]
    fn decrypted_cached_posts_are_moved_into_the_archive_once() {
        let dir = std::env::temp_dir().join(format!("rm-archive-{}-{}", std::process::id(), now_ms()));
        let path = dir.join("db.sqlite");
        {
            let db = Db::open(&path).unwrap();
            db.upsert_server(&ServerInfo { id: "s1".into(), url: "http://x".into(), user_id: "me".into(), ..Default::default() }).unwrap();
            db.save_posts("s1", "dm", &[(enc("old", "dm", "u2", "", 10), Some(text("from before the archive")))], true).unwrap();
            // A plain post is never archived.
            db.save_posts("s1", "c1", &[(Post { id: "plain".into(), channel_id: "c1".into(), ..Default::default() }, Some(text("plain words")))], true).unwrap();
            // As a database from before the archive: not migrated yet.
            db.set_setting("search_archive.migrated", None).unwrap();
            db.conn().execute("DELETE FROM search_archive", []).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(ids(search(&db, "s1", "before the archive", None, None, 10).unwrap()), vec!["old"]);
        assert!(search(&db, "s1", "plain", None, None, 10).unwrap().is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_drops_posts_the_server_no_longer_has() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert(
            "s1",
            "me",
            &[
                (enc("a", "dm", "u2", "", 10), text("kept")),
                (enc("b", "dm", "u2", "", 20), text("deleted while closed")),
                (enc("b1", "dm", "me", "b", 25), text("reply to the deleted one")),
                (enc("r", "dm", "me", "a", 30), text("a reply not in a collapsed page")),
                (enc("c", "dm", "u2", "", 50), text("outside the page")),
            ],
        )
        .unwrap();
        // A collapsed-threads page from 10 to 30 with only `a`: `b` (and its reply) were deleted;
        // the reply `r` isn't part of such a page and stays; `c` is outside the stretch.
        let w = ArchiveWindow { channel_id: "dm".into(), root_id: None, roots_only: true, from: 10, to: 30, keep: vec!["a".into()] };
        assert_eq!(db.archive_reconcile("s1", &w).unwrap(), 1);
        let mut left = ids(search(&db, "s1", "", None, None, 10).unwrap());
        left.sort();
        assert_eq!(left, vec!["a", "c", "r"]);
        // A loaded thread of `a` without `r`: the reply was deleted.
        let w = ArchiveWindow { channel_id: "dm".into(), root_id: Some("a".into()), roots_only: false, from: 30, to: 30, keep: vec![] };
        assert_eq!(db.archive_reconcile("s1", &w).unwrap(), 1);
        let mut left = ids(search(&db, "s1", "", None, None, 10).unwrap());
        left.sort();
        assert_eq!(left, vec!["a", "c"]);
    }

    #[test]
    fn archive_rows_belong_to_one_account() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert("s1", "me", &[(enc("a", "dm", "u2", "", 10), text("mine"))]).unwrap();
        db.archive_upsert("s1", "", &[(enc("b", "dm", "u2", "", 10), text("nobody's"))]).unwrap();
        let other = db.archive_search("s1", "someone-else", &ArchiveQuery { limit: 10, ..Default::default() }).unwrap();
        assert!(other.is_empty());
        assert!(db.archive_search("s1", "", &ArchiveQuery { limit: 10, ..Default::default() }).unwrap().is_empty());
        assert_eq!(ids(search(&db, "s1", "", None, None, 10).unwrap()), vec!["a"]);
    }

    #[test]
    fn archive_filters_run_before_the_limit() {
        let db = Db::open_in_memory().unwrap();
        let mut rows = Vec::new();
        for i in 0..50 {
            rows.push((enc(&format!("new{i}"), "dm", "u2", "", 1000 + i), text("ok staging")));
        }
        rows.push((enc("old", "dm", "u2", "", 10), text("ok old one")));
        rows.push((enc("other", "c1", "u2", "", 20), text("ok elsewhere")));
        db.archive_upsert("s1", "me", &rows).unwrap();
        let q = |from: Option<i64>, to: Option<i64>, exclude: &[String], channels: Option<&[Id]>| {
            ids(db.archive_search("s1", "me", &ArchiveQuery { phrase: "ok", exclude, channels, from, to, limit: 5, ..Default::default() }).unwrap())
        };
        // Older than the newest matches, excluded words, another channel: all found despite the limit.
        assert_eq!(q(None, Some(100), &[], None), vec!["other", "old"]);
        assert_eq!(q(None, None, &["staging".into()], None), vec!["other", "old"]);
        assert_eq!(q(None, None, &[], Some(&["c1".into()])), vec!["other"]);
        assert_eq!(q(Some(15), Some(25), &[], None), vec!["other"]);
    }

    #[test]
    fn unreadable_edits_drop_the_old_text() {
        let db = Db::open_in_memory().unwrap();
        db.archive_upsert("s1", "me", &[(enc("a", "dm", "u2", "", 10), text("old")), (enc("r", "dm", "u2", "a", 11), text("reply"))]).unwrap();
        // The same envelope (its key is only missing now) keeps the row.
        db.archive_drop_outdated("s1", &[("a".into(), enc("a", "dm", "u2", "", 10).props)]).unwrap();
        assert_eq!(ids(search(&db, "s1", "", None, None, 10).unwrap()), vec!["r", "a"]);
        // Another one, or none, drops it (but not its replies).
        db.archive_drop_outdated("s1", &[("a".into(), JsonMap::new())]).unwrap();
        assert_eq!(ids(search(&db, "s1", "", None, None, 10).unwrap()), vec!["r"]);
    }

    #[test]
    fn forgotten_texts_leave_no_trace_in_the_files() {
        let dir = std::env::temp_dir().join(format!("rm-trace-{}-{}", std::process::id(), now_ms()));
        let path = dir.join("db.sqlite");
        let db = Db::open(&path).unwrap();
        let rows: Vec<_> = (0..400).map(|i| (enc(&format!("p{i}"), "dm", "u2", "", i), text(&format!("FINDABLE {i}")))).collect();
        let traces = || -> usize {
            ["db.sqlite", "db.sqlite-wal"]
                .iter()
                .map(|f| std::fs::read(dir.join(f)).unwrap_or_default().windows(8).filter(|w| w.eq_ignore_ascii_case(b"FINDABLE")).count())
                .sum()
        };
        db.archive_upsert("s1", "me", &rows).unwrap();
        assert!(traces() > 0);
        db.clear_revealed().unwrap();
        assert_eq!(traces(), 0);
        db.archive_upsert("s1", "me", &rows).unwrap();
        db.delete_server("s1").unwrap();
        assert_eq!(traces(), 0);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn switching_accounts_sets_drafts_aside_and_drops_the_cache() {
        let db = Db::open_in_memory().unwrap();
        let key = DraftKey { channel_id: "dm".into(), root_id: String::new() };
        let draft = |t: &str| Draft { text: t.into(), ..Default::default() };
        db.save_draft("s1", &key, Some(&draft("of a"))).unwrap();
        db.save_posts("s1", "dm", &[(enc("p", "dm", "u2", "", 1), Some(text("only a can read")))], true).unwrap();
        db.switch_account("s1", "a", "b").unwrap();
        assert_eq!(db.snapshot("s1").unwrap().me, "b");
        assert!(db.drafts("s1").unwrap().is_empty() && db.posts("s1", "dm").unwrap().is_empty());
        db.save_draft("s1", &key, Some(&draft("of b"))).unwrap();
        // Back to the first account, and on again.
        db.switch_account("s1", "b", "a").unwrap();
        assert_eq!(db.drafts("s1").unwrap()[&key].text, "of a");
        db.switch_account("s1", "a", "b").unwrap();
        assert_eq!(db.drafts("s1").unwrap()[&key].text, "of b");
        // Removing the server removes them all, but not those of another one.
        db.save_draft("s10", &key, Some(&draft("other server"))).unwrap();
        db.delete_server("s1").unwrap();
        assert_eq!(db.conn().query_row("SELECT count(*) FROM drafts", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }
}
