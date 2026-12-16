//! Quick switcher (⌘K), new-DM picker and channel browser (DESIGN.md §5.4).
use crate::rail::ico;
use crate::session::{ChannelType, Session, Sessions};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{Sizable as _, h_flex, v_flex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Channels, DMs and people.
    All,
    /// People only (new direct message).
    People,
    /// Public channels of the team, including ones not joined yet.
    Browse,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SwitcherEvent {
    Channel { session: usize, channel_id: String },
    User { session: usize, user_id: String },
    Join { session: usize, channel_id: String },
    /// A settings row (`settings_index` anchor).
    Setting(&'static str),
    Dismiss,
}
impl EventEmitter<SwitcherEvent> for Switcher {}

#[derive(Clone)]
enum Target {
    Channel(String),
    User(String),
    Join(String),
    Setting(&'static str),
}

struct Match {
    session: usize,
    target: Target,
    kind: ChannelType,
    name: SharedString,
    detail: SharedString,
    peer: Option<String>,
    mentions: u32,
    unread: bool,
    /// Byte ranges of `name` and `detail` to highlight (settings results).
    highlights: (Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>),
}

/// Most settings shown under the channels and people when the query matches them well.
const SETTINGS_MIXED: usize = 4;

/// The rest of a query that asks for settings only (">theme", "settings theme").
fn settings_query(raw: &str) -> Option<&str> {
    if let Some(rest) = raw.strip_prefix('>') {
        return Some(rest.trim());
    }
    let head = raw.get(..8).filter(|h| h.eq_ignore_ascii_case("settings"))?;
    let rest = &raw[head.len()..];
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// Switcher rows for settings matching `q` (all settings for an empty `q`).
fn settings_matches(q: &str, strong_only: bool) -> Vec<Match> {
    use crate::settings_index::{INDEX, highlight_ranges, search, words};
    let hits: Vec<(&'static crate::settings_index::Entry, Option<&'static str>)> = if q.trim().is_empty() {
        INDEX.iter().map(|e| (e, None)).collect()
    } else {
        search(q).into_iter().filter(|h| h.strong || !strong_only).map(|h| (h.entry, h.keyword)).collect()
    };
    let words = words(q);
    hits.into_iter()
        .map(|(e, keyword)| {
            let name = format!("{} › {}", e.page.label(), e.title);
            let detail = match keyword {
                Some(k) => format!("{} · {k}", e.description),
                None => e.description.to_string(),
            };
            let highlights = (highlight_ranges(&name, &words), highlight_ranges(&detail, &words));
            Match {
                session: 0,
                target: Target::Setting(e.anchor),
                kind: ChannelType::Open,
                name: name.into(),
                detail: detail.into(),
                peer: None,
                mentions: 0,
                unread: false,
                highlights,
            }
        })
        .collect()
}

pub struct Switcher {
    mode: Mode,
    team: Option<String>,
    active_session: usize,
    input: Entity<InputState>,
    matches: Vec<Match>,
    remote: Vec<String>,
    selected: usize,
    scroll: ScrollHandle,
    search: Option<Task<()>>,
    _sub: Subscription,
}

impl Switcher {
    pub fn new(mode: Mode, active_session: usize, team: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = match mode {
            Mode::All => "Jump to a channel or person…",
            Mode::People => "Message someone…",
            Mode::Browse => "Find a channel to join…",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                let q = input.read(cx).value().to_string();
                this.remote.clear();
                this.update_matches(&q, cx);
                this.search_remote(q, cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.confirm(cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let mut this = Self { mode, team, active_session, input, matches: Vec::new(), remote: Vec::new(), selected: 0, scroll: ScrollHandle::new(), search: None, _sub: sub };
        this.update_matches("", cx);
        this.search_remote(String::new(), cx);
        this
    }

    fn sessions(cx: &App) -> Vec<Entity<Session>> {
        cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default()
    }

    /// Server-side lookup (debounced) for people / channels that are not in the local state yet.
    fn search_remote(&mut self, q: String, cx: &mut Context<Self>) {
        if self.mode == Mode::All && settings_query(q.trim()).is_some() {
            self.search = None;
            return;
        }
        let q = q.trim().trim_start_matches(['@', '~']).to_string();
        let Some(session) = Self::sessions(cx).get(self.active_session).cloned() else { return };
        let (mode, team) = (self.mode, self.team.clone());
        if q.is_empty() && mode != Mode::Browse {
            self.search = None;
            return;
        }
        self.search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(220)).await;
            let task = session.update(cx, |s, cx| match (mode, &team) {
                (Mode::Browse, Some(team)) if q.is_empty() => Some(s.browse_channels(team, 0, cx)),
                (Mode::Browse, Some(team)) => Some(s.search_channels_remote(team, q.clone(), cx)),
                (Mode::Browse, None) => None,
                _ => Some(s.search_users_remote(q.clone(), None, None, cx)),
            });
            let Some(task) = task else { return };
            let Ok(ids) = task.await else { return };
            this.update(cx, |this, cx| {
                this.remote = ids;
                let q = this.input.read(cx).value().to_string();
                this.update_matches(&q, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn update_matches(&mut self, query: &str, cx: &App) {
        let raw = query.trim();
        if self.mode == Mode::All
            && let Some(q) = settings_query(raw)
        {
            self.matches = settings_matches(q, false);
            self.matches.truncate(60);
            self.selected = 0;
            self.scroll.scroll_to_item(0);
            return;
        }
        let (people_only, channels_only) = (raw.starts_with('@') || self.mode == Mode::People, raw.starts_with('~') || self.mode == Mode::Browse);
        let q = raw.trim_start_matches(['@', '~']);
        let mut out: Vec<Match> = Vec::new();
        for (six, session) in Self::sessions(cx).iter().enumerate() {
            if self.mode != Mode::All && six != self.active_session {
                continue;
            }
            let st = &session.read(cx).state;
            let host: SharedString = st.server.host().to_string().into();
            let channel_match = |id: &str, join: bool| -> Option<Match> {
                let ch = st.channels.get(id)?;
                let unread = st.unread(id);
                let detail = match ch.kind {
                    ChannelType::Direct | ChannelType::Group => host.clone(),
                    _ => st.team(&ch.team_id).map(|t| SharedString::from(t.display_name.clone())).unwrap_or(host.clone()),
                };
                Some(Match {
                    session: six,
                    target: if join { Target::Join(id.to_string()) } else { Target::Channel(id.to_string()) },
                    kind: ch.kind,
                    name: st.channel_name(id).into(),
                    detail: if join { format!("Join · {detail}").into() } else { detail },
                    peer: st.dm_peer_id(id).map(str::to_string),
                    mentions: unread.mentions,
                    unread: unread.is_unread,
                    highlights: Default::default(),
                })
            };
            if self.mode == Mode::Browse {
                let needle = q.to_lowercase();
                for id in &self.remote {
                    if let Some(m) = channel_match(id, !st.is_member(id)) {
                        if needle.is_empty() || m.name.to_lowercase().contains(&needle) {
                            out.push(m);
                        }
                    }
                }
                continue;
            }
            if !people_only {
                if q.is_empty() {
                    let mut ids: Vec<&String> = st.members.keys().filter(|id| st.channels.contains_key(*id)).collect();
                    ids.sort_by_key(|id| {
                        let u = st.unread(id);
                        (!(u.mentions > 0), !u.is_unread, std::cmp::Reverse(st.channels[*id].last_post_at))
                    });
                    out.extend(ids.into_iter().take(30).filter_map(|id| channel_match(id, false)));
                } else {
                    out.extend(st.search_channels(q, None, 30).iter().filter_map(|id| channel_match(id, false)));
                }
            }
            if !channels_only && !q.is_empty() || self.mode == Mode::People {
                let mut users = st.search_users(q, None, 20);
                if six == self.active_session {
                    for id in &self.remote {
                        if !users.contains(id) {
                            users.push(id.clone());
                        }
                    }
                }
                for uid in users {
                    // People who already have a DM row were matched as channels above.
                    if !people_only && st.dm_by_user.contains_key(&uid) {
                        continue;
                    }
                    let Some(u) = st.user(&uid) else { continue };
                    if u.delete_at > 0 {
                        continue;
                    }
                    out.push(Match {
                        session: six,
                        target: Target::User(uid.clone()),
                        kind: ChannelType::Direct,
                        name: st.display_name(&uid).into(),
                        detail: format!("@{}", u.username).into(),
                        peer: Some(uid.clone()),
                        mentions: 0,
                        unread: false,
                        highlights: Default::default(),
                    });
                }
            }
        }
        out.truncate(60);
        // Settings below the channels and people, only for good matches of a real word.
        if self.mode == Mode::All && !people_only && !channels_only && q.chars().count() >= 3 {
            out.extend(settings_matches(q, true).into_iter().take(SETTINGS_MIXED));
        }
        self.matches = out;
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.matches.get(self.selected) {
            Some(m) => cx.emit(match &m.target {
                Target::Channel(id) => SwitcherEvent::Channel { session: m.session, channel_id: id.clone() },
                Target::User(id) => SwitcherEvent::User { session: m.session, user_id: id.clone() },
                Target::Join(id) => SwitcherEvent::Join { session: m.session, channel_id: id.clone() },
                Target::Setting(anchor) => SwitcherEvent::Setting(anchor),
            }),
            None => cx.emit(SwitcherEvent::Dismiss),
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        let len = self.matches.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }
}

impl Focusable for Switcher {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for Switcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sessions = Self::sessions(cx);
        let first_setting = self.matches.iter().position(|m| matches!(m.target, Target::Setting(_)));
        let mark = HighlightStyle { color: Some(color(palette::TEXT)), background_color: Some(color(palette::ACCENT).alpha(0.3)), ..Default::default() };
        let marked = |text: &SharedString, ranges: &[std::ops::Range<usize>]| -> AnyElement {
            if ranges.is_empty() {
                return text.clone().into_any_element();
            }
            StyledText::new(text.clone()).with_highlights(ranges.iter().map(|r| (r.clone(), mark))).into_any_element()
        };
        let rows: Vec<AnyElement> = self
            .matches
            .iter()
            .enumerate()
            .map(|(ix, m)| {
                let selected = ix == self.selected;
                let setting = matches!(m.target, Target::Setting(_));
                let icon: AnyElement = match (&m.peer, sessions.get(m.session)) {
                    _ if setting => ico("settings").with_size(px(15.)).text_color(color(palette::MUTED)).into_any_element(),
                    (Some(peer), Some(session)) if m.kind == ChannelType::Direct => ui::avatar_on(session, peer, px(20.), true, color(palette::POPOVER), cx),
                    (_, Some(session)) if m.kind == ChannelType::Group => match &m.target {
                        Target::Channel(id) => ui::group_avatar(session, id, px(20.), color(palette::POPOVER), cx),
                        _ => ui::channel_icon(m.kind, px(15.)).into_any_element(),
                    },
                    _ => ui::channel_icon(m.kind, px(15.)).into_any_element(),
                };
                let row = h_flex()
                    .id(ix)
                    .h(px(36.))
                    .flex_none()
                    .px(px(10.))
                    .gap(px(8.))
                    .rounded(px(4.))
                    .text_size(px(metrics::UI_FONT))
                    .when(selected, |el| el.bg(color(palette::SELECTED)))
                    .when(!selected, |el| el.hover(|s| s.bg(color(palette::HOVER))))
                    .child(div().w(px(20.)).flex().flex_none().justify_center().child(icon))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(300.))
                            .truncate()
                            .text_color(color(palette::TEXT))
                            .when(m.unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                            .child(marked(&m.name, &m.highlights.0)),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_color(color(palette::PLACEHOLDER)).child(marked(&m.detail, &m.highlights.1)))
                    .when(m.mentions > 0, |el| el.child(ui::unread_badge(m.mentions, true)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = ix;
                        this.confirm(cx);
                    }));
                // The group title is part of the first settings row, so that row indexes stay
                // the scroll handle's child indexes.
                if first_setting == Some(ix) {
                    v_flex()
                        .flex_none()
                        .child(
                            div()
                                .px(px(10.))
                                .pt(px(if ix == 0 { 4. } else { 10. }))
                                .pb(px(4.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(palette::MUTED))
                                .child("Settings"),
                        )
                        .child(row)
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();
        let empty = rows.is_empty();
        v_flex()
            .w(px(640.))
            .max_h(px(500.))
            .bg(color(palette::POPOVER))
            .border_1()
            .border_color(color(palette::BORDER))
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_selection(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_selection(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(SwitcherEvent::Dismiss)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(SwitcherEvent::Dismiss)))
            .child(
                h_flex()
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .child(ico("search").with_size(px(14.)).text_color(color(palette::MUTED)))
                    .child(div().flex_1().child(Input::new(&self.input).appearance(false))),
            )
            .child(
                v_flex()
                    .id("switcher-results")
                    .flex_1()
                    .min_h_0()
                    .p(px(4.))
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |el| el.child(div().px(px(10.)).py(px(8.)).text_size(px(metrics::UI_FONT)).text_color(color(palette::PLACEHOLDER)).child("No matches"))),
            )
            .when(self.mode == Mode::All, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(12.))
                        .py(px(5.))
                        .border_t_1()
                        .border_color(color(palette::BORDER))
                        .text_size(px(11.))
                        .text_color(color(palette::PLACEHOLDER))
                        .child("@ people   ~ channels   > settings   ↑↓ navigate   ↵ open   esc close"),
                )
            })
    }
}
