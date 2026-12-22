//! Reducers: REST results and WebSocket events → `ServerState` mutations + `Change`s.

use crate::state::*;
use mm_api::models::*;
use std::collections::{HashMap, HashSet};

/// How a fetched page relates to the existing timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The newest page: replaces the timeline (reaches the live end).
    Latest,
    /// Older posts (`before=`): prepended.
    Older,
    /// Newer posts (`after=`): appended; `has_newer` stays true while full pages arrive.
    Newer,
    /// A window around a post / the unread position: replaces the timeline.
    /// `target_at`: `create_at` of the post it was loaded around, when `before=` / `after=` pages
    /// were joined there (other posts of that same millisecond are in neither).
    Around { has_newer: bool, target_at: Option<i64> },
    /// `since=` catch-up: merged in place.
    Since,
}

/// Everything the initial / catch-up sync fetched in one go.
#[derive(Debug, Clone, Default)]
pub struct SyncData {
    pub me: Option<User>,
    pub config: Option<ClientConfig>,
    pub teams: Option<Vec<Team>>,
    pub team_unreads: Option<Vec<TeamUnread>>,
    pub channels: Option<Vec<Channel>>,
    pub members: Option<Vec<ChannelMember>>,
    pub categories: Vec<(Id, SidebarCategories)>,
    pub prefs: Option<Vec<Preference>>,
    pub users: Vec<User>,
    pub statuses: Vec<Status>,
    pub custom_emoji: Option<Vec<CustomEmoji>>,
    /// GM channel id → member profiles.
    pub gm_members: HashMap<Id, Vec<User>>,
    pub thread_totals: Vec<(Id, UserThreads)>,
}

pub const PAGE_SIZE: u32 = 60;

fn sort_key(state: &ServerState, id: &str) -> (i64, String) {
    (state.posts.get(id).map(|e| e.post.create_at).unwrap_or(0), id.to_string())
}

impl ServerState {
    // ---------------------------------------------------------------- users & presence

    pub fn add_users(&mut self, users: Vec<User>) -> Vec<Change> {
        let mut ids = Vec::new();
        for u in users {
            if u.id.is_empty() {
                continue;
            }
            if self.users.get(&u.id) == Some(&u) {
                continue;
            }
            if !u.username.is_empty() {
                self.usernames.insert(u.username.to_lowercase(), u.id.clone());
            }
            ids.push(u.id.clone());
            self.users.insert(u.id.clone(), u);
        }
        if ids.is_empty() { Vec::new() } else { vec![Change::Users(ids)] }
    }

    pub fn set_statuses(&mut self, statuses: &[Status]) -> Vec<Change> {
        let mut ids = Vec::new();
        for s in statuses {
            let p = Presence::parse(&s.status);
            let mut changed = false;
            if s.user_id == self.me {
                let end = if p == Presence::Dnd { s.dnd_end_time } else { 0 };
                changed = self.my_dnd_end_time != end;
                self.my_dnd_end_time = end;
            }
            if self.statuses.insert(s.user_id.clone(), p) != Some(p) || changed {
                ids.push(s.user_id.clone());
            }
        }
        if ids.is_empty() { Vec::new() } else { vec![Change::Users(ids)] }
    }

    /// Ids referenced by the state whose profiles are unknown.
    pub fn missing_users<'a>(&self, ids: impl IntoIterator<Item = &'a Id>) -> Vec<Id> {
        let mut seen = HashSet::new();
        ids.into_iter().filter(|id| !id.is_empty() && !self.users.contains_key(*id) && seen.insert(*id)).cloned().collect()
    }

    /// DM peers of all DM channels.
    pub fn dm_peer_ids(&self) -> Vec<Id> {
        self.channels.keys().filter_map(|id| self.dm_peer_id(id).map(String::from)).collect()
    }

    // ---------------------------------------------------------------- teams / channels

    pub fn set_teams(&mut self, mut teams: Vec<Team>) -> Vec<Change> {
        teams.retain(|t| t.delete_at == 0);
        let order = self.prefs.teams_order();
        teams.sort_by(|a, b| {
            let ia = order.iter().position(|id| *id == a.id).unwrap_or(usize::MAX);
            let ib = order.iter().position(|id| *id == b.id).unwrap_or(usize::MAX);
            ia.cmp(&ib).then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        if self.teams == teams {
            return Vec::new();
        }
        let ids: HashSet<&Id> = teams.iter().map(|t| &t.id).collect();
        self.categories.retain(|t, _| ids.contains(t));
        self.teams = teams;
        vec![Change::Sidebar]
    }

    pub fn resort_teams(&mut self) {
        let teams = std::mem::take(&mut self.teams);
        self.set_teams(teams);
    }

    pub fn set_team_unreads(&mut self, unreads: Vec<TeamUnread>) -> Vec<Change> {
        self.team_unreads = unreads.into_iter().map(|u| (u.team_id.clone(), u)).collect();
        vec![Change::Sidebar]
    }

    fn index_channel(&mut self, ch: &Channel) {
        if ch.kind == ChannelType::Direct {
            if let Some(peer) = self.dm_peer_id_of(ch) {
                self.dm_by_user.insert(peer, ch.id.clone());
            }
        }
    }

    fn dm_peer_id_of(&self, ch: &Channel) -> Option<Id> {
        let mut parts = ch.name.split("__");
        let (a, b) = (parts.next()?, parts.next()?);
        Some(if a == self.me { b.to_string() } else { a.to_string() })
    }

    /// Replaces all my channels and memberships (initial sync / catch-up).
    pub fn set_channels(&mut self, channels: Vec<Channel>, members: Vec<ChannelMember>) -> Vec<Change> {
        let mut member_ids: HashSet<Id> = members.iter().map(|m| m.channel_id.clone()).collect();
        // Joined after the list was made: not lost.
        let joined: Vec<(Channel, ChannelMember)> = std::mem::take(&mut self.joined)
            .into_iter()
            .filter(|id| !member_ids.contains(id))
            .filter_map(|id| Some((self.channels.get(&id)?.clone(), self.members.get(&id)?.clone())))
            .collect();
        member_ids.extend(joined.iter().map(|(c, _)| c.id.clone()));
        let (joined_channels, joined_members): (Vec<_>, Vec<_>) = joined.into_iter().unzip();
        // Memberships that ended while the app wasn't listening: nothing of those channels stays
        // loaded or cached. Their archive goes once the server confirms it (`sweep_archive`).
        let lost: Vec<Id> = self.members.keys().filter(|id| !member_ids.contains(*id)).cloned().collect();
        // Keep non-member channels that views opened (permalinks, browse) but drop stale memberships.
        self.channels.retain(|id, _| !member_ids.contains(id) && !self.members.contains_key(id));
        self.members.clear();
        self.dm_by_user.clear();
        for ch in channels.into_iter().chain(joined_channels) {
            self.index_channel(&ch);
            self.channels.insert(ch.id.clone(), ch);
        }
        for m in members.into_iter().chain(joined_members) {
            if m.user_id == self.me || m.user_id.is_empty() {
                self.members.insert(m.channel_id.clone(), m);
            }
        }
        let mut out = vec![Change::Sidebar];
        for id in lost {
            self.unload_channel(&id);
            out.push(Change::Posts { channel_id: id, change: PostsChange::Reset });
        }
        let missing = self.missing_users(self.dm_peer_ids().iter());
        if !missing.is_empty() {
            out.push(Change::FetchUsers(missing));
        }
        out
    }

    pub fn upsert_channel(&mut self, ch: Channel) -> Vec<Change> {
        if self.channels.get(&ch.id) == Some(&ch) {
            return Vec::new();
        }
        self.index_channel(&ch);
        let mut out = vec![Change::Sidebar];
        if let Some(peer) = self.dm_peer_id_of(&ch) {
            if !self.users.contains_key(&peer) {
                out.push(Change::FetchUsers(vec![peer]));
            }
        }
        self.channels.insert(ch.id.clone(), ch);
        out
    }

    pub fn upsert_member(&mut self, m: ChannelMember) -> Vec<Change> {
        if m.user_id != self.me {
            if let Some(list) = self.channel_users.get_mut(&m.channel_id) {
                if !list.contains(&m.user_id) {
                    list.push(m.user_id.clone());
                }
            }
            return Vec::new();
        }
        let mut out = Vec::new();
        if !self.channels.contains_key(&m.channel_id) {
            out.push(Change::FetchChannel(m.channel_id.clone()));
        }
        if !self.members.contains_key(&m.channel_id) {
            self.joined.insert(m.channel_id.clone());
        }
        if self.members.get(&m.channel_id) != Some(&m) {
            self.members.insert(m.channel_id.clone(), m);
            out.push(Change::Sidebar);
        }
        out
    }

    /// Posts found in the search archive: added (decrypted, unconfirmed) where they are not loaded,
    /// so they can be shown in results. Posts of channels I'm no longer a member of are left out. Returns their ids
    /// (newest first, as given) and the follow-ups (unknown authors).
    pub fn adopt_archived(&mut self, posts: Vec<(Post, Revealed)>) -> (Vec<Id>, Vec<Change>) {
        let mut ids = Vec::new();
        let mut authors = Vec::new();
        for (post, revealed) in posts {
            // Only channels I'm a member of now (not ones I left and merely browse).
            if !self.members.contains_key(&post.channel_id) || self.was_deleted(&post) {
                continue;
            }
            ids.push(post.id.clone());
            authors.push(post.user_id.clone());
            if !self.posts.contains_key(&post.id) {
                self.unconfirmed.insert(post.id.clone());
                self.posts.insert(post.id.clone(), PostEntry { revealed: Some(revealed), ..PostEntry::sent(post) });
            }
        }
        let missing = self.missing_users(authors.iter());
        let changes = if missing.is_empty() { Vec::new() } else { vec![Change::FetchUsers(missing)] };
        (ids, changes)
    }

    /// I left / was removed from a channel.
    pub fn remove_channel(&mut self, channel_id: &str) -> Vec<Change> {
        self.joined.remove(channel_id);
        self.members.remove(channel_id);
        if let Some(ch) = self.channels.remove(channel_id) {
            if let Some(peer) = self.dm_peer_id_of(&ch) {
                self.dm_by_user.remove(&peer);
            }
        }
        for cats in self.categories.values_mut() {
            for c in cats.iter_mut() {
                c.channel_ids.retain(|id| id != channel_id);
            }
        }
        self.unload_channel(channel_id);
        vec![
            Change::Sidebar,
            Change::Posts { channel_id: channel_id.to_string(), change: PostsChange::Reset },
            Change::ForgetChannel(channel_id.to_string()),
        ]
    }

    /// Drops a channel's timeline, threads and every loaded post of it (also ones found by search).
    fn unload_channel(&mut self, channel_id: &str) {
        self.timelines.remove(channel_id);
        self.threads.retain(|_, t| t.channel_id != channel_id);
        let unconfirmed = &mut self.unconfirmed;
        self.posts.retain(|id, e| {
            let keep = e.post.channel_id != channel_id;
            if !keep {
                unconfirmed.remove(id);
            }
            keep
        });
    }

    pub fn set_categories(&mut self, team_id: &str, cats: SidebarCategories) -> Vec<Change> {
        let mut list = cats.categories;
        if !cats.order.is_empty() {
            list.sort_by_key(|c| cats.order.iter().position(|id| *id == c.id).unwrap_or(usize::MAX));
        } else {
            list.sort_by_key(|c| c.sort_order);
        }
        if self.categories.get(team_id) == Some(&list) {
            return Vec::new();
        }
        self.categories.insert(team_id.to_string(), list);
        vec![Change::Sidebar]
    }

    pub fn update_categories(&mut self, team_id: &str, updated: Vec<SidebarCategory>) -> Vec<Change> {
        let Some(list) = self.categories.get_mut(team_id) else {
            return vec![Change::FetchCategories(team_id.to_string())];
        };
        let mut missing = false;
        for c in updated {
            match list.iter_mut().find(|e| e.id == c.id) {
                Some(e) => *e = c,
                None => missing = true,
            }
        }
        let mut out = vec![Change::Sidebar];
        if missing {
            out.push(Change::FetchCategories(team_id.to_string()));
        }
        out
    }

    pub fn set_category_order(&mut self, team_id: &str, order: &[Id]) -> Vec<Change> {
        let Some(list) = self.categories.get_mut(team_id) else {
            return vec![Change::FetchCategories(team_id.to_string())];
        };
        list.sort_by_key(|c| order.iter().position(|id| *id == c.id).unwrap_or(usize::MAX));
        vec![Change::Sidebar]
    }

    // ---------------------------------------------------------------- preferences

    pub fn set_prefs(&mut self, prefs: Vec<Preference>) -> Vec<Change> {
        self.prefs.list = prefs;
        self.after_prefs_change()
    }

    pub fn upsert_prefs(&mut self, prefs: &[Preference]) -> Vec<Change> {
        if !self.prefs.upsert(prefs) {
            return Vec::new();
        }
        self.after_prefs_change()
    }

    pub fn remove_prefs(&mut self, prefs: &[Preference]) -> Vec<Change> {
        if !self.prefs.remove(prefs) {
            return Vec::new();
        }
        self.after_prefs_change()
    }

    fn after_prefs_change(&mut self) -> Vec<Change> {
        let saved = self.prefs.saved_posts();
        let mut changed_posts: Vec<Id> = saved.symmetric_difference(&self.saved_posts).cloned().collect();
        changed_posts.sort();
        self.saved_posts = saved;
        self.resort_teams();
        let mut out = vec![Change::Sidebar, Change::Users(Vec::new())];
        for id in changed_posts {
            if let Some(e) = self.posts.get(&id) {
                out.push(Change::Posts { channel_id: e.post.channel_id.clone(), change: PostsChange::Updated(id.clone()) });
            }
        }
        out
    }

    // ---------------------------------------------------------------- sync

    pub fn apply_sync(&mut self, data: SyncData) -> Vec<Change> {
        let mut out = vec![Change::Connection];
        if let Some(me) = data.me {
            self.me = me.id.clone();
            self.server.user_id = me.id.clone();
            out.extend(self.add_users(vec![me]));
        }
        if let Some(cfg) = data.config {
            self.server.config = cfg;
        }
        if let Some(prefs) = data.prefs {
            out.extend(self.set_prefs(prefs));
        }
        if let Some(teams) = data.teams {
            out.extend(self.set_teams(teams));
        }
        if let Some(u) = data.team_unreads {
            out.extend(self.set_team_unreads(u));
        }
        out.extend(self.add_users(data.users));
        if let (Some(channels), Some(members)) = (data.channels, data.members) {
            out.extend(self.set_channels(channels, members));
        }
        for (team, cats) in data.categories {
            out.extend(self.set_categories(&team, cats));
        }
        out.extend(self.set_statuses(&data.statuses));
        if let Some(emoji) = data.custom_emoji {
            self.custom_emoji = emoji.into_iter().map(|e| (e.name.clone(), e)).collect();
        }
        for (gm, users) in data.gm_members {
            let ids = users.iter().map(|u| u.id.clone()).collect();
            out.extend(self.add_users(users));
            self.channel_users.insert(gm, ids);
        }
        for (team, totals) in data.thread_totals {
            let list = self.followed_threads.entry(team.clone()).or_default();
            list.total = totals.total;
            list.total_unread_threads = totals.total_unread_threads;
            list.total_unread_mentions = totals.total_unread_mentions;
            out.push(Change::Threads { team_id: team });
        }
        // Drop `FetchUsers` for users the sync itself delivered.
        out.retain_mut(|c| match c {
            Change::FetchUsers(ids) => {
                ids.retain(|id| !self.users.contains_key(id));
                !ids.is_empty()
            }
            _ => true,
        });
        out.push(Change::Sidebar);
        out
    }

    // ---------------------------------------------------------------- posts

    /// `post` (or the thread it is in) was deleted in this session; what carries it is older.
    fn was_deleted(&self, post: &Post) -> bool {
        post.delete_at == 0 && (self.deleted.contains(&post.id) || self.deleted.contains(&post.root_id))
    }

    /// Inserts/updates posts in the post map (keeps local send state and reveal results).
    /// Returns ids whose content changed, plus `Reveal` requests for E2EE posts.
    fn store_posts<'a>(&mut self, posts: impl IntoIterator<Item = &'a Post>, out: &mut Vec<Change>) -> Vec<Id> {
        let mut changed = Vec::new();
        let mut authors = Vec::new();
        for p in posts {
            if p.id.is_empty() || self.was_deleted(p) {
                continue;
            }
            authors.push(p.user_id.clone());
            self.unconfirmed.remove(&p.id);
            for u in &p.participants {
                authors.push(u.id.clone());
            }
            match self.posts.get_mut(&p.id) {
                Some(e) if e.post == *p => {}
                Some(e) => {
                    // Most answers leave out who takes part in the thread and whether I follow it.
                    let mut merged = p.clone();
                    if p.is_following.is_none() && p.participants.is_empty() && p.reply_count > 0 {
                        merged.is_following = e.post.is_following;
                        merged.participants = e.post.participants.clone();
                        merged.last_reply_at = p.last_reply_at.max(e.post.last_reply_at);
                        if merged == e.post {
                            continue;
                        }
                    }
                    let p = &merged;
                    let message_changed = e.post.message != p.message || e.post.props != p.props;
                    if p.update_at >= e.post.update_at || e.post.update_at == 0 {
                        e.post = p.clone();
                        e.state = SendState::Sent;
                        if message_changed {
                            e.revealed = None;
                            out.push(if p.is_encrypted() { Change::Reveal(p.id.clone()) } else { Change::Outdated(p.id.clone()) });
                        }
                        changed.push(p.id.clone());
                    }
                }
                None => {
                    self.posts.insert(p.id.clone(), PostEntry::sent(p.clone()));
                    if p.is_encrypted() {
                        out.push(Change::Reveal(p.id.clone()));
                    } else if p.edit_at > 0 {
                        out.push(Change::Outdated(p.id.clone()));
                    }
                    changed.push(p.id.clone());
                }
            }
        }
        let missing = self.missing_users(authors.iter());
        if !missing.is_empty() {
            out.push(Change::FetchUsers(missing));
        }
        changed
    }

    /// Stores posts that are not part of a timeline (search results, pinned, saved, permalinks).
    pub fn add_loose_posts(&mut self, posts: &[Post]) -> Vec<Change> {
        let mut out = Vec::new();
        let changed = self.store_posts(posts.iter(), &mut out);
        for id in changed {
            if let Some(e) = self.posts.get(&id) {
                let ch = e.post.channel_id.clone();
                if self.timelines.get(&ch).is_some_and(|t| t.order.contains(&id)) {
                    out.push(Change::Posts { channel_id: ch, change: PostsChange::Updated(id) });
                }
            }
        }
        let unknown: Vec<Id> = posts
            .iter()
            .map(|p| p.channel_id.clone())
            .filter(|c| !c.is_empty() && !self.channels.contains_key(c))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        out.extend(unknown.into_iter().map(Change::FetchChannel));
        out
    }

    /// Applies a page of channel posts to its timeline.
    pub fn apply_page(&mut self, channel_id: &str, list: &PostList, page: Page, per_page: u32) -> Vec<Change> {
        let mut out = Vec::new();
        let posts: Vec<&Post> = list.order.iter().filter_map(|id| list.posts.get(id)).filter(|p| p.channel_id == channel_id && !self.was_deleted(p)).collect();
        let changed = self.store_posts(posts.iter().copied(), &mut out);
        // Collapsed reply threads: channel timelines hold root posts only.
        let crt = self.crt_enabled();
        // The search archive: deleted posts go; a full page also drops archived posts in its
        // stretch that the server no longer has (deleted while the app was closed).
        let deleted: Vec<Id> = posts.iter().filter(|p| p.delete_at > 0).map(|p| p.id.clone()).collect();
        if !deleted.is_empty() {
            out.extend(self.unload_replies(&deleted));
            self.deleted.extend(deleted.iter().cloned());
            out.push(Change::Forget(deleted));
        }
        for window in self.page_windows(channel_id, &posts, page, list, per_page, crt) {
            out.extend(self.drop_gone(&window));
            out.push(Change::Reconcile(window));
        }
        let mut ids: Vec<Id> =
            posts.iter().filter(|p| p.delete_at == 0 && !(crt && !p.root_id.is_empty())).map(|p| p.id.clone()).collect();
        ids.sort_by_key(|id| sort_key(self, id));
        ids.dedup();
        let full = list.order.len() >= per_page as usize;
        let max_update = posts.iter().map(|p| p.update_at.max(p.create_at)).max().unwrap_or(0);
        let tl = self.timelines.entry(channel_id.to_string()).or_default();
        tl.last_sync_at = tl.last_sync_at.max(max_update);
        let change = match page {
            Page::Latest | Page::Around { .. } => {
                // Keep my unsent posts at the end.
                let pending: Vec<Id> = tl
                    .order
                    .iter()
                    .filter(|id| self.posts.get(*id).is_some_and(|e| e.state != SendState::Sent))
                    .cloned()
                    .collect();
                let tl = self.timelines.get_mut(channel_id).unwrap();
                tl.order = ids;
                tl.has_older = full;
                tl.has_newer = matches!(page, Page::Around { has_newer: true, .. });
                if !tl.has_newer {
                    tl.order.extend(pending.into_iter().filter(|p| !list.posts.values().any(|x| x.pending_post_id == *p)));
                }
                tl.loaded = true;
                tl.loading_older = false;
                tl.loading_newer = false;
                PostsChange::Reset
            }
            Page::Older => {
                let tl = self.timelines.get_mut(channel_id).unwrap();
                tl.loading_older = false;
                tl.has_older = full;
                let existing: HashSet<&Id> = tl.order.iter().collect();
                let new: Vec<Id> = ids.into_iter().filter(|id| !existing.contains(id)).collect();
                let n = new.len();
                tl.order.splice(0..0, new);
                PostsChange::Prepended(n)
            }
            Page::Newer => {
                let tl = self.timelines.get_mut(channel_id).unwrap();
                tl.loading_newer = false;
                tl.has_newer = full;
                let existing: HashSet<&Id> = tl.order.iter().collect();
                let new: Vec<Id> = ids.into_iter().filter(|id| !existing.contains(id)).collect();
                let n = new.len();
                tl.order.extend(new);
                PostsChange::Appended(n)
            }
            Page::Since => {
                let deleted: HashSet<Id> = posts.iter().filter(|p| p.delete_at > 0).map(|p| p.id.clone()).collect();
                // Older posts than the loaded ones come too when they changed (a reply, a reaction):
                // among them they would hide the gap in between.
                ids.retain(|id| !self.before_loaded(channel_id, id));
                let tl = self.timelines.get_mut(channel_id).unwrap();
                let before = tl.order.clone();
                tl.order.retain(|id| !deleted.contains(id));
                let existing: HashSet<Id> = tl.order.iter().cloned().collect();
                let had_newer = tl.has_newer;
                let mut new: Vec<Id> = ids.into_iter().filter(|id| !existing.contains(id)).collect();
                if had_newer {
                    // Only merge posts inside the loaded window.
                    let last = tl.order.last().cloned();
                    let last_at = last.as_deref().map(|id| sort_key(self, id).0).unwrap_or(i64::MAX);
                    new.retain(|id| sort_key(self, id).0 <= last_at);
                }
                let tl = self.timelines.get_mut(channel_id).unwrap();
                tl.order.extend(new);
                let mut order = std::mem::take(&mut tl.order);
                order.sort_by_key(|id| sort_key(self, id));
                let tl = self.timelines.get_mut(channel_id).unwrap();
                tl.order = order;
                if tl.order == before {
                    if changed.is_empty() {
                        return out;
                    }
                    for id in changed.iter().filter(|id| tl.order.contains(id)) {
                        out.push(Change::Posts { channel_id: channel_id.to_string(), change: PostsChange::Updated(id.clone()) });
                    }
                    return out;
                }
                PostsChange::Reset
            }
        };
        out.push(Change::Posts { channel_id: channel_id.to_string(), change });
        out
    }

    /// The stretches of a channel a page covers completely, for reconciling the search archive.
    /// Edges with (possibly) more posts beyond them are exclusive: posts of the same millisecond
    /// may be on the other side. An edge with nothing beyond it is open. `since` pages aren't
    /// complete.
    fn page_windows(&self, channel_id: &str, posts: &[&Post], page: Page, list: &PostList, per_page: u32, crt: bool) -> Vec<ArchiveWindow> {
        let full = list.order.len() >= per_page as usize;
        let older = full || !list.prev_post_id.is_empty();
        let newer = full || !list.next_post_id.is_empty();
        // An empty page has no edges: it only counts where nothing lies beyond it.
        let after_min = posts.iter().map(|p| p.create_at + 1).min();
        let before_max = posts.iter().map(|p| p.create_at - 1).max();
        let (from, to) = match page {
            Page::Since => return Vec::new(),
            // Newest page: nothing newer.
            Page::Latest => (if older { after_min } else { Some(i64::MIN) }, Some(i64::MAX)),
            Page::Older => (if older { after_min } else { Some(i64::MIN) }, before_max),
            Page::Newer => (after_min, if newer { before_max } else { Some(i64::MAX) }),
            // Whether older posts exist isn't known here.
            Page::Around { has_newer, .. } => (after_min, if has_newer { before_max } else { Some(i64::MAX) }),
        };
        let (Some(mut from), Some(to)) = (from, to) else { return Vec::new() };
        if list.first_inaccessible_post_time > 0 {
            // Older posts are only withheld (history limit), not deleted.
            from = from.max(list.first_inaccessible_post_time + 1);
        }
        let stretches = match page {
            Page::Around { target_at: Some(at), .. } => vec![(from, to.min(at - 1)), (from.max(at + 1), to)],
            _ => vec![(from, to)],
        };
        // Collapsed-thread pages have no replies; a page without replies can't vouch for any.
        let roots_only = crt || !posts.iter().any(|p| !p.root_id.is_empty());
        let keep = self.archive_keep(posts.iter().copied(), |p| p.channel_id == channel_id);
        stretches
            .into_iter()
            .filter(|(from, to)| from <= to)
            .map(|(from, to)| ArchiveWindow { channel_id: channel_id.to_string(), root_id: None, roots_only, from, to, keep: keep.clone() })
            .collect()
    }

    /// Unloads posts only known from this device that a reconciled stretch shows to be deleted,
    /// so they aren't found or shown any more either.
    fn drop_gone(&mut self, window: &ArchiveWindow) -> Vec<Change> {
        let gone: Vec<Id> = self
            .unconfirmed
            .iter()
            .filter(|id| self.posts.get(*id).is_some_and(|e| e.state == SendState::Sent && window.drops(&e.post)))
            .cloned()
            .collect();
        self.unload_deleted(&gone)
    }

    /// Unloads posts the server no longer has, with the replies of deleted roots.
    pub fn unload_deleted(&mut self, gone: &[Id]) -> Vec<Change> {
        let mut out = self.unload_replies(gone);
        for id in gone {
            self.unconfirmed.remove(id);
            out.extend(self.drop_post(id));
        }
        out
    }

    fn unload_replies(&mut self, roots: &[Id]) -> Vec<Change> {
        if roots.is_empty() {
            return Vec::new();
        }
        let replies: Vec<Id> = self.posts.values().filter(|e| roots.contains(&e.post.root_id)).map(|e| e.post.id.clone()).collect();
        let mut out = Vec::new();
        for id in replies {
            self.unconfirmed.remove(&id);
            out.extend(self.drop_post(&id));
        }
        out
    }

    /// Brings a post back whose deletion failed, with the replies (`with`) unloaded for it.
    pub fn undelete(&mut self, post: Post, mut with: Vec<Post>) -> Vec<Change> {
        self.deleted.remove(&post.id);
        // What is left of it in an open thread.
        if self.posts.get(&post.id).is_some_and(|e| e.post.delete_at > 0) {
            self.posts.remove(&post.id);
        }
        let (id, count) = (post.id.clone(), post.reply_count);
        with.sort_by_key(|p| p.create_at);
        let mut out = Vec::new();
        for reply in with {
            out.extend(self.receive_post(reply));
        }
        out.extend(self.receive_post(post));
        if let Some(ts) = self.threads.get_mut(&id) {
            ts.reply_count = count;
            out.push(Change::Thread { root_id: id, change: PostsChange::Reset });
        }
        out
    }

    /// The connection was down and events were missed: loaded posts may have been deleted
    /// meanwhile, so they no longer vouch for archived ones until the server sends them again.
    pub fn unconfirm_posts(&mut self) {
        self.unconfirmed = self.posts.values().filter(|e| e.state == SendState::Sent).map(|e| e.post.id.clone()).collect();
    }

    /// What the server has for a reconcile: the posts it sent (not deleted), plus posts known from
    /// it this session (live arrivals after the request) that `in_scope` selects.
    fn archive_keep<'a>(&self, sent: impl Iterator<Item = &'a Post>, in_scope: impl Fn(&Post) -> bool) -> Vec<Id> {
        let mut keep: Vec<Id> = sent.filter(|p| p.delete_at == 0).map(|p| p.id.clone()).collect();
        keep.extend(
            self.posts
                .values()
                .filter(|e| e.post.delete_at == 0 && !self.unconfirmed.contains(&e.post.id) && in_scope(&e.post))
                .map(|e| e.post.id.clone()),
        );
        keep.sort();
        keep.dedup();
        keep
    }

    /// Thread (`/posts/{id}/thread`) loaded.
    pub fn apply_thread(&mut self, root_id: &str, list: &PostList) -> Vec<Change> {
        let mut out = Vec::new();
        self.store_posts(list.posts.values(), &mut out);
        let mut replies: Vec<Id> =
            list.posts.values().filter(|p| p.root_id == root_id && p.delete_at == 0 && !self.was_deleted(p)).map(|p| p.id.clone()).collect();
        // The search archive: replies of this thread it holds that the server no longer has (the
        // thread comes complete; replies posted since are kept).
        let channel_id = list.posts.get(root_id).map(|p| p.channel_id.clone()).unwrap_or_default();
        let keep = self.archive_keep(list.posts.values().filter(|p| p.root_id == root_id), |p| p.root_id == root_id);
        let from = if list.first_inaccessible_post_time > 0 { list.first_inaccessible_post_time + 1 } else { i64::MIN };
        let window = ArchiveWindow { channel_id, root_id: Some(root_id.to_string()), roots_only: false, from, to: i64::MAX, keep };
        out.extend(self.drop_gone(&window));
        out.push(Change::Reconcile(window));
        let deleted: Vec<Id> = list.posts.values().filter(|p| p.delete_at > 0).map(|p| p.id.clone()).collect();
        if !deleted.is_empty() {
            out.push(Change::Forget(deleted));
        }
        replies.sort_by_key(|id| sort_key(self, id));
        let root = self.posts.get(root_id).map(|e| e.post.clone());
        let pending: Vec<Id> = self
            .threads
            .get(root_id)
            .map(|t| {
                t.order
                    .iter()
                    .filter(|id| self.posts.get(*id).is_some_and(|e| e.state != SendState::Sent))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let ts = self.threads.entry(root_id.to_string()).or_default();
        ts.order = std::iter::once(root_id.to_string()).chain(replies).chain(pending).collect();
        ts.loaded = true;
        if let Some(root) = root {
            ts.channel_id = root.channel_id.clone();
            ts.reply_count = root.reply_count.max(ts.order.len() as i64 - 1);
            ts.last_reply_at = root.last_reply_at;
            if let Some(f) = root.is_following {
                ts.following = f;
            }
            ts.participants = root.participants.iter().map(|u| u.id.clone()).collect();
        }
        out.push(Change::Thread { root_id: root_id.to_string(), change: PostsChange::Reset });
        out
    }

    /// Merges a `UserThread` (CRT) into the thread state; stores its root post.
    pub fn apply_user_thread(&mut self, t: &UserThread) -> Vec<Change> {
        let mut out = Vec::new();
        if !t.post.id.is_empty() {
            self.store_posts(std::iter::once(&t.post), &mut out);
        }
        let users: Vec<User> = t.participants.iter().filter(|u| !u.username.is_empty()).cloned().collect();
        out.extend(self.add_users(users));
        let ts = self.threads.entry(t.id.clone()).or_default();
        let before = ts.clone();
        ts.following = true;
        ts.reply_count = t.reply_count;
        ts.unread_replies = t.unread_replies;
        ts.unread_mentions = t.unread_mentions;
        ts.last_viewed_at = t.last_viewed_at;
        ts.last_reply_at = t.last_reply_at;
        ts.participants = t.participants.iter().map(|u| u.id.clone()).collect();
        if !t.post.channel_id.is_empty() {
            ts.channel_id = t.post.channel_id.clone();
        }
        if *ts != before {
            out.push(Change::Thread { root_id: t.id.clone(), change: PostsChange::Updated(t.id.clone()) });
        }
        if !t.post.channel_id.is_empty() && !self.channels.contains_key(&t.post.channel_id) {
            out.push(Change::FetchChannel(t.post.channel_id.clone()));
        }
        out
    }

    pub fn apply_thread_list(&mut self, team_id: &str, threads: &UserThreads, append: bool, per_page: u32) -> Vec<Change> {
        let mut out = Vec::new();
        for t in &threads.threads {
            out.extend(self.apply_user_thread(t));
        }
        let list = self.followed_threads.entry(team_id.to_string()).or_default();
        if !append {
            list.order.clear();
        }
        for t in &threads.threads {
            if t.delete_at == 0 && !list.order.contains(&t.id) {
                list.order.push(t.id.clone());
            }
        }
        list.total = threads.total;
        list.total_unread_threads = threads.total_unread_threads;
        list.total_unread_mentions = threads.total_unread_mentions;
        list.loaded = true;
        list.has_more = threads.threads.len() >= per_page as usize;
        out.push(Change::Threads { team_id: team_id.to_string() });
        out.push(Change::Sidebar);
        out
    }

    /// The post is older than the loaded part of its channel, which older posts are missing from.
    fn before_loaded(&self, channel_id: &str, post_id: &str) -> bool {
        let Some(tl) = self.timelines.get(channel_id).filter(|t| t.has_older) else { return false };
        let first = tl.order.iter().find(|id| self.posts.get(*id).is_some_and(|e| e.state == SendState::Sent));
        first.is_some_and(|first| sort_key(self, &post_id.to_string()) < sort_key(self, first))
    }

    fn insert_sorted(order: &mut Vec<Id>, id: Id, at: i64, posts: &HashMap<Id, PostEntry>) -> usize {
        let pos = order
            .iter()
            .rposition(|x| posts.get(x).map(|e| e.post.create_at).unwrap_or(0) <= at)
            .map(|p| p + 1)
            .unwrap_or(0);
        order.insert(pos, id);
        pos
    }

    /// Adds a post to its channel timeline (if loaded up to the live end) and thread (if loaded).
    fn place_post(&mut self, post_id: &str, out: &mut Vec<Change>) {
        let Some(p) = self.posts.get(post_id).map(|e| e.post.clone()) else { return };
        let in_channel = (p.root_id.is_empty() || !self.crt_enabled()) && !self.before_loaded(&p.channel_id, post_id);
        if let Some(tl) = self.timelines.get_mut(&p.channel_id).filter(|_| in_channel) {
            if tl.loaded && !tl.has_newer && !tl.order.iter().any(|x| x == post_id) {
                let pos = Self::insert_sorted(&mut tl.order, p.id.clone(), p.create_at, &self.posts);
                let change = if pos + 1 == tl.order.len() { PostsChange::Appended(1) } else { PostsChange::Reset };
                out.push(Change::Posts { channel_id: p.channel_id.clone(), change });
            }
        }
        if !p.root_id.is_empty() {
            if let Some(ts) = self.threads.get_mut(&p.root_id) {
                if ts.loaded && !ts.order.iter().any(|x| x == post_id) {
                    let root = ts.order.first().cloned();
                    let mut rest: Vec<Id> = ts.order.drain(..).skip(1).collect();
                    let pos = Self::insert_sorted(&mut rest, p.id.clone(), p.create_at, &self.posts);
                    let appended = pos + 1 == rest.len();
                    ts.order = root.into_iter().chain(rest).collect();
                    let change = if appended { PostsChange::Appended(1) } else { PostsChange::Reset };
                    out.push(Change::Thread { root_id: p.root_id.clone(), change });
                }
            }
        }
    }

    /// My optimistic post (id = pending id).
    pub fn add_pending(&mut self, post: Post) -> Vec<Change> {
        let id = post.id.clone();
        let mut entry = PostEntry::sent(post);
        entry.state = SendState::Pending;
        self.posts.insert(id.clone(), entry);
        let mut out = Vec::new();
        self.place_post(&id, &mut out);
        out
    }

    /// My optimistic post that still has to go through encryption: shown at once (with
    /// `revealed` as what the conversation will show once it is sealed), queued nowhere until
    /// [`Self::seal_pending`] replaces its content.
    pub fn add_unsealed(&mut self, post: Post, revealed: Option<Revealed>) -> Vec<Change> {
        let id = post.id.clone();
        let out = self.add_pending(post);
        if let Some(e) = self.posts.get_mut(&id) {
            e.unsealed = true;
            e.revealed = revealed;
        }
        out
    }

    /// Encryption of an unsealed post finished: its content becomes what `prepare` returned
    /// (`message`, `props`, `file_ids`), under the same pending id. An encrypted result keeps the
    /// optimistic plaintext as its revealed text; a plain one drops it.
    pub fn seal_pending(&mut self, pending_id: &str, message: String, props: JsonMap, file_ids: Vec<Id>) -> Vec<Change> {
        let Some(e) = self.posts.get_mut(pending_id).filter(|e| e.unsealed) else { return Vec::new() };
        e.post.message = message;
        e.post.props = props;
        e.post.file_ids = file_ids;
        if e.post.is_encrypted() {
            // Only the revealed attachments (local cards until the reveal) are shown.
            e.post.metadata.files.clear();
        } else {
            e.revealed = None;
        }
        e.unsealed = false;
        self.updated_post_changes(pending_id)
    }

    /// The post to hand to `create_post` for a queued pending id, or `None` when it must not be
    /// sent: gone, already sent, or still unsealed (holding plaintext meant to be encrypted).
    pub fn sendable(&self, pending_id: &str) -> Option<&Post> {
        self.posts.get(pending_id).filter(|e| !e.unsealed && e.state != SendState::Sent).map(|e| &e.post)
    }

    /// Index of the next outbox entry to take: a sendable post or a stale id (gone, to drop). An
    /// unsealed post keeps its place and holds back later posts of its channel, so a
    /// conversation's messages go out in the order they were typed.
    pub fn next_in_outbox<'a>(&self, outbox: impl IntoIterator<Item = &'a Id>) -> Option<usize> {
        let mut held: HashSet<&str> = HashSet::new();
        for (ix, id) in outbox.into_iter().enumerate() {
            let Some(e) = self.posts.get(id) else { return Some(ix) };
            if e.unsealed {
                held.insert(e.post.channel_id.as_str());
            } else if !held.contains(e.post.channel_id.as_str()) {
                return Some(ix);
            }
        }
        None
    }

    /// A send that is still pending after [`SEND_TIMEOUT_MS`] shows as failed ([`NOT_SENT_YET`]).
    pub fn expire_pending(&mut self, pending_id: &str) -> Vec<Change> {
        if !self.posts.get(pending_id).is_some_and(|e| e.is_pending()) {
            return Vec::new();
        }
        self.set_send_state(pending_id, SendState::Failed(NOT_SENT_YET.to_string()))
    }

    pub fn set_send_state(&mut self, pending_id: &str, state: SendState) -> Vec<Change> {
        let Some(e) = self.posts.get_mut(pending_id) else { return Vec::new() };
        e.state = state;
        let p = &e.post;
        let mut out = vec![Change::Posts { channel_id: p.channel_id.clone(), change: PostsChange::Updated(pending_id.to_string()) }];
        if !p.root_id.is_empty() {
            out.push(Change::Thread { root_id: p.root_id.clone(), change: PostsChange::Updated(pending_id.to_string()) });
        }
        out
    }

    /// Removes a post from the map, its timeline and thread.
    pub fn drop_post(&mut self, post_id: &str) -> Vec<Change> {
        let Some(e) = self.posts.remove(post_id) else { return Vec::new() };
        let mut out = Vec::new();
        if let Some(tl) = self.timelines.get_mut(&e.post.channel_id) {
            if let Some(pos) = tl.order.iter().position(|x| x == post_id) {
                tl.order.remove(pos);
                out.push(Change::Posts { channel_id: e.post.channel_id.clone(), change: PostsChange::Removed(post_id.to_string()) });
            }
        }
        if let Some(ts) = self.threads.get_mut(&e.post.root_id) {
            if let Some(pos) = ts.order.iter().position(|x| x == post_id) {
                ts.order.remove(pos);
                out.push(Change::Thread { root_id: e.post.root_id.clone(), change: PostsChange::Removed(post_id.to_string()) });
            }
        }
        out
    }

    /// A post created by me or someone else arrived (REST answer or `posted`). Replaces a pending
    /// entry with the same `pending_post_id`.
    pub fn receive_post(&mut self, post: Post) -> Vec<Change> {
        let mut out = Vec::new();
        let pending = post.pending_post_id.clone();
        if self.was_deleted(&post) {
            // Deleted before the answer to its sending came.
            return self.drop_post(&pending);
        }
        if !pending.is_empty() && pending != post.id && self.posts.contains_key(&pending) {
            // Re-key the pending entry.
            let old = self.posts.remove(&pending);
            let revealed = old.and_then(|e| e.revealed);
            if let Some(tl) = self.timelines.get_mut(&post.channel_id) {
                if self.posts.contains_key(&post.id) {
                    tl.order.retain(|x| *x != pending);
                } else if let Some(slot) = tl.order.iter_mut().find(|x| **x == pending) {
                    *slot = post.id.clone();
                }
                out.push(Change::Posts { channel_id: post.channel_id.clone(), change: PostsChange::Reset });
            }
            if let Some(ts) = self.threads.get_mut(&post.root_id) {
                if self.posts.contains_key(&post.id) {
                    ts.order.retain(|x| *x != pending);
                } else if let Some(slot) = ts.order.iter_mut().find(|x| **x == pending) {
                    *slot = post.id.clone();
                }
                out.push(Change::Thread { root_id: post.root_id.clone(), change: PostsChange::Reset });
            }
            let id = post.id.clone();
            let is_new = !self.posts.contains_key(&id);
            self.store_posts(std::iter::once(&post), &mut out);
            if is_new {
                if let Some(e) = self.posts.get_mut(&id) {
                    if e.revealed.is_none() {
                        e.revealed = revealed;
                    }
                }
            }
            self.after_new_post(&post, &mut out);
            return out;
        }
        let existed = self.posts.contains_key(&post.id);
        let changed = self.store_posts(std::iter::once(&post), &mut out);
        if existed {
            if !changed.is_empty() {
                out.extend(self.updated_post_changes(&post.id));
            }
            return out;
        }
        self.place_post(&post.id, &mut out);
        self.after_new_post(&post, &mut out);
        out
    }

    fn updated_post_changes(&self, post_id: &str) -> Vec<Change> {
        let Some(e) = self.posts.get(post_id) else { return Vec::new() };
        let mut out = Vec::new();
        let p = &e.post;
        if self.timelines.get(&p.channel_id).is_some_and(|t| t.order.iter().any(|x| x == post_id)) {
            out.push(Change::Posts { channel_id: p.channel_id.clone(), change: PostsChange::Updated(post_id.to_string()) });
        }
        let thread = p.thread_id().to_string();
        if self.threads.get(&thread).is_some_and(|t| t.order.iter().any(|x| x == post_id)) {
            out.push(Change::Thread { root_id: thread, change: PostsChange::Updated(post_id.to_string()) });
        }
        out
    }

    /// Root reply counters, typing cleanup.
    fn after_new_post(&mut self, post: &Post, out: &mut Vec<Change>) {
        if !post.root_id.is_empty() {
            if let Some(root) = self.posts.get_mut(&post.root_id) {
                root.post.reply_count += 1;
                root.post.last_reply_at = root.post.last_reply_at.max(post.create_at);
                if !root.post.participants.iter().any(|u| u.id == post.user_id) {
                    root.post.participants.push(User { id: post.user_id.clone(), ..Default::default() });
                }
                out.extend(self.updated_post_changes(&post.root_id));
            }
            if let Some(ts) = self.threads.get_mut(&post.root_id) {
                ts.reply_count += 1;
                ts.last_reply_at = ts.last_reply_at.max(post.create_at);
                if !ts.participants.contains(&post.user_id) {
                    ts.participants.push(post.user_id.clone());
                }
            }
        }
        for key in [(post.channel_id.clone(), String::new()), (post.channel_id.clone(), post.root_id.clone())] {
            if let Some(list) = self.typing.get_mut(&key) {
                let before = list.len();
                list.retain(|(u, _)| *u != post.user_id);
                if list.len() != before {
                    out.push(Change::Typing { channel_id: key.0.clone(), root_id: key.1.clone() });
                }
            }
        }
    }

    /// `posted` event: counters + timeline. `mentions` from the event; `viewing` = this channel is
    /// on screen in the key window (counts as read).
    pub fn apply_posted(&mut self, post: Post, mentions: &[Id], viewing: bool) -> Vec<Change> {
        let channel_id = post.channel_id.clone();
        let is_root = post.root_id.is_empty();
        let mine = post.user_id == self.me;
        let already = self.posts.get(&post.id).is_some_and(|e| e.state == SendState::Sent)
            && post.pending_post_id.is_empty();
        let mentioned = !mine && mentions.iter().any(|m| *m == self.me);
        let mut out = Vec::new();
        if !self.channels.contains_key(&channel_id) {
            out.push(Change::FetchChannel(channel_id.clone()));
        } else if !already && !post.is_ephemeral() {
            let ch = self.channels.get_mut(&channel_id).unwrap();
            ch.last_post_at = ch.last_post_at.max(post.create_at);
            ch.total_msg_count += 1;
            if is_root {
                ch.last_root_post_at = ch.last_root_post_at.max(post.create_at);
                ch.total_msg_count_root += 1;
            }
            let (total, total_root) = (ch.total_msg_count, ch.total_msg_count_root);
            let kind = ch.kind;
            if let Some(m) = self.members.get_mut(&channel_id) {
                if mine || viewing {
                    m.msg_count = total;
                    m.msg_count_root = total_root;
                    m.mention_count = 0;
                    m.mention_count_root = 0;
                    m.last_viewed_at = m.last_viewed_at.max(post.create_at);
                } else if mentioned {
                    m.mention_count += 1;
                    if is_root {
                        m.mention_count_root += 1;
                    }
                }
            }
            // A closed DM / GM reappears on a new message.
            if kind == ChannelType::Direct {
                if let Some(peer) = self.dm_peer_id(&channel_id).map(String::from) {
                    if self.prefs.dm_visible(&peer) == Some(false) {
                        self.prefs.upsert(&[Preference {
                            user_id: self.me.clone(),
                            category: pref::DIRECT_SHOW.into(),
                            name: peer,
                            value: "true".into(),
                        }]);
                    }
                }
            } else if kind == ChannelType::Group && self.prefs.gm_visible(&channel_id) == Some(false) {
                self.prefs.upsert(&[Preference {
                    user_id: self.me.clone(),
                    category: pref::GROUP_SHOW.into(),
                    name: channel_id.clone(),
                    value: "true".into(),
                }]);
            }
            out.push(Change::Sidebar);
        }
        let post_id = post.id.clone();
        let ephemeral = post.is_ephemeral();
        if viewing && !mine && !already && !ephemeral && self.members.contains_key(&channel_id) {
            out.push(Change::Viewed(channel_id.clone()));
        }
        out.extend(self.receive_post(post));
        if !already && !mine && !ephemeral {
            out.push(Change::NewPost { post_id, mentioned });
        }
        out
    }

    /// `post_edited` (also used for REST edit answers).
    pub fn apply_edited(&mut self, post: Post) -> Vec<Change> {
        if !self.posts.contains_key(&post.id) {
            // Not loaded: nothing on screen to update, but an encrypted one is decrypted again so
            // the search archive gets the new text.
            let mut out = Vec::new();
            self.store_posts(std::iter::once(&post), &mut out);
            return out;
        }
        let mut out = Vec::new();
        let changed = self.store_posts(std::iter::once(&post), &mut out);
        if !changed.is_empty() {
            out.extend(self.updated_post_changes(&post.id));
        }
        out
    }

    /// `post_deleted`: drop the post; a deleted root keeps a tombstone in its thread and takes its
    /// replies out of the channel timeline.
    pub fn apply_deleted(&mut self, post: &Post) -> Vec<Change> {
        let id = post.id.clone();
        self.deleted.insert(id.clone());
        let mut out = vec![Change::Forget(vec![id.clone()])];
        let is_root = post.root_id.is_empty();
        if is_root {
            let replies: Vec<Id> = self.posts.values().filter(|e| e.post.root_id == id).map(|e| e.post.id.clone()).collect();
            if let Some(tl) = self.timelines.get_mut(&post.channel_id) {
                let before = tl.order.len();
                tl.order.retain(|x| *x != id && !replies.contains(x));
                if tl.order.len() != before {
                    out.push(Change::Posts { channel_id: post.channel_id.clone(), change: PostsChange::Reset });
                }
            }
            for r in replies {
                self.posts.remove(&r);
            }
            if let Some(ts) = self.threads.get_mut(&id) {
                ts.order.truncate(1);
                out.push(Change::Thread { root_id: id.clone(), change: PostsChange::Reset });
            }
            if let Some(e) = self.posts.get_mut(&id) {
                e.post.delete_at = post.delete_at.max(1);
                e.post.message.clear();
                e.post.metadata = PostMetadata::default();
                e.post.file_ids.clear();
                e.revealed = None;
            }
            if !self.threads.contains_key(&id) {
                self.posts.remove(&id);
            }
        } else {
            out.extend(self.drop_post(&id));
            if let Some(root) = self.posts.get_mut(&post.root_id) {
                root.post.reply_count = (root.post.reply_count - 1).max(0);
                out.extend(self.updated_post_changes(&post.root_id));
            }
            if let Some(ts) = self.threads.get_mut(&post.root_id) {
                ts.reply_count = (ts.reply_count - 1).max(0);
            }
        }
        out
    }

    pub fn apply_reaction(&mut self, r: &Reaction, added: bool) -> Vec<Change> {
        let Some(e) = self.posts.get_mut(&r.post_id) else { return Vec::new() };
        let list = &mut e.post.metadata.reactions;
        let pos = list.iter().position(|x| x.user_id == r.user_id && x.emoji_name == r.emoji_name);
        match (added, pos) {
            (true, None) => list.push(r.clone()),
            (false, Some(i)) => {
                list.remove(i);
            }
            _ => return Vec::new(),
        }
        let mut out = self.updated_post_changes(&r.post_id);
        if added && !self.users.contains_key(&r.user_id) {
            out.push(Change::FetchUsers(vec![r.user_id.clone()]));
        }
        out
    }

    /// Typing event; returns the key to expire later.
    pub fn apply_typing(&mut self, channel_id: &str, root_id: &str, user_id: &str, expires_ms: i64) -> Vec<Change> {
        if user_id == self.me {
            return Vec::new();
        }
        let list = self.typing.entry((channel_id.to_string(), root_id.to_string())).or_default();
        match list.iter_mut().find(|(u, _)| u == user_id) {
            Some(e) => e.1 = expires_ms,
            None => list.push((user_id.to_string(), expires_ms)),
        }
        let mut out = vec![Change::Typing { channel_id: channel_id.to_string(), root_id: root_id.to_string() }];
        if !self.users.contains_key(user_id) {
            out.push(Change::FetchUsers(vec![user_id.to_string()]));
        }
        out
    }

    /// Drops expired typing entries; returns the soonest remaining expiry.
    pub fn expire_typing(&mut self, now: i64) -> (Vec<Change>, Option<i64>) {
        let mut out = Vec::new();
        let mut next: Option<i64> = None;
        self.typing.retain(|(c, r), list| {
            let before = list.len();
            list.retain(|(_, exp)| *exp > now);
            if list.len() != before {
                out.push(Change::Typing { channel_id: c.clone(), root_id: r.clone() });
            }
            for (_, exp) in list.iter() {
                next = Some(next.map_or(*exp, |n: i64| n.min(*exp)));
            }
            !list.is_empty()
        });
        (out, next)
    }

    // ---------------------------------------------------------------- read state

    /// Marks a channel read locally (counts = totals).
    pub fn mark_channel_read(&mut self, channel_id: &str, at: i64) -> Vec<Change> {
        let Some(ch) = self.channels.get(channel_id) else { return Vec::new() };
        let (total, total_root) = (ch.total_msg_count, ch.total_msg_count_root);
        let Some(m) = self.members.get_mut(channel_id) else { return Vec::new() };
        if m.msg_count == total
            && m.msg_count_root == total_root
            && m.mention_count == 0
            && m.mention_count_root == 0
            && m.last_viewed_at >= at.min(ch.last_post_at)
        {
            return Vec::new();
        }
        m.msg_count = total;
        m.msg_count_root = total_root;
        m.mention_count = 0;
        m.mention_count_root = 0;
        m.urgent_mention_count = 0;
        m.last_viewed_at = m.last_viewed_at.max(at);
        vec![Change::Sidebar]
    }

    pub fn apply_channel_unread(&mut self, u: &ChannelUnread) -> Vec<Change> {
        let Some(m) = self.members.get_mut(&u.channel_id) else {
            return vec![Change::FetchChannel(u.channel_id.clone())];
        };
        m.msg_count = u.msg_count;
        m.msg_count_root = u.msg_count_root;
        m.mention_count = u.mention_count;
        m.mention_count_root = u.mention_count_root;
        m.urgent_mention_count = u.urgent_mention_count;
        m.last_viewed_at = u.last_viewed_at;
        if let Some(tl) = self.timelines.get_mut(&u.channel_id) {
            tl.new_messages_from = Some(u.last_viewed_at);
        }
        vec![
            Change::Sidebar,
            Change::Posts { channel_id: u.channel_id.clone(), change: PostsChange::Reset },
        ]
    }

    /// New posts in this channel are seen as they arrive: it is on screen in the key window and
    /// scrolled to its newest post.
    pub fn reads_live(&self, channel_id: &str) -> bool {
        self.window_active && !self.viewing_scrolled_up && self.viewing_channel.as_deref() == Some(channel_id)
    }

    /// Does the channel have posts I have not seen?
    pub fn has_unread_posts(&self, channel_id: &str) -> bool {
        match (self.channels.get(channel_id), self.members.get(channel_id)) {
            (Some(ch), Some(m)) => ch.last_post_at > m.last_viewed_at && self.unread(channel_id).messages > 0,
            _ => false,
        }
    }

    // ---------------------------------------------------------------- WebSocket

    /// Reduces one WebSocket event. `now` drives typing expiry.
    pub fn apply_ws(&mut self, ev: WsEvent, now: i64) -> Vec<Change> {
        match ev {
            WsEvent::Hello { .. } => Vec::new(),
            WsEvent::Posted { post, mentions, .. } => {
                let viewing = self.reads_live(&post.channel_id);
                self.apply_posted(post, &mentions, viewing)
            }
            WsEvent::PostEdited { post } => self.apply_edited(post),
            WsEvent::PostDeleted { post } => {
                self.deleting.remove(&post.id);
                self.apply_deleted(&post)
            }
            WsEvent::PostUnread {
                channel_id,
                team_id,
                last_viewed_at,
                msg_count,
                msg_count_root,
                mention_count,
                mention_count_root,
                urgent_mention_count,
            } => self.apply_channel_unread(&ChannelUnread {
                team_id,
                channel_id,
                msg_count,
                mention_count,
                mention_count_root,
                msg_count_root,
                urgent_mention_count,
                last_viewed_at,
            }),
            WsEvent::EphemeralMessage { post } => {
                let mut out = Vec::new();
                let id = post.id.clone();
                self.store_posts(std::iter::once(&post), &mut out);
                self.place_post(&id, &mut out);
                out
            }
            WsEvent::ReactionAdded { reaction } => self.apply_reaction(&reaction, true),
            WsEvent::ReactionRemoved { reaction } => self.apply_reaction(&reaction, false),
            WsEvent::Typing { channel_id, parent_id, user_id } => {
                let ttl = self.server.config.time_between_user_typing_updates_ms().max(5000);
                self.apply_typing(&channel_id, &parent_id, &user_id, now + ttl)
            }
            WsEvent::ChannelViewed { channel_id } => self.mark_channel_read(&channel_id, now),
            WsEvent::MultipleChannelsViewed { channel_times } => {
                let mut out = Vec::new();
                for (ch, at) in channel_times {
                    out.extend(self.mark_channel_read(&ch, at));
                }
                out
            }
            WsEvent::StatusChange { user_id, status } => {
                // The event has no `dnd_end_time`: keep mine while I stay in DND (the session
                // refetches my status when DND was set elsewhere).
                let dnd_end_time = if user_id == self.me && status == "dnd" { self.my_dnd_end_time } else { 0 };
                self.set_statuses(&[Status { user_id, status, dnd_end_time, ..Default::default() }])
            }
            WsEvent::UserUpdated { user } => {
                // The event strips private fields for other users; keep what we had.
                let merged = match self.users.get(&user.id) {
                    Some(old) => {
                        let mut u = user.clone();
                        if u.email.is_empty() {
                            u.email = old.email.clone();
                        }
                        if u.notify_props.is_empty() {
                            u.notify_props = old.notify_props.clone();
                        }
                        u
                    }
                    None => user,
                };
                let mut out = self.add_users(vec![merged]);
                out.push(Change::Sidebar);
                out
            }
            WsEvent::NewUser { .. } => Vec::new(),
            WsEvent::UserAdded { channel_id, user_id, .. } => {
                if user_id == self.me {
                    vec![Change::FetchChannel(channel_id)]
                } else {
                    if let Some(list) = self.channel_users.get_mut(&channel_id) {
                        if !list.contains(&user_id) {
                            list.push(user_id.clone());
                        }
                    }
                    if let Some(n) = self.member_counts.get_mut(&channel_id) {
                        *n += 1;
                    }
                    let mut out = vec![Change::Sidebar];
                    if !self.users.contains_key(&user_id) {
                        out.push(Change::FetchUsers(vec![user_id]));
                    }
                    out
                }
            }
            WsEvent::UserRemoved { channel_id, user_id, .. } => {
                if user_id == self.me || user_id.is_empty() {
                    self.remove_channel(&channel_id)
                } else {
                    if let Some(list) = self.channel_users.get_mut(&channel_id) {
                        list.retain(|u| *u != user_id);
                    }
                    if let Some(n) = self.member_counts.get_mut(&channel_id) {
                        *n = (*n - 1).max(0);
                    }
                    vec![Change::Sidebar]
                }
            }
            WsEvent::ChannelCreated { channel_id, .. } => vec![Change::FetchChannel(channel_id)],
            WsEvent::ChannelUpdated { channel } => self.upsert_channel(channel),
            WsEvent::ChannelDeleted { channel_id, delete_at } => match self.channels.get_mut(&channel_id) {
                Some(ch) => {
                    ch.delete_at = if delete_at > 0 { delete_at } else { now };
                    // Refetch so `delete_at` matches the server (the session also catches up the
                    // "archived the channel" system post).
                    vec![Change::Sidebar, Change::FetchChannel(channel_id)]
                }
                None => Vec::new(),
            },
            WsEvent::ChannelRestored { channel_id } | WsEvent::ChannelConverted { channel_id } => {
                vec![Change::FetchChannel(channel_id)]
            }
            WsEvent::ChannelMemberUpdated { member } => self.upsert_member(member),
            WsEvent::DirectAdded { channel_id, .. } | WsEvent::GroupAdded { channel_id } => {
                vec![Change::FetchChannel(channel_id)]
            }
            WsEvent::PreferencesChanged { prefs } => self.upsert_prefs(&prefs),
            WsEvent::PreferencesDeleted { prefs } => self.remove_prefs(&prefs),
            WsEvent::SidebarCategoryCreated { team_id, .. } | WsEvent::SidebarCategoryDeleted { team_id, .. } => {
                vec![Change::FetchCategories(team_id)]
            }
            WsEvent::SidebarCategoryUpdated { team_id, categories } => self.update_categories(&team_id, categories),
            WsEvent::SidebarCategoryOrderUpdated { team_id, order } => self.set_category_order(&team_id, &order),
            WsEvent::ThreadUpdated { thread, team_id, .. } => {
                let mut out = self.apply_user_thread(&thread);
                let list = self.followed_threads.entry(team_id.clone()).or_default();
                list.order.retain(|id| *id != thread.id);
                if list.loaded {
                    list.order.insert(0, thread.id.clone());
                }
                out.push(Change::FetchThreadTotals(team_id.clone()));
                out.push(Change::Threads { team_id });
                out
            }
            WsEvent::ThreadFollowChanged { thread_id, team_id, following, reply_count } => {
                let ts = self.threads.entry(thread_id.clone()).or_default();
                ts.following = following;
                if reply_count > 0 {
                    ts.reply_count = reply_count;
                }
                if let Some(e) = self.posts.get_mut(&thread_id) {
                    e.post.is_following = Some(following);
                }
                let list = self.followed_threads.entry(team_id.clone()).or_default();
                if !following {
                    list.order.retain(|id| *id != thread_id);
                }
                let mut out = self.updated_post_changes(&thread_id);
                out.push(Change::Thread { root_id: thread_id.clone(), change: PostsChange::Updated(thread_id) });
                out.push(Change::FetchThreadTotals(team_id.clone()));
                out.push(Change::Threads { team_id });
                out
            }
            WsEvent::ThreadReadChanged { thread_id, team_id, timestamp, unread_replies, unread_mentions, .. } => {
                let mut out = Vec::new();
                if !thread_id.is_empty() {
                    let ts = self.threads.entry(thread_id.clone()).or_default();
                    ts.last_viewed_at = timestamp;
                    ts.unread_replies = unread_replies;
                    ts.unread_mentions = unread_mentions;
                    out.push(Change::Thread { root_id: thread_id.clone(), change: PostsChange::Updated(thread_id) });
                } else {
                    // "Mark all as read" for the team.
                    for ts in self.threads.values_mut() {
                        ts.unread_replies = 0;
                        ts.unread_mentions = 0;
                    }
                }
                out.push(Change::FetchThreadTotals(team_id.clone()));
                out.push(Change::Threads { team_id });
                out.push(Change::Sidebar);
                out
            }
            WsEvent::EmojiAdded { emoji } => {
                self.custom_emoji.insert(emoji.name.clone(), emoji);
                Vec::new()
            }
            WsEvent::LeaveTeam { team_id, user_id } => {
                if user_id == self.me {
                    self.teams.retain(|t| t.id != team_id);
                    let gone: Vec<Id> = self.channels.values().filter(|c| c.team_id == team_id).map(|c| c.id.clone()).collect();
                    let mut out = vec![Change::Sidebar];
                    for c in gone {
                        out.extend(self.remove_channel(&c));
                    }
                    self.categories.remove(&team_id);
                    out
                } else {
                    Vec::new()
                }
            }
            WsEvent::UpdateTeam { team } => {
                if let Some(t) = self.teams.iter_mut().find(|t| t.id == team.id) {
                    *t = team;
                    vec![Change::Sidebar]
                } else {
                    Vec::new()
                }
            }
            WsEvent::AddedToTeam { user_id, .. } => {
                if user_id == self.me {
                    vec![Change::FetchTeams]
                } else {
                    Vec::new()
                }
            }
            WsEvent::DraftCreated { draft } | WsEvent::DraftUpdated { draft } => self.apply_server_draft(&draft),
            WsEvent::DraftDeleted { draft } => {
                let key = DraftKey { channel_id: draft.channel_id.clone(), root_id: draft.root_id.clone() };
                match self.drafts.get(&key) {
                    Some(local) if local.updated_at <= draft.update_at.max(draft.delete_at) && local.files.is_empty() => {
                        self.drafts.remove(&key);
                        vec![Change::Drafts]
                    }
                    _ => Vec::new(),
                }
            }
            WsEvent::ConfigChanged { config } => {
                if !config.0.is_empty() {
                    self.server.config.0.extend(config.0);
                }
                vec![Change::FetchConfig]
            }
            WsEvent::LicenseChanged | WsEvent::RoleUpdated => Vec::new(),
            WsEvent::Unknown { event, data } => match event.as_str() {
                "post_acknowledgement_added" | "post_acknowledgement_removed" => {
                    let ack: Option<PostAcknowledgement> = match data.get("acknowledgement") {
                        Some(serde_json::Value::String(s)) => serde_json::from_str(s).ok(),
                        Some(v) => serde_json::from_value(v.clone()).ok(),
                        None => None,
                    };
                    let Some(ack) = ack else { return Vec::new() };
                    let Some(e) = self.posts.get_mut(&ack.post_id) else { return Vec::new() };
                    let list = &mut e.post.metadata.acknowledgements;
                    list.retain(|a| a.user_id != ack.user_id);
                    if event == "post_acknowledgement_added" {
                        list.push(ack.clone());
                    }
                    self.updated_post_changes(&ack.post_id)
                }
                _ => Vec::new(),
            },
        }
    }

    /// Server-synced draft: taken when newer than the local one.
    pub fn apply_server_draft(&mut self, d: &ServerDraft) -> Vec<Change> {
        let key = DraftKey { channel_id: d.channel_id.clone(), root_id: d.root_id.clone() };
        let at = d.update_at.max(d.create_at);
        match self.drafts.get(&key) {
            Some(local) if local.updated_at >= at => return Vec::new(),
            Some(local) if local.text == d.message => return Vec::new(),
            _ => {}
        }
        if d.message.trim().is_empty() {
            return Vec::new();
        }
        let prev = self.drafts.get(&key).cloned().unwrap_or_default();
        self.drafts.insert(key, Draft { text: d.message.clone(), updated_at: at, ..prev });
        vec![Change::Drafts]
    }

    /// Trims a timeline that is not on screen to its newest `keep` posts.
    pub fn trim_timeline(&mut self, channel_id: &str, keep: usize) -> bool {
        let Some(tl) = self.timelines.get_mut(channel_id) else { return false };
        // Not while older posts are on their way: they would be put before the trimmed part.
        if tl.order.len() <= keep || tl.has_newer || tl.loading_older {
            return false;
        }
        let cut = tl.order.len() - keep;
        let removed: Vec<Id> = tl.order.drain(..cut).collect();
        tl.has_older = true;
        let in_threads: HashSet<&Id> = self.threads.values().flat_map(|t| t.order.iter()).collect();
        let drop: Vec<Id> = removed.into_iter().filter(|id| !in_threads.contains(id)).collect();
        for id in drop {
            self.posts.remove(&id);
        }
        true
    }
}
