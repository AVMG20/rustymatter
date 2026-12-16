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
             CREATE TABLE IF NOT EXISTS e2ee(server_id TEXT NOT NULL, key TEXT NOT NULL, json TEXT NOT NULL,
                 PRIMARY KEY(server_id, key));",
        )?;
        Ok(Db { conn: Mutex::new(conn) })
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
        let conn = self.conn();
        for table in ["servers", "kv", "drafts", "snapshot", "posts", "e2ee"] {
            let col = if table == "servers" { "id" } else { "server_id" };
            conn.execute(&format!("DELETE FROM {table} WHERE {col} = ?1"), params![server_id])?;
        }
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

    /// Forgets every stored decrypted text ("Keep decrypted history" turned off).
    pub fn clear_revealed(&self) -> Result<usize> {
        Ok(self.conn().execute("UPDATE posts SET revealed_json = NULL WHERE revealed_json IS NOT NULL", [])?)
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
}
