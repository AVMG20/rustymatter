//! Search panel (right panel, DESIGN.md §5.5): message search with `from:` `in:` `before:`
//! `after:` `on:` filters and autocomplete, file search, and the same list for Recent mentions,
//! Saved, Pinned and Channel files.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::Sizable as _;

use crate::conversation::{CompactOptions, affects_lists, compact_post, query_words};
use crate::session::{FileInfo, Id, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon, time};

/// Results of only emoji show them large, a step below the conversation's 48 px to suit the
/// narrower panel and its compact rows.
const SEARCH_JUMBO_EMOJI: f32 = 32.;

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
                self.update_hints(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                if self.hints.is_empty() || self.hint_is_noop(cx) {
                    self.run(cx);
                } else {
                    let ix = self.hint_ix;
                    self.apply_hint(ix, window, cx);
                }
            }
            _ => {}
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let mut terms = self.query.read(cx).value().trim().to_string();
        if self.has_field() && terms.is_empty() {
            self.results = Results::Idle;
            cx.notify();
            return;
        }
        if let (SearchScope::Channel(id), SearchSource::Messages | SearchSource::Files) = (&self.scope, self.source) {
            if !terms.contains("in:") {
                let name = self.session.read(cx).state.channels.get(id).map(|c| c.name.clone()).unwrap_or_default();
                if !name.is_empty() {
                    terms = format!("in:{name} {terms}");
                }
            }
        }
        self.last_query = terms.clone();
        self.results = Results::Loading;
        self.hints.clear();
        self.ran_text = Some(self.query.read(cx).value().to_string());
        let team = self.team_id(cx);
        let channel = self.channel.clone().unwrap_or_default();
        let source = self.source;
        let pending = self.session.update(cx, |s, cx| match source {
            SearchSource::Messages => Pending::Posts(s.search_posts(team, terms, cx)),
            SearchSource::Files => Pending::Files(s.search_files(team, terms, cx)),
            SearchSource::Mentions => Pending::Posts(s.recent_mentions(cx)),
            SearchSource::Saved => Pending::Posts(s.saved(cx)),
            SearchSource::Pinned => Pending::Posts(s.pinned_posts(&channel, cx)),
            SearchSource::ChannelFiles => Pending::Files(s.channel_files(&channel, cx)),
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let results = match pending {
                Pending::Posts(t) => t.await.map(Results::Posts),
                Pending::Files(t) => t.await.map(Results::Files),
            };
            this.update(cx, |this, cx| {
                this.results = results.unwrap_or_else(|e| Results::Failed(format!("{e:#}")));
                if let Results::Posts(ids) = &mut this.results {
                    let state = &this.session.read(cx).state;
                    ids.sort_by_key(|id| std::cmp::Reverse(state.post(id).map(|e| e.post.create_at).unwrap_or(0)));
                }
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    // ------------------------------------------------------------------ filter hints

    fn update_hints(&mut self, cx: &mut Context<Self>) {
        self.hints.clear();
        self.hint_ix = 0;
        let text = self.query.read(cx).value().to_string();
        // The search for this text already ran: suggestions come back once the field changes.
        if self.ran_text.as_deref() == Some(text.as_str()) {
            return;
        }
        self.ran_text = None;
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
        } else {
            for (f, d) in [
                ("from:", "Messages from a person"),
                ("in:", "Messages in a channel"),
                ("on:", "On a date (YYYY-MM-DD)"),
                ("before:", "Before a date"),
                ("after:", "After a date"),
            ] {
                if f.starts_with(word.as_str()) && word.len() < f.len() {
                    self.hints.push(Hint { insert: f.to_string(), label: f.to_string(), detail: d.to_string() });
                }
            }
        }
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
        cx.notify();
    }

    // ------------------------------------------------------------------ render

    fn render_posts(&self, ids: &[Id], cx: &mut Context<Self>) -> Div {
        let opts = CompactOptions { show_channel: false, highlight: query_words(&self.last_query), max_chars: 400, jumbo: Some(SEARCH_JUMBO_EMOJI) };
        let mut out = div().flex().flex_col().pb(px(8.));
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
                out = out.child(
                    div()
                        .px(px(14.))
                        .pt(px(10.))
                        .pb(px(2.))
                        .text_size(px(metrics::SMALL_FONT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(palette::MUTED))
                        .child(SharedString::from(channel_label)),
                );
                last_channel = Some(channel_id.clone());
            }
            let row = compact_post(&self.session, id, &opts, cx);
            let (cid, pid) = (channel_id.clone(), id.clone());
            out = out.child(
                div()
                    .id(("result", ix))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .child(row)
                    .tooltip(ui::tooltip("Jump to message"))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(SearchEvent::Open { channel_id: cid.clone(), post_id: pid.clone() }))),
            );
        }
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
            out = out.child(
                div()
                    .id(("file", ix))
                    .mx(px(6.))
                    .px(px(8.))
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .child(icon(Ic::for_file(&f.extension, &f.mime_type)).with_size(px(22.)).text_color(color(palette::MUTED_2)))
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

    fn empty(&self, cx: &App) -> Div {
        let encrypted_dm = matches!(&self.scope, SearchScope::Channel(id) if self.session.read(cx).state.channels.get(id).is_some_and(|c| c.kind.is_dm_or_gm()));
        let filters = "Filters: from:@name in:~channel on:/before:/after:YYYY-MM-DD, -exclude, \"exact phrase\", #hashtag.";
        let (ic, title, body): (Ic, &str, String) = match (&self.results, self.source) {
            (Results::Idle, _) if encrypted_dm => (Ic::Search, "Search messages", format!("Encrypted messages can't be searched on the server. {filters}")),
            (Results::Idle, _) => (Ic::Search, "Search messages", filters.into()),
            (Results::Failed(err), _) => (Ic::Warning, "Search failed", err.clone()),
            (_, SearchSource::Mentions) => (Ic::At, "No mentions yet", "Messages that mention you show up here.".into()),
            (_, SearchSource::Saved) => (Ic::Bookmark, "No saved messages", "Save a message from its hover toolbar (S) to find it here.".into()),
            (_, SearchSource::Pinned) => (Ic::Pin, "No pinned messages", "Pin important messages to keep them at hand for everyone.".into()),
            (_, SearchSource::ChannelFiles | SearchSource::Files) => (Ic::Paperclip, "No files", String::new()),
            _ if encrypted_dm => (Ic::Search, "No results", "Encrypted messages can't be searched on the server.".into()),
            _ => (Ic::Search, "No results", "Try different words or fewer filters.".into()),
        };
        ui::empty_state(ic, title, body)
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count: Option<SharedString> = match &self.results {
            Results::Posts(ids) => Some(format!("{} result{}", ids.len(), if ids.len() == 1 { "" } else { "s" }).into()),
            Results::Files(f) => Some(format!("{} file{}", f.len(), if f.len() == 1 { "" } else { "s" }).into()),
            _ => None,
        };
        let body: AnyElement = match &self.results {
            Results::Loading => div().pt(px(8.)).flex().flex_col().children((0..5).map(ui::skeleton_row)).into_any_element(),
            Results::Posts(ids) if !ids.is_empty() => {
                let ids = ids.clone();
                self.render_posts(&ids, cx).into_any_element()
            }
            Results::Files(files) if !files.is_empty() => {
                let files = files.clone();
                self.render_files(&files, cx).into_any_element()
            }
            _ => self.empty(cx).into_any_element(),
        };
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
                    div().px(px(12.)).pt(px(10.)).pb(px(6.)).child(
                        Input::new(&self.query).small().cleanable(true).prefix(icon(Ic::Search).with_size(px(14.)).text_color(color(palette::MUTED))),
                    ),
                )
                .children(hints)
                .children(tabs)
            })
            .child(div().h(px(1.)).bg(color(palette::BORDER)))
            .child(div().id("search-results").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).child(body))
    }
}
