//! Server rail (DESIGN.md §5.2): Home + team icons per server, badges, add server, me.
use crate::profile_card::{MeCard, MeCardEvent};
use crate::session::{SessionEvent, Sessions, Unread};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable as _, v_flex};

/// Icon from `assets/icons/<name>.svg`.
pub fn ico(name: &str) -> Icon {
    Icon::empty().path(format!("icons/{name}.svg"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum RailEvent {
    /// Home (DMs) of the session at this index.
    Home(usize),
    Team(usize, String),
    /// An unread DM/GM shown in the rail (session, channel).
    Dm(usize, String),
    AddServer,
    Settings,
    SignOut(usize),
    RemoveServer(usize),
    /// Custom status dialog, profile editor (from the profile card) of the active server.
    CustomStatus,
    EditProfile,
    /// Team menu (session, team).
    Invite(usize, String),
    LeaveTeam(usize, String),
    CopyInviteLink(usize, String),
}

impl EventEmitter<RailEvent> for Rail {}

#[derive(Clone)]
struct DraggedTeam {
    session: usize,
    team_id: String,
    label: SharedString,
}
impl Render for DraggedTeam {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::initials_tile(&self.team_id, &ui::initials(&self.label), px(metrics::RAIL_ICON), px(10.)).opacity(0.85)
    }
}

pub struct Rail {
    active: (usize, Option<String>),
    /// Element whose context menu is open: its tooltip is hidden meanwhile (it drew over the menu).
    menu_for: Option<SharedString>,
    /// My profile card, open over the avatar at the bottom.
    me_card: Option<(Entity<MeCard>, Subscription)>,
    /// When the card last closed: a click on the avatar closes it (click outside) and must not
    /// reopen it on the same click.
    me_card_closed: Option<std::time::Instant>,
    subs: Vec<Subscription>,
    _global: Subscription,
}

impl Rail {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let global = cx.observe_global::<Sessions>(|this, cx| {
            this.resubscribe(cx);
            cx.notify();
        });
        let mut this = Self { active: (0, None), menu_for: None, me_card: None, me_card_closed: None, subs: Vec::new(), _global: global };
        this.resubscribe(cx);
        this
    }

    fn resubscribe(&mut self, cx: &mut Context<Self>) {
        let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
        self.subs = sessions
            .iter()
            .map(|s| {
                cx.subscribe(s, |_, _, ev: &SessionEvent, cx| match ev {
                    SessionEvent::Sidebar | SessionEvent::Connection | SessionEvent::Image(_) | SessionEvent::Users(_) => cx.notify(),
                    _ => {}
                })
            })
            .collect();
    }

    /// Opens / closes my profile card for `session` (the active server's account).
    fn toggle_me_card(&mut self, session: Entity<crate::session::Session>, window: &mut Window, cx: &mut Context<Self>) {
        if self.me_card.take().is_some() || self.me_card_closed.take().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400)) {
            cx.notify();
            return;
        }
        let card = cx.new(|cx| MeCard::new(session, window, cx));
        let sub = cx.subscribe(&card, |this, _, ev: &MeCardEvent, cx| {
            this.me_card = None;
            this.me_card_closed = Some(std::time::Instant::now());
            match ev {
                MeCardEvent::Close => {}
                MeCardEvent::CustomStatus => cx.emit(RailEvent::CustomStatus),
                MeCardEvent::EditProfile => cx.emit(RailEvent::EditProfile),
                MeCardEvent::Settings => cx.emit(RailEvent::Settings),
                MeCardEvent::SignOut => cx.emit(RailEvent::SignOut(usize::MAX)),
            }
            cx.notify();
        });
        self.me_card = Some((card, sub));
        cx.notify();
    }

    pub fn set_active(&mut self, session: usize, team: Option<String>, cx: &mut Context<Self>) {
        if self.active != (session, team.clone()) {
            self.active = (session, team);
            cx.notify();
        }
    }

    /// Call from a `context_menu` builder: hides `key`'s tooltip until the menu closes.
    fn track_menu(weak: &WeakEntity<Self>, key: SharedString, cx: &mut Context<PopupMenu>) {
        weak.update(cx, |this, cx| {
            this.menu_for = Some(key.clone());
            cx.notify();
        })
        .ok();
        let weak = weak.clone();
        cx.on_release(move |_, cx| {
            weak.update(cx, |this, cx| {
                if this.menu_for.as_ref() == Some(&key) {
                    this.menu_for = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn slot(&self, id: ElementId, active: bool, badge: Unread, tip: SharedString, body: AnyElement) -> Stateful<Div> {
        let pill_h = if active { 30. } else if badge.is_unread { 8. } else { 0. };
        let menu_open = self.menu_for.as_ref().is_some_and(|k| ElementId::from(k.clone()) == id);
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .w(px(metrics::RAIL_W))
            .h(px(metrics::RAIL_ICON + 8.))
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(!menu_open, |el| el.tooltip(ui::tooltip(tip)))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px((metrics::RAIL_ICON + 8. - pill_h) / 2.))
                    .w(px(3.))
                    .h(px(pill_h))
                    .rounded_r(px(3.))
                    .bg(color(palette::TEXT)),
            )
            .child(div().relative().size(px(metrics::RAIL_ICON)).child(body).when(badge.mentions > 0, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(-4.))
                        .bottom(px(-3.))
                        .border_2()
                        .border_color(color(palette::TITLEBAR))
                        .rounded_full()
                        .child(ui::unread_badge(badge.mentions, true)),
                )
            }))
    }
}

impl Render for Rail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
        let mut col = v_flex()
            .id("rail")
            .w(px(metrics::RAIL_W))
            .h_full()
            .flex_none()
            .items_center()
            .pt(px(6.))
            .bg(color(palette::TITLEBAR))
            .border_r_1()
            .border_color(color(palette::BORDER));
        let mut scroller = v_flex().id("rail-teams").flex_1().min_h_0().w_full().items_center().overflow_y_scroll();
        // Discord layout: one Home (friends = DMs/GMs) on top, then DMs with unread messages as avatars,
        // a separator, then the servers' teams. DMs never appear between teams.
        let home_six = self.active.0.min(sessions.len().saturating_sub(1));
        let home_active = self.active.1.is_none() && !sessions.is_empty();
        let mut home_badge = Unread::default();
        let mut unread_dms: Vec<(usize, String, i64, Unread, Option<String>, SharedString)> = Vec::new();
        for (six, session) in sessions.iter().enumerate() {
            let st = &session.read(cx).state;
            let b = st.dm_badge();
            home_badge.mentions += b.mentions;
            home_badge.messages += b.messages;
            home_badge.is_unread |= b.is_unread;
            for ch in st.channels.values() {
                if !ch.kind.is_dm_or_gm() || !st.is_member(&ch.id) {
                    continue;
                }
                let u = st.unread(&ch.id);
                if u.is_unread && !u.muted {
                    unread_dms.push((six, ch.id.clone(), ch.last_post_at, u, st.dm_peer_id(&ch.id).map(str::to_string), st.channel_name(&ch.id).into()));
                }
            }
        }
        unread_dms.sort_by_key(|d| std::cmp::Reverse(d.2));
        unread_dms.truncate(6);
        if !sessions.is_empty() {
            let home = div()
                .size(px(metrics::RAIL_ICON))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if home_active { 11. } else { 14. }))
                .bg(color(if home_active { palette::ACCENT } else { palette::HOVER }))
                .text_color(color(if home_active { 0xffffff } else { palette::MUTED_2 }))
                .child(ico("messages-square").with_size(px(21.)));
            scroller = scroller.child(
                self.slot("home".into(), home_active, home_badge, "Direct messages".into(), home.into_any_element())
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(RailEvent::Home(home_six)))),
            );
        }
        for (ix, (six, channel_id, _, badge, peer, name)) in unread_dms.into_iter().enumerate() {
            let Some(session) = sessions.get(six) else { continue };
            let body: AnyElement = match &peer {
                Some(p) => ui::avatar_on(session, p, px(metrics::RAIL_ICON), false, color(palette::TITLEBAR), cx),
                None => ui::group_avatar(session, &channel_id, px(metrics::RAIL_ICON), color(palette::TITLEBAR), cx),
            };
            let badge = Unread { mentions: badge.mentions.max(badge.messages).max(1), ..badge };
            let cid = channel_id.clone();
            scroller = scroller.child(
                self.slot(SharedString::from(format!("dm-{ix}-{channel_id}")).into(), false, Unread { is_unread: false, ..badge }, name, body)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(RailEvent::Dm(six, cid.clone())))),
            );
        }
        if !sessions.is_empty() {
            scroller = scroller.child(div().my(px(4.)).w(px(28.)).h(px(1.)).flex_none().bg(color(palette::BORDER)));
        }
        for (six, session) in sessions.iter().enumerate() {
            let (host, teams): (SharedString, Vec<(String, SharedString, Unread)>) = {
                let st = &session.read(cx).state;
                (
                    st.server.host().to_string().into(),
                    st.teams.iter().map(|t| (t.id.clone(), t.display_name.clone().into(), st.team_badge(&t.id))).collect(),
                )
            };
            if six > 0 {
                scroller = scroller.child(div().my(px(6.)).w(px(28.)).h(px(1.)).flex_none().bg(color(palette::BORDER)));
            }
            let weak = cx.entity().downgrade();
            let order: Vec<String> = teams.iter().map(|t| t.0.clone()).collect();
            for (team_id, name, badge) in teams {
                let active = self.active == (six, Some(team_id.clone()));
                let icon = ui::team_icon(session, &team_id, px(metrics::RAIL_ICON), px(if active { 11. } else { 14. }), cx);
                let (tid, tid2, tid3) = (team_id.clone(), team_id.clone(), team_id.clone());
                let (s1, s2, order2, weak) = (session.clone(), session.clone(), order.clone(), weak.clone());
                let slot_key = SharedString::from(format!("team-{six}-{team_id}"));
                scroller = scroller.child(
                    self.slot(slot_key.clone().into(), active, badge, format!("{name} · {host}").into(), icon)
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(RailEvent::Team(six, tid.clone()))))
                        .on_drag(DraggedTeam { session: six, team_id: team_id.clone(), label: name.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
                        .drag_over::<DraggedTeam>(|s, _, _, _| s.border_t_2().border_color(color(palette::ACCENT)))
                        .on_drop(move |d: &DraggedTeam, _, cx| {
                            if d.session != six || d.team_id == tid3 {
                                return;
                            }
                            let mut order = order2.clone();
                            order.retain(|t| *t != d.team_id);
                            let at = order.iter().position(|t| *t == tid3).unwrap_or(order.len());
                            order.insert(at, d.team_id.clone());
                            s2.update(cx, |s, cx| s.reorder_teams(order, cx));
                        })
                        .context_menu(move |menu: PopupMenu, _, cx| {
                            Self::track_menu(&weak, slot_key.clone(), cx);
                            let (s, t, weak) = (s1.clone(), tid2.clone(), weak.clone());
                            let emit = |item: PopupMenuItem, ev: RailEvent| {
                                let weak = weak.clone();
                                item.on_click(move |_, _, cx| {
                                    weak.update(cx, |_, cx| cx.emit(ev.clone())).ok();
                                })
                            };
                            // Destructive items last, after a separator.
                            ui::menu::style(menu)
                                .item(ui::menu::item("Mark Team as Read", "check-check").on_click(move |_, _, cx| s.update(cx, |s, cx| s.mark_team_read(&t, cx))))
                                .separator()
                                .item(emit(ui::menu::item("Invite People…", "user-plus"), RailEvent::Invite(six, tid2.clone())))
                                .item(emit(ui::menu::item("Copy Invite Link", "link"), RailEvent::CopyInviteLink(six, tid2.clone())))
                                .separator()
                                .item(emit(ui::menu::danger("Sign Out of This Server…", "log-out"), RailEvent::SignOut(six)))
                                .item(emit(ui::menu::danger("Leave Team…", "door-open"), RailEvent::LeaveTeam(six, tid2.clone())))
                                .item(emit(ui::menu::danger("Remove Server…", "trash-2"), RailEvent::RemoveServer(six)))
                        }),
                );
            }
        }
        col = col.child(scroller);
        // bottom: add server, me
        col = col.child(
            div().py(px(6.)).child(
                ui::icon_button("rail-add", ico("plus"), crate::actions::label("Add a server (⇧⌘O)"))
                    .size(px(32.))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RailEvent::AddServer))),
            ),
        );
        if let Some(session) = sessions.get(self.active.0).or(sessions.first()) {
            let me = session.read(cx).state.me.clone();
            let card = self.me_card.as_ref().map(|(c, _)| c.clone());
            let open = card.is_some();
            let s = session.clone();
            col = col.child(
                div()
                    .id("rail-me")
                    .pb(px(10.))
                    .cursor_pointer()
                    .when(!open, |el| el.tooltip(ui::tooltip("Profile and status")))
                    .child(ui::avatar_on(session, &me, px(30.), true, color(palette::TITLEBAR), cx))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_me_card(s.clone(), window, cx)))
                    .when_some(card, |el, card| {
                        // Bottom-left corner next to the avatar, to the right of the rail.
                        el.child(
                            deferred(anchored().anchor(Anchor::BottomLeft).offset(point(px(metrics::RAIL_W - 6.), px(-4.))).snap_to_window_with_margin(px(8.)).child(card))
                                .with_priority(2),
                        )
                    }),
            );
        }
        col
    }
}
