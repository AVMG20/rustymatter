//! App shell: title bar, rail, sidebar, main area, right panel, overlays, routing.
use crate::actions::*;
use crate::header::{Header, HeaderEvent};
use crate::members::{MembersEvent, MembersPanel};
use crate::profile_card::{ProfileEvent, ProfilePanel};
use crate::rail::{Rail, RailEvent, ico};
use crate::session::{Connection, Session, SessionEvent, Sessions};
use crate::calls::{CallBar, IncomingCalls, OpenCall};
use crate::sidebar::{ActiveItem, Sidebar, SidebarEvent};
use crate::switcher::{Mode, Switcher, SwitcherEvent};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Sizable as _, TitleBar, h_flex, v_flex};
use std::collections::HashMap;

const SIDEBAR_MIN: f32 = 200.;
const SIDEBAR_MAX: f32 = 400.;
const PANEL_MIN: f32 = 300.;
const PANEL_MAX: f32 = 600.;

/// The single app view, reachable from global action handlers.
struct ShellHandle(WeakEntity<Shell>);
impl Global for ShellHandle {}

pub fn init(cx: &mut App) {
    route::<ToggleSidebar>(cx, |this, _, cx| {
        this.sidebar_visible = !this.sidebar_visible;
        cx.notify();
    });
    route::<TogglePanel>(cx, |this, w, cx| this.toggle_panel(w, cx));
    route::<QuickSwitcher>(cx, |this, w, cx| this.toggle_switcher(Mode::All, w, cx));
    route::<NewDirectMessage>(cx, |this, w, cx| this.toggle_switcher(Mode::People, w, cx));
    route::<BrowseChannels>(cx, |this, w, cx| this.browse_channels(w, cx));
    route::<ShowShortcuts>(cx, |this, w, cx| this.open_settings_page("shortcuts", w, cx));
    route::<OpenEncryptionSettings>(cx, |this, w, cx| this.open_settings_page("encryption", w, cx));
    route::<PrevChannel>(cx, |this, w, cx| this.step_channel(-1, false, w, cx));
    route::<NextChannel>(cx, |this, w, cx| this.step_channel(1, false, w, cx));
    route::<PrevUnread>(cx, |this, w, cx| this.step_channel(-1, true, w, cx));
    route::<NextUnread>(cx, |this, w, cx| this.step_channel(1, true, w, cx));
    route::<GoBack>(cx, |this, w, cx| this.step_history(-1, w, cx));
    route::<GoForward>(cx, |this, w, cx| this.step_history(1, w, cx));
    route::<PrevTeam>(cx, |this, w, cx| this.step_team(-1, w, cx));
    route::<NextTeam>(cx, |this, w, cx| this.step_team(1, w, cx));
    route::<SelectTeam1>(cx, |this, w, cx| this.select_nth_team(0, w, cx));
    route::<SelectTeam2>(cx, |this, w, cx| this.select_nth_team(1, w, cx));
    route::<SelectTeam3>(cx, |this, w, cx| this.select_nth_team(2, w, cx));
    route::<SelectTeam4>(cx, |this, w, cx| this.select_nth_team(3, w, cx));
    route::<SelectTeam5>(cx, |this, w, cx| this.select_nth_team(4, w, cx));
    route::<SelectTeam6>(cx, |this, w, cx| this.select_nth_team(5, w, cx));
    route::<SelectTeam7>(cx, |this, w, cx| this.select_nth_team(6, w, cx));
    route::<SelectTeam8>(cx, |this, w, cx| this.select_nth_team(7, w, cx));
    route::<SelectTeam9>(cx, |this, w, cx| this.select_nth_team(8, w, cx));
    route::<OpenThreads>(cx, |this, w, cx| this.open_threads(w, cx));
    route::<OpenDrafts>(cx, |this, w, cx| this.open_drafts(w, cx));
    route::<OpenMentions>(cx, |this, w, cx| this.open_panel(PanelKind::Mentions, w, cx));
    route::<OpenSaved>(cx, |this, w, cx| this.open_panel(PanelKind::Saved, w, cx));
    route::<OpenPinned>(cx, |this, w, cx| this.open_panel(PanelKind::Pinned, w, cx));
    route::<OpenChannelFiles>(cx, |this, w, cx| this.open_panel(PanelKind::Files, w, cx));
    route::<SearchChannel>(cx, |this, w, cx| match this.settings_view() {
        // ⌘F in Settings searches the settings.
        Some(settings) => settings.update(cx, |v, cx| v.focus_search(w, cx)),
        None => this.open_panel(PanelKind::SearchChannel, w, cx),
    });
    route::<SearchAll>(cx, |this, w, cx| this.open_panel(PanelKind::SearchAll, w, cx));
    route::<ToggleMembers>(cx, |this, w, cx| this.open_panel(PanelKind::Members, w, cx));
    route::<OpenSettings>(cx, |this, w, cx| this.open_settings(w, cx));
    route::<AddServer>(cx, |this, w, cx| this.open_login(w, cx));
    route::<CompareKeys>(cx, |this, w, cx| this.compare_keys(w, cx));
    route::<Reconnect>(cx, |this, _, cx| {
        if let Some(s) = &this.session {
            s.update(cx, |s, cx| s.reconnect(cx));
        }
    });
    route::<MarkAllRead>(cx, |this, w, cx| this.confirm_mark_all_read(w, cx));
    route::<FocusComposer>(cx, |this, w, cx| this.focus_main(w, cx));
}

/// Registers a global handler for `A` that runs `f` on the shell (regardless of focus).
fn route<A: Action>(cx: &mut App, f: fn(&mut Shell, &mut Window, &mut Context<Shell>)) {
    cx.on_action(move |_: &A, cx: &mut App| {
        cx.defer(move |cx| {
            let Some(shell) = cx.try_global::<ShellHandle>().and_then(|s| s.0.upgrade()) else { return };
            let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
            handle.update(cx, |_, window, cx| shell.update(cx, |this, cx| f(this, window, cx))).ok();
        });
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    Members,
    SearchChannel,
    SearchAll,
    Mentions,
    Saved,
    Pinned,
    Files,
    Thread,
    /// Someone's profile (`Panel::key` = user id).
    Profile,
}

/// What the main area shows.
enum Main {
    Empty,
    Channel { id: String, header: Entity<Header>, view: AnyView, focus: Option<FocusHandle>, _subs: Vec<Subscription> },
    Threads { view: AnyView, _subs: Vec<Subscription> },
    Drafts { view: AnyView, _subs: Vec<Subscription> },
}

struct Panel {
    kind: PanelKind,
    /// Thread root id for `PanelKind::Thread`, user id for `PanelKind::Profile`.
    key: String,
    /// A profile opened from the members list: "←" and Esc go back to it.
    back: bool,
    view: AnyView,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Debug, PartialEq)]
enum Nav {
    Channel(usize, Option<String>, String),
    Threads(usize, Option<String>),
    Drafts(usize, Option<String>),
}

#[derive(Clone)]
struct SidebarResize;
#[derive(Clone)]
struct PanelResize;

pub struct Shell {
    focus_handle: FocusHandle,
    rail: Entity<Rail>,
    sidebar: Entity<Sidebar>,
    /// The call I'm in, and calls that ring.
    call_bar: Option<Entity<CallBar>>,
    incoming_calls: Option<Entity<IncomingCalls>>,
    session_ix: usize,
    session: Option<Entity<Session>>,
    team: Option<String>,
    main: Main,
    panel: Option<Panel>,
    switcher: Option<(Entity<Switcher>, Subscription)>,
    /// Login / settings, drawn over everything.
    overlay: Option<(AnyView, Vec<Subscription>)>,
    last_channel: HashMap<(String, Option<String>), String>,
    history: Vec<Nav>,
    history_ix: usize,
    navigating: bool,
    sidebar_visible: bool,
    /// Set by render: the right panel currently floats over the conversation (narrow window).
    panel_overlays: bool,
    sidebar_w: Pixels,
    panel_w: Pixels,
    session_sub: Option<Subscription>,
    _subs: Vec<Subscription>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(ShellHandle(cx.entity().downgrade()));
        let rail = cx.new(Rail::new);
        let sidebar = cx.new(Sidebar::new);
        let calls = crate::calls::calls(cx);
        let call_bar = calls.clone().map(|c| cx.new(|cx| CallBar::new(c, cx)));
        let incoming_calls = calls.clone().map(|c| cx.new(|cx| IncomingCalls::new(c, cx)));
        let mut subs = vec![
            cx.subscribe_in(&rail, window, Self::on_rail),
            cx.subscribe_in(&sidebar, window, Self::on_sidebar),
            cx.observe_global_in::<Sessions>(window, |this, window, cx| this.sync_sessions(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| this.report_viewing(window, cx)),
        ];
        if let Some(v) = &call_bar {
            subs.push(cx.subscribe_in(v, window, |this, _, ev: &OpenCall, window, cx| this.open_call(ev, window, cx)));
        }
        if let Some(v) = &incoming_calls {
            subs.push(cx.subscribe_in(v, window, |this, _, ev: &OpenCall, window, cx| this.open_call(ev, window, cx)));
        }
        if let Some(c) = &calls {
            subs.push(cx.observe(c, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            rail,
            sidebar,
            call_bar,
            incoming_calls,
            session_ix: 0,
            session: None,
            team: None,
            main: Main::Empty,
            panel: None,
            switcher: None,
            overlay: None,
            last_channel: HashMap::new(),
            history: Vec::new(),
            history_ix: 0,
            navigating: false,
            sidebar_visible: true,
            panel_overlays: false,
            sidebar_w: px(metrics::SIDEBAR_W),
            panel_w: px(metrics::PANEL_W),
            session_sub: None,
            _subs: subs,
        };
        this.sync_sessions(window, cx);
        if this.session.is_none() {
            this.open_login(window, cx);
        }
        this
    }

    // ------------------------------------------------------------------ sessions & teams

    pub fn active_session(&self) -> Option<Entity<Session>> {
        self.session.clone()
    }

    /// Selected team (None = Home).
    pub fn team(&self) -> Option<String> {
        self.team.clone()
    }

    /// Opens the global search panel with `terms` filled in.
    pub fn open_search(&mut self, terms: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::SearchAll) {
            self.open_panel(PanelKind::SearchAll, window, cx);
        }
        if let Some(panel) = &self.panel {
            crate::app_views::set_search_query(&panel.view, terms, window, cx);
        }
    }

    /// Login finished: close the overlay and show the new server.
    pub fn finish_login(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        if let Some(ix) = ix {
            self.select_session(ix, None, true, window, cx);
        }
        cx.notify();
    }

    fn sessions(cx: &App) -> Vec<Entity<Session>> {
        cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default()
    }

    /// Called when the session list changes: adopt the first session, drop a removed one.
    fn sync_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = Self::sessions(cx);
        let still_there = self.session.as_ref().is_some_and(|s| list.contains(s));
        if still_there {
            self.session_ix = list.iter().position(|s| Some(s) == self.session.as_ref()).unwrap_or(0);
            return;
        }
        let active = cx.try_global::<Sessions>().map(|s| s.active).unwrap_or(0).min(list.len().saturating_sub(1));
        match list.get(active).cloned() {
            Some(_) => {
                self.overlay = None;
                // It shows the session that is gone (maybe another account's messages).
                self.panel = None;
                self.select_session(active, None, true, window, cx);
            }
            None => {
                self.session = None;
                self.session_sub = None;
                self.main = Main::Empty;
                self.panel = None;
                self.sidebar.update(cx, |s, cx| s.set_context(None, None, cx));
                cx.notify();
            }
        }
    }

    /// Switches to a server and team (`team` None = Home, unless `restore` picks the last used team).
    fn select_session(&mut self, ix: usize, team: Option<String>, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = Self::sessions(cx).get(ix).cloned() else { return };
        if self.session.as_ref() != Some(&session) {
            self.session_sub = Some(cx.subscribe_in(&session, window, Self::on_session));
            Sessions::activate(ix, cx);
        }
        self.session_ix = ix;
        self.session = Some(session.clone());
        let team = if restore {
            let st = &session.read(cx).state;
            st.server.last_team_id.clone().filter(|t| st.team(t).is_some()).or_else(|| st.teams.first().map(|t| t.id.clone()))
        } else {
            team
        };
        self.team = team.clone();
        session.update(cx, |s, cx| s.select_team(team.clone(), cx));
        self.rail.update(cx, |r, cx| r.set_active(ix, team.clone(), cx));
        self.sidebar.update(cx, |s, cx| s.set_context(Some(session.clone()), team.clone(), cx));
        // Reopen the last conversation of this team, or the first one in the sidebar.
        let key = (session.read(cx).state.server.id.clone(), team);
        let target = self
            .last_channel
            .get(&key)
            .filter(|id| session.read(cx).state.channels.contains_key(*id))
            .cloned()
            .or_else(|| self.sidebar.read(cx).visible_channels(cx).first().cloned());
        match target {
            Some(id) => self.open_channel(&id, window, cx),
            None => {
                self.main = Main::Empty;
                self.sidebar.update(cx, |s, cx| s.set_active(ActiveItem::None, cx));
                self.report_viewing(window, cx);
            }
        }
        cx.notify();
    }

    fn step_team(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let slots = self.team_slots(cx);
        if slots.is_empty() {
            return;
        }
        let cur = slots.iter().position(|(s, t)| *s == self.session_ix && *t == self.team).unwrap_or(0) as isize;
        let (s, t) = slots[(cur + delta).rem_euclid(slots.len() as isize) as usize].clone();
        self.select_session(s, t, false, window, cx);
    }

    fn select_nth_team(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((s, t)) = self.team_slots(cx).get(n).cloned() {
            self.select_session(s, t, false, window, cx);
        }
    }

    /// Rail order: per server Home, then its teams.
    fn team_slots(&self, cx: &App) -> Vec<(usize, Option<String>)> {
        let mut out = Vec::new();
        for (ix, s) in Self::sessions(cx).iter().enumerate() {
            out.push((ix, None));
            out.extend(s.read(cx).state.teams.iter().map(|t| (ix, Some(t.id.clone()))));
        }
        out
    }

    // ------------------------------------------------------------------ navigation

    fn push_history(&mut self, nav: Nav) {
        if self.navigating || self.history.get(self.history_ix) == Some(&nav) {
            return;
        }
        self.history.truncate(self.history_ix + 1);
        self.history.push(nav);
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.history_ix = self.history.len() - 1;
    }

    fn step_history(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.history_ix as isize + delta;
        if ix < 0 || ix as usize >= self.history.len() {
            return;
        }
        self.history_ix = ix as usize;
        self.navigating = true;
        match self.history[self.history_ix].clone() {
            Nav::Channel(s, team, id) => {
                if s != self.session_ix || team != self.team {
                    self.last_channel_set(s, team.clone(), &id, cx);
                    self.select_session(s, team, false, window, cx);
                } else {
                    self.open_channel(&id, window, cx);
                }
            }
            Nav::Threads(s, team) => {
                self.select_session(s, team, false, window, cx);
                self.open_threads(window, cx);
            }
            Nav::Drafts(s, team) => {
                self.select_session(s, team, false, window, cx);
                self.open_drafts(window, cx);
            }
        }
        self.navigating = false;
    }

    fn last_channel_set(&mut self, session_ix: usize, team: Option<String>, channel_id: &str, cx: &App) {
        if let Some(s) = Self::sessions(cx).get(session_ix) {
            self.last_channel.insert((s.read(cx).state.server.id.clone(), team), channel_id.to_string());
        }
    }

    /// Opens a conversation in the main area (switching team when it belongs to another one).
    pub fn open_channel(&mut self, channel_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if let Main::Channel { id, .. } = &self.main {
            if id == channel_id {
                self.focus_main(window, cx);
                return;
            }
        }
        // A channel of another team: follow it there (DMs/GMs have no team and show everywhere).
        let ch_team = session.read(cx).state.channels.get(channel_id).map(|c| c.team_id.clone()).unwrap_or_default();
        if !ch_team.is_empty() && self.team.as_deref() != Some(ch_team.as_str()) {
            self.team = Some(ch_team.clone());
            session.update(cx, |s, cx| s.select_team(Some(ch_team.clone()), cx));
            self.rail.update(cx, |r, cx| r.set_active(self.session_ix, Some(ch_team.clone()), cx));
            self.sidebar.update(cx, |s, cx| s.set_context(Some(session.clone()), Some(ch_team), cx));
        } else if ch_team.is_empty() && self.team.is_some() && session.read(cx).state.channels.contains_key(channel_id) {
            // DMs/GMs live in Home (Discord split): follow them there.
            self.team = None;
            session.update(cx, |s, cx| s.select_team(None, cx));
            self.rail.update(cx, |r, cx| r.set_active(self.session_ix, None, cx));
            self.sidebar.update(cx, |s, cx| s.set_context(Some(session.clone()), None, cx));
        }
        session.update(cx, |s, cx| s.open_channel(channel_id, cx));
        let header = cx.new(|cx| Header::new(session.clone(), channel_id.to_string(), cx));
        let mut subs = vec![cx.subscribe_in(&header, window, Self::on_header)];
        let (view, focus) = crate::app_views::conversation(self, &session, channel_id, &mut subs, window, cx);
        self.main = Main::Channel { id: channel_id.to_string(), header, view, focus, _subs: subs };
        // Only the info panel (members, or the person in a DM) stays open across conversations
        // until it is closed; search, threads, files and the like close.
        if self.panel.take().is_some_and(|p| matches!(p.kind, PanelKind::Members | PanelKind::Profile)) {
            self.open_panel(PanelKind::Members, window, cx);
        }
        self.last_channel_set(self.session_ix, self.team.clone(), channel_id, cx);
        self.push_history(Nav::Channel(self.session_ix, self.team.clone(), channel_id.to_string()));
        self.sidebar.update(cx, |s, cx| s.set_active(ActiveItem::Channel(channel_id.to_string()), cx));
        window.set_window_title(&format!("{} — Rustymatter", session.read(cx).state.channel_name(channel_id)));
        self.report_viewing(window, cx);
        self.focus_main(window, cx);
        cx.notify();
    }

    fn open_threads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let Some(team) = self.team.clone().or_else(|| session.read(cx).state.teams.first().map(|t| t.id.clone())) else { return };
        let mut subs = Vec::new();
        let view = crate::app_views::threads(self, &session, &team, &mut subs, window, cx);
        self.main = Main::Threads { view, _subs: subs };
        self.panel = None;
        self.push_history(Nav::Threads(self.session_ix, self.team.clone()));
        self.sidebar.update(cx, |s, cx| s.set_active(ActiveItem::Threads, cx));
        window.set_window_title("Threads — Rustymatter");
        self.report_viewing(window, cx);
        cx.notify();
    }

    fn open_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let mut subs = Vec::new();
        let view = crate::app_views::drafts(self, &session, &mut subs, window, cx);
        self.main = Main::Drafts { view, _subs: subs };
        self.panel = None;
        self.push_history(Nav::Drafts(self.session_ix, self.team.clone()));
        self.sidebar.update(cx, |s, cx| s.set_active(ActiveItem::Drafts, cx));
        window.set_window_title("Drafts — Rustymatter");
        self.report_viewing(window, cx);
        cx.notify();
    }

    fn step_channel(&mut self, delta: isize, unread_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let mut ids = self.sidebar.read(cx).visible_channels(cx);
        let current = self.current_channel();
        if unread_only {
            let st = &session.read(cx).state;
            ids.retain(|id| st.unread(id).is_unread || Some(id) == current.as_ref());
        }
        if ids.is_empty() {
            return;
        }
        let cur = current.and_then(|c| ids.iter().position(|id| *id == c));
        let next = match cur {
            Some(ix) => (ix as isize + delta).rem_euclid(ids.len() as isize) as usize,
            None => 0,
        };
        let id = ids[next].clone();
        self.open_channel(&id, window, cx);
    }

    pub fn current_channel(&self) -> Option<String> {
        match &self.main {
            Main::Channel { id, .. } => Some(id.clone()),
            _ => None,
        }
    }

    /// Tells the session what is on screen (drives mark-read and notification suppression).
    fn report_viewing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let channel = self.current_channel();
        let thread = self.panel.as_ref().filter(|p| p.kind == PanelKind::Thread).map(|p| p.key.clone());
        let active = crate::devdrive::window_active(window);
        session.update(cx, |s, cx| s.set_viewing(channel, thread, active, cx));
    }

    fn focus_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.main {
            Main::Channel { focus: Some(f), .. } => f.focus(window, cx),
            _ => self.focus_handle.focus(window, cx),
        }
    }

    // ------------------------------------------------------------------ panels & overlays

    pub fn open_thread(&mut self, root_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::Thread && p.key == root_id) {
            return;
        }
        session.update(cx, |s, cx| s.open_thread(root_id, cx));
        let mut subs = Vec::new();
        let view = crate::app_views::thread(self, &session, root_id, &mut subs, window, cx);
        self.panel = Some(Panel { kind: PanelKind::Thread, key: root_id.to_string(), back: false, view, _subs: subs });
        self.report_viewing(window, cx);
        cx.notify();
    }

    pub fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel.take().is_some() {
            self.report_viewing(window, cx);
            self.focus_main(window, cx);
            cx.notify();
        }
    }

    fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.panel {
            Some(_) => self.close_panel(window, cx),
            None => self.open_panel(PanelKind::Members, window, cx),
        }
    }

    fn open_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        // In a 1:1 DM, "Info and members" is the other person's profile.
        if kind == PanelKind::Members {
            let peer = self.current_channel().and_then(|id| session.read(cx).state.dm_peer_id(&id).map(str::to_string));
            if let Some(peer) = peer {
                self.open_profile(&peer, false, window, cx);
                return;
            }
        }
        if let Some(panel) = self.panel.as_ref().filter(|p| p.kind == kind) {
            // ⌘F / ⌘⇧F again goes back to the search field (like find in a browser); the other
            // panels toggle.
            if matches!(kind, PanelKind::SearchChannel | PanelKind::SearchAll) {
                let view = panel.view.clone();
                crate::app_views::focus_search(&view, window, cx);
            } else {
                self.close_panel(window, cx);
            }
            return;
        }
        let channel = self.current_channel();
        let mut subs = Vec::new();
        let view: AnyView = match (kind, &channel) {
            (PanelKind::Members, Some(id)) => {
                let v = cx.new(|cx| MembersPanel::new(session.clone(), id.clone(), cx));
                subs.push(cx.subscribe_in(&v, window, |this, _, ev: &MembersEvent, window, cx| match ev {
                    MembersEvent::OpenUser(id) => this.open_profile(&id.clone(), true, window, cx),
                    MembersEvent::Close => this.close_panel(window, cx),
                }));
                v.into()
            }
            (PanelKind::Members | PanelKind::Pinned | PanelKind::Files | PanelKind::SearchChannel, None) | (PanelKind::Thread | PanelKind::Profile, _) => return,
            _ => crate::app_views::search(self, &session, kind, channel.as_deref(), &mut subs, window, cx),
        };
        self.panel = Some(Panel { kind, key: String::new(), back: false, view, _subs: subs });
        self.report_viewing(window, cx);
        cx.notify();
    }

    /// Shows `user_id`'s profile in the right panel; the same profile again closes it. `back`: opened
    /// from the members list, which "←" and Esc return to.
    pub fn open_profile(&mut self, user_id: &str, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::Profile && p.key == user_id) {
            self.close_panel(window, cx);
            return;
        }
        let view = cx.new(|cx| ProfilePanel::new(session.clone(), user_id.to_string(), back, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &ProfileEvent, window, cx| match ev.clone() {
            ProfileEvent::Message(id) => this.open_user(&id, window, cx),
            ProfileEvent::CompareKeys(id) => {
                if let Some(session) = this.session.clone() {
                    crate::app_views::compare_keys(&session, &id, window, cx);
                }
            }
            ProfileEvent::EditProfile => {
                if let Some(session) = this.session.clone() {
                    crate::dialogs::open_edit_profile(&session, window, cx);
                }
            }
            ProfileEvent::Back => this.profile_back(window, cx),
            ProfileEvent::Close => this.close_panel(window, cx),
        });
        self.panel = Some(Panel { kind: PanelKind::Profile, key: user_id.to_string(), back, view: view.into(), _subs: vec![sub] });
        self.report_viewing(window, cx);
        cx.notify();
    }

    /// From a profile opened in the members list, back to that list.
    fn profile_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.open_panel(PanelKind::Members, window, cx);
    }

    /// Opens (creating if needed) the DM with a user.
    pub fn open_user(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let task = session.update(cx, |s, cx| s.open_dm(user_id, cx));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(id) = task.await {
                this.update_in(cx, |this, window, cx| this.open_channel(&id, window, cx)).ok();
            }
        })
        .detach();
    }

    /// Shows the conversation a call is in, maybe on another server.
    fn open_call(&mut self, ev: &OpenCall, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = Self::sessions(cx).iter().position(|s| *s == ev.session) else { return };
        self.close_overlay(window, cx);
        if ix != self.session_ix || self.session.is_none() {
            self.select_session(ix, None, true, window, cx);
        }
        self.open_channel(&ev.channel_id, window, cx);
    }

    /// Jumps to a post: opens its channel and scrolls to it.
    /// A notification banner was clicked: switch to its server and jump to the post.
    pub fn open_notification(&mut self, req: &crate::notify::OpenRequest, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = Self::sessions(cx);
        let Some(ix) = sessions.iter().position(|s| s.read(cx).state.server.id == req.server_id) else { return };
        if ix != self.session_ix || self.session.is_none() {
            self.select_session(ix, None, true, window, cx);
        }
        self.open_post(&req.channel_id, &req.post_id, window, cx);
    }

    pub fn open_post(&mut self, channel_id: &str, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // A floating panel would hide the message we jump to.
        if self.panel_overlays && self.panel.as_ref().is_some_and(|p| p.kind != PanelKind::Thread) {
            self.panel = None;
        }
        // A list of results stays, to go on to the next one.
        let results = self.panel.take_if(|p| matches!(p.kind, PanelKind::SearchAll | PanelKind::Mentions | PanelKind::Saved));
        self.open_channel(channel_id, window, cx);
        if results.is_some() {
            self.panel = results;
        }
        if let Main::Channel { view, .. } = &self.main {
            crate::app_views::scroll_to_post(view, post_id, cx);
        }
    }

    /// Scrolls to a message of the open conversation and flashes it, leaving focus where it is
    /// (find in conversation); other conversations open as with [`open_post`](Self::open_post).
    pub fn reveal_post(&mut self, channel_id: &str, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match &self.main {
            Main::Channel { id, view, .. } if id == channel_id => crate::app_views::scroll_to_post(view, post_id, cx),
            _ => self.open_post(channel_id, post_id, window, cx),
        }
    }

    fn compare_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let peer = self.current_channel().and_then(|id| session.read(cx).state.dm_peer_id(&id).map(str::to_string));
        if let Some(peer) = peer {
            crate::app_views::compare_keys(&session, &peer, window, cx);
        }
    }

    fn toggle_switcher(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.switcher.take().is_some() {
            self.focus_main(window, cx);
            cx.notify();
            return;
        }
        if self.session.is_none() {
            return;
        }
        let (six, team) = (self.session_ix, self.team.clone());
        let view = cx.new(|cx| Switcher::new(mode, six, team, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &SwitcherEvent, window, cx| {
            this.switcher = None;
            match ev.clone() {
                SwitcherEvent::Channel { session, channel_id } => {
                    if session != this.session_ix {
                        this.last_channel_set(session, None, &channel_id, cx);
                        this.select_session(session, None, false, window, cx);
                    }
                    this.open_channel(&channel_id, window, cx);
                }
                SwitcherEvent::User { session, user_id } => {
                    if session != this.session_ix {
                        this.select_session(session, None, false, window, cx);
                    }
                    this.open_user(&user_id, window, cx);
                }
                SwitcherEvent::Join { session, channel_id } => {
                    let Some(s) = Self::sessions(cx).get(session).cloned() else { return };
                    let task = s.update(cx, |s, cx| s.join_channel(&channel_id, cx));
                    cx.spawn_in(window, async move |this, cx| {
                        if task.await.is_ok() {
                            this.update_in(cx, |this, window, cx| this.open_channel(&channel_id, window, cx)).ok();
                        }
                    })
                    .detach();
                }
                SwitcherEvent::Setting(anchor) => this.open_settings_at(anchor, window, cx),
                SwitcherEvent::Dismiss => this.focus_main(window, cx),
            }
            cx.notify();
        });
        self.switcher = Some((view, sub));
        cx.notify();
    }

    pub fn open_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_login_for(None, window, cx);
    }

    /// The sign-in screen; with `server`, already at that server's sign-in methods.
    pub fn open_login_for(&mut self, server: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let mut subs = Vec::new();
        let view = crate::app_views::login(self, server, &mut subs, window, cx);
        self.overlay = Some((view, subs));
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() && self.session.is_some() {
            cx.notify();
            return;
        }
        let mut subs = Vec::new();
        let view = crate::app_views::settings(self, &mut subs, None, window, cx);
        self.overlay = Some((view, subs));
        // Take focus off the composer so Esc reaches the shell and closes Settings.
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// The Settings view, when Settings is open.
    fn settings_view(&self) -> Option<Entity<crate::settings::SettingsView>> {
        self.overlay.as_ref().and_then(|(view, _)| view.clone().downcast::<crate::settings::SettingsView>().ok())
    }

    /// Settings opened at one row (a settings result of the ⌘K switcher), which scrolls into
    /// view and lights up briefly.
    fn open_settings_at(&mut self, anchor: &str, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.settings_view() {
            Some(view) => view,
            None => {
                let mut subs = Vec::new();
                let view = crate::app_views::settings(self, &mut subs, None, window, cx);
                self.overlay = Some((view.clone(), subs));
                let Ok(view) = view.downcast::<crate::settings::SettingsView>() else { return };
                view
            }
        };
        view.update(cx, |v, cx| v.reveal(anchor, cx));
        // Off the composer, so Esc reaches the shell and closes Settings.
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Settings opened on one page (⌘/ → "shortcuts"); replaces an open overlay.
    fn open_settings_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut subs = Vec::new();
        let view = crate::app_views::settings(self, &mut subs, Some(page), window, cx);
        self.overlay = Some((view, subs));
        // Take focus off the composer so Esc reaches the shell and closes Settings.
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn browse_channels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let Some(team) = self.team.clone().or_else(|| session.read(cx).state.teams.first().map(|t| t.id.clone())) else { return };
        let on_open = crate::app_views::open_channel_cb(cx);
        let (s2, t2, on_open2) = (session.clone(), team.clone(), on_open.clone());
        let on_create: std::rc::Rc<dyn Fn(&mut Window, &mut App)> =
            std::rc::Rc::new(move |window, cx| crate::dialogs::open_create_channel(&s2, &t2, on_open2.clone(), window, cx));
        crate::dialogs::open_browse_channels(&session, &team, on_open, Some(on_create), window, cx);
    }

    fn create_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let Some(team) = self.team.clone().or_else(|| session.read(cx).state.teams.first().map(|t| t.id.clone())) else { return };
        let on_open = crate::app_views::open_channel_cb(cx);
        crate::dialogs::open_create_channel(&session, &team, on_open, window, cx);
    }

    fn confirm_mark_all_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        crate::dialogs::confirm(
            "Mark all as read?",
            "Every channel and conversation on this server will be marked as read.",
            "Mark as read",
            false,
            move |_, cx| {
                let teams: Vec<String> = session.read(cx).state.teams.iter().map(|t| t.id.clone()).collect();
                session.update(cx, |s, cx| teams.iter().for_each(|t| s.mark_team_read(t, cx)));
            },
            window,
            cx,
        );
    }

    fn copy_invite_link(session: &Entity<Session>, team_id: &str, cx: &mut Context<Self>) {
        let st = &session.read(cx).state;
        let Some(team) = st.team(team_id) else { return };
        if team.invite_id.is_empty() {
            return;
        }
        let link = format!("{}/signup_user_complete/?id={}", st.server.url.trim_end_matches('/'), team.invite_id);
        cx.write_to_clipboard(ClipboardItem::new_string(link));
    }

    pub fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The login view cannot be dismissed while there is no server at all.
        if self.session.is_some() && self.overlay.take().is_some() {
            self.focus_main(window, cx);
            cx.notify();
        }
    }

    /// Esc from inside the conversation: steps back in, or closes, the right panel. `false` when
    /// there is no panel (the conversation then marks itself read).
    pub(crate) fn escape_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::Profile && p.back) {
            self.profile_back(window, cx);
        } else if self.panel.is_some() {
            self.close_panel(window, cx);
        } else {
            return false;
        }
        true
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switcher.take().is_some() {
            self.focus_main(window, cx);
            cx.notify();
        } else if self.overlay.is_some() {
            self.close_overlay(window, cx);
        } else if self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::Profile && p.back) {
            self.profile_back(window, cx);
        } else if self.panel.is_some() {
            self.close_panel(window, cx);
        } else if let (Some(session), Some(id)) = (self.session.clone(), self.current_channel()) {
            session.update(cx, |s, cx| s.mark_read(&id, cx));
        }
    }

    // ------------------------------------------------------------------ events

    fn on_rail(&mut self, _: &Entity<Rail>, ev: &RailEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Going to a conversation from the rail leaves Settings / Add server.
        if matches!(ev, RailEvent::Home(_) | RailEvent::Team(..) | RailEvent::Dm(..)) {
            self.close_overlay(window, cx);
        }
        match ev.clone() {
            RailEvent::Home(ix) => self.select_session(ix, None, false, window, cx),
            RailEvent::Team(ix, team) => self.select_session(ix, Some(team), false, window, cx),
            RailEvent::Dm(ix, channel_id) => {
                self.select_session(ix, None, false, window, cx);
                self.open_channel(&channel_id, window, cx);
            }
            RailEvent::AddServer => self.open_login(window, cx),
            RailEvent::Settings => self.open_settings(window, cx),
            RailEvent::SignOut(ix) => {
                let s = if ix == usize::MAX { self.session.clone() } else { Self::sessions(cx).get(ix).cloned() };
                if let Some(s) = s {
                    crate::dialogs::open_sign_out(&s, window, cx);
                }
            }
            RailEvent::RemoveServer(ix) => {
                if let Some(s) = Self::sessions(cx).get(ix).cloned() {
                    crate::dialogs::open_remove_server(&s, window, cx);
                }
            }
            RailEvent::CustomStatus => {
                if let Some(s) = self.session.clone() {
                    crate::dialogs::open_custom_status(&s, window, cx);
                }
            }
            RailEvent::EditProfile => {
                if let Some(s) = self.session.clone() {
                    crate::dialogs::open_edit_profile(&s, window, cx);
                }
            }
            RailEvent::Invite(ix, team) => {
                if let Some(s) = Self::sessions(cx).get(ix).cloned() {
                    crate::dialogs::open_invite_to_team(&s, &team, window, cx);
                }
            }
            RailEvent::LeaveTeam(ix, team) => {
                if let Some(s) = Self::sessions(cx).get(ix).cloned() {
                    crate::dialogs::open_leave_team(&s, &team, window, cx);
                }
            }
            RailEvent::CopyInviteLink(ix, team) => {
                if let Some(s) = Self::sessions(cx).get(ix).cloned() {
                    Self::copy_invite_link(&s, &team, cx);
                }
            }
        }
    }

    fn on_sidebar(&mut self, _: &Entity<Sidebar>, ev: &SidebarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.clone() {
            SidebarEvent::Channel(id) => self.open_channel(&id, window, cx),
            SidebarEvent::Threads => self.open_threads(window, cx),
            SidebarEvent::Drafts => self.open_drafts(window, cx),
            SidebarEvent::NewDm => self.toggle_switcher(Mode::People, window, cx),
            SidebarEvent::Browse => self.browse_channels(window, cx),
            SidebarEvent::CreateChannel => self.create_channel(window, cx),
            SidebarEvent::ChannelSettings(id) => {
                if let Some(s) = self.session.clone() {
                    crate::dialogs::open_channel_settings(&s, &id, window, cx);
                }
            }
            SidebarEvent::AddMembers(id) => {
                if let Some(s) = self.session.clone() {
                    let on_open = crate::app_views::open_channel_cb(cx);
                    crate::dialogs::open_add_members(&s, &id, on_open, window, cx);
                }
            }
            SidebarEvent::NewGroup => {
                if let Some(s) = self.session.clone() {
                    let on_open = crate::app_views::open_channel_cb(cx);
                    crate::dialogs::open_new_group_message(&s, on_open, window, cx);
                }
            }
            SidebarEvent::Invite => {
                if let (Some(s), Some(t)) = (self.session.clone(), self.team.clone()) {
                    crate::dialogs::open_invite_to_team(&s, &t, window, cx);
                }
            }
            SidebarEvent::CopyInviteLink => {
                if let (Some(s), Some(t)) = (self.session.clone(), self.team.clone()) {
                    Self::copy_invite_link(&s, &t, cx);
                }
            }
            SidebarEvent::LeaveTeam => {
                if let (Some(s), Some(t)) = (self.session.clone(), self.team.clone()) {
                    crate::dialogs::open_leave_team(&s, &t, window, cx);
                }
            }
            SidebarEvent::MarkAllRead => {
                if let (Some(s), Some(t)) = (self.session.clone(), self.team.clone()) {
                    s.update(cx, |s, cx| s.mark_team_read(&t, cx));
                }
            }
            SidebarEvent::ChannelInfo(id) => {
                self.open_channel(&id, window, cx);
                if !self.panel.as_ref().is_some_and(|p| p.kind == PanelKind::Members) {
                    self.open_panel(PanelKind::Members, window, cx);
                }
            }
        }
    }

    fn on_header(&mut self, _: &Entity<Header>, ev: &HeaderEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            HeaderEvent::Search => self.open_panel(PanelKind::SearchChannel, window, cx),
            HeaderEvent::Pinned => self.open_panel(PanelKind::Pinned, window, cx),
            HeaderEvent::Files => self.open_panel(PanelKind::Files, window, cx),
            HeaderEvent::Members => self.open_panel(PanelKind::Members, window, cx),
            HeaderEvent::CompareKeys => self.compare_keys(window, cx),
        }
    }

    fn on_session(&mut self, session: &Entity<Session>, ev: &SessionEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            SessionEvent::Notify(notice) => ui::Toast::show(notice, window, cx),
            SessionEvent::Connection => cx.notify(),
            SessionEvent::AuthExpired => {
                let url = session.read(cx).state.server.url.clone();
                self.open_login_for(Some(&url), window, cx)
            }
            SessionEvent::Sidebar => {
                // First data after connecting: pick a team / conversation if nothing is open yet.
                let st = &session.read(cx).state;
                let gone = self.current_channel().is_some_and(|id| !st.channels.contains_key(&id));
                let team_gone = self.team.as_ref().is_some_and(|t| st.team(t).is_none());
                if matches!(self.main, Main::Empty) || gone || team_gone {
                    if gone {
                        self.main = Main::Empty;
                    }
                    let restore = team_gone || (self.team.is_none() && self.history.is_empty());
                    self.select_session(self.session_ix, self.team.clone(), restore, window, cx);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ rendering

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let connection = self.session.as_ref().map(|s| s.read(cx).state.connection);
        let status: Option<(&'static str, u32)> = match connection {
            Some(Connection::Connecting) => Some(("Connecting…", palette::MUTED)),
            Some(Connection::Reconnecting { .. }) => Some(("Reconnecting…", palette::WARNING)),
            Some(Connection::Offline) => Some(("Offline", palette::WARNING)),
            Some(Connection::AuthExpired) => Some(("Signed out", palette::DANGER)),
            _ => None,
        };
        TitleBar::new()
            .h(px(metrics::TITLEBAR_H))
            .bg(color(palette::TITLEBAR))
            .border_color(color(palette::BORDER))
            .child(
                h_flex().gap(px(4.)).child(
                    ui::icon_button_keys("tb-sidebar", ico("panel-left"), "Toggle sidebar", "cmd-\\").on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_visible = !this.sidebar_visible;
                        cx.notify();
                    })),
                ),
            )
            .child(
                h_flex()
                    .id("tb-search")
                    .w(px(360.))
                    .h(px(24.))
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(4.))
                    .bg(color(palette::RECESSED))
                    .border_1()
                    .border_color(color(palette::BORDER))
                    .text_size(px(12.))
                    .text_color(color(palette::PLACEHOLDER))
                    .cursor_pointer()
                    .hover(|s| s.text_color(color(palette::MUTED)))
                    .child(ico("search").with_size(px(12.)))
                    .child(div().flex_1().child("Jump to…"))
                    .child(crate::actions::label("⌘K"))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_switcher(Mode::All, window, cx))),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .pr(px(8.))
                    .when_some(status, |el, (label, c)| el.child(div().text_size(px(11.5)).text_color(color(c)).child(label)))
                    .child(ui::icon_button_keys("tb-mentions", ico("at-sign"), "Recent mentions", "cmd-shift-m").on_click(cx.listener(|this, _, w, cx| this.open_panel(PanelKind::Mentions, w, cx))))
                    .child(ui::icon_button_keys("tb-saved", ico("bookmark"), "Saved messages", "cmd-shift-s").on_click(cx.listener(|this, _, w, cx| this.open_panel(PanelKind::Saved, w, cx))))
                    .child(ui::icon_button_keys("tb-find", ico("search"), "Search everywhere", "cmd-shift-f").on_click(cx.listener(|this, _, w, cx| this.open_panel(PanelKind::SearchAll, w, cx))))
                    .child(ui::icon_button_keys("tb-panel", ico("panel-right"), "Toggle right panel", "cmd-.").on_click(cx.listener(|this, _, w, cx| this.toggle_panel(w, cx)))),
            )
    }

    fn render_empty(&self) -> AnyElement {
        let line = |label: &'static str, keys: &'static str| {
            h_flex()
                .w(px(280.))
                .h(px(26.))
                .justify_between()
                .text_size(px(metrics::UI_FONT))
                .text_color(color(palette::MUTED))
                .child(label)
                .child(div().text_color(color(palette::PLACEHOLDER)).child(crate::actions::label(keys)))
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .child(div().mb(px(14.)).text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::PLACEHOLDER)).child("Rustymatter"))
            .child(line("Jump to a conversation", "⌘K"))
            .child(line("New direct message", "⌘N"))
            .child(line("Browse channels", "⇧⌘N"))
            .child(line("Search everywhere", "⇧⌘F"))
            .child(line("Keyboard shortcuts", "⌘/"))
            .into_any_element()
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_start();
        // When the focused element goes away (e.g. a Settings page is swapped out), nothing is
        // focused and no "Shell" key binding matches any more (Esc, ⌘K, …). Take focus back.
        if window.focused(cx).is_none() {
            self.focus_handle.focus(window, cx);
        }
        let has_session = self.session.is_some();
        let vw = f32::from(window.viewport_size().width);
        let rail_w = if has_session { metrics::RAIL_W } else { 0. };
        let side_w = if has_session && self.sidebar_visible { f32::from(self.sidebar_w) } else { 0. };
        let wanted_panel = self.panel.is_some().then(|| f32::from(self.panel_w));
        let fit = fit_columns(vw, rail_w, side_w, wanted_panel);
        let (narrow, panel_overlays) = (fit.side_w == 0., fit.overlay);
        self.panel_overlays = panel_overlays;
        let panel_w = px(fit.panel_w);
        let main: AnyElement = match &self.main {
            Main::Channel { header, view, .. } => v_flex().size_full().child(header.clone()).child(div().flex_1().min_h_0().w_full().child(view.clone())).into_any_element(),
            Main::Threads { view, .. } | Main::Drafts { view, .. } => view.clone().into_any_element(),
            Main::Empty => self.render_empty(),
        };
        let handle = |id: &'static str| div().id(id).absolute().top_0().bottom_0().w(px(6.)).cursor_col_resize().hover(|s| s.bg(color_accent()));
        let show_sidebar = has_session && self.sidebar_visible && !narrow;
        // Without a sidebar the call panel floats: leaving and muting must stay in reach. The same
        // goes for Settings, which covers the sidebar.
        let float_call = !show_sidebar || self.overlay.is_some();
        let in_call = crate::calls::calls(cx).is_some_and(|c| c.read(cx).active().is_some());
        let sidebar = show_sidebar.then(|| {
            div()
                .relative()
                .h_full()
                .w(self.sidebar_w)
                .flex_none()
                .border_r_1()
                .border_color(color(palette::BORDER))
                .child(v_flex().size_full().child(div().flex_1().min_h_0().w_full().child(self.sidebar.clone())).children(self.call_bar.clone().filter(|_| !float_call)))
                .child(handle("sidebar-resize").right(px(-3.)).on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| EmptyView)))
        });
        let floating_call = self.call_bar.clone().filter(|_| in_call && float_call).map(|bar| {
            div()
                .absolute()
                .left(px(rail_w + 12.))
                // Clear of the message box.
                .bottom(px(76.))
                .w(px(metrics::SIDEBAR_W))
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(color(palette::BORDER))
                .shadow_lg()
                .occlude()
                .child(bar)
        });
        let panel = self.panel.as_ref().map(|p| {
            div()
                .when(!panel_overlays, |el| el.relative().h_full())
                .when(panel_overlays, |el| el.absolute().top_0().bottom_0().right_0().shadow_lg())
                .w(panel_w)
                .flex_none()
                .border_l_1()
                .border_color(color(palette::BORDER))
                .bg(color(palette::SIDEBAR))
                .child(p.view.clone())
                .child(handle("panel-resize").left(px(-3.)).on_drag(PanelResize, |_, _, _, cx| cx.new(|_| EmptyView)))
        });
        v_flex()
            .id("shell")
            .key_context("Shell")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(color(palette::BG))
            .text_color(color(palette::TEXT))
            .text_size(px(metrics::UI_FONT))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<SidebarResize>, _, cx| {
                let w = (ev.event.position.x - ev.bounds.left() - px(metrics::RAIL_W)).clamp(px(SIDEBAR_MIN), px(SIDEBAR_MAX));
                if w != this.sidebar_w {
                    this.sidebar_w = w;
                    cx.notify();
                }
            }))
            .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<PanelResize>, _, cx| {
                let w = (ev.bounds.right() - ev.event.position.x).clamp(px(PANEL_MIN), px(PANEL_MAX));
                if w != this.panel_w {
                    this.panel_w = w;
                    cx.notify();
                }
            }))
            .child(self.render_title_bar(cx))
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(has_session, |el| el.child(self.rail.clone()))
                    .children(sidebar)
                    .child(div().flex_1().min_w_0().h_full().child(main))
                    .children(panel),
            )
            .when_some(self.overlay.as_ref().map(|(v, _)| v.clone()), |el, view| {
                // The rail stays visible beside Settings / Add server, so a click on Home or a team
                // goes straight back to the chats.
                el.child(div().absolute().top(px(metrics::TITLEBAR_H)).left(px(rail_w)).right_0().bottom_0().bg(color(palette::BG)).occlude().child(view))
            })
            .children(floating_call)
            .children(self.incoming_calls.clone().map(|v| div().absolute().top(px(metrics::TITLEBAR_H + 12.)).right(px(16.)).child(v)))
            .when_some(self.switcher.as_ref().map(|(v, _)| v.clone()), |el, view| {
                // Like the dialogs, the switcher dims the whole window (title bar and rail too) and
                // keeps clicks outside it from reaching what is underneath.
                el.child(
                    deferred(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .flex()
                            .justify_center()
                            .pt(px(72.))
                            .bg(gpui_component::ActiveTheme::theme(&**cx).overlay)
                            .occlude()
                            .child(view),
                    )
                    .with_priority(1),
                )
            })
            .children(crate::perf::frame_end(window))
    }
}

fn color_accent() -> Hsla {
    crate::theme::color_a(0x4f8ff740)
}

/// How the columns share the window width.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    /// 0 when the sidebar is hidden.
    side_w: f32,
    panel_w: f32,
    /// The right panel floats over the conversation instead of sitting beside it.
    overlay: bool,
}

/// Responsive layout: the conversation keeps room for its header actions and composer. In
/// order, while the conversation would get less than `MAIN_MIN` beside the panel: the panel
/// narrows (down to `PANEL_MIN`), then the sidebar steps aside while the panel is open, and
/// only when even that leaves less than `MAIN_TIGHT` does the panel float over the
/// conversation (covering all of it rather than leaving a clipped sliver).
fn fit_columns(vw: f32, rail_w: f32, side_w: f32, panel: Option<f32>) -> Fit {
    const MAIN_MIN: f32 = 520.;
    const MAIN_TIGHT: f32 = 380.;
    // Too narrow for a sidebar at all.
    let side_w = if vw < 700. || vw - rail_w - side_w < 400. { 0. } else { side_w };
    let Some(wanted) = panel else { return Fit { side_w, panel_w: 0., overlay: false } };
    let wanted = wanted.clamp(PANEL_MIN, PANEL_MAX);
    let room = |side: f32| vw - rail_w - side;
    // Docked with the sidebar, the panel at its width or narrowed.
    let narrowed = (room(side_w) - MAIN_MIN).min(wanted);
    if narrowed >= PANEL_MIN {
        return Fit { side_w, panel_w: narrowed, overlay: false };
    }
    // Docked without the sidebar.
    if side_w > 0. {
        let panel_w = (room(0.) - MAIN_TIGHT).min(wanted);
        if panel_w >= PANEL_MIN {
            return Fit { side_w: 0., panel_w, overlay: false };
        }
    }
    // Floating: a sliver of conversation next to it would only be clipped, so it covers it.
    let avail = room(side_w);
    let panel_w = if avail - wanted < MAIN_TIGHT { avail.max(PANEL_MIN.min(vw - rail_w)) } else { wanted };
    Fit { side_w, panel_w, overlay: true }
}

#[cfg(test)]
mod fit_tests {
    use super::{Fit, fit_columns};

    #[test]
    fn the_conversation_is_never_squeezed_to_a_sliver() {
        let rail = 72.;
        // Wide: everything docked at its width.
        assert_eq!(fit_columns(1800., rail, 255., Some(400.)), Fit { side_w: 255., panel_w: 400., overlay: false });
        // 1280: the panel narrows a little, the sidebar stays.
        let f = fit_columns(1280., rail, 255., Some(400.));
        assert!(!f.overlay && f.side_w == 255. && 1280. - rail - f.side_w - f.panel_w >= 520., "{f:?}");
        // 900 × 600 with search open (r7-nav): the sidebar steps aside, the panel docks, and the
        // conversation keeps enough width for its header and composer.
        let f = fit_columns(900., rail, 255., Some(400.));
        assert!(!f.overlay && f.side_w == 0. && 900. - rail - f.panel_w >= 380., "{f:?}");
        // Very narrow: the panel covers the conversation instead of leaving a clipped strip.
        let f = fit_columns(600., rail, 255., Some(400.));
        assert!(f.overlay && f.panel_w >= 600. - rail - 1., "{f:?}");
        // No panel: the sidebar stays while there is room.
        assert_eq!(fit_columns(900., rail, 255., None), Fit { side_w: 255., panel_w: 0., overlay: false });
    }
}
