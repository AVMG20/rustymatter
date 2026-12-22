//! Search panel (right panel, DESIGN.md §5.5): message search with `from:` `in:` `before:`
//! `after:` `on:` filters and autocomplete, file search, and the same list for Recent mentions,
//! Saved, Pinned and Channel files.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::Sizable as _;
use gpui_component::button::ButtonVariants as _;

use crate::conversation::{CompactOptions, affects_lists, compact_post, query_words};
use crate::session::{FileInfo, Id, ImageKey, ImageState, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon, time};

/// Results of only emoji show them large, a step below the conversation's 48 px to suit the
/// narrower panel and its compact rows.
const SEARCH_JUMBO_EMOJI: f32 = 32.;

/// Files listed at a time in a conversation's Files tab ("Show more" adds as many).
const FILES_PAGE: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub enum SearchScope {
    Channel(Id),
    Team(Id),
    All,
}

/// What the panel lists. `Messages` and `Files` have a query field; the others load on open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchSource {
    Messages,
    Files,
    Mentions,
    Saved,
    Pinned,
    ChannelFiles,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SearchEvent {
    Open { channel_id: Id, post_id: Id },
    /// Find in conversation: show this match without leaving the search field.
    Reveal { channel_id: Id, post_id: Id },
    Close,
}

enum Results {
    Idle,
    Loading,
    Posts(Vec<Id>),
    Files(Vec<FileInfo>),
    Failed(String),
}

#[derive(Clone, Debug)]
struct Hint {
    insert: String,
    label: String,
    detail: String,
}

pub struct SearchPanel {
    session: Entity<Session>,
    scope: SearchScope,
    source: SearchSource,
    channel: Option<Id>,
    query: Entity<InputState>,
    results: Results,
    last_query: String,
    hints: Vec<Hint>,
    /// Field text of the last search run: no hints for it until the field is edited.
    ran_text: Option<String>,
    hint_ix: usize,
    /// Message search: matches among the messages loaded in the app (the only way to find
    /// encrypted ones) and the server's, merged into `results`.
    local_ids: Vec<Id>,
    server_ids: Vec<Id>,
    server_pending: bool,
    server_error: Option<String>,
    /// The match shown in the conversation (Enter / ⇧Enter step through them).
    current: Option<usize>,
    /// Files tab of a conversation: its files, newest first (filtered by name as you type),
    /// and how many are shown.
    conversation_files: Option<Vec<FileInfo>>,
    files_shown: usize,
    /// Lookup in the search archive (decrypted messages kept on this device) for the query.
    archive_task: Option<Task<()>>,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SearchEvent> for SearchPanel {}

impl Focusable for SearchPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

enum Pending {
    Posts(Task<anyhow::Result<Vec<Id>>>),
    Files(Task<anyhow::Result<Vec<FileInfo>>>),
}

impl SearchPanel {
    /// DESIGN.md §3.4 constructor: message search in `scope`.
    pub fn new(session: Entity<Session>, scope: SearchScope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let channel = match &scope {
            SearchScope::Channel(id) => Some(id.clone()),
            _ => None,
        };
        Self::with_source(session, scope, SearchSource::Messages, channel, window, cx)
    }

    /// Any source; `channel` is needed for `Pinned` / `ChannelFiles`.
    pub fn with_source(
        session: Entity<Session>,
        scope: SearchScope,
        source: SearchSource,
        channel: Option<Id>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match (&scope, source) {
            (_, SearchSource::Files) => "Search files",
            (SearchScope::Channel(_), _) => "Search this conversation",
            _ => "Search messages",
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subs = vec![
            cx.subscribe_in(&query, window, Self::query_event),
            cx.subscribe(&session, |this: &mut Self, _, event: &SessionEvent, cx| {
                if affects_lists(event) && !matches!(this.results, Results::Idle) {
                    // New or older messages loaded (or decrypted): look through them too.
                    if this.source == SearchSource::Messages && matches!(event, SessionEvent::Posts { .. }) {
                        this.refresh_local(cx);
                    }
                    cx.notify();
                }
            }),
        ];
        let mut this = Self {
            session,
            scope,
            source,
            channel,
            query,
            results: Results::Idle,
            last_query: String::new(),
            hints: Vec::new(),
            ran_text: None,
            hint_ix: 0,
            local_ids: Vec::new(),
            server_ids: Vec::new(),
            server_pending: false,
            server_error: None,
            current: None,
            conversation_files: None,
            files_shown: FILES_PAGE,
            archive_task: None,
            task: None,
            scroll: ScrollHandle::new(),
            _subs: subs,
        };
        if this.has_field() {
            this.query.update(cx, |q, cx| q.focus(window, cx));
        } else {
            this.run(cx);
        }
        this
    }

    /// Focuses the field and selects its text, as ⌘F does in a browser's find bar.
    pub fn focus_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| {
            q.focus(window, cx);
            q.select_all(window, cx);
        });
    }

    /// Pre-fills the field and searches (hashtag clicks, `/search`).
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.query.update(cx, |q, cx| q.set_value(text, window, cx));
        self.run(cx);
    }

    fn has_field(&self) -> bool {
        matches!(self.source, SearchSource::Messages | SearchSource::Files)
    }

    fn title(&self) -> &'static str {
        match (self.source, &self.scope) {
            (SearchSource::Messages, SearchScope::Channel(_)) => "Search conversation",
            (SearchSource::Messages, _) => "Search",
            (SearchSource::Files, _) => "Search files",
            (SearchSource::Mentions, _) => "Recent mentions",
            (SearchSource::Saved, _) => "Saved messages",
            (SearchSource::Pinned, _) => "Pinned messages",
            (SearchSource::ChannelFiles, _) => "Files",
        }
    }

    fn team_id(&self, cx: &App) -> Option<Id> {
        match &self.scope {
            SearchScope::Team(t) => Some(t.clone()),
            SearchScope::Channel(c) => {
                let state = &self.session.read(cx).state;
                let t = state.channel_team(c);
                if t.is_empty() {
                    state.server.last_team_id.clone().or_else(|| state.teams.first().map(|t| t.id.clone()))
                } else {
                    Some(t.to_string())
                }
            }
            SearchScope::All => None,
        }
    }

    fn query_event(&mut self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                // Several queued changes see the same text: handle it once.
                if self.ran_text.as_deref() == Some(self.query.read(cx).value().as_ref()) {
                    return;
                }
                self.update_hints(cx);
                // Search as you type; the server is asked once typing pauses.
                self.search(true, cx);
                cx.notify();
            }
            InputEvent::PressEnter { shift, .. } => {
                if !self.hints.is_empty() && !self.hint_is_noop(cx) {
                    let ix = self.hint_ix;
                    self.apply_hint(ix, window, cx);
                } else if self.source == SearchSource::Messages && self.ran_text.as_deref() == Some(self.query.read(cx).value().as_ref()) && matches!(&self.results, Results::Posts(ids) if !ids.is_empty()) {
                    // Like find on a page: Enter goes to the next match, ⇧Enter back.
                    self.step(if *shift { -1 } else { 1 }, window, cx);
                } else {
                    self.run(cx);
                    self.current = None;
                }
            }
            _ => {}
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        self.search(false, cx);
    }

    /// Runs the search for the field (or loads the list). Message searches show the matches
    /// among loaded messages at once and add the server's; `delay` waits for typing to pause
    /// before asking the server.
    fn search(&mut self, delay: bool, cx: &mut Context<Self>) {
        let text = self.query.read(cx).value().trim().to_string();
        self.archive_task = None;
        self.hints.retain(|_| delay);
        // A conversation's files: its latest ones right away, narrowed by name as you type.
        if let (SearchSource::Files, SearchScope::Channel(id)) = (self.source, &self.scope) {
            self.files_shown = FILES_PAGE;
            if self.conversation_files.is_some() {
                self.filter_files(cx);
                return;
            }
            self.results = Results::Loading;
            let task = self.session.update(cx, |s, cx| s.channel_files(id, cx));
            self.task = Some(cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    this.task = None;
                    match result {
                        Ok(mut files) => {
                            files.sort_by_key(|f| std::cmp::Reverse(f.create_at));
                            this.conversation_files = Some(files);
                            this.filter_files(cx);
                        }
                        Err(e) => this.results = Results::Failed(format!("{e:#}")),
                    }
                    cx.notify();
                })
                .ok();
            }));
            cx.notify();
            return;
        }
        if self.has_field() && text.is_empty() {
            self.results = Results::Idle;
            self.last_query.clear();
            self.local_ids.clear();
            self.archive_task = None;
            self.server_ids.clear();
            self.server_pending = false;
            self.task = None;
            cx.notify();
            return;
        }
        let mut terms = LocalQuery::server_terms(&text);
        // Only an incomplete filter so far (`from:`): nothing to ask the server yet.
        let ask_server = !terms.is_empty();
        let mut only_channel: Option<Id> = None;
        if let (SearchScope::Channel(id), SearchSource::Messages | SearchSource::Files) = (&self.scope, self.source) {
            if !terms.contains("in:") {
                let state = &self.session.read(cx).state;
                match state.channels.get(id) {
                    // DMs are `in:@name` on the server; group messages have no usable name, so
                    // the team's results are narrowed to this conversation instead.
                    Some(c) if c.kind.is_dm_or_gm() => match state.dm_peer(id) {
                        Some(peer) => terms = format!("in:@{} {terms}", peer.username),
                        None => only_channel = Some(id.clone()),
                    },
                    Some(c) if !c.name.is_empty() => terms = format!("in:{} {terms}", c.name),
                    _ => {}
                }
            }
        }
        self.last_query = terms.clone();
        self.current = None;
        if !delay {
            self.hints.clear();
        }
        self.ran_text = Some(self.query.read(cx).value().to_string());
        let team = self.team_id(cx);
        let channel = self.channel.clone().unwrap_or_default();
        let source = self.source;
        if source == SearchSource::Messages {
            self.server_ids.clear();
            self.server_error = None;
            self.server_pending = ask_server;
            self.refresh_local(cx);
            self.search_archive(&text, cx);
            if !ask_server {
                // Only a filter still being typed: keep showing the start screen.
                if LocalQuery::parse(&text).is_none() {
                    self.results = Results::Idle;
                }
                self.task = None;
                cx.notify();
                return;
            }
        } else {
            self.results = Results::Loading;
        }
        let session = self.session.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            if delay {
                cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
            }
            let pending = session.update(cx, |s, cx| match source {
                SearchSource::Messages => Pending::Posts(s.search_posts(team, terms, cx)),
                SearchSource::Files => Pending::Files(s.search_files(team, terms, cx)),
                SearchSource::Mentions => Pending::Posts(s.recent_mentions(cx)),
                SearchSource::Saved => Pending::Posts(s.saved(cx)),
                SearchSource::Pinned => Pending::Posts(s.pinned_posts(&channel, cx)),
                SearchSource::ChannelFiles => Pending::Files(s.channel_files(&channel, cx)),
            });
            let results = match pending {
                Pending::Posts(t) => t.await.map(Results::Posts),
                Pending::Files(t) => t.await.map(Results::Files),
            };
            this.update(cx, |this, cx| {
                this.task = None;
                if source == SearchSource::Messages {
                    this.server_pending = false;
                    match results {
                        Ok(Results::Posts(ids)) => {
                            let state = &this.session.read(cx).state;
                            this.server_ids = ids
                                .into_iter()
                                .filter(|id| only_channel.as_ref().is_none_or(|c| state.post(id).is_some_and(|e| &e.post.channel_id == c)))
                                .collect();
                        }
                        Ok(_) => {}
                        Err(e) => this.server_error = Some(format!("{e:#}")),
                    }
                    this.compose(cx);
                } else {
                    this.results = results.unwrap_or_else(|e| Results::Failed(format!("{e:#}")));
                    if let Results::Posts(ids) = &mut this.results {
                        let state = &this.session.read(cx).state;
                        ids.sort_by_key(|id| std::cmp::Reverse(state.post(id).map(|e| e.post.create_at).unwrap_or(0)));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn filter_files(&mut self, cx: &mut Context<Self>) {
        let q = self.query.read(cx).value().trim().to_lowercase();
        let files = self.conversation_files.clone().unwrap_or_default();
        self.results = Results::Files(files.into_iter().filter(|f| q.is_empty() || f.name.to_lowercase().contains(&q)).collect());
        cx.notify();
    }

    /// Shows the next (`1`) or previous (`-1`) match in the conversation.
    fn step(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Results::Posts(ids) = &self.results else { return };
        if ids.is_empty() {
            return;
        }
        let n = ids.len() as i32;
        let ix = match self.current {
            None if dir > 0 => 0,
            None => n - 1,
            Some(i) => (i as i32 + dir).rem_euclid(n),
        } as usize;
        self.reveal(ix, window, cx);
    }

    fn arrow(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hints.is_empty() {
            let n = self.hints.len() as i32;
            self.hint_ix = (self.hint_ix as i32 + dir).rem_euclid(n) as usize;
            cx.stop_propagation();
            cx.notify();
        } else if self.source == SearchSource::Messages && matches!(&self.results, Results::Posts(ids) if !ids.is_empty()) {
            self.step(dir, window, cx);
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }

    /// Shows result `ix` in its conversation, keeping the cursor in the search field.
    fn reveal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Results::Posts(ids) = &self.results else { return };
        let Some(post_id) = ids.get(ix).cloned() else { return };
        let state = &self.session.read(cx).state;
        let Some(channel_id) = state.post(&post_id).map(|e| e.post.channel_id.clone()) else { return };
        // The list has a channel heading before each run of one channel's results.
        let mut item = ix;
        let mut last: Option<&str> = None;
        for id in &ids[..=ix] {
            let ch = state.post(id).map(|e| e.post.channel_id.as_str());
            if ch.is_some() && ch != last {
                item += 1;
                last = ch;
            }
        }
        self.current = Some(ix);
        self.scroll.scroll_to_item(item);
        cx.emit(SearchEvent::Reveal { channel_id, post_id });
        // Opening another conversation focuses its composer: come back to the field after it.
        cx.defer_in(window, |this, window, cx| this.query.update(cx, |q, cx| q.focus(window, cx)));
        cx.notify();
    }

    /// The conversation has older messages that are not loaded yet, and some of it is
    /// encrypted (which the server can't search).
    fn can_search_further(&self, cx: &App) -> bool {
        let SearchScope::Channel(id) = &self.scope else { return false };
        let state = &self.session.read(cx).state;
        state.timeline(id).is_some_and(|t| t.has_older && !t.loading_older)
            && state.posts.values().any(|e| &e.post.channel_id == id && e.post.is_encrypted())
    }

    /// Looks the query up in the search archive: matching decrypted messages that aren't loaded
    /// are added to the session (and checked with the server), then found like loaded ones. All
    /// filters go to the database, so its result limit never hides older matches.
    fn search_archive(&mut self, text: &str, cx: &mut Context<Self>) {
        self.archive_task = None;
        let Some(q) = LocalQuery::parse(text) else { return };
        let Some(lookup) = q.archive_lookup(&self.scope, &self.session.read(cx).state) else { return };
        let task = self.session.update(cx, |s, cx| s.search_archive(lookup, cx));
        let online = self.session.read(cx).state.connection == crate::session::Connection::Online;
        self.archive_task = Some(cx.spawn(async move |this, cx| {
            let (_, check) = task.await;
            // Shown once checked with the server, but without a (quick) answer as they are.
            let unchecked = this.clone();
            let show = cx.spawn(async move |cx| {
                if online {
                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                }
                unchecked.update(cx, |this, cx| this.archive_searched(cx)).ok();
            });
            check.await;
            drop(show);
            this.update(cx, |this, cx| this.archive_searched(cx)).ok();
        }));
    }

    /// Also when nothing is left: a message shown so far may turn out to be deleted.
    fn archive_searched(&mut self, cx: &mut Context<Self>) {
        if self.source == SearchSource::Messages {
            self.refresh_local(cx);
            cx.notify();
        }
    }

    /// Recomputes the matches among loaded messages and the merged list.
    fn refresh_local(&mut self, cx: &mut Context<Self>) {
        let text = self.query.read(cx).value().trim().to_string();
        self.local_ids = match LocalQuery::parse(&text) {
            Some(q) => self.local_matches(&q, cx),
            None => Vec::new(),
        };
        self.compose(cx);
    }

    fn compose(&mut self, cx: &mut Context<Self>) {
        let mut ids = self.server_ids.clone();
        let seen: std::collections::HashSet<Id> = ids.iter().cloned().collect();
        ids.extend(self.local_ids.iter().filter(|id| !seen.contains(*id)).cloned());
        let state = &self.session.read(cx).state;
        ids.sort_by_key(|id| std::cmp::Reverse(state.post(id).map(|e| e.post.create_at).unwrap_or(0)));
        // Keep showing the same match when more results come in.
        let current = self.current.and_then(|i| match &self.results {
            Results::Posts(old) => old.get(i).cloned(),
            _ => None,
        });
        self.current = current.and_then(|id| ids.iter().position(|x| *x == id));
        self.results = match (&self.server_error, ids.is_empty()) {
            (_, false) => Results::Posts(ids),
            _ if self.server_pending => Results::Loading,
            (Some(err), true) => Results::Failed(err.clone()),
            (None, true) => Results::Posts(ids),
        };
    }

    /// Loaded messages in this panel's scope whose shown text (decrypted for E2EE) contains
    /// the query's text (like find on a page) and pass its filters.
    fn local_matches(&self, q: &LocalQuery, cx: &App) -> Vec<Id> {
        let state = &self.session.read(cx).state;
        state
            .posts
            .iter()
            .filter(|(_, e)| e.post.delete_at == 0 && !e.post.is_system() && !e.unsealed)
            .filter(|(_, e)| match &self.scope {
                SearchScope::Channel(c) => &e.post.channel_id == c,
                // A team search covers its channels and the DMs / group messages.
                SearchScope::Team(t) => {
                    let team = state.channel_team(&e.post.channel_id);
                    team.is_empty() || team == t.as_str()
                }
                SearchScope::All => true,
            })
            .filter(|(_, e)| !(e.post.is_encrypted() && e.revealed.is_none()) && q.matches(e, state))
            .map(|(id, _)| id.clone())
            .collect()
    }

    // ------------------------------------------------------------------ filter hints

    fn update_hints(&mut self, cx: &mut Context<Self>) {
        self.hints.clear();
        self.hint_ix = 0;
        let text = self.query.read(cx).value().to_string();
        let word = text.rsplit(' ').next().unwrap_or("").to_string();
        if word.is_empty() {
            return;
        }
        let state = &self.session.read(cx).state;
        if let Some(q) = word.strip_prefix("from:") {
            let q = q.trim_start_matches('@').to_lowercase();
            let mut users: Vec<_> = state
                .users
                .values()
                .filter(|u| {
                    u.delete_at == 0
                        && (u.username.starts_with(&q)
                            || u.full_name().to_lowercase().contains(&q)
                            || state.local_nickname(&u.id).is_some_and(|n| n.to_lowercase().contains(&q)))
                })
                .collect();
            users.sort_by(|a, b| a.username.cmp(&b.username));
            self.hints = users
                .into_iter()
                .take(6)
                .map(|u| Hint { insert: format!("from:{} ", u.username), label: format!("@{}", u.username), detail: state.format_user(u) })
                .collect();
        } else if let Some(q) = word.strip_prefix("in:") {
            let q = q.trim_start_matches('~').to_lowercase();
            let mut chans: Vec<_> = state
                .channels
                .values()
                .filter(|c| !c.kind.is_dm_or_gm() && (c.name.starts_with(&q) || c.display_name.to_lowercase().contains(&q)))
                .collect();
            chans.sort_by(|a, b| a.name.cmp(&b.name));
            self.hints = chans
                .into_iter()
                .take(6)
                .map(|c| Hint { insert: format!("in:{} ", c.name), label: format!("~{}", c.name), detail: c.display_name.clone() })
                .collect();
        } else if let Some(prefix) = ["on:", "before:", "after:"].into_iter().find(|p| word.starts_with(p)) {
            let today = time::iso_date(time::now_ms());
            let yesterday = time::iso_date(time::now_ms() - 86_400_000);
            self.hints = vec![
                Hint { insert: format!("{prefix}{today} "), label: format!("{prefix}{today}"), detail: "Today".into() },
                Hint { insert: format!("{prefix}{yesterday} "), label: format!("{prefix}{yesterday}"), detail: "Yesterday".into() },
            ];
        }
        // Plain words get no suggestions: filters come from the chips under the field.
    }

    /// Adds a filter (`from:`, `on:`, …) at the end of the field and shows its suggestions.
    fn add_filter(&mut self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.query.read(cx).value().trim_end().to_string();
        let new = if text.is_empty() { filter.to_string() } else { format!("{text} {filter}") };
        let end = new.len();
        self.query.update(cx, |q, cx| {
            q.set_value(new, window, cx);
            q.set_selected_range(end..end, cx);
            q.focus(window, cx);
        });
        self.update_hints(cx);
        self.search(true, cx);
    }

    /// Enter must run the search when the highlighted hint would not change the text
    /// (e.g. `from:bruno` with the @bruno hint showing).
    fn hint_is_noop(&self, cx: &App) -> bool {
        let text = self.query.read(cx).value().to_string();
        let word = text.rsplit(' ').next().unwrap_or("");
        let norm = |w: &str| w.trim().replacen(":@", ":", 1).replacen(":~", ":", 1).to_lowercase();
        self.hints.get(self.hint_ix).is_some_and(|h| norm(&h.insert) == norm(word))
    }

    fn apply_hint(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hint) = self.hints.get(ix).cloned() else { return };
        let text = self.query.read(cx).value().to_string();
        let keep = text.rsplit_once(' ').map(|(a, _)| format!("{a} ")).unwrap_or_default();
        let new = format!("{keep}{}", hint.insert);
        let end = new.len();
        self.query.update(cx, |q, cx| {
            q.set_value(new, window, cx);
            q.set_selected_range(end..end, cx);
        });
        self.update_hints(cx);
        // A picked value (`from:bruno `) is complete: search with it now.
        self.search(!self.hints.is_empty(), cx);
    }

    // ------------------------------------------------------------------ render

    /// Result rows with a channel heading wherever the channel changes (one scroll item each).
    fn render_posts(&self, ids: &[Id], cx: &mut Context<Self>) -> Vec<AnyElement> {
        let typed = self.query.read(cx).value().to_string();
        let highlight = match LocalQuery::parse(&typed) {
            Some(q) if self.source == SearchSource::Messages => vec![q.phrase].into_iter().filter(|p| !p.is_empty()).collect(),
            _ => query_words(&self.last_query),
        };
        let opts = CompactOptions { show_channel: false, highlight, max_chars: 400, jumbo: Some(SEARCH_JUMBO_EMOJI) };
        // Message search results are stepped through (Enter / click) and stay open; the lists
        // (mentions, saved, pinned) jump to the message.
        let stepping = self.source == SearchSource::Messages;
        let mut out: Vec<AnyElement> = Vec::new();
        let mut last_channel: Option<Id> = None;
        for (ix, id) in ids.iter().enumerate() {
            let Some((channel_id, channel_label)) = ({
                let state = &self.session.read(cx).state;
                state.post(id).map(|entry| {
                    let ch = entry.post.channel_id.clone();
                    let kind = state.channels.get(&ch).map(|c| c.kind).unwrap_or_default();
                    let name = state.channel_name(&ch);
                    let team = state.channels.get(&ch).and_then(|c| state.team(&c.team_id)).map(|t| t.display_name.clone());
                    let label = match (kind.is_dm_or_gm(), team) {
                        (true, _) => name,
                        (false, Some(t)) if matches!(self.scope, SearchScope::All) => format!("#{name} · {t}"),
                        _ => format!("#{name}"),
                    };
                    (ch, label)
                })
            }) else {
                continue;
            };
            if last_channel.as_deref() != Some(channel_id.as_str()) {
                out.push(
                    div()
                        .px(px(14.))
                        .pt(px(10.))
                        .pb(px(2.))
                        .text_size(px(metrics::SMALL_FONT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(palette::MUTED))
                        .child(SharedString::from(channel_label))
                        .into_any_element(),
                );
                last_channel = Some(channel_id.clone());
            }
            let row = compact_post(&self.session, id, &opts, cx);
            let (cid, pid) = (channel_id.clone(), id.clone());
            let current = self.current == Some(ix);
            out.push(
                div()
                    .id(("result", ix))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(current, |d| d.bg(color(palette::SELECTED)))
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .child(row)
                    .tooltip(ui::tooltip(if stepping { "Show in conversation" } else { "Jump to message" }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if stepping {
                            this.reveal(ix, window, cx);
                        } else {
                            cx.emit(SearchEvent::Open { channel_id: cid.clone(), post_id: pid.clone() })
                        }
                    }))
                    .into_any_element(),
            );
        }
        out.push(div().h(px(8.)).into_any_element());
        out
    }

    fn render_files(&self, files: &[FileInfo], cx: &mut Context<Self>) -> Div {
        let mut out = div().flex().flex_col().py(px(6.));
        for (ix, f) in files.iter().enumerate() {
            let (channel, author) = {
                let state = &self.session.read(cx).state;
                (state.channel_name(&f.channel_id), state.display_name(&f.user_id))
            };
            let (cid, pid, fid) = (f.channel_id.clone(), f.post_id.clone(), f.id.clone());
            let session = self.session.clone();
            // Images show their thumbnail (it loads in the background; the icon stands in).
            let thumb = (f.has_preview_image || f.mime_type.starts_with("image/"))
                .then(|| self.session.update(cx, |s, cx| s.image(ImageKey::FileThumb(f.id.clone()), cx)))
                .and_then(|state| match state {
                    ImageState::Ready(path) => Some(path),
                    _ => None,
                });
            let preview: AnyElement = match thumb {
                // On a tile, so tiny or transparent images still show where they are.
                Some(path) => div()
                    .size(px(36.))
                    .flex_none()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(color(palette::HOVER))
                    .child(img(path).size_full().object_fit(ObjectFit::Cover))
                    .into_any_element(),
                None => div()
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Ic::for_file(&f.extension, &f.mime_type)).with_size(px(22.)).text_color(color(palette::MUTED_2)))
                    .into_any_element(),
            };
            out = out.child(
                div()
                    .id(("file", ix))
                    .mx(px(6.))
                    .px(px(8.))
                    .h(px(52.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .child(preview)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_size(px(metrics::UI_FONT)).text_color(color(palette::TEXT)).child(SharedString::from(f.name.clone())))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(metrics::SMALL_FONT))
                                    .text_color(color(palette::MUTED))
                                    .child(SharedString::from(format!("{} · {author} · {channel} · {}", time::file_size(f.size), time::short(f.create_at)))),
                            ),
                    )
                    .child(ui::icon_button(("dl", ix), Ic::Download, "Download to Downloads").on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let task = session.update(cx, |s, cx| s.download_file(&fid, None, cx));
                        cx.spawn(async move |cx| {
                            let result = task.await;
                            cx.update(|cx| match result {
                                Ok(path) => ui::toast_success(format!("Saved to {}", path.display()), cx),
                                Err(err) => ui::toast_error(format!("Download failed: {err:#}"), cx),
                            });
                        })
                        .detach();
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !pid.is_empty() {
                            cx.emit(SearchEvent::Open { channel_id: cid.clone(), post_id: pid.clone() })
                        }
                    })),
            );
        }
        out
    }

    fn empty(&self, cx: &mut Context<Self>) -> Div {
        let in_conversation = matches!(self.scope, SearchScope::Channel(_));
        let (ic, title, body): (Ic, &str, String) = match (&self.results, self.source) {
            (Results::Idle, SearchSource::Files) => (Ic::Paperclip, "Find files", "Type part of a file name.".into()),
            (Results::Files(_), SearchSource::Files) if !self.query.read(cx).value().trim().is_empty() => (Ic::Paperclip, "No files", "No file names match that.".into()),
            (Results::Idle, _) => {
                let (title, body) = if in_conversation {
                    ("Find in this conversation", "Type a word or part of a sentence; matches show as you type. Enter jumps to the next one, ⇧Enter to the previous.")
                } else {
                    ("Search messages", "Type a word or part of a sentence; matches show as you type.")
                };
                return ui::empty_state(Ic::Search, title, body).child(self.filter_chips(cx));
            }
            (Results::Failed(err), _) => (Ic::Warning, "Search failed", err.clone()),
            (_, SearchSource::Mentions) => (Ic::At, "No mentions yet", "Messages that mention you show up here.".into()),
            (_, SearchSource::Saved) => (Ic::Bookmark, "No saved messages", "Save a message from its hover toolbar (S) to find it here.".into()),
            (_, SearchSource::Pinned) => (Ic::Pin, "No pinned messages", "Pin important messages to keep them at hand for everyone.".into()),
            (_, SearchSource::ChannelFiles | SearchSource::Files) => (Ic::Paperclip, "No files", String::new()),
            _ => (Ic::Search, "Nothing found", "Check the spelling or try fewer words.".into()),
        };
        ui::empty_state(ic, title, body)
    }

    /// Buttons that add a filter, so nobody has to know the `from:` / `on:` syntax.
    fn filter_chips(&self, cx: &mut Context<Self>) -> Div {
        let chip = |id: &'static str, label: &'static str, filter: &'static str, cx: &mut Context<Self>| {
            gpui_component::button::Button::new(id)
                .label(label)
                .small()
                .ghost()
                .on_click(cx.listener(move |this, _, window, cx| this.add_filter(filter, window, cx)))
        };
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(4.))
            .mt(px(10.))
            .child(chip("filter-from", "From someone", "from:", cx))
            .child(chip("filter-on", "On a date", "on:", cx))
            .child(chip("filter-before", "Before", "before:", cx))
            .child(chip("filter-after", "After", "after:", cx))
    }
}

impl SearchPanel {
    /// "Search older messages" under the results of an encrypted conversation.
    fn further_back(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.source != SearchSource::Messages || matches!(self.results, Results::Idle) || !self.can_search_further(cx) {
            return None;
        }
        let SearchScope::Channel(id) = &self.scope else { return None };
        let id = id.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .px(px(16.))
                .py(px(12.))
                .child(
                    div()
                        .text_size(px(metrics::SMALL_FONT))
                        .text_color(color(palette::MUTED))
                        .text_center()
                        .child("Encrypted messages are found once this device has loaded them."),
                )
                .child(
                    gpui_component::button::Button::new("search-older")
                        .label("Search older messages")
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.session.update(cx, |s, cx| s.load_older(&id, cx));
                            cx.notify();
                        })),
                ),
        )
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = self.server_pending && self.source == SearchSource::Messages;
        let count: Option<SharedString> = match &self.results {
            Results::Posts(ids) if self.current.is_some() => Some(format!("{} of {}", self.current.unwrap_or(0) + 1, ids.len()).into()),
            Results::Posts(ids) if searching => Some(format!("{} so far…", ids.len()).into()),
            Results::Posts(ids) => Some(format!("{} result{}", ids.len(), if ids.len() == 1 { "" } else { "s" }).into()),
            Results::Files(f) if f.is_empty() => None,
            Results::Files(f) => Some(format!("{} file{}", f.len(), if f.len() == 1 { "" } else { "s" }).into()),
            _ => None,
        };
        let body: Vec<AnyElement> = match &self.results {
            Results::Loading => vec![div().pt(px(8.)).flex().flex_col().children((0..5).map(ui::skeleton_row)).into_any_element()],
            Results::Posts(ids) if !ids.is_empty() => {
                let ids = ids.clone();
                let mut rows = self.render_posts(&ids, cx);
                rows.extend(self.further_back(cx).map(IntoElement::into_any_element));
                rows
            }
            Results::Files(files) if !files.is_empty() => {
                let paged = matches!(self.scope, SearchScope::Channel(_));
                let shown: Vec<FileInfo> = if paged { files.iter().take(self.files_shown).cloned().collect() } else { files.clone() };
                let more = files.len().saturating_sub(shown.len());
                vec![self.render_files(&shown, cx)
                    .when(more > 0, |d| {
                        d.child(
                            div().flex().justify_center().pb(px(12.)).child(
                                gpui_component::button::Button::new("files-more")
                                    .label(format!("Show more ({more})"))
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.files_shown += FILES_PAGE;
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .into_any_element()]
            }
            _ => vec![self.empty(cx).children(self.further_back(cx)).into_any_element()],
        };
        let can_step = self.source == SearchSource::Messages && matches!(&self.results, Results::Posts(ids) if ids.len() > 1);
        let hints = (!self.hints.is_empty()).then(|| {
            div()
                .mx(px(10.))
                .mb(px(6.))
                .p(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(color(palette::BORDER))
                .bg(color(palette::POPOVER))
                .shadow_md()
                .children(self.hints.iter().enumerate().map(|(ix, h)| {
                    let selected = ix == self.hint_ix;
                    div()
                        .id(("hint", ix))
                        .h(px(26.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(metrics::UI_FONT - 1.))
                        .when(selected, |d| d.bg(color(palette::SELECTED)))
                        .hover(|s| s.bg(color(palette::HOVER)))
                        .child(div().text_color(color(palette::TEXT)).child(SharedString::from(h.label.clone())))
                        .child(div().truncate().text_color(color(palette::MUTED)).child(SharedString::from(h.detail.clone())))
                        .on_click(cx.listener(move |this, _, window, cx| this.apply_hint(ix, window, cx)))
                }))
        });
        let has_field = self.has_field();
        let tabs = has_field.then(|| {
            let tab = |id: &'static str, label: &'static str, active: bool| {
                div()
                    .id(id)
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(metrics::UI_FONT - 1.))
                    .when(active, |d| d.bg(color(palette::SELECTED)).text_color(color(palette::TEXT)))
                    .when(!active, |d| d.text_color(color(palette::MUTED)).hover(|s| s.bg(color(palette::HOVER))))
                    .child(label)
            };
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(12.))
                .pb(px(6.))
                .child(tab("tab-msg", "Messages", self.source == SearchSource::Messages).on_click(cx.listener(|this, _, _, cx| {
                    this.source = SearchSource::Messages;
                    this.run(cx);
                })))
                .child(tab("tab-files", "Files", self.source == SearchSource::Files).on_click(cx.listener(|this, _, _, cx| {
                    this.source = SearchSource::Files;
                    this.run(cx);
                })))
                .child(div().flex_1())
                .when_some(count.clone(), |d, c| d.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(c)))
                .when(can_step, |d| {
                    d.child(ui::icon_button_keys("find-prev", Ic::ChevronUp, "Previous match", "shift-enter").on_click(cx.listener(|this, _, window, cx| this.step(-1, window, cx))))
                        .child(ui::icon_button_keys("find-next", Ic::ChevronDown, "Next match", "enter").on_click(cx.listener(|this, _, window, cx| this.step(1, window, cx))))
                })
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(palette::SIDEBAR))
            .child(
                div()
                    .h(px(metrics::HEADER_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(16.))
                    .pr(px(8.))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .child(div().text_size(px(metrics::MESSAGE_FONT - 1.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(self.title()))
                    .when(!has_field, |d| d.when_some(count, |d, c| d.child(div().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::MUTED)).child(c))))
                    .child(div().flex_1())
                    .when(!has_field, |d| d.child(ui::icon_button("search-refresh", Ic::Refresh, "Refresh").on_click(cx.listener(|this, _, _, cx| this.run(cx)))))
                    .child(ui::icon_button_keys("search-close", Ic::Close, "Close", "escape").on_click(cx.listener(|_, _, _, cx| cx.emit(SearchEvent::Close)))),
            )
            .when(has_field, |d| {
                d.child(
                    div()
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(6.))
                        // ↑/↓ pick a suggestion (or step through the matches), Tab takes it, Esc
                        // hides the suggestions.
                        .capture_action(cx.listener(|this, _: &MoveUp, window, cx| this.arrow(-1, window, cx)))
                        .capture_action(cx.listener(|this, _: &MoveDown, window, cx| this.arrow(1, window, cx)))
                        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                            if this.hints.is_empty() {
                                cx.propagate();
                            } else {
                                let ix = this.hint_ix;
                                this.apply_hint(ix, window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                            if this.hints.is_empty() {
                                cx.propagate();
                            } else {
                                this.hints.clear();
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(Input::new(&self.query).small().cleanable(true).prefix(icon(Ic::Search).with_size(px(14.)).text_color(color(palette::MUTED)))),
                )
                .children(hints)
                .children(tabs)
            })
            .child(div().h(px(1.)).bg(color(palette::BORDER)))
            .child(div().id("search-results").flex_1().min_h_0().flex().flex_col().overflow_y_scroll().track_scroll(&self.scroll).children(body))
    }
}

/// A typed query as matched against the messages loaded in the app: the text to find (the
/// words, lowercase, as one phrase, like find on a page) and the same filters the server takes.
#[derive(Debug, Default, PartialEq)]
struct LocalQuery {
    phrase: String,
    /// `from:` usernames (lowercase, without @).
    from: Vec<String>,
    /// `in:` channel names, or `@username` for a DM.
    within: Vec<String>,
    /// `on:` / `before:` / `after:` dates as `YYYY-MM-DD`.
    on: Option<String>,
    before: Option<String>,
    after: Option<String>,
    /// `-word`: leave out messages with it.
    exclude: Vec<String>,
}

impl LocalQuery {
    /// `None` when there is nothing to look for.
    fn parse(query: &str) -> Option<LocalQuery> {
        let mut q = LocalQuery::default();
        let mut words = Vec::new();
        for w in query.split_whitespace() {
            let lower = w.to_lowercase();
            // A filter still being typed (`from:`, `on:2026-1`) is skipped until it is complete.
            if let Some(v) = lower.strip_prefix("from:") {
                let v = v.trim_start_matches('@');
                if !v.is_empty() {
                    q.from.push(v.to_string());
                }
            } else if let Some(v) = lower.strip_prefix("in:") {
                let v = v.trim_start_matches('~');
                if !v.is_empty() && v != "@" {
                    q.within.push(v.to_string());
                }
            } else if let Some(v) = lower.strip_prefix("on:") {
                q.on = is_date(v).then(|| v.to_string());
            } else if let Some(v) = lower.strip_prefix("before:") {
                q.before = is_date(v).then(|| v.to_string());
            } else if let Some(v) = lower.strip_prefix("after:") {
                q.after = is_date(v).then(|| v.to_string());
            } else if lower == "-" {
            } else if let Some(v) = lower.strip_prefix('-') {
                q.exclude.push(v.trim_matches('"').to_string());
            } else {
                words.push(lower);
            }
        }
        q.phrase = words.join(" ").trim_matches('"').to_string();
        let filtered = !(q.from.is_empty() && q.within.is_empty() && q.on.is_none() && q.before.is_none() && q.after.is_none());
        // Filters alone list everything that passes them (e.g. all of someone's messages).
        (!q.phrase.is_empty() || filtered).then_some(q)
    }

    /// The query for the server: the typed text without filters that are still incomplete
    /// (the server rejects `on:` without a date).
    fn server_terms(query: &str) -> String {
        query
            .split_whitespace()
            .filter(|w| {
                let lower = w.to_lowercase();
                match lower.split_once(':') {
                    Some(("on" | "before" | "after", v)) => is_date(v),
                    Some(("from" | "in", v)) => !v.trim_start_matches(['@', '~']).is_empty(),
                    _ => lower != "-",
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The archive lookup for this query in `scope`; `None` when it can't match anything (an
    /// unknown person or channel).
    fn archive_lookup(&self, scope: &SearchScope, state: &crate::session::ServerState) -> Option<rustymatter_store::ArchiveQuery> {
        let mut channels: Option<Vec<Id>> = match scope {
            SearchScope::Channel(c) => Some(vec![c.clone()]),
            SearchScope::Team(t) => Some(state.channels.values().filter(|c| c.team_id.is_empty() || c.team_id == *t).map(|c| c.id.clone()).collect()),
            SearchScope::All => None,
        };
        if !self.within.is_empty() {
            let named: Vec<Id> = state
                .channels
                .values()
                .filter(|c| {
                    let peer = state.dm_peer(&c.id).map(|u| format!("@{}", u.username.to_lowercase()));
                    self.within.iter().any(|w| c.name.to_lowercase() == *w || c.display_name.to_lowercase() == *w || peer.as_deref() == Some(w.as_str()))
                })
                .map(|c| c.id.clone())
                .collect();
            channels = Some(match channels {
                Some(scope) => named.into_iter().filter(|c| scope.contains(c)).collect(),
                None => named,
            });
        }
        let users: Option<Vec<Id>> = (!self.from.is_empty()).then(|| {
            state.users.values().filter(|u| self.from.contains(&u.username.to_lowercase())).map(|u| u.id.clone()).collect()
        });
        if channels.as_ref().is_some_and(|c| c.is_empty()) || users.as_ref().is_some_and(|u| u.is_empty()) {
            return None;
        }
        // Dates are days in the local time zone: [start of day, start of next day).
        let day = |d: &str, next: bool| -> Option<i64> {
            let date: jiff::civil::Date = d.parse().ok()?;
            let date = if next { date.tomorrow().ok()? } else { date };
            Some(date.to_zoned(jiff::tz::TimeZone::system()).ok()?.timestamp().as_millisecond())
        };
        let mut from = self.after.as_deref().and_then(|d| day(d, true));
        let mut to = self.before.as_deref().and_then(|d| day(d, false));
        if let Some(d) = self.on.as_deref() {
            from = from.max(day(d, false));
            to = match (to, day(d, true)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Some(rustymatter_store::ArchiveQuery {
            phrase: rustymatter_store::search::find_text(&self.phrase),
            exclude: self.exclude.iter().map(|w| rustymatter_store::search::find_text(w)).collect(),
            channels,
            users,
            from,
            to,
            limit: 500,
        })
    }

    fn matches(&self, e: &crate::session::PostEntry, state: &crate::session::ServerState) -> bool {
        let text = e.text();
        if !self.phrase.is_empty() && !text_matches(text, &self.phrase) {
            return false;
        }
        if self.exclude.iter().any(|x| text_matches(text, x)) {
            return false;
        }
        if !self.from.is_empty() {
            let author = state.users.get(&e.post.user_id).map(|u| u.username.to_lowercase()).unwrap_or_default();
            if !self.from.contains(&author) {
                return false;
            }
        }
        if !self.within.is_empty() {
            let ch = &e.post.channel_id;
            let channel = state.channels.get(ch);
            let peer = state.dm_peer(ch).map(|u| format!("@{}", u.username.to_lowercase()));
            let hit = self.within.iter().any(|w| {
                channel.is_some_and(|c| c.name.to_lowercase() == *w || c.display_name.to_lowercase() == *w) || peer.as_deref() == Some(w.as_str())
            });
            if !hit {
                return false;
            }
        }
        if self.on.is_some() || self.before.is_some() || self.after.is_some() {
            let day = time::iso_date(e.post.create_at);
            if self.on.as_ref().is_some_and(|d| day != *d)
                || self.before.as_ref().is_some_and(|d| day >= *d)
                || self.after.as_ref().is_some_and(|d| day <= *d)
            {
                return false;
            }
        }
        true
    }
}

/// `YYYY-MM-DD`.
fn is_date(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-' && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `text` contains `phrase` (lowercase), ignoring case and how the spaces run.
fn text_matches(text: &str, phrase: &str) -> bool {
    !phrase.is_empty() && text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().contains(phrase)
}

#[cfg(test)]
mod local_search_tests {
    use super::{LocalQuery, text_matches};

    fn phrase(q: &str) -> String {
        LocalQuery::parse(q).unwrap().phrase
    }

    #[test]
    fn finds_the_phrase_like_find_on_a_page() {
        let p = phrase("group  Chats");
        assert!(text_matches("we should really have group chats for this", &p));
        assert!(text_matches("group\nchats", &p));
        assert!(!text_matches("chats in a group", &p));
        // A single letter or part of a word is found too.
        assert!(text_matches("deployment", &phrase("ploy")));
        assert!(LocalQuery::parse("   ").is_none());
    }

    /// A DM between me and bruno with one plain and one decrypted message, plus a channel
    /// message from me.
    fn state() -> crate::session::ServerState {
        use crate::session::{PostEntry, Revealed, ServerState, Trust};
        use mm_api::models::{Channel, ChannelType, Post, User};
        let mut st = ServerState { me: "me".into(), ..Default::default() };
        for (id, name) in [("me", "alex"), ("b", "bruno")] {
            st.users.insert(id.into(), User { id: id.into(), username: name.into(), ..Default::default() });
        }
        st.channels.insert("dm".into(), Channel { id: "dm".into(), kind: ChannelType::Direct, name: "b__me".into(), ..Default::default() });
        st.channels.insert("dev".into(), Channel { id: "dev".into(), kind: ChannelType::Open, name: "dev".into(), display_name: "Dev".into(), ..Default::default() });
        let day = 86_400_000;
        let now = crate::session::now_ms();
        let mut add = |id: &str, ch: &str, user: &str, at: i64, text: &str, encrypted: bool| {
            let mut post = Post { id: id.into(), channel_id: ch.into(), user_id: user.into(), create_at: at, message: text.into(), ..Default::default() };
            let mut entry = if encrypted {
                post.message = "(encrypted)".into();
                post.props.insert(mm_api::models::E2EE_PROP.into(), "x".into());
                let mut e = PostEntry::sent(post);
                e.revealed = Some(Revealed::Text { text: text.into(), files: vec![], verified: Trust::Trusted });
                e
            } else {
                PostEntry::sent(post)
            };
            entry.unsealed = false;
            st.posts.insert(id.into(), entry);
        };
        add("p1", "dm", "b", now, "oh I have barely any channels", true);
        add("p2", "dm", "me", now, "plain words here", false);
        add("p3", "dev", "me", now - 3 * day, "barely deployed", false);
        st
    }

    fn found(st: &crate::session::ServerState, query: &str) -> Vec<String> {
        let q = LocalQuery::parse(query).unwrap();
        let mut ids: Vec<String> = st.posts.iter().filter(|(_, e)| q.matches(e, st)).map(|(id, _)| id.clone()).collect();
        ids.sort();
        ids
    }

    #[test]
    fn decrypted_messages_are_found_with_filters() {
        let st = state();
        let today = crate::ui::time::iso_date(crate::session::now_ms());
        assert_eq!(found(&st, "barely"), vec!["p1", "p3"]);
        assert_eq!(found(&st, "from:bruno barely"), vec!["p1"]);
        assert_eq!(found(&st, "from:@Bruno"), vec!["p1"]);
        assert_eq!(found(&st, &format!("on:{today} barely")), vec!["p1"]);
        assert_eq!(found(&st, &format!("before:{today} barely")), vec!["p3"]);
        assert_eq!(found(&st, "in:dev barely"), vec!["p3"]);
        assert_eq!(found(&st, "in:@bruno"), vec!["p1", "p2"]);
        assert_eq!(found(&st, "barely -deployed"), vec!["p1"]);
        // A filter still being typed doesn't empty the results.
        assert_eq!(found(&st, "barely from:"), vec!["p1", "p3"]);
        assert_eq!(found(&st, "barely on:2026-1"), vec!["p1", "p3"]);
    }

    #[test]
    fn archive_lookups_carry_every_filter() {
        use super::SearchScope;
        let st = state();
        let q = LocalQuery::parse("in:@bruno from:Bruno  Hello  World -Skip on:2026-12-21").unwrap();
        let l = q.archive_lookup(&SearchScope::All, &st).unwrap();
        assert_eq!(l.phrase, "hello world");
        assert_eq!(l.exclude, vec!["skip"]);
        assert_eq!(l.channels, Some(vec!["dm".to_string()]));
        assert_eq!(l.users, Some(vec!["b".to_string()]));
        let (from, to) = (l.from.unwrap(), l.to.unwrap());
        // One local day.
        assert!(to - from >= 23 * 3_600_000 && to - from <= 25 * 3_600_000);
        assert_eq!(crate::ui::time::iso_date(from), "2026-12-21");
        assert_eq!(crate::ui::time::iso_date(to - 1), "2026-12-21");
        // before/after are exclusive of the day itself.
        let l = LocalQuery::parse("x after:2026-12-20 before:2026-12-22").unwrap().archive_lookup(&SearchScope::All, &st).unwrap();
        assert_eq!(crate::ui::time::iso_date(l.from.unwrap()), "2026-12-21");
        assert_eq!(crate::ui::time::iso_date(l.to.unwrap() - 1), "2026-12-21");
        // In one conversation, in: another one finds nothing; unknown people too.
        assert!(LocalQuery::parse("x in:dev").unwrap().archive_lookup(&SearchScope::Channel("dm".into()), &st).is_none());
        assert!(LocalQuery::parse("x from:nobody").unwrap().archive_lookup(&SearchScope::All, &st).is_none());
        assert_eq!(LocalQuery::parse("x").unwrap().archive_lookup(&SearchScope::Channel("dm".into()), &st).unwrap().channels, Some(vec!["dm".to_string()]));
    }

    #[test]
    fn incomplete_filters_are_not_sent_to_the_server() {
        assert_eq!(LocalQuery::server_terms("amper on: from:@ in:~ before:2026-12"), "amper");
        assert_eq!(LocalQuery::server_terms("from:bruno on:2026-12-21 amper"), "from:bruno on:2026-12-21 amper");
    }

    #[test]
    fn filters_are_parsed_next_to_the_text() {
        let q = LocalQuery::parse("from:@Bruno in:~dev hello there -skip on:2026-12-21").unwrap();
        assert_eq!(q.phrase, "hello there");
        assert_eq!(q.from, vec!["bruno"]);
        assert_eq!(q.within, vec!["dev"]);
        assert_eq!(q.exclude, vec!["skip"]);
        assert_eq!(q.on.as_deref(), Some("2026-12-21"));
        // A filter alone lists everything that passes it.
        assert_eq!(LocalQuery::parse("from:bruno").unwrap().phrase, "");
    }
}
