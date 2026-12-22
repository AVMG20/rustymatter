//! Public user actions on `Session` (DESIGN.md §3.3): optimistic state updates, the request in
//! the background, then reconcile or roll back.

use super::*;
use mm_api::models::{ChannelUnread, PostList, SidebarCategories, Status};
use mm_api::PostsQuery;
use rustymatter_store::{Change, PAGE_SIZE, Page};
use std::collections::HashSet;

impl Session {
    /// Team used for team-scoped endpoints (threads, commands) of a channel; DMs use the selected
    /// or first team.
    pub(super) fn team_for_channel(&self, channel_id: &str) -> Option<Id> {
        let t = self.state.channel_team(channel_id);
        if !t.is_empty() {
            return Some(t.to_string());
        }
        self.state
            .selected_team
            .clone()
            .or_else(|| self.state.server.last_team_id.clone())
            .filter(|t| self.state.team(t).is_some())
            .or_else(|| self.state.teams.first().map(|t| t.id.clone()))
    }

    fn thread_team(&self, root_id: &str) -> Option<Id> {
        let ch = self
            .state
            .post(root_id)
            .map(|e| e.post.channel_id.clone())
            .or_else(|| self.state.thread(root_id).map(|t| t.channel_id.clone()))?;
        self.team_for_channel(&ch)
    }

    // ---- navigation / reading --------------------------------------------------------------

    /// Ensures the timeline is loaded (around the unread position if far behind) and sets the
    /// "New messages" divider.
    pub fn open_channel(&mut self, channel_id: &str, cx: &mut Cx) {
        if !self.state.channels.contains_key(channel_id) {
            self.fetch_channel(channel_id, cx);
        }
        let entering = self.state.viewing_channel.as_deref() != Some(channel_id);
        let unread = self.state.has_unread_posts(channel_id);
        let lva = self.state.members.get(channel_id).map(|m| m.last_viewed_at).unwrap_or(0);
        let tl = self.state.timelines.entry(channel_id.to_string()).or_default();
        // The divider stays where it was when the channel was entered (it is cleared on leaving);
        // marking the channel read below must not move it.
        if entering && unread && tl.new_messages_from != Some(lva) {
            tl.new_messages_from = Some(lva);
            cx.emit(SessionEvent::Posts { channel_id: channel_id.to_string(), change: PostsChange::Reset });
        }
        let loaded = tl.loaded;
        // "Fresh" means fetched this session, but the timeline can be gone since (left and
        // re-added, dropped after a long sleep): an unloaded timeline is always fetched, or the
        // channel would sit on its loading skeleton for good.
        if (!self.rt.fresh.contains(channel_id) || !loaded) && !self.rt.offline {
            let busy = tl.loading_newer && tl.loading_older;
            if !busy {
                let far = self.state.unread(channel_id).messages > PAGE_SIZE;
                if far {
                    self.load_around_unread(channel_id, cx);
                } else if loaded {
                    self.fetch_since_or_latest(channel_id, cx);
                } else {
                    self.fetch_page(channel_id, Page::Latest, cx);
                }
            }
        }
        // GM names need their members.
        if self.state.channels.get(channel_id).is_some_and(|c| c.kind == ChannelType::Group)
            && !self.state.channel_users.contains_key(channel_id)
        {
            let _ = self.channel_members(channel_id, cx);
        }
        let ids: Vec<Id> = self
            .state
            .timeline(channel_id)
            .map(|t| t.order.iter().filter_map(|id| self.state.post(id).map(|e| e.post.user_id.clone())).collect())
            .unwrap_or_default();
        self.queue_users(&ids, cx);
        // Opening a channel views it (like Mattermost's web app): badges clear at once, the
        // "New messages" divider stays.
        if entering {
            if self.rt.hold_unread.as_deref() != Some(channel_id) {
                self.rt.hold_unread = None;
            }
            if self.state.window_active && unread {
                self.mark_read_inner(channel_id, cx);
            }
        }
    }

    /// A cached timeline: merge what changed if the cache is recent, else reload the newest page.
    fn fetch_since_or_latest(&mut self, channel_id: &str, cx: &mut Cx) {
        let recent = self
            .state
            .timeline(channel_id)
            .is_some_and(|t| t.last_sync_at > 0 && now_ms() - t.last_sync_at < 24 * 3600 * 1000 && !t.has_newer);
        if recent { self.fetch_since(channel_id, cx) } else { self.fetch_page(channel_id, Page::Latest, cx) }
    }

    pub fn load_older(&mut self, channel_id: &str, cx: &mut Cx) {
        self.fetch_page(channel_id, Page::Older, cx);
    }

    pub fn load_newer(&mut self, channel_id: &str, cx: &mut Cx) {
        self.fetch_page(channel_id, Page::Newer, cx);
    }

    pub fn load_around(&mut self, channel_id: &str, post_id: &str, cx: &mut Cx) {
        if self.state.timeline(channel_id).is_some_and(|t| t.order.iter().any(|id| id == post_id)) {
            return;
        }
        if self.rt.offline {
            return;
        }
        if let Some(tl) = self.state.timelines.get_mut(channel_id) {
            tl.loading_older = true;
            tl.loading_newer = true;
        }
        let (ch, pid) = (channel_id.to_string(), post_id.to_string());
        let crt = self.state.crt_enabled();
        self.call(
            cx,
            move |c| {
                let q = |before: bool| PostsQuery {
                    per_page: 30,
                    collapsed_threads: crt,
                    before: before.then(|| pid.clone()),
                    after: (!before).then(|| pid.clone()),
                    ..Default::default()
                };
                let older = c.posts(&ch, &q(true))?;
                let newer = c.posts(&ch, &q(false))?;
                let post = c.post(&pid)?;
                Ok((older, newer, post))
            },
            {
                let ch = channel_id.to_string();
                move |s, r: mm_api::ApiResult<(PostList, PostList, Post)>, cx| match r {
                    Ok((older, newer, post)) => {
                        let has_older = older.order.len() >= 30;
                        let has_newer = newer.order.len() >= 30;
                        let mut list = PostList {
                            prev_post_id: older.prev_post_id.clone(),
                            next_post_id: newer.next_post_id.clone(),
                            first_inaccessible_post_time: older.first_inaccessible_post_time.max(newer.first_inaccessible_post_time),
                            ..Default::default()
                        };
                        let target_at = Some(post.create_at);
                        for l in [older, newer] {
                            list.order.extend(l.order);
                            list.posts.extend(l.posts);
                        }
                        list.order.push(post.id.clone());
                        list.posts.insert(post.id.clone(), post);
                        let changes = s.state.apply_page(&ch, &list, Page::Around { has_newer, target_at }, u32::MAX);
                        if let Some(tl) = s.state.timelines.get_mut(&ch) {
                            tl.has_older = has_older;
                        }
                        if !has_newer {
                            s.rt.fresh.insert(ch.clone());
                        }
                        s.apply(changes, cx);
                    }
                    Err(e) => {
                        if let Some(tl) = s.state.timelines.get_mut(&ch) {
                            tl.loading_older = false;
                            tl.loading_newer = false;
                        }
                        s.toast_error("Couldn't load that message", &e, cx);
                    }
                }
            },
        );
    }

    /// Drop the "around" window and reload the latest page (jump to bottom).
    pub fn load_latest(&mut self, channel_id: &str, cx: &mut Cx) {
        if self.state.timeline(channel_id).is_some_and(|t| t.loaded && !t.has_newer) && self.rt.fresh.contains(channel_id) {
            return;
        }
        if let Some(tl) = self.state.timelines.get_mut(channel_id) {
            tl.loading_newer = false;
            tl.loading_older = false;
        }
        self.fetch_page(channel_id, Page::Latest, cx);
    }

    pub fn mark_read(&mut self, channel_id: &str, cx: &mut Cx) {
        if self.rt.hold_unread.as_deref() == Some(channel_id) {
            self.rt.hold_unread = None;
        }
        self.mark_read_inner(channel_id, cx);
    }

    pub(super) fn mark_read_inner(&mut self, channel_id: &str, cx: &mut Cx) {
        let changes = self.state.mark_channel_read(channel_id, now_ms());
        let changed = !changes.is_empty();
        self.apply(changes, cx);
        if changed {
            self.queue_view(channel_id, cx);
            crate::notify::channel_read(&self.state.server.id, channel_id);
        }
    }

    pub fn mark_unread_from(&mut self, post_id: &str, cx: &mut Cx) {
        let Some(post) = self.state.post(post_id).map(|e| e.post.clone()) else { return };
        let pid = post_id.to_string();
        if self.rt.offline {
            return;
        }
        self.call(cx, move |c| c.set_post_unread(&pid), move |s, r, cx| match r {
            Ok(u) => {
                if s.state.viewing_channel.as_deref() == Some(post.channel_id.as_str()) {
                    s.rt.hold_unread = Some(post.channel_id.clone());
                }
                let u = ChannelUnread { channel_id: post.channel_id.clone(), ..u };
                let changes = s.state.apply_channel_unread(&u);
                s.apply(changes, cx);
            }
            Err(e) => s.toast_error("Couldn't mark as unread", &e, cx),
        });
    }

    pub fn mark_team_read(&mut self, team_id: &str, cx: &mut Cx) {
        let ids: Vec<Id> = self
            .state
            .channels
            .values()
            .filter(|c| c.team_id == team_id && !c.kind.is_dm_or_gm())
            .map(|c| c.id.clone())
            .filter(|id| self.state.unread(id).is_unread || self.state.unread(id).messages > 0)
            .collect();
        for id in ids {
            self.mark_read(&id, cx);
        }
    }

    /// Drives auto mark-read of live posts and notification suppression.
    pub fn set_viewing(&mut self, channel_id: Option<Id>, thread: Option<Id>, window_active: bool, cx: &mut Cx) {
        let prev = self.state.viewing_channel.clone();
        let was_active = self.state.window_active;
        log::debug!("viewing {channel_id:?} thread {thread:?} active {window_active}");
        if prev != channel_id {
            self.rt.hold_unread = None;
            self.state.viewing_scrolled_up = false;
            if let Some(p) = &prev {
                if let Some(tl) = self.state.timelines.get_mut(p) {
                    tl.new_messages_from = None;
                }
                if self.state.trim_timeline(p, 400) {
                    self.rt.fresh.remove(p);
                    self.rt.dirty_timelines.insert(p.clone());
                }
            }
        }
        self.state.viewing_channel = channel_id;
        self.state.viewing_thread = thread;
        self.state.window_active = window_active;
        if window_active && !was_active {
            // Back from the background (maybe from sleep): verify the socket right away.
            if let Some(sock) = &self.rt.socket {
                sock.retry_now();
            }
        }
        if window_active {
            self.auto_read_viewing(cx);
        }
    }

    /// The conversation on screen is scrolled away from its newest post (`true`) or back at the
    /// bottom (`false`). While scrolled up, new posts there stay unread; back at the bottom the
    /// channel is marked read. Reset to `false` when the viewed channel changes.
    pub fn set_viewing_scrolled_up(&mut self, scrolled_up: bool, cx: &mut Cx) {
        if self.state.viewing_scrolled_up == scrolled_up {
            return;
        }
        self.state.viewing_scrolled_up = scrolled_up;
        if !scrolled_up {
            self.auto_read_viewing(cx);
        }
    }

    pub fn open_thread(&mut self, root_id: &str, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        let root = root_id.to_string();
        let team = self.thread_team(root_id).filter(|_| self.state.crt_enabled());
        self.call(
            cx,
            move |c| {
                let list = c.thread(&root, false)?;
                let ut = match &team {
                    Some(t) => match c.user_thread(t, &root) {
                        Ok(ut) => Some(Ok(ut)),
                        Err(e) if e.is_not_found() => Some(Err(())),
                        Err(_) => None,
                    },
                    None => None,
                };
                Ok((list, ut))
            },
            {
                let root = root_id.to_string();
                move |s, r, cx| match r {
                    Ok((list, ut)) => {
                        let mut changes = s.state.apply_thread(&root, &list);
                        match ut {
                            Some(Ok(ut)) => changes.extend(s.state.apply_user_thread(&ut)),
                            Some(Err(())) => {
                                if let Some(ts) = s.state.threads.get_mut(&root) {
                                    ts.following = false;
                                }
                            }
                            None => {}
                        }
                        s.apply(changes, cx);
                    }
                    Err(e) => {
                        if e.is_not_found() {
                            cx.emit(SessionEvent::Notify(Notice::error("This thread was deleted.")));
                        } else {
                            s.toast_error("Couldn't load the thread", &e, cx);
                        }
                    }
                }
            },
        );
    }

    pub fn follow_thread(&mut self, root_id: &str, follow: bool, cx: &mut Cx) {
        let Some(team) = self.thread_team(root_id) else { return };
        let prev = self.state.thread(root_id).map(|t| t.following);
        self.state.threads.entry(root_id.to_string()).or_default().following = follow;
        if let Some(e) = self.state.posts.get_mut(root_id) {
            e.post.is_following = Some(follow);
        }
        self.emit_thread_updated(root_id, cx);
        let root = root_id.to_string();
        self.call_or_toast(cx, "Couldn't change following", move |c| c.follow_thread(&team, &root, follow), {
            let root = root_id.to_string();
            move |s, cx| {
                if let Some(p) = prev {
                    s.state.threads.entry(root.clone()).or_default().following = p;
                }
                s.emit_thread_updated(&root, cx);
            }
        });
    }

    fn emit_thread_updated(&mut self, root_id: &str, cx: &mut Cx) {
        let mut changes = vec![Change::Thread { root_id: root_id.to_string(), change: PostsChange::Updated(root_id.to_string()) }];
        if let Some(e) = self.state.post(root_id) {
            changes.push(Change::Posts { channel_id: e.post.channel_id.clone(), change: PostsChange::Updated(root_id.to_string()) });
        }
        self.apply(changes, cx);
    }

    pub fn mark_thread_read(&mut self, root_id: &str, cx: &mut Cx) {
        let Some(team) = self.thread_team(root_id) else { return };
        if !self.state.crt_enabled() {
            return;
        }
        let ts = self.state.threads.entry(root_id.to_string()).or_default();
        let now = now_ms();
        if ts.unread_replies == 0 && ts.unread_mentions == 0 && ts.last_viewed_at >= ts.last_reply_at {
            return;
        }
        ts.unread_replies = 0;
        ts.unread_mentions = 0;
        ts.last_viewed_at = now;
        let root = root_id.to_string();
        let team2 = team.clone();
        self.apply(
            vec![
                Change::Thread { root_id: root.clone(), change: PostsChange::Updated(root.clone()) },
                Change::Threads { team_id: team.clone() },
                Change::Sidebar,
            ],
            cx,
        );
        self.call(cx, move |c| c.mark_thread_read(&team2, &root, now), move |s, _, cx| {
            s.apply(vec![Change::FetchThreadTotals(team)], cx);
        });
    }

    pub fn mark_all_threads_read(&mut self, team_id: &str, cx: &mut Cx) {
        for ts in self.state.threads.values_mut() {
            ts.unread_replies = 0;
            ts.unread_mentions = 0;
        }
        if let Some(l) = self.state.followed_threads.get_mut(team_id) {
            l.total_unread_threads = 0;
            l.total_unread_mentions = 0;
        }
        self.apply(vec![Change::Threads { team_id: team_id.to_string() }, Change::Sidebar], cx);
        let t = team_id.to_string();
        self.call_or_toast(cx, "Couldn't mark threads as read", move |c| c.mark_all_threads_read(&t), |_, _| {});
    }

    pub fn load_threads(&mut self, team_id: &str, unread_only: bool, cx: &mut Cx) {
        self.fetch_threads(team_id, unread_only, false, cx);
    }

    /// Next page of followed threads (after `load_threads`).
    pub fn load_more_threads(&mut self, team_id: &str, unread_only: bool, cx: &mut Cx) {
        if self.state.followed_threads.get(team_id).is_some_and(|l| l.has_more) {
            self.fetch_threads(team_id, unread_only, true, cx);
        }
    }

    fn fetch_threads(&mut self, team_id: &str, unread_only: bool, more: bool, cx: &mut Cx) {
        if self.rt.offline {
            return;
        }
        const PER_PAGE: u32 = 25;
        let before = if more { self.state.followed_threads.get(team_id).and_then(|l| l.order.last().cloned()) } else { None };
        let t = team_id.to_string();
        self.call(
            cx,
            move |c| c.user_threads(&t, unread_only, PER_PAGE, before.as_deref(), None),
            {
                let t = team_id.to_string();
                move |s, r, cx| match r {
                    Ok(list) => {
                        let changes = s.state.apply_thread_list(&t, &list, more, PER_PAGE);
                        s.apply(changes, cx);
                    }
                    Err(e) => s.toast_error("Couldn't load threads", &e, cx),
                }
            },
        );
    }

    pub fn select_team(&mut self, team_id: Option<Id>, cx: &mut Cx) {
        self.state.selected_team = team_id.clone();
        if let Some(t) = team_id {
            if self.state.server.last_team_id.as_deref() != Some(t.as_str()) {
                self.state.server.last_team_id = Some(t);
                if let Some(db) = self.rt.db.clone() {
                    if !self.rt.offline {
                        let server = self.state.server.clone();
                        cx.background_spawn(async move {
                            let _ = db.upsert_server(&server);
                        })
                        .detach();
                    }
                }
            }
        }
    }

    // ---- posting ---------------------------------------------------------------------------

    /// Optimistic send; slash commands (`/cmd`, not `//`) go to `execute_command`.
    pub fn send_post(&mut self, new: NewPost, cx: &mut Cx) {
        if is_command(&new) {
            let text = new.message.clone();
            self.execute_command(&new.channel_id, &new.root_id, text, cx);
            return;
        }
        let post = self.optimistic_post(&new, Vec::new(), cx);
        let pending_id = post.id.clone();
        let changes = self.state.add_pending(post);
        self.apply(changes, cx);
        self.queue_sendable(pending_id, new, cx);
    }

    /// Send that goes through encryption first (`prepare`), shown at once: the post appears with
    /// what was typed (`previews` as cards for held-back attachments; `encrypted` = shown with the
    /// lock, as it will look once sealed) and is marked unsealed, so it can't be sent until
    /// `prepare` succeeded and replaced its content. A failed `prepare` marks it failed; Retry
    /// runs `prepare` again.
    pub fn send_post_prepared(&mut self, new: NewPost, previews: Vec<FileInfo>, encrypted: bool, prepare: PrepareFn, cx: &mut Cx) {
        let mut post = self.optimistic_post(&new, if encrypted { Vec::new() } else { previews.clone() }, cx);
        let pending_id = post.id.clone();
        let revealed = encrypted.then(|| {
            let files = previews.into_iter().map(|f| FileInfo { post_id: pending_id.clone(), ..f }).collect();
            Revealed::Text { text: new.message.clone(), files, verified: Trust::Verified }
        });
        if encrypted {
            post.metadata.files.clear();
        }
        let changes = self.state.add_unsealed(post, revealed);
        self.apply(changes, cx);
        // Takes its place in the outbox now (later posts of the conversation wait for it); the
        // outbox only sends it once it is sealed.
        self.rt.outbox.push_back(pending_id.clone());
        self.rt.unsealed.insert(pending_id.clone(), engine::Unsealed { prepare, running: false });
        self.arm_send_timer(&pending_id, cx);
        self.run_prepare(&pending_id, cx);
    }

    /// The pending post for `new` (with my uploaded draft files and `extra_files`), after the
    /// bookkeeping a send does: divider dropped, channel read, live end loaded.
    fn optimistic_post(&mut self, new: &NewPost, extra_files: Vec<FileInfo>, cx: &mut Cx) -> Post {
        let now = now_ms();
        let mut pending_id = format!("{}:{}", self.state.me, now);
        let mut n = 0;
        while self.state.posts.contains_key(&pending_id) {
            n += 1;
            pending_id = format!("{}:{}{n}", self.state.me, now);
        }
        let mut files: Vec<FileInfo> = {
            let key = DraftKey { channel_id: new.channel_id.clone(), root_id: new.root_id.clone() };
            let mut infos: Vec<FileInfo> = Vec::new();
            for d in [self.state.drafts.get(&key), self.state.drafts.get(&DraftKey::channel(new.channel_id.clone()))].into_iter().flatten() {
                for f in &d.files {
                    if let UploadState::Done(info) = &f.state {
                        if new.file_ids.contains(&info.id) && !infos.iter().any(|i| i.id == info.id) {
                            infos.push(info.clone());
                        }
                    }
                }
            }
            infos
        };
        files.extend(extra_files);
        let post = Post {
            id: pending_id.clone(),
            pending_post_id: pending_id,
            create_at: now,
            update_at: now,
            user_id: self.state.me.clone(),
            channel_id: new.channel_id.clone(),
            root_id: new.root_id.clone(),
            message: new.message.clone(),
            file_ids: new.file_ids.clone(),
            props: new.props.clone(),
            metadata: mm_api::models::PostMetadata { files, ..Default::default() },
            ..Default::default()
        };
        // Sending answers everything above: drop the divider and mark the channel read.
        if let Some(tl) = self.state.timelines.get_mut(&new.channel_id) {
            if tl.new_messages_from.take().is_some() {
                cx.emit(SessionEvent::Posts { channel_id: new.channel_id.clone(), change: PostsChange::Reset });
            }
        }
        self.mark_read(&new.channel_id, cx);
        // Sending while looking at an old window: jump to the live end.
        if self.state.timeline(&new.channel_id).is_some_and(|t| t.has_newer) {
            self.load_latest(&new.channel_id, cx);
        }
        post
    }

    /// Queues a sendable pending post (already in state) and starts its send timer.
    fn queue_sendable(&mut self, pending_id: Id, new: NewPost, cx: &mut Cx) {
        if self.rt.offline {
            let Some(mut real) = self.state.post(&pending_id).map(|e| e.post.clone()) else { return };
            real.id = format!("local{}", now_ms());
            let changes = self.state.receive_post(real);
            self.apply(changes, cx);
            return;
        }
        self.rt.outgoing.insert(pending_id.clone(), engine::Outgoing { new, tries: 0 });
        if !self.rt.outbox.contains(&pending_id) {
            self.rt.outbox.push_back(pending_id.clone());
        }
        if !self.rt.send_timers.contains_key(&pending_id) {
            self.arm_send_timer(&pending_id, cx);
        }
        self.pump_outbox(cx);
    }

    /// (Re)starts the timer that marks a send still pending after `SEND_TIMEOUT_MS` as failed
    /// ("Not sent yet"); a request still under way can turn it into a normal post afterwards.
    fn arm_send_timer(&mut self, pending_id: &Id, cx: &mut Cx) {
        self.rt.send_timer_seq += 1;
        let seq = self.rt.send_timer_seq;
        self.rt.send_timers.insert(pending_id.clone(), seq);
        let id = pending_id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(store::SEND_TIMEOUT_MS)).await;
            let _ = this.update(cx, |s, cx| {
                if s.rt.send_timers.get(&id) != Some(&seq) {
                    return;
                }
                s.rt.send_timers.remove(&id);
                let changes = s.state.expire_pending(&id);
                s.apply(changes, cx);
            });
        })
        .detach();
    }

    /// Runs the `prepare` of an unsealed post (once at a time).
    fn run_prepare(&mut self, pending_id: &Id, cx: &mut Cx) {
        let Some(u) = self.rt.unsealed.get_mut(pending_id) else { return };
        if u.running {
            return;
        }
        u.running = true;
        let prepare = u.prepare.clone();
        let id = pending_id.clone();
        // Started from a task, not here: `prepare` reads this session, which is being updated now.
        cx.spawn(async move |this, cx| {
            let result = cx.update(|cx| prepare(cx)).await;
            let _ = this.update(cx, |s, cx| s.prepared(&id, result, cx));
        })
        .detach();
    }

    /// `prepare` of an unsealed post finished.
    fn prepared(&mut self, pending_id: &Id, result: Result<NewPost>, cx: &mut Cx) {
        if let Some(u) = self.rt.unsealed.get_mut(pending_id) {
            u.running = false;
        }
        let Some(entry) = self.state.post(pending_id).filter(|e| e.unsealed) else {
            // Discarded meanwhile.
            self.rt.unsealed.remove(pending_id);
            self.rt.outbox.retain(|x| x != pending_id);
            self.rt.send_timers.remove(pending_id);
            return self.pump_outbox(cx);
        };
        let shown_encrypted = entry.revealed.is_some();
        log::info!("prepare of {pending_id} finished {} ms after the send (ok: {})", now_ms() - entry.post.create_at, result.is_ok());
        match result {
            Ok(ready) => {
                self.rt.unsealed.remove(pending_id);
                if is_command(&ready) {
                    // Plain by the conversation's setting and a slash command: run it as one.
                    self.rt.outbox.retain(|x| x != pending_id);
                    self.rt.send_timers.remove(pending_id);
                    let changes = self.state.drop_post(pending_id);
                    self.apply(changes, cx);
                    self.execute_command(&ready.channel_id, &ready.root_id, ready.message.clone(), cx);
                    return self.pump_outbox(cx);
                }
                let changes = self.state.seal_pending(pending_id, ready.message.clone(), ready.props.clone(), ready.file_ids.clone());
                self.apply(changes, cx);
                if !ready.file_ids.is_empty() && self.state.post(pending_id).is_some_and(|e| e.post.is_encrypted()) {
                    // Decrypt my own envelope: the attachment cards become the real (decrypted) files.
                    self.queue_reveal(pending_id.clone(), cx);
                }
                self.queue_sendable(pending_id.clone(), ready, cx);
            }
            Err(err) => {
                log::warn!("prepare failed for {pending_id}: {err:#}");
                self.rt.outbox.retain(|x| x != pending_id);
                self.rt.send_timers.remove(pending_id);
                let what = if shown_encrypted { "Couldn't encrypt" } else { "Couldn't send" };
                let changes = self.state.set_send_state(pending_id, SendState::Failed(format!("{what}: {err:#}")));
                self.apply(changes, cx);
                // Later posts of the conversation were waiting for this one.
                self.pump_outbox(cx);
            }
        }
    }

    /// Sends queued posts one at a time, in order (per conversation). Only posts the store calls
    /// sendable go out: an unsealed post (plaintext waiting for encryption) never does.
    pub(super) fn pump_outbox(&mut self, cx: &mut Cx) {
        if self.rt.sending.is_some() || self.rt.offline || self.rt.auth_expired {
            return;
        }
        let (pending_id, entry) = loop {
            let Some(ix) = self.state.next_in_outbox(self.rt.outbox.iter()) else { return };
            let Some(pending_id) = self.rt.outbox.remove(ix) else { return };
            match self.state.sendable(&pending_id) {
                Some(post) => break (pending_id, post.clone()),
                None if self.state.post(&pending_id).is_none() => {
                    self.rt.outgoing.remove(&pending_id);
                    self.rt.send_timers.remove(&pending_id);
                }
                None => {}
            }
        };
        self.rt.sending = Some(pending_id.clone());
        let started = now_ms();
        if let Some(o) = self.rt.outgoing.get_mut(&pending_id) {
            o.tries += 1;
        }
        self.call(cx, move |c| c.create_post(&entry), move |s, r, cx| {
            s.rt.sending = None;
            match r {
                Ok(post) => {
                    log::info!("{pending_id} created on the server in {} ms", now_ms() - started);
                    s.rt.outgoing.remove(&pending_id);
                    s.rt.send_timers.remove(&pending_id);
                    s.rt.outbox.retain(|x| *x != pending_id);
                    let changes = s.state.receive_post(post);
                    s.apply(changes, cx);
                }
                Err(e) => {
                    let tries = s.rt.outgoing.get(&pending_id).map(|o| o.tries).unwrap_or(3);
                    if e.is_network() && tries < 3 {
                        // Offline: red at once, but still queued and sent on reconnect.
                        let changes = s.state.set_send_state(&pending_id, SendState::Failed("You're offline".to_string()));
                        s.apply(changes, cx);
                        if !s.rt.outbox.contains(&pending_id) {
                            s.rt.outbox.push_front(pending_id);
                        }
                        return;
                    }
                    s.rt.outbox.retain(|x| *x != pending_id);
                    s.rt.send_timers.remove(&pending_id);
                    let reason = if e.is_network() { "You're offline".to_string() } else { e.to_string() };
                    let changes = s.state.set_send_state(&pending_id, SendState::Failed(reason));
                    s.apply(changes, cx);
                }
            }
            s.pump_outbox(cx);
        });
    }

    /// Retry of a pending or failed post. An unsealed one runs `prepare` again (never the outbox);
    /// one whose request is still under way only waits for it (same `pending_post_id`, so the
    /// server never gets it twice).
    pub fn retry_post(&mut self, pending_id: &str, cx: &mut Cx) {
        let Some(entry) = self.state.post(pending_id).filter(|e| e.is_failed() || e.is_pending()) else { return };
        let unsealed = entry.unsealed;
        let pending_id = pending_id.to_string();
        let changes = self.state.set_send_state(&pending_id, SendState::Pending);
        self.apply(changes, cx);
        self.arm_send_timer(&pending_id, cx);
        if unsealed {
            if !self.rt.outbox.contains(&pending_id) {
                self.rt.outbox.push_back(pending_id.clone());
            }
            self.run_prepare(&pending_id, cx);
            return;
        }
        if let Some(o) = self.rt.outgoing.get_mut(&pending_id) {
            o.tries = 0;
        }
        if self.rt.sending.as_ref() != Some(&pending_id) && !self.rt.outbox.contains(&pending_id) {
            self.rt.outbox.push_back(pending_id);
        }
        self.pump_outbox(cx);
    }

    pub fn discard_failed(&mut self, pending_id: &str, cx: &mut Cx) {
        self.rt.outbox.retain(|x| x != pending_id);
        self.rt.outgoing.remove(pending_id);
        self.rt.unsealed.remove(pending_id);
        self.rt.send_timers.remove(pending_id);
        let changes = self.state.drop_post(pending_id);
        self.apply(changes, cx);
        // Later posts of its conversation may have waited for it.
        self.pump_outbox(cx);
    }

    pub fn edit_post(&mut self, post_id: &str, message: String, cx: &mut Cx) {
        let Some(old) = self.state.post(post_id).map(|e| e.post.clone()) else { return };
        if old.message == message {
            return;
        }
        let mut edited = old.clone();
        edited.message = message.clone();
        edited.edit_at = now_ms();
        edited.update_at = now_ms();
        let changes = self.state.apply_edited(edited);
        self.apply(changes, cx);
        let pid = post_id.to_string();
        self.call(cx, move |c| c.patch_post(&pid, &serde_json::json!({ "message": message })), move |s, r, cx| match r {
            Ok(post) => {
                let changes = s.state.apply_edited(post);
                s.apply(changes, cx);
            }
            Err(e) => {
                let mut back = old;
                back.update_at = now_ms();
                let changes = s.state.apply_edited(back);
                s.apply(changes, cx);
                s.toast_error("Couldn't edit the message", &e, cx);
            }
        });
    }

    /// Edit of an encrypted post (`docs/e2ee-format.md`, "Edits"): `PUT /posts/{id}/patch`
    /// with the sealed `message` (the placeholder) and `props` (only the new envelope, which
    /// replaces the post's props). `text` is shown meanwhile; the queued reveal of the new
    /// envelope confirms it.
    pub fn edit_post_sealed(&mut self, post_id: &str, text: String, message: String, props: models::JsonMap, cx: &mut Cx) {
        let Some(old) = self.state.post(post_id).cloned() else { return };
        let optimistic = match &old.revealed {
            Some(Revealed::Text { files, verified, .. }) => {
                Some(Revealed::Text { text, files: files.clone(), verified: verified.clone() })
            }
            _ => None,
        };
        let mut edited = old.post.clone();
        edited.message = message.clone();
        edited.props = props.clone();
        edited.edit_at = now_ms();
        edited.update_at = now_ms();
        let changes = self.state.apply_edited(edited);
        self.show_sealed_edit(post_id, &props, &optimistic);
        self.apply(changes, cx);
        let pid = post_id.to_string();
        let patch = serde_json::json!({ "message": message, "props": props });
        self.call(cx, move |c| c.patch_post(&pid, &patch), move |s, r, cx| match r {
            Ok(post) => {
                let changes = s.state.apply_edited(post);
                s.show_sealed_edit(&old.post.id, &props, &optimistic);
                s.apply(changes, cx);
            }
            Err(e) => {
                let mut back = old.post.clone();
                back.update_at = now_ms();
                let changes = s.state.apply_edited(back);
                if let Some(entry) = s.state.posts.get_mut(&old.post.id) {
                    if entry.post.props == old.post.props {
                        entry.revealed = old.revealed.clone();
                    }
                }
                s.apply(changes, cx);
                s.toast_error("Couldn't edit the message", &e, cx);
            }
        });
    }

    /// Shows the edited text of a sealed edit until its envelope is revealed again, as long as
    /// the post still carries what was sent.
    fn show_sealed_edit(&mut self, post_id: &str, sent: &models::JsonMap, revealed: &Option<Revealed>) {
        if let Some(e) = self.state.posts.get_mut(post_id) {
            if e.revealed.is_none() && sent.iter().all(|(k, v)| e.post.props.get(k) == Some(v)) {
                e.revealed = revealed.clone();
            }
        }
    }

    pub fn delete_post(&mut self, post_id: &str, cx: &mut Cx) {
        let Some(entry) = self.state.post(post_id).cloned() else { return };
        if entry.state != SendState::Sent || entry.post.is_ephemeral() {
            // Never reached the server: just drop it.
            return self.discard_failed(post_id, cx);
        }
        // The archive only forgets it once the server has deleted it: a failed delete brings the
        // message (but not a thread's archived replies) back.
        let replies: Vec<Post> =
            self.state.posts.values().filter(|e| e.post.root_id == entry.post.id && e.state == SendState::Sent).map(|e| e.post.clone()).collect();
        let changes: Vec<Change> = self.state.apply_deleted(&entry.post).into_iter().filter(|c| !matches!(c, Change::Forget(_))).collect();
        self.apply(changes, cx);
        let pid = post_id.to_string();
        self.state.deleting.insert(pid.clone());
        self.call(cx, move |c| c.delete_post(&pid), move |s, r, cx| match r {
            // Not when the server announced the deletion and only its answer got lost.
            Err(e) if s.state.deleting.remove(&entry.post.id) && !e.is_not_found() => {
                let mut p = entry.post.clone();
                p.update_at = now_ms();
                let changes = s.state.undelete(p, replies);
                s.apply(changes, cx);
                s.toast_error("Couldn't delete the message", &e, cx);
            }
            _ => {
                s.state.deleting.remove(&entry.post.id);
                s.apply(vec![Change::Forget(vec![entry.post.id.clone()])], cx)
            }
        });
    }

    pub fn react(&mut self, post_id: &str, emoji: &str, add: bool, cx: &mut Cx) {
        let emoji = emoji.trim_matches(':').to_string();
        let r = mm_api::models::Reaction {
            user_id: self.state.me.clone(),
            post_id: post_id.to_string(),
            emoji_name: emoji.clone(),
            create_at: now_ms(),
        };
        let changes = self.state.apply_reaction(&r, add);
        if changes.is_empty() {
            return;
        }
        self.apply(changes, cx);
        let (me, pid) = (self.state.me.clone(), post_id.to_string());
        self.call_or_toast(
            cx,
            "Couldn't update the reaction",
            move |c| if add { c.add_reaction(&me, &pid, &emoji).map(|_| ()) } else { c.remove_reaction(&me, &pid, &emoji) },
            move |s, cx| {
                let changes = s.state.apply_reaction(&r, !add);
                s.apply(changes, cx);
            },
        );
    }

    pub fn pin(&mut self, post_id: &str, pinned: bool, cx: &mut Cx) {
        let set = |s: &mut Session, v: bool, cx: &mut Cx| {
            if let Some(e) = s.state.posts.get_mut(post_id) {
                e.post.is_pinned = v;
                let ch = e.post.channel_id.clone();
                s.apply(vec![Change::Posts { channel_id: ch, change: PostsChange::Updated(post_id.to_string()) }], cx);
            }
        };
        set(self, pinned, cx);
        let pid = post_id.to_string();
        let pid2 = pid.clone();
        self.call_or_toast(cx, "Couldn't pin the message", move |c| c.pin_post(&pid, pinned), move |s, cx| {
            if let Some(e) = s.state.posts.get_mut(&pid2) {
                e.post.is_pinned = !pinned;
                let ch = e.post.channel_id.clone();
                s.apply(vec![Change::Posts { channel_id: ch, change: PostsChange::Updated(pid2.clone()) }], cx);
            }
        });
    }

    pub fn save_post(&mut self, post_id: &str, saved: bool, cx: &mut Cx) {
        let pref = Preference {
            user_id: self.state.me.clone(),
            category: store::pref::FLAGGED.into(),
            name: post_id.to_string(),
            value: "true".into(),
        };
        if saved {
            self.set_preferences(vec![pref], cx);
        } else {
            let changes = self.state.remove_prefs(std::slice::from_ref(&pref));
            self.apply(changes, cx);
            let me = self.state.me.clone();
            self.call_or_toast(cx, "Couldn't unsave the message", move |c| { let _ = me; c.delete_preferences(&[pref]) }, |_, _| {});
        }
    }

    /// Throttled to one `user_typing` per 4 s per conversation.
    pub fn typing(&mut self, channel_id: &str, root_id: &str, cx: &mut Cx) {
        let key = (channel_id.to_string(), root_id.to_string());
        let now = now_ms();
        if self.rt.typing_sent.get(&key).is_some_and(|t| now - *t < 4000) {
            return;
        }
        self.rt.typing_sent.retain(|_, t| now - *t < 4000);
        self.rt.typing_sent.insert(key, now);
        if let Some(sock) = &self.rt.socket {
            sock.send_typing(channel_id, root_id);
        }
        let _ = cx;
    }

    /// `None` (or an empty draft) deletes. Persisted after 400 ms; server-synced when allowed.
    pub fn set_draft(&mut self, key: DraftKey, draft: Option<Draft>, cx: &mut Cx) {
        let before = self.state.drafts.get(&key).is_some_and(|d| !d.is_empty());
        match draft {
            Some(mut d) => {
                if Some(&d) == self.state.drafts.get(&key) {
                    return;
                }
                // Keep upload progress owned by the session.
                if let Some(old) = self.state.drafts.get(&key) {
                    for f in d.files.iter_mut() {
                        if let Some(o) = old.files.iter().find(|o| o.client_id == f.client_id) {
                            if f.is_uploading() || matches!(f.state, UploadState::Queued) {
                                f.state = o.state.clone();
                            }
                        }
                    }
                }
                if d.updated_at == 0 {
                    d.updated_at = now_ms();
                }
                if d.is_empty() && d.reply_to.is_none() && d.encrypted.is_none() {
                    self.state.drafts.remove(&key);
                } else {
                    self.state.drafts.insert(key.clone(), d);
                }
            }
            None => {
                if self.state.drafts.remove(&key).is_none() {
                    return;
                }
            }
        }
        let after = self.state.drafts.get(&key).is_some_and(|d| !d.is_empty());
        self.rt.dirty_drafts.insert(key);
        self.schedule_drafts(cx);
        if before != after {
            cx.emit(SessionEvent::Drafts);
            cx.emit(SessionEvent::Sidebar);
        }
    }

    /// Write pending draft changes now (blur / quit).
    pub fn flush_drafts(&mut self, cx: &mut Cx) {
        self.rt.drafts_timer = None;
        self.write_drafts(cx);
    }

    /// Acknowledge (or take back) a post that requested acknowledgement.
    pub fn acknowledge(&mut self, post_id: &str, ack: bool, cx: &mut Cx) {
        let me = self.state.me.clone();
        let set = move |s: &mut Session, on: bool, cx: &mut Cx, pid: &str| {
            let Some(e) = s.state.posts.get_mut(pid) else { return };
            let list = &mut e.post.metadata.acknowledgements;
            list.retain(|a| a.user_id != s.state.me);
            if on {
                list.push(mm_api::models::PostAcknowledgement { user_id: s.state.me.clone(), post_id: pid.to_string(), acknowledged_at: now_ms() });
            }
            let ch = e.post.channel_id.clone();
            s.apply(vec![Change::Posts { channel_id: ch, change: PostsChange::Updated(pid.to_string()) }], cx);
        };
        set(self, ack, cx, post_id);
        let pid = post_id.to_string();
        let pid2 = pid.clone();
        self.call_or_toast(cx, "Couldn't acknowledge", move |c| c.acknowledge_post(&me, &pid, ack), move |s, cx| set(s, !ack, cx, &pid2));
    }

    /// Message-attachment button (`props.attachments[].actions[]`, `POST /posts/{id}/actions/{action}`).
    pub fn do_post_action(&mut self, post_id: &str, action_id: &str, cx: &mut Cx) {
        self.do_post_action_select(post_id, action_id, None, cx);
    }

    /// Message-attachment action; `selected_option` = the chosen value of a select menu.
    pub fn do_post_action_select(&mut self, post_id: &str, action_id: &str, selected_option: Option<String>, cx: &mut Cx) {
        let (pid, aid) = (post_id.to_string(), action_id.to_string());
        self.call_or_toast(
            cx,
            "The action failed",
            move |c| c.do_post_action_with(&pid, &aid, selected_option.as_deref()),
            |_, _| {},
        );
    }

    /// Member count of a channel (for the `@channel`/`@all`/`@here` confirmation). Cached in
    /// `state.member_counts`; when unknown it is fetched and `Sidebar` fires once it arrives.
    pub fn member_count(&mut self, channel_id: &str, cx: &mut Cx) -> Option<i64> {
        if let Some(n) = self.state.member_counts.get(channel_id) {
            return Some(*n);
        }
        if !self.rt.offline && self.rt.fetching_channels.insert(format!("stats:{channel_id}")) {
            let ch = channel_id.to_string();
            self.call(cx, { let ch = ch.clone(); move |c| c.channel_stats(&ch) }, move |s, r, cx| {
                s.rt.fetching_channels.remove(&format!("stats:{ch}"));
                if let Ok(st) = r {
                    s.state.member_counts.insert(ch, st.member_count);
                    s.apply(vec![Change::Sidebar], cx);
                }
            });
        }
        None
    }

    // ---- channels & people -----------------------------------------------------------------

    /// Sets (or with an empty value removes) the nickname only this device shows for `user_id`.
    /// Stored in the local database, never sent to the server; every view updates live.
    pub fn set_local_nickname(&mut self, user_id: &str, nickname: &str, cx: &mut Cx) {
        if !self.state.set_local_nickname(user_id, nickname) {
            return;
        }
        if let Some(db) = self.rt.db.clone()
            && !self.rt.offline
        {
            let (server_id, nicknames) = (self.state.server.id.clone(), self.state.local_nicknames.clone());
            cx.background_spawn(async move {
                if let Err(e) = db.save_local_nicknames(&server_id, &nicknames) {
                    log::warn!("could not save local nicknames: {e}");
                }
            })
            .detach();
        }
        cx.emit(SessionEvent::Users(vec![user_id.to_string()]));
        cx.emit(SessionEvent::Sidebar);
        cx.notify();
    }

    fn show_dm(&mut self, channel_id: &str, cx: &mut Cx) {
        let me = self.state.me.clone();
        let pref = match self.state.channels.get(channel_id).map(|c| c.kind) {
            Some(ChannelType::Direct) => self.state.dm_peer_id(channel_id).map(|peer| Preference {
                user_id: me,
                category: store::pref::DIRECT_SHOW.into(),
                name: peer.to_string(),
                value: "true".into(),
            }),
            Some(ChannelType::Group) => Some(Preference {
                user_id: me,
                category: store::pref::GROUP_SHOW.into(),
                name: channel_id.to_string(),
                value: "true".into(),
            }),
            _ => None,
        };
        if let Some(p) = pref {
            if self.state.prefs.get(&p.category, &p.name) == Some("false") {
                self.set_preferences(vec![p], cx);
            }
        }
    }

    pub fn open_dm(&mut self, user_id: &str, cx: &mut Cx) -> Task<Result<Id>> {
        if let Some(id) = self.state.dm_by_user.get(user_id).cloned() {
            if self.state.is_member(&id) {
                self.show_dm(&id, cx);
                return Task::ready(Ok(id));
            }
        }
        let (me, other) = (self.state.me.clone(), user_id.to_string());
        self.request(cx, move |c| {
            let ch = c.create_direct_channel(&me, &other)?;
            let m = c.my_channel_member(&ch.id)?;
            Ok((ch, m))
        }, |s, (ch, m), cx| {
            let id = ch.id.clone();
            let mut changes = s.state.upsert_channel(ch);
            changes.extend(s.state.upsert_member(m));
            s.apply(changes, cx);
            s.show_dm(&id, cx);
            id
        })
    }

    pub fn open_gm(&mut self, user_ids: Vec<Id>, cx: &mut Cx) -> Task<Result<Id>> {
        let mut ids = user_ids;
        if !ids.contains(&self.state.me) {
            ids.push(self.state.me.clone());
        }
        ids.sort();
        ids.dedup();
        if ids.len() == 2 {
            let other = ids.iter().find(|i| **i != self.state.me).cloned().unwrap_or_default();
            return self.open_dm(&other, cx);
        }
        let members = ids.clone();
        self.request(cx, move |c| {
            let ch = c.create_group_channel(&ids)?;
            let m = c.my_channel_member(&ch.id)?;
            Ok((ch, m))
        }, move |s, (ch, m), cx| {
            let id = ch.id.clone();
            s.state.channel_users.insert(id.clone(), members.clone());
            let mut changes = s.state.upsert_channel(ch);
            changes.extend(s.state.upsert_member(m));
            changes.push(Change::FetchUsers(members));
            s.apply(changes, cx);
            s.show_dm(&id, cx);
            id
        })
    }

    pub fn join_channel(&mut self, channel_id: &str, cx: &mut Cx) -> Task<Result<()>> {
        let (ch, me) = (channel_id.to_string(), self.state.me.clone());
        self.request(cx, move |c| {
            let m = c.add_channel_member(&ch, &me)?;
            let channel = c.channel(&ch)?;
            Ok((channel, m))
        }, |s, (channel, m), cx| {
            let team = channel.team_id.clone();
            let mut changes = s.state.upsert_channel(channel);
            changes.extend(s.state.upsert_member(m));
            changes.push(Change::FetchCategories(team));
            s.apply(changes, cx);
        })
    }

    pub fn leave_channel(&mut self, channel_id: &str, cx: &mut Cx) {
        let kind = self.state.channels.get(channel_id).map(|c| c.kind);
        if kind.is_some_and(|k| k.is_dm_or_gm()) && kind != Some(ChannelType::Group) {
            return self.close_dm(channel_id, cx);
        }
        let backup = (self.state.channels.get(channel_id).cloned(), self.state.members.get(channel_id).cloned());
        // The archive is only forgotten once the server confirms: a failed leave restores the
        // channel.
        let changes: Vec<Change> = self.state.remove_channel(channel_id).into_iter().filter(|c| !matches!(c, Change::ForgetChannel(_))).collect();
        self.apply(changes, cx);
        let (ch, me) = (channel_id.to_string(), self.state.me.clone());
        let left = ch.clone();
        self.call(cx, move |c| c.remove_channel_member(&ch, &me), move |s, r, cx| match r {
            Ok(_) => s.apply(vec![Change::ForgetChannel(left)], cx),
            Err(e) => {
                if let (Some(c), Some(m)) = backup {
                    let team = c.team_id.clone();
                    let mut changes = s.state.upsert_channel(c);
                    changes.extend(s.state.upsert_member(m));
                    changes.push(Change::FetchCategories(team));
                    s.apply(changes, cx);
                }
                s.toast_error("Couldn't leave the channel", &e, cx);
            }
        });
    }

    pub fn create_channel(
        &mut self,
        team_id: &str,
        display_name: String,
        purpose: String,
        private: bool,
        cx: &mut Cx,
    ) -> Task<Result<Id>> {
        let mut name: String = display_name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if name.len() < 2 {
            name = format!("channel-{}", now_ms() % 1_000_000);
        }
        name.truncate(64);
        let team = team_id.to_string();
        let kind = if private { ChannelType::Private } else { ChannelType::Open };
        self.request(cx, move |c| {
            let ch = c.create_channel(&team, &name, &display_name, &purpose, "", kind)?;
            let m = c.my_channel_member(&ch.id)?;
            Ok((ch, m))
        }, |s, (ch, m), cx| {
            let (id, team) = (ch.id.clone(), ch.team_id.clone());
            let mut changes = s.state.upsert_channel(ch);
            changes.extend(s.state.upsert_member(m));
            changes.push(Change::FetchCategories(team));
            s.apply(changes, cx);
            id
        })
    }

    /// Hides a DM/GM from the sidebar (preference).
    pub fn close_dm(&mut self, channel_id: &str, cx: &mut Cx) {
        let me = self.state.me.clone();
        let pref = match self.state.channels.get(channel_id).map(|c| c.kind) {
            Some(ChannelType::Direct) => self.state.dm_peer_id(channel_id).map(|peer| Preference {
                user_id: me,
                category: store::pref::DIRECT_SHOW.into(),
                name: peer.to_string(),
                value: "false".into(),
            }),
            Some(ChannelType::Group) => Some(Preference {
                user_id: me,
                category: store::pref::GROUP_SHOW.into(),
                name: channel_id.to_string(),
                value: "false".into(),
            }),
            _ => None,
        };
        if let Some(p) = pref {
            self.mark_read(channel_id, cx);
            self.set_preferences(vec![p], cx);
        }
    }

    /// Moves the channel into / out of the Favorites category of its team (Home team for DMs).
    pub fn set_favorite(&mut self, channel_id: &str, favorite: bool, cx: &mut Cx) {
        let Some(team) = self.state.category_team_for(channel_id).map(String::from) else { return };
        let Some(cats) = self.state.categories.get(&team) else { return };
        let kind = self.state.channels.get(channel_id).map(|c| c.kind).unwrap_or_default();
        let target_kind = if favorite {
            "favorites"
        } else if kind.is_dm_or_gm() {
            "direct_messages"
        } else {
            "channels"
        };
        let Some(target) = cats.iter().find(|c| c.kind == target_kind).map(|c| c.id.clone()) else { return };
        if self.state.category_of(channel_id).is_some_and(|c| c.id == target) {
            return;
        }
        self.move_channel(channel_id, &target, 0, cx);
    }

    /// Mute = `mark_unread: mention` (no bold, no badge except mentions).
    pub fn set_muted(&mut self, channel_id: &str, muted: bool, cx: &mut Cx) {
        self.patch_notify_props(channel_id, "mark_unread", if muted { "mention" } else { "all" }, cx);
    }

    fn patch_notify_props(&mut self, channel_id: &str, key: &str, value: &str, cx: &mut Cx) {
        let Some(m) = self.state.members.get_mut(channel_id) else { return };
        let old = m.notify_props.get(key).cloned();
        m.notify_props.insert(key.to_string(), value.to_string());
        let props: mm_api::models::StrMap = [(key.to_string(), value.to_string())].into_iter().collect();
        self.apply(vec![Change::Sidebar], cx);
        let (ch, me, key) = (channel_id.to_string(), self.state.me.clone(), key.to_string());
        let ch2 = ch.clone();
        self.call_or_toast(cx, "Couldn't change notifications", move |c| c.update_channel_notify_props(&ch, &me, &props), move |s, cx| {
            if let Some(m) = s.state.members.get_mut(&ch2) {
                match old {
                    Some(v) => m.notify_props.insert(key, v),
                    None => m.notify_props.remove(&key),
                };
            }
            s.apply(vec![Change::Sidebar], cx);
        });
    }

    fn update_category_with(&mut self, team_id: &str, category_id: &str, cx: &mut Cx, f: impl FnOnce(&mut SidebarCategory)) {
        let Some(cat) = self.state.categories.get_mut(team_id).and_then(|l| l.iter_mut().find(|c| c.id == category_id)) else {
            return;
        };
        let old = cat.clone();
        f(cat);
        let new = cat.clone();
        if new == old {
            return;
        }
        self.apply(vec![Change::Sidebar], cx);
        let team = team_id.to_string();
        let team2 = team.clone();
        self.call_or_toast(cx, "Couldn't update the category", move |c| c.update_category(&team, &new), move |s, cx| {
            let changes = s.state.update_categories(&team2, vec![old]);
            s.apply(changes, cx);
        });
    }

    pub fn set_category_collapsed(&mut self, team_id: &str, category_id: &str, collapsed: bool, cx: &mut Cx) {
        self.update_category_with(team_id, category_id, cx, |c| c.collapsed = collapsed);
    }

    pub fn set_category_muted(&mut self, team_id: &str, category_id: &str, muted: bool, cx: &mut Cx) {
        self.update_category_with(team_id, category_id, cx, |c| c.muted = muted);
    }

    /// `sorting`: "manual" | "alpha" | "recent".
    pub fn set_category_sorting(&mut self, team_id: &str, category_id: &str, sorting: &str, cx: &mut Cx) {
        let sorting = sorting.to_string();
        self.update_category_with(team_id, category_id, cx, |c| c.sorting = sorting);
    }

    /// Moves a channel to `to_category` at `index` (switching that category to manual sorting).
    pub fn move_channel(&mut self, channel_id: &str, to_category: &str, index: usize, cx: &mut Cx) {
        let Some(team) = self
            .state
            .categories
            .iter()
            .find(|(_, l)| l.iter().any(|c| c.id == to_category))
            .map(|(t, _)| t.clone())
        else {
            return;
        };
        let list = self.state.categories.get_mut(&team).unwrap();
        let old: Vec<SidebarCategory> = list.clone();
        let mut changed: Vec<SidebarCategory> = Vec::new();
        for c in list.iter_mut() {
            if c.id != to_category && c.channel_ids.iter().any(|id| id == channel_id) {
                c.channel_ids.retain(|id| id != channel_id);
                changed.push(c.clone());
            }
        }
        if let Some(c) = list.iter_mut().find(|c| c.id == to_category) {
            c.channel_ids.retain(|id| id != channel_id);
            let at = index.min(c.channel_ids.len());
            c.channel_ids.insert(at, channel_id.to_string());
            if c.sorting != "manual" && c.kind != "direct_messages" && index > 0 {
                c.sorting = "manual".into();
            }
            changed.push(c.clone());
        }
        self.apply(vec![Change::Sidebar], cx);
        let team2 = team.clone();
        self.call_or_toast(cx, "Couldn't move the channel", move |c| c.update_categories(&team, &changed), move |s, cx| {
            s.state.categories.insert(team2, old);
            s.apply(vec![Change::Sidebar], cx);
        });
    }

    pub fn reorder_categories(&mut self, team_id: &str, order: Vec<Id>, cx: &mut Cx) {
        let changes = self.state.set_category_order(team_id, &order);
        self.apply(changes, cx);
        let team = team_id.to_string();
        self.call_or_toast(cx, "Couldn't reorder categories", move |c| c.update_category_order(&team, &order).map(|_| ()), {
            let team = team_id.to_string();
            move |s, cx| s.fetch_categories(&team, cx)
        });
    }

    pub fn create_category(&mut self, team_id: &str, name: String, cx: &mut Cx) {
        let (team, me) = (team_id.to_string(), self.state.me.clone());
        self.call(cx, move |c| c.create_category(&team, &me, &name), {
            let team = team_id.to_string();
            move |s, r, cx| match r {
                Ok(_) => s.fetch_categories(&team, cx),
                Err(e) => s.toast_error("Couldn't create the category", &e, cx),
            }
        });
    }

    pub fn rename_category(&mut self, team_id: &str, category_id: &str, name: String, cx: &mut Cx) {
        self.update_category_with(team_id, category_id, cx, |c| c.display_name = name);
    }

    pub fn delete_category(&mut self, team_id: &str, category_id: &str, cx: &mut Cx) {
        let (team, cat) = (team_id.to_string(), category_id.to_string());
        if let Some(list) = self.state.categories.get_mut(team_id) {
            list.retain(|c| c.id != category_id);
        }
        self.apply(vec![Change::Sidebar], cx);
        let team2 = team.clone();
        self.call(cx, move |c| c.delete_category(&team, &cat), move |s, r, cx| {
            if let Err(e) = r {
                s.toast_error("Couldn't delete the category", &e, cx);
            }
            s.fetch_categories(&team2, cx);
        });
    }

    /// Patches several channel fields in ONE request. Separate concurrent
    /// `/channels/{id}/patch` calls race on the server (each reads the old
    /// channel and writes it back whole), so one field's update can wipe another's.
    pub fn patch_channel_fields(&mut self, channel_id: &str, fields: Vec<(&'static str, String)>, cx: &mut Cx) {
        if fields.is_empty() {
            return;
        }
        let Some(ch) = self.state.channels.get_mut(channel_id) else { return };
        let old = ch.clone();
        let mut patch = serde_json::Map::new();
        for (field, value) in fields {
            match field {
                "header" => ch.header = value.clone(),
                "purpose" => ch.purpose = value.clone(),
                _ => ch.display_name = value.clone(),
            }
            patch.insert(field.to_string(), serde_json::Value::String(value));
        }
        self.apply(vec![Change::Sidebar], cx);
        let id = channel_id.to_string();
        let patch = serde_json::Value::Object(patch);
        self.call(cx, move |c| c.patch_channel(&id, &patch), move |s, r, cx| match r {
            Ok(ch) => {
                let changes = s.state.upsert_channel(ch);
                s.apply(changes, cx);
            }
            Err(e) => {
                let changes = s.state.upsert_channel(old);
                s.apply(changes, cx);
                s.toast_error("Couldn't update the channel", &e, cx);
            }
        });
    }

    pub fn update_channel_header(&mut self, channel_id: &str, header: String, cx: &mut Cx) {
        self.patch_channel_fields(channel_id, vec![("header", header)], cx);
    }

    pub fn update_channel_purpose(&mut self, channel_id: &str, purpose: String, cx: &mut Cx) {
        self.patch_channel_fields(channel_id, vec![("purpose", purpose)], cx);
    }

    pub fn rename_channel(&mut self, channel_id: &str, display_name: String, cx: &mut Cx) {
        self.patch_channel_fields(channel_id, vec![("display_name", display_name)], cx);
    }

    pub fn set_notify_level(&mut self, channel_id: &str, level: NotifyLevel, cx: &mut Cx) {
        let v = match level {
            NotifyLevel::Default => "default",
            NotifyLevel::All => "all",
            NotifyLevel::Mention => "mention",
            NotifyLevel::None => "none",
        };
        self.patch_notify_props(channel_id, "desktop", v, cx);
    }

    /// Current per-channel desktop notification level.
    pub fn notify_level(&self, channel_id: &str) -> NotifyLevel {
        match self.state.members.get(channel_id).and_then(|m| m.notify_props.get("desktop")).map(String::as_str) {
            Some("all") => NotifyLevel::All,
            Some("mention") => NotifyLevel::Mention,
            Some("none") => NotifyLevel::None,
            _ => NotifyLevel::Default,
        }
    }

    pub fn reorder_teams(&mut self, order: Vec<Id>, cx: &mut Cx) {
        let p = Preference {
            user_id: self.state.me.clone(),
            category: store::pref::TEAMS_ORDER.into(),
            name: String::new(),
            value: order.join(","),
        };
        self.set_preferences(vec![p], cx);
    }

    pub fn set_status(&mut self, p: Presence, cx: &mut Cx) {
        self.set_status_inner(p, 0, cx);
    }

    fn set_status_inner(&mut self, p: Presence, dnd_end_s: i64, cx: &mut Cx) {
        let me = self.state.me.clone();
        let (old, old_end) = (self.state.presence(&me), self.state.my_dnd_end_time);
        let changes = self.state.set_statuses(&[Status { user_id: me.clone(), status: p.as_str().into(), dnd_end_time: dnd_end_s, ..Default::default() }]);
        self.apply(changes, cx);
        let me2 = me.clone();
        self.call(cx, move |c| c.set_status(&me, p.as_str(), dnd_end_s), move |s, r, cx| {
            // The server's answer has the DND end time it stored.
            let (status, e) = match r {
                Ok(st) => (st, None),
                Err(e) => (Status { user_id: me2, status: old.as_str().into(), dnd_end_time: old_end, ..Default::default() }, Some(e)),
            };
            let changes = s.state.set_statuses(&[status]);
            s.apply(changes, cx);
            if let Some(e) = e {
                s.toast_error("Couldn't change your status", &e, cx);
            }
        });
    }

    /// Do not disturb until `dnd_end_time_s` (unix seconds).
    pub fn set_dnd_until(&mut self, dnd_end_time_s: i64, cx: &mut Cx) {
        self.set_status_inner(Presence::Dnd, dnd_end_time_s, cx);
    }

    pub fn set_custom_status(&mut self, s: Option<CustomStatus>, cx: &mut Cx) {
        let me = self.state.me.clone();
        let Some(user) = self.state.users.get_mut(&me) else { return };
        let old = user.clone();
        match &s {
            Some(cs) => {
                user.props.insert("customStatus".into(), serde_json::to_string(cs).unwrap_or_default());
            }
            None => {
                user.props.insert("customStatus".into(), String::new());
            }
        }
        self.apply(vec![Change::Users(vec![me.clone()]), Change::Sidebar], cx);
        self.call_or_toast(
            cx,
            "Couldn't set your status",
            move |c| match &s {
                Some(cs) => c.set_custom_status(cs),
                None => c.clear_custom_status(),
            },
            move |s, cx| {
                let changes = s.state.add_users(vec![old]);
                s.apply(changes, cx);
            },
        );
    }

    /// Batched lazy profile + status fetch; emits `Users`.
    pub fn ensure_users(&mut self, ids: &[Id], cx: &mut Cx) {
        self.queue_users(ids, cx);
    }

    pub fn channel_members(&mut self, channel_id: &str, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let ch = channel_id.to_string();
        self.request(cx, move |c| {
            let mut users = Vec::new();
            for page in 0..10 {
                let batch = c.users_in_channel(&ch, page, 200)?;
                let n = batch.len();
                users.extend(batch);
                if n < 200 {
                    break;
                }
            }
            let stats = c.channel_stats(&ch).ok();
            Ok((users, stats))
        }, {
            let ch = channel_id.to_string();
            move |s, (users, stats): (Vec<User>, Option<mm_api::models::ChannelStats>), cx| {
                let ids: Vec<Id> = users.iter().map(|u| u.id.clone()).collect();
                s.state.channel_users.insert(ch.clone(), ids.clone());
                if let Some(st) = stats {
                    s.state.member_counts.insert(ch.clone(), st.member_count);
                }
                let mut changes = s.state.add_users(users);
                changes.push(Change::Sidebar);
                s.apply(changes, cx);
                s.queue_users(&ids, cx);
                ids
            }
        })
    }

    pub fn add_members(&mut self, channel_id: &str, user_ids: Vec<Id>, cx: &mut Cx) -> Task<Result<()>> {
        let ch = channel_id.to_string();
        self.request(cx, move |c| {
            for u in &user_ids {
                c.add_channel_member(&ch, u)?;
            }
            Ok(user_ids)
        }, {
            let ch = channel_id.to_string();
            move |s, ids, cx| {
                let list = s.state.channel_users.entry(ch.clone()).or_default();
                for id in ids {
                    if !list.contains(&id) {
                        list.push(id);
                    }
                }
                s.apply(vec![Change::Sidebar], cx);
            }
        })
    }

    /// Save one or more Mattermost preferences (optimistic).
    pub fn set_preferences(&mut self, prefs: Vec<Preference>, cx: &mut Cx) {
        let me = self.state.me.clone();
        let prefs: Vec<Preference> = prefs.into_iter().map(|p| Preference { user_id: me.clone(), ..p }).collect();
        let old: Vec<Option<String>> = prefs.iter().map(|p| self.state.prefs.get(&p.category, &p.name).map(String::from)).collect();
        let changes = self.state.upsert_prefs(&prefs);
        self.apply(changes, cx);
        let sent = prefs.clone();
        self.call_or_toast(cx, "Couldn't save the setting", move |c| c.save_preferences(&sent), move |s, cx| {
            let mut restore = Vec::new();
            let mut remove = Vec::new();
            for (p, o) in prefs.into_iter().zip(old) {
                match o {
                    Some(v) => restore.push(Preference { value: v, ..p }),
                    None => remove.push(p),
                }
            }
            let mut changes = s.state.upsert_prefs(&restore);
            changes.extend(s.state.remove_prefs(&remove));
            s.apply(changes, cx);
        });
    }

    /// Records uses of emoji (reactions, picks, sent messages) in the `recent_emojis`
    /// preference. The state changes now; the server write follows after a second of quiet so a
    /// burst of picks is one request. Failures are only logged.
    pub fn record_emoji_use(&mut self, names: &[String], cx: &mut Cx) {
        if names.is_empty() || self.state.me.is_empty() {
            return;
        }
        let mut list = self.state.recent_emoji();
        for name in names {
            rustymatter_store::recent_emoji::record(&mut list, name);
        }
        let pref = self.state.recent_emoji_pref(&list);
        let changes = self.state.upsert_prefs(&[pref]);
        self.apply(changes, cx);
        if self.rt.offline || self.rt.recent_emoji_timer.is_some() {
            return;
        }
        self.rt.recent_emoji_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1000)).await;
            let _ = this.update(cx, |s, cx| {
                s.rt.recent_emoji_timer = None;
                let pref = s.state.recent_emoji_pref(&s.state.recent_emoji());
                s.call(cx, move |c| c.save_preferences(&[pref]), |_, r, _| {
                    if let Err(e) = r {
                        log::warn!("recent emoji: {e}");
                    }
                });
            });
        }));
    }

    // ---- search & lookups ------------------------------------------------------------------

    fn merge_post_list(&mut self, list: &PostList, cx: &mut Cx) -> Vec<Id> {
        let posts: Vec<Post> = list.order.iter().filter_map(|id| list.posts.get(id).cloned()).collect();
        let changes = self.state.add_loose_posts(&posts);
        self.apply(changes, cx);
        list.order.iter().filter(|id| list.posts.contains_key(*id)).cloned().collect()
    }

    /// Decrypted posts of this account in the search archive (the database) matching `q`, newest
    /// first. They are added to the state so results can show them, then checked with the
    /// server: posts it no longer has are dropped (and forgotten), edited ones decrypted again.
    /// Without a network answer the archived version stays. Resolves to what was found and that
    /// check, which runs as long as it is held.
    pub fn search_archive(&mut self, q: ArchiveLookup, cx: &mut Cx) -> Task<(Vec<Id>, Task<()>)> {
        let Some(db) = self.rt.db.clone() else { return Task::ready((Vec::new(), Task::ready(()))) };
        let (server_id, owner) = (self.state.server.id.clone(), self.state.me.clone());
        let client = self.client.clone();
        let offline = self.rt.offline;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let query = store::ArchiveQuery {
                        phrase: &q.phrase,
                        exclude: &q.exclude,
                        channels: q.channels.as_deref(),
                        users: q.users.as_deref(),
                        from: q.from,
                        to: q.to,
                        limit: 500,
                    };
                    db.archive_search(&server_id, &owner, &query).unwrap_or_else(|e| {
                        log::warn!("search archive: {e}");
                        Vec::new()
                    })
                })
                .await;
            let Ok((ids, check, keys)) = this.update(cx, |s, cx| {
                let (ids, changes) = s.state.adopt_archived(found);
                s.apply(changes, cx);
                let check: Vec<Id> = ids.iter().filter(|id| s.state.unconfirmed.contains(*id)).cloned().collect();
                // Before they are shown, so their attachments can be opened.
                let keys = s.learn_file_keys(&check, cx);
                (ids, check, keys)
            }) else {
                return (Vec::new(), Task::ready(()));
            };
            keys.await;
            if check.is_empty() || offline {
                return (ids, Task::ready(()));
            }
            let checked = cx.spawn(async move |cx| {
                // Not for every key typed: a newer search drops this one while it waits.
                cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
                let asked = check.clone();
                let answer = cx.background_spawn(async move { client.existing_posts(&asked) }).await;
                let _ = this.update(cx, |s, cx| match answer {
                    Ok((posts, withheld_until)) => {
                        let live: Vec<Post> = posts.into_iter().filter(|p| p.delete_at == 0).collect();
                        let present: std::collections::HashSet<&str> = live.iter().map(|p| p.id.as_str()).collect();
                        // Posts the server withholds (history limit) still exist.
                        let gone: Vec<Id> = check
                            .iter()
                            .filter(|id| !present.contains(id.as_str()))
                            .filter(|id| withheld_until == 0 || s.state.post(id).is_some_and(|e| e.post.create_at > withheld_until))
                            .cloned()
                            .collect();
                        let mut changes = s.state.add_loose_posts(&live);
                        changes.extend(s.state.unload_deleted(&gone));
                        if !gone.is_empty() {
                            log::debug!("search archive: {} archived posts no longer exist", gone.len());
                            changes.push(Change::Forget(gone));
                        }
                        s.apply(changes, cx);
                    }
                    Err(e) => log::info!("search archive: couldn't check results with the server: {e}"),
                });
            });
            (ids, checked)
        })
    }

    pub fn search_posts(&mut self, team_id: Option<Id>, terms: String, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let tz = time_zone_offset_s();
        self.request(cx, move |c| c.search_posts(team_id.as_deref(), &terms, false, 0, 60, tz), |s, list, cx| s.merge_post_list(&list, cx))
    }

    pub fn search_files(&mut self, team_id: Option<Id>, terms: String, cx: &mut Cx) -> Task<Result<Vec<FileInfo>>> {
        self.request(cx, move |c| c.search_files(team_id.as_deref(), &terms, 0, 60), |s, r, cx| {
            let files: Vec<FileInfo> = r.order.iter().filter_map(|id| r.file_infos.get(id).cloned()).collect();
            let unknown: HashSet<Id> = files
                .iter()
                .map(|f| f.channel_id.clone())
                .filter(|c| !c.is_empty() && !s.state.channels.contains_key(c))
                .collect();
            let users: Vec<Id> = files.iter().map(|f| f.user_id.clone()).collect();
            let mut changes: Vec<Change> = unknown.into_iter().map(Change::FetchChannel).collect();
            changes.push(Change::FetchUsers(users));
            s.apply(changes, cx);
            files
        })
    }

    pub fn search_users_remote(
        &mut self,
        term: String,
        team_id: Option<Id>,
        channel_id: Option<Id>,
        cx: &mut Cx,
    ) -> Task<Result<Vec<Id>>> {
        self.request(cx, move |c| c.search_users(&term, team_id.as_deref(), channel_id.as_deref(), 40), |s, users, cx| {
            let ids: Vec<Id> = users.iter().filter(|u| u.delete_at == 0).map(|u| u.id.clone()).collect();
            let changes = s.state.add_users(users);
            s.apply(changes, cx);
            s.queue_users(&ids, cx);
            ids
        })
    }

    fn merge_channels(&mut self, channels: Vec<Channel>, cx: &mut Cx) -> Vec<Id> {
        let mut ids = Vec::new();
        let mut changes = Vec::new();
        for ch in channels {
            if ch.delete_at > 0 && !self.state.is_member(&ch.id) {
                continue;
            }
            ids.push(ch.id.clone());
            if !self.state.channels.contains_key(&ch.id) || !self.state.is_member(&ch.id) {
                changes.extend(self.state.upsert_channel(ch));
            }
        }
        changes.retain(|c| *c != Change::Sidebar);
        self.apply(changes, cx);
        ids
    }

    pub fn search_channels_remote(&mut self, team_id: &str, term: String, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let t = team_id.to_string();
        self.request(cx, move |c| c.search_channels(&t, &term), |s, chans, cx| s.merge_channels(chans, cx))
    }

    /// Public channels of a team, 50 per page (non-member channels land in `state.channels`).
    pub fn browse_channels(&mut self, team_id: &str, page: u32, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let t = team_id.to_string();
        self.request(cx, move |c| c.public_channels(&t, page, 50), |s, chans, cx| s.merge_channels(chans, cx))
    }

    pub fn pinned_posts(&mut self, channel_id: &str, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let ch = channel_id.to_string();
        self.request(cx, move |c| c.pinned_posts(&ch), |s, list, cx| {
            let mut ids = s.merge_post_list(&list, cx);
            ids.sort_by_key(|id| std::cmp::Reverse(s.state.post(id).map(|e| e.post.create_at).unwrap_or(0)));
            ids
        })
    }

    pub fn saved(&mut self, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        self.request(cx, |c| c.flagged_posts(0, 100), |s, list, cx| {
            let mut ids = s.merge_post_list(&list, cx);
            ids.sort_by_key(|id| std::cmp::Reverse(s.state.post(id).map(|e| e.post.create_at).unwrap_or(0)));
            ids
        })
    }

    /// Posts that mention me (my mention keys, without channel-wide mentions).
    pub fn recent_mentions(&mut self, cx: &mut Cx) -> Task<Result<Vec<Id>>> {
        let keys: Vec<String> = self
            .state
            .mention_keys()
            .into_iter()
            .map(|k| k.key)
            .filter(|k| !matches!(k.as_str(), "@channel" | "@all" | "@here"))
            .collect();
        if keys.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let terms = keys.join(" ");
        let tz = time_zone_offset_s();
        self.request(cx, move |c| c.search_posts(None, &terms, true, 0, 60, tz), |s, list, cx| s.merge_post_list(&list, cx))
    }

    pub fn channel_files(&mut self, channel_id: &str, cx: &mut Cx) -> Task<Result<Vec<FileInfo>>> {
        // File search has no channel filter in the API: use the `in:` search term.
        let Some(ch) = self.state.channels.get(channel_id) else {
            return Task::ready(Err(anyhow!("Unknown channel")));
        };
        let target = match ch.kind {
            ChannelType::Direct => match self.state.dm_peer(channel_id) {
                Some(u) => format!("@{}", u.username),
                None => return Task::ready(Err(anyhow!("Unknown conversation"))),
            },
            _ => ch.name.clone(),
        };
        let team = (!ch.team_id.is_empty()).then(|| ch.team_id.clone());
        let terms = format!("in:{target}");
        self.request(cx, move |c| c.search_files(team.as_deref(), &terms, 0, 100), {
            let ch = channel_id.to_string();
            move |s, r: mm_api::models::FileSearchResults, cx| {
                let files: Vec<FileInfo> =
                    r.order.iter().filter_map(|id| r.file_infos.get(id).cloned()).filter(|f| f.channel_id == ch).collect();
                let users: Vec<Id> = files.iter().map(|f| f.user_id.clone()).collect();
                s.queue_users(&users, cx);
                files
            }
        })
    }

    /// `{server}/{team}/pl/{post}`, `/{team}/channels/{name}`, `/{team}/messages/@user` →
    /// (channel id, post id or "").
    pub fn resolve_permalink(&mut self, url: &str, cx: &mut Cx) -> Task<Result<(Id, Id)>> {
        let path = url
            .split("://")
            .nth(1)
            .map(|rest| rest.split_once('/').map(|(_, p)| p).unwrap_or(""))
            .unwrap_or(url)
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_matches('/')
            .to_string();
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            [_, "pl", post_id] => {
                let pid = post_id.to_string();
                if let Some(e) = self.state.post(&pid) {
                    if self.state.channels.contains_key(&e.post.channel_id) {
                        return Task::ready(Ok((e.post.channel_id.clone(), pid)));
                    }
                }
                self.request(cx, move |c| {
                    let post = c.post(&pid)?;
                    let ch = c.channel(&post.channel_id)?;
                    Ok((post, ch))
                }, |s, (post, ch), cx| {
                    let ids = (ch.id.clone(), post.id.clone());
                    let mut changes = s.state.upsert_channel(ch);
                    changes.extend(s.state.add_loose_posts(&[post]));
                    s.apply(changes, cx);
                    ids
                })
            }
            [team, "channels", name] => {
                let (team_name, name) = (team.to_string(), name.to_string());
                if let Some(t) = self.state.teams.iter().find(|t| t.name == team_name) {
                    if let Some(ch) = self.state.channels.values().find(|c| c.team_id == t.id && c.name == name) {
                        return Task::ready(Ok((ch.id.clone(), String::new())));
                    }
                }
                self.request(cx, move |c| {
                    let team = c.team_by_name(&team_name)?;
                    c.channel_by_name(&team.id, &name)
                }, |s, ch, cx| {
                    let id = ch.id.clone();
                    let changes = s.state.upsert_channel(ch);
                    s.apply(changes, cx);
                    (id, String::new())
                })
            }
            [_, "messages", who] if who.starts_with('@') => {
                let username = who.trim_start_matches('@').to_string();
                if let Some(u) = self.state.user_by_username(&username).map(|u| u.id.clone()) {
                    let task = self.open_dm(&u, cx);
                    return cx.background_spawn(async move { Ok((task.await?, String::new())) });
                }
                let lookup = self.request(cx, move |c| c.user_by_username(&username), |s, u, cx| {
                    let id = u.id.clone();
                    let changes = s.state.add_users(vec![u]);
                    s.apply(changes, cx);
                    id
                });
                cx.spawn(async move |this, cx| {
                    let uid = lookup.await?;
                    let task = this.update(cx, |s, cx| s.open_dm(&uid, cx))?;
                    Ok((task.await?, String::new()))
                })
            }
            _ => Task::ready(Err(anyhow!("Not a Mattermost link"))),
        }
    }

    pub fn edit_history(&mut self, post_id: &str, cx: &mut Cx) -> Task<Result<Vec<Post>>> {
        let pid = post_id.to_string();
        self.request(cx, move |c| c.post_edit_history(&pid), |_, mut v, _| {
            v.sort_by_key(|p| std::cmp::Reverse(p.edit_at.max(p.update_at)));
            v
        })
    }

    pub fn execute_command(&mut self, channel_id: &str, root_id: &str, text: String, cx: &mut Cx) {
        let team = self.team_for_channel(channel_id).unwrap_or_default();
        let (ch, root) = (channel_id.to_string(), root_id.to_string());
        self.call(cx, move |c| c.execute_command(&team, &ch, &root, text.trim()), |s, r, cx| match r {
            Ok(resp) => {
                let goto = resp.goto_location.trim().to_string();
                if !goto.is_empty() {
                    if goto.starts_with(&s.state.server.url) || goto.starts_with('/') {
                        cx.emit(SessionEvent::Notify(Notice::info(format!("Open {goto}"))));
                    } else {
                        // The answer comes from an integration: web links only.
                        crate::ui::safety::open_external(&goto, cx);
                    }
                }
                if resp.response_type == "ephemeral" && !resp.text.is_empty() && resp.channel_id.is_empty() {
                    cx.emit(SessionEvent::Notify(Notice::info(resp.text)));
                }
            }
            Err(e) => {
                let msg = if e.is_network() { "You're offline".to_string() } else { e.to_string() };
                cx.emit(SessionEvent::Notify(Notice::error(msg)));
            }
        });
    }

    pub fn autocomplete_commands(
        &mut self,
        channel_id: &str,
        root_id: &str,
        text: String,
        cx: &mut Cx,
    ) -> Task<Result<Vec<CommandSuggestion>>> {
        let team = self.team_for_channel(channel_id).unwrap_or_default();
        let (ch, root) = (channel_id.to_string(), root_id.to_string());
        self.request(cx, move |c| c.command_suggestions(&team, &ch, &root, &text), |_, v, _| v)
    }
}

/// Local offset from UTC in seconds (search `on:`/`before:` dates).
fn time_zone_offset_s() -> i32 {
    jiff::Zoned::now().offset().seconds()
}

#[allow(dead_code)]
fn _unused(_: SidebarCategories) {}

/// A slash command (`/cmd`, not `//text`) without attachments: run, not posted.
fn is_command(new: &NewPost) -> bool {
    let msg = new.message.trim_start();
    msg.starts_with('/') && !msg.starts_with("//") && new.file_ids.is_empty() && !new.props.contains_key(mm_api::models::E2EE_PROP)
}

/// An archive lookup made on the main thread (see `Session::search_archive`).
#[derive(Debug, Clone, Default)]
pub struct ArchiveLookup {
    /// In `store::search::find_text` form (lowercase, single spaces); empty = any.
    pub phrase: String,
    pub exclude: Vec<String>,
    pub channels: Option<Vec<Id>>,
    pub users: Option<Vec<Id>>,
    /// `create_at` from (inclusive) / to (exclusive).
    pub from: Option<i64>,
    pub to: Option<i64>,
}
