//! "Browse channels": the team's public channels (joined ones marked), filter, join or open.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use super::{OpenChannel, describe, error_line, muted};
use crate::session::{ChannelType, Session};
use crate::theme::{color, metrics, palette};
use crate::ui;

/// `on_create` opens "Create channel" (the shell passes `dialogs::open_create_channel`).
pub fn open_browse_channels(
    session: &Entity<Session>,
    team_id: &str,
    on_open: OpenChannel,
    on_create: Option<std::rc::Rc<dyn Fn(&mut Window, &mut App)>>,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| Browse::new(session.clone(), team_id.to_owned(), on_open, on_create, window, cx));
    let query = view.read(cx).query.clone();
    let team = session.read(cx).state.team(team_id).map(|t| t.display_name.clone()).unwrap_or_default();
    let title: SharedString = if team.is_empty() { "Browse channels".into() } else { format!("Browse channels in {team}").into() };
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title(title.clone())
            .w(px(560.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| {
                    if !super::typing_in(&[&this.query], window, cx) {
                        this.activate(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    // After open_dialog, which focuses the dialog itself.
    query.update(cx, |i, cx| i.focus(window, cx));
}

struct Browse {
    session: Entity<Session>,
    team_id: String,
    on_open: OpenChannel,
    on_create: Option<std::rc::Rc<dyn Fn(&mut Window, &mut App)>>,
    query: Entity<InputState>,
    /// All public channels of the team (server order), loaded page by page.
    all: Vec<String>,
    /// Server search results for the current query (channels beyond the loaded pages).
    found: Vec<String>,
    hide_joined: bool,
    highlight: usize,
    loading: bool,
    joining: Option<String>,
    error: Option<SharedString>,
    search: Option<Task<()>>,
    _sub: Subscription,
}

impl Browse {
    fn new(
        session: Entity<Session>,
        team_id: String,
        on_open: OpenChannel,
        on_create: Option<std::rc::Rc<dyn Fn(&mut Window, &mut App)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter channels"));
        let _sub = cx.subscribe_in(&query, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => this.query_changed(cx),
            InputEvent::PressEnter { .. } => this.activate(window, cx),
            _ => {}
        });
        let mut this = Browse {
            session,
            team_id,
            on_open,
            on_create,
            query,
            all: Vec::new(),
            found: Vec::new(),
            hide_joined: false,
            highlight: 0,
            loading: true,
            joining: None,
            error: None,
            search: None,
            _sub,
        };
        this.load_page(0, cx);
        this
    }

    fn load_page(&mut self, page: u32, cx: &mut Context<Self>) {
        let team = self.team_id.clone();
        let task = self.session.update(cx, |s, cx| s.browse_channels(&team, page, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(ids) => {
                        let full = ids.len() >= 50;
                        for id in ids {
                            if !this.all.contains(&id) {
                                this.all.push(id);
                            }
                        }
                        if full && page < 20 {
                            this.load_page(page + 1, cx);
                            return;
                        }
                    }
                    Err(e) => this.error = Some(describe(&e)),
                }
                this.loading = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        self.highlight = 0;
        self.error = None;
        cx.notify();
        let q = self.query.read(cx).value().trim().to_string();
        if q.is_empty() {
            self.found.clear();
            self.search = None;
            return;
        }
        let (session, team) = (self.session.clone(), self.team_id.clone());
        self.search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let task = session.update(cx, |s, cx| s.search_channels_remote(&team, q, cx));
            let Ok(ids) = task.await else { return };
            this.update(cx, |this, cx| {
                this.found = ids;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Rows to show: (channel id, joined), filtered by the query, public channels only.
    fn rows(&self, cx: &App) -> Vec<(String, bool)> {
        let st = &self.session.read(cx).state;
        let q = self.query.read(cx).value().trim().to_lowercase();
        let mut ids: Vec<&String> = self.all.iter().collect();
        for id in &self.found {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let mut rows: Vec<(String, bool)> = ids
            .into_iter()
            .filter_map(|id| {
                let ch = st.channels.get(id)?;
                if ch.kind != ChannelType::Open || ch.delete_at > 0 || (ch.team_id != self.team_id && !ch.team_id.is_empty()) {
                    return None;
                }
                let joined = st.is_member(id);
                if self.hide_joined && joined {
                    return None;
                }
                if !q.is_empty() {
                    let hay = format!("{} {} {}", ch.display_name, ch.name, ch.purpose).to_lowercase();
                    if !q.split_whitespace().all(|w| hay.contains(w)) {
                        return None;
                    }
                }
                Some((id.clone(), joined))
            })
            .collect();
        rows.sort_by_key(|(id, _)| st.channels.get(id).map(|c| c.display_name.to_lowercase()).unwrap_or_default());
        rows
    }

    fn move_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.rows(cx).len();
        if n > 0 {
            self.highlight = (self.highlight as isize + delta).rem_euclid(n as isize) as usize;
            cx.notify();
        }
    }

    /// ↵: join (if needed) and open the highlighted channel.
    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if let Some((id, joined)) = rows.get(self.highlight).cloned() {
            self.open(id, joined, window, cx);
        }
    }

    fn open(&mut self, id: String, joined: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.joining.is_some() {
            return;
        }
        if joined {
            window.close_dialog(cx);
            (self.on_open)(&id, window, cx);
            return;
        }
        self.joining = Some(id.clone());
        cx.notify();
        let task = self.session.update(cx, |s, cx| s.join_channel(&id, cx));
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.joining = None;
                match result {
                    Ok(()) => {
                        let open = this.on_open.clone();
                        handle
                            .update(cx, |_, window, cx| {
                                window.close_dialog(cx);
                                open(&id, window, cx);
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

impl Render for Browse {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        self.highlight = self.highlight.min(rows.len().saturating_sub(1));
        let mut list = v_flex().id("browse-list").h(px(360.)).overflow_y_scroll().gap(px(2.));
        for (i, (id, joined)) in rows.iter().cloned().enumerate() {
            let st = &self.session.read(cx).state;
            let Some(ch) = st.channels.get(&id) else { continue };
            let name: SharedString = ch.display_name.clone().into();
            let purpose: SharedString = ch.purpose.lines().next().unwrap_or("").to_string().into();
            let hi = i == self.highlight;
            let joining = self.joining.as_deref() == Some(id.as_str());
            let id2 = id.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("browse-{id}")))
                    .gap_3()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(hi, |el| el.bg(color(palette::SELECTED)))
                    .when(!hi, |el| el.hover(|s| s.bg(color(palette::HOVER))))
                    .child(ui::channel_icon(ChannelType::Open, px(16.)).text_color(color(palette::MUTED)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_color(color(palette::TEXT)).child(name))
                            .when(!purpose.is_empty(), |el| {
                                el.child(div().truncate().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(purpose))
                            }),
                    )
                    .child(if joined {
                        div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child("Joined").into_any_element()
                    } else {
                        Button::new(SharedString::from(format!("join-{id}")))
                            .label(if joining { "Joining…" } else { "Join" })
                            .small()
                            .primary()
                            .disabled(joining)
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open(id.clone(), false, window, cx);
                                }
                            }))
                            .into_any_element()
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.open(id2.clone(), joined, window, cx))),
            );
        }
        if rows.is_empty() {
            list = list.child(div().p_2().child(muted(if self.loading {
                "Loading channels…"
            } else if self.query.read(cx).value().trim().is_empty() {
                "No public channels in this team yet."
            } else {
                "No channel matches."
            })));
        }
        let hide = self.hide_joined;
        let on_create = self.on_create.clone();
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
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
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.query)))
                    .child(
                        Button::new("browse-hide-joined")
                            .label(if hide { "Show joined" } else { "Hide joined" })
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hide_joined = !this.hide_joined;
                                this.highlight = 0;
                                cx.notify();
                            })),
                    ),
            )
            .child(list)
            .children(error_line(&self.error))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child("↑↓ choose · ↵ join or open · esc close"))
                    .child(div().flex_1())
                    .when_some(on_create, |el, create| {
                        el.child(Button::new("browse-create").label("Create channel…").ghost().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            create(window, cx);
                        }))
                    }),
            )
    }
}
