//! People pickers: invite to a team, add members to a channel, start a group message (or add
//! people to one, which in Mattermost means a new group message with everyone).

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{Disableable as _, WindowExt as _, h_flex, v_flex};

use super::{OpenChannel, describe, error_line, footer, muted};
use crate::session::{ChannelType, Session};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon};

#[derive(Clone)]
enum Target {
    Team(String),
    Channel(String),
    /// New group message with these people (besides me) already in it.
    Group(Vec<String>),
}

/// Invite people (existing users, or email addresses) to a team.
pub fn open_invite_to_team(session: &Entity<Session>, team_id: &str, window: &mut Window, cx: &mut App) {
    let team = session.read(cx).state.team(team_id).map(|t| t.display_name.clone()).unwrap_or_default();
    open(session, Target::Team(team_id.to_owned()), format!("Invite people to {team}"), None, window, cx);
}

/// Add people to a channel. For a group message this starts a new one with everyone (the
/// Mattermost behaviour), and `on_open` opens it.
pub fn open_add_members(session: &Entity<Session>, channel_id: &str, on_open: OpenChannel, window: &mut Window, cx: &mut App) {
    let st = &session.read(cx).state;
    let Some(ch) = st.channels.get(channel_id) else { return };
    match ch.kind {
        ChannelType::Direct | ChannelType::Group => {
            let mut existing: Vec<String> = st.gm_members(channel_id).iter().map(|u| u.id.clone()).collect();
            if let Some(peer) = st.dm_peer_id(channel_id) {
                existing.push(peer.to_owned());
            }
            existing.retain(|id| *id != st.me);
            open(session, Target::Group(existing), "Add people to the conversation".into(), Some(on_open), window, cx);
        }
        _ => {
            let name = st.channel_name(channel_id);
            open(session, Target::Channel(channel_id.to_owned()), format!("Add people to {name}"), Some(on_open), window, cx);
        }
    }
}

/// "New group message": pick two or more people (one person opens a DM).
pub fn open_new_group_message(session: &Entity<Session>, on_open: OpenChannel, window: &mut Window, cx: &mut App) {
    open(session, Target::Group(Vec::new()), "New message".into(), Some(on_open), window, cx);
}

fn open(session: &Entity<Session>, target: Target, title: String, on_open: Option<OpenChannel>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Picker::new(session.clone(), target, on_open, window, cx));
    let query = view.read(cx).query.clone();
    let title: SharedString = title.into();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title(title.clone())
            .w(px(560.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| {
                    if !super::typing_in(&[&this.query], window, cx) {
                        this.submit(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    // After open_dialog, which focuses the dialog itself.
    query.update(cx, |i, cx| i.focus(window, cx));
}

struct Picker {
    session: Entity<Session>,
    target: Target,
    on_open: Option<OpenChannel>,
    query: Entity<InputState>,
    results: Vec<String>,
    /// Members already in the channel/team conversation (shown, not selectable).
    existing: Vec<String>,
    selected: Vec<String>,
    emails: Vec<String>,
    highlight: usize,
    /// The highlight was moved with ↑/↓ since the last search: ↵ acts on it even with an empty
    /// field (otherwise ↵ in an empty field submits, and no row shows as highlighted).
    navigated: bool,
    busy: bool,
    error: Option<SharedString>,
    search: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// Group messages hold up to 8 people: me and 7 others.
const MAX_OTHERS: usize = 7;
const GROUP_LIMIT: &str = "A group message can have up to 8 people";

fn looks_like_email(s: &str) -> bool {
    let s = s.trim();
    s.len() > 4 && !s.contains(' ') && s.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.ends_with('.'))
}

impl Picker {
    fn new(session: Entity<Session>, target: Target, on_open: Option<OpenChannel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = match target {
            Target::Team(_) => "Search people or type an email address",
            _ => "Search people",
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&query, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => this.query_changed(cx),
            InputEvent::PressEnter { .. } => this.enter(window, cx),
            _ => {}
        });
        let existing = match &target {
            Target::Group(ids) => ids.clone(),
            Target::Channel(id) => session.read(cx).state.channel_users.get(id).cloned().unwrap_or_default(),
            Target::Team(_) => Vec::new(),
        };
        let mut this = Picker {
            session,
            target,
            on_open,
            query,
            results: Vec::new(),
            existing,
            selected: Vec::new(),
            emails: Vec::new(),
            highlight: 0,
            navigated: false,
            busy: false,
            error: None,
            search: None,
            _subs: vec![sub],
        };
        if let Target::Channel(id) = this.target.clone() {
            // Fresh member list, so people already in the channel are marked as such.
            let task = this.session.update(cx, |s, cx| s.channel_members(&id, cx));
            cx.spawn(async move |this, cx| {
                if let Ok(ids) = task.await {
                    this.update(cx, |this, cx| {
                        this.existing = ids;
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
        this.query_changed(cx);
        this
    }

    fn team_scope(&self, cx: &App) -> Option<String> {
        match &self.target {
            Target::Channel(id) => Some(self.session.read(cx).state.channel_team(id).to_owned()).filter(|t| !t.is_empty()),
            _ => None,
        }
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let q = self.query.read(cx).value().trim().to_string();
        // Instant local results, then the server's after a short pause.
        {
            let st = &self.session.read(cx).state;
            let me = st.me.clone();
            self.results = st.search_users(&q, None, 20).into_iter().filter(|id| *id != me).collect();
        }
        self.highlight = 0;
        self.navigated = false;
        cx.notify();
        let team = self.team_scope(cx);
        let session = self.session.clone();
        self.search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let task = session.update(cx, |s, cx| s.search_users_remote(q.clone(), team, None, cx));
            let Ok(ids) = task.await else { return };
            this.update(cx, |this, cx| {
                let me = this.session.read(cx).state.me.clone();
                let mut merged: Vec<String> = ids.into_iter().filter(|id| *id != me).collect();
                for id in std::mem::take(&mut this.results) {
                    if !merged.contains(&id) {
                        merged.push(id);
                    }
                }
                merged.retain(|id| this.session.read(cx).state.user(id).is_some_and(|u| u.delete_at == 0));
                merged.truncate(30);
                this.results = merged;
                this.highlight = this.highlight.min(this.results.len().saturating_sub(1));
                cx.notify();
            })
            .ok();
        }));
    }

    fn selectable(&self) -> Vec<String> {
        self.results.iter().filter(|id| !self.existing.contains(id)).cloned().collect()
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.existing.iter().any(|e| e == id) {
            return;
        }
        if let Some(i) = self.selected.iter().position(|s| s == id) {
            self.selected.remove(i);
        } else if self.group_full() {
            ui::toast_info(GROUP_LIMIT, cx);
        } else {
            self.selected.push(id.to_owned());
        }
        cx.notify();
    }

    /// A group message already has the most people it can (me + 7).
    fn group_full(&self) -> bool {
        matches!(&self.target, Target::Group(existing) if existing.len() + self.selected.len() >= MAX_OTHERS)
    }

    /// ↵ in the search field: pick the highlighted person / add the email; with an empty field,
    /// toggle the row chosen with ↑/↓, else submit when someone is picked.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.query.read(cx).value().trim().to_string();
        if q.is_empty() {
            if self.navigated {
                if let Some(id) = self.selectable().get(self.highlight).cloned() {
                    self.toggle(&id, cx);
                }
            } else if !self.selected.is_empty() || !self.emails.is_empty() {
                self.submit(window, cx);
            }
            return;
        }
        if matches!(self.target, Target::Team(_)) && looks_like_email(&q) && self.selectable().is_empty() {
            if !self.emails.contains(&q) {
                self.emails.push(q);
            }
        } else if let Some(id) = self.selectable().get(self.highlight).cloned() {
            if !self.selected.contains(&id) {
                if self.group_full() {
                    ui::toast_info(GROUP_LIMIT, cx);
                    return;
                }
                self.selected.push(id);
            }
        } else {
            return;
        }
        self.query.update(cx, |i, cx| i.set_value("", window, cx));
        // The field is empty again: show everyone, not the last search's results.
        self.query_changed(cx);
    }

    fn move_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.selectable().len();
        if n == 0 {
            return;
        }
        // The first ↓ in an empty field lands on the first row (nothing was shown highlighted).
        let start = if self.navigated || !self.query.read(cx).value().trim().is_empty() { self.highlight as isize + delta } else if delta > 0 { 0 } else { -1 };
        self.highlight = start.rem_euclid(n as isize) as usize;
        self.navigated = true;
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || (self.selected.is_empty() && self.emails.is_empty()) {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let handle = window.window_handle();
        let selected = self.selected.clone();
        match self.target.clone() {
            Target::Team(team) => {
                let emails = self.emails.clone();
                let task = self.session.update(cx, |s, cx| s.invite_to_team(&team, selected, emails, cx));
                self.finish(task, handle, |n| format!("Invited {n} {}", if n == 1 { "person" } else { "people" }), cx);
            }
            Target::Channel(channel) => {
                let n = selected.len();
                let task = self.session.update(cx, |s, cx| s.add_members(&channel, selected, cx));
                let task = async move { task.await.map(|_| n) };
                self.finish(task, handle, |n| format!("Added {n} {}", if n == 1 { "person" } else { "people" }), cx);
            }
            Target::Group(existing) => {
                let mut ids = existing;
                ids.extend(selected);
                let task = self.session.update(cx, |s, cx| s.open_gm(ids, cx));
                let on_open = self.on_open.clone();
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| {
                        this.busy = false;
                        match result {
                            Ok(id) => {
                                handle
                                    .update(cx, |_, window, cx| {
                                        window.close_dialog(cx);
                                        if let Some(open) = on_open {
                                            open(&id, window, cx);
                                        }
                                    })
                                    .ok();
                            }
                            Err(e) => this.error = Some(describe(&e)),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    fn finish(&mut self, task: impl std::future::Future<Output = anyhow::Result<usize>> + 'static, handle: AnyWindowHandle, done: impl FnOnce(usize) -> String + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(n) => {
                        handle.update(cx, |_, window, cx| window.close_dialog(cx)).ok();
                        ui::toast_success(done(n), cx);
                    }
                    Err(e) => this.error = Some(describe(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn chip(&self, id: &str, label: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let (id_owned, is_email) = (id.to_owned(), id.contains('@'));
        h_flex()
            .id(SharedString::from(format!("chip-{id}")))
            .gap_1()
            .pl(px(4.))
            .pr(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .bg(color(palette::SELECTED))
            .text_size(px(metrics::SMALL_FONT))
            .when(!is_email, |el| el.child(ui::avatar(&self.session, id, px(18.), false, cx)))
            .when(is_email, |el| el.child(icon(Ic::At).size_3().text_color(color(palette::MUTED))))
            .child(label)
            .child(
                icon(Ic::Close)
                    .size_3()
                    .text_color(color(palette::MUTED))
                    .cursor_pointer(),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if is_email {
                    this.emails.retain(|e| *e != id_owned);
                    cx.notify();
                } else {
                    this.toggle(&id_owned, cx);
                }
            }))
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selectable = self.selectable();
        let q = self.query.read(cx).value().trim().to_string();
        // Shown only when ↵ acts on it.
        let highlighted = selectable.get(self.highlight).cloned().filter(|_| self.navigated || !q.is_empty());
        let offer_email = matches!(self.target, Target::Team(_)) && looks_like_email(&q);
        let chips: Vec<AnyElement> = {
            let mut out = Vec::new();
            for id in self.selected.clone() {
                let name: SharedString = self.session.read(cx).state.display_name(&id).into();
                out.push(self.chip(&id, name, cx).into_any_element());
            }
            for email in self.emails.clone() {
                out.push(self.chip(&email, email.clone().into(), cx).into_any_element());
            }
            out
        };
        // Up to ~60% of the window; scrolls inside, padded so the last row is never cut.
        let list_max = (window.viewport_size().height * 0.6 - px(180.)).max(px(220.));
        let mut list = v_flex().id("people-results").gap(px(4.)).py(px(4.)).max_h(list_max).overflow_y_scroll();
        for id in self.results.clone() {
            let st = &self.session.read(cx).state;
            let Some(user) = st.user(&id) else { continue };
            let name: SharedString = st.display_name(&id).into();
            let username: SharedString = format!("@{}", user.username).into();
            let bot = user.is_bot;
            let member = self.existing.contains(&id);
            let picked = self.selected.contains(&id);
            let hi = highlighted.as_deref() == Some(id.as_str());
            let id2 = id.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("person-{id}")))
                    .flex_none()
                    .gap(px(10.))
                    .px(px(8.))
                    .h(px(44.))
                    .rounded(px(6.))
                    .when(hi, |el| el.bg(color(palette::SELECTED)))
                    .when(!hi && !member, |el| el.hover(|s| s.bg(color(palette::HOVER))))
                    .when(member, |el| el.opacity(0.5))
                    .when(!member, |el| el.cursor_pointer())
                    // The status dot's ring is the dialog's background.
                    .child(ui::avatar_on(&self.session, &id, px(32.), true, color(palette::POPOVER), cx))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(div().flex_none().max_w(relative(0.6)).truncate().text_color(color(palette::TEXT)).child(name))
                            .when(bot, |el| el.child(ui::bot_tag()))
                            .child(div().min_w_0().truncate().text_color(color(palette::MUTED)).child(username)),
                    )
                    .when(member, |el| el.child(div().flex_none().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child("Already a member")))
                    .when(picked, |el| el.child(icon(Ic::Check).size_4().text_color(color(palette::ACCENT))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(&id2, cx);
                    })),
            );
        }
        if self.results.is_empty() && !offer_email {
            list = list.child(div().p_2().child(muted(if q.is_empty() { "Type a name to find people." } else { "Nobody found." })));
        }
        if offer_email && selectable.is_empty() {
            list = list.child(
                h_flex()
                    .id("invite-email")
                    .gap_2()
                    .px_2()
                    .h(px(44.))
                    .rounded(px(6.))
                    .bg(color(palette::SELECTED))
                    .cursor_pointer()
                    .child(icon(Ic::At).size_4().text_color(color(palette::MUTED)))
                    .child(format!("Invite {q} by email"))
                    .on_click(cx.listener(|this, _, window, cx| this.enter(window, cx))),
            );
        }
        let count = self.selected.len() + self.emails.len();
        let action = match &self.target {
            Target::Team(_) => "Invite",
            Target::Channel(_) => "Add",
            Target::Group(existing) if existing.is_empty() && self.selected.len() <= 1 => "Message",
            Target::Group(_) => "Start group message",
        };
        let group = matches!(self.target, Target::Group(_));
        let hint = match &self.target {
            Target::Group(existing) if !existing.is_empty() => {
                Some("Mattermost can't add people to a group message: this starts a new one with everyone, and the history stays in the old one.")
            }
            _ => None,
        };
        let query_empty = q.is_empty();
        v_flex()
            .gap(px(16.))
            .text_size(px(metrics::UI_FONT))
            // Backspace in an empty search field removes the last chip.
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "backspace" && query_empty && (!this.selected.is_empty() || !this.emails.is_empty()) {
                    if this.emails.pop().is_none() {
                        this.selected.pop();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_highlight(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_highlight(1, cx);
                cx.stop_propagation();
            }))
            .on_action(|_: &Escape, window, cx| window.close_dialog(cx))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(Input::new(&self.query))
                    .when(!chips.is_empty(), |el| el.child(h_flex().flex_wrap().gap(px(6.)).children(chips))),
            )
            .child(list)
            .when_some(hint, |el, h| el.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(h)))
            .children(error_line(&self.error))
            .child(
                footer()
                    .child(Button::new("people-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        Button::new("people-ok")
                            .label(if self.busy {
                                "Working…".to_string()
                            } else if count > 1 && !group {
                                format!("{action} ({count})")
                            } else {
                                action.to_string()
                            })
                            .primary()
                            .disabled(self.busy || count == 0)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
