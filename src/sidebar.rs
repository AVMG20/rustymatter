//! Channel sidebar (DESIGN.md §5.3).
use crate::rail::ico;
use crate::session::{ChannelType, Connection, NotifyLevel, Session, SessionEvent, SidebarFilter, SidebarSection};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use crate::ui::menu;
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable as _, h_flex, v_flex};

#[derive(Clone, Debug, PartialEq)]
pub enum SidebarEvent {
    Channel(String),
    Threads,
    Drafts,
    NewDm,
    Browse,
    CreateChannel,
    ChannelInfo(String),
    ChannelSettings(String),
    AddMembers(String),
    NewGroup,
    /// Team menu of the sidebar header.
    Invite,
    CopyInviteLink,
    LeaveTeam,
    MarkAllRead,
}
impl EventEmitter<SidebarEvent> for Sidebar {}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum ActiveItem {
    #[default]
    None,
    Channel(String),
    Threads,
    Drafts,
}

#[derive(Clone)]
struct DraggedChannel {
    id: String,
    name: SharedString,
}
impl Render for DraggedChannel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(metrics::ROW_H))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .bg(color(palette::SELECTED))
            .border_1()
            .border_color(color(palette::BORDER))
            .text_size(px(metrics::UI_FONT))
            .text_color(color(palette::TEXT))
            .child(self.name.clone())
    }
}

/// Everything a row needs, snapshotted from the state so rendering holds no borrow.
struct Row {
    id: String,
    kind: ChannelType,
    name: SharedString,
    peer: Option<String>,
    gm_count: usize,
    unread: bool,
    mentions: u32,
    muted: bool,
    draft: bool,
    /// A call is going on.
    call: bool,
    status_emoji: Option<SharedString>,
    /// Second line for DM/GM rows (custom status text, member count).
    subtitle: Option<SharedString>,
}

pub struct Sidebar {
    session: Option<Entity<Session>>,
    team: Option<String>,
    active: ActiveItem,
    unreads_only: bool,
    _sub: Option<Subscription>,
}

impl Sidebar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        if let Some(calls) = crate::calls::calls(cx) {
            cx.observe(&calls, |_, _, cx| cx.notify()).detach();
        }
        Self { session: None, team: None, active: ActiveItem::None, unreads_only: false, _sub: None }
    }

    pub fn set_context(&mut self, session: Option<Entity<Session>>, team: Option<String>, cx: &mut Context<Self>) {
        self._sub = session.as_ref().map(|s| {
            cx.subscribe(s, |_, _, ev: &SessionEvent, cx| match ev {
                SessionEvent::Sidebar | SessionEvent::Connection | SessionEvent::Drafts | SessionEvent::Users(_) | SessionEvent::Image(_) => cx.notify(),
                SessionEvent::Threads { .. } => cx.notify(),
                _ => {}
            })
        });
        self.session = session;
        self.team = team;
        cx.notify();
    }

    pub fn set_active(&mut self, active: ActiveItem, cx: &mut Context<Self>) {
        if self.active != active {
            self.active = active;
            cx.notify();
        }
    }

    fn sections(&self, cx: &App) -> Vec<SidebarSection> {
        let Some(session) = &self.session else { return Vec::new() };
        let st = &session.read(cx).state;
        let active_channel = match &self.active {
            ActiveItem::Channel(id) => Some(id.clone()),
            _ => None,
        };
        let sections = st.sidebar(
            self.team.as_deref(),
            SidebarFilter { unreads_only: self.unreads_only, unreads_first: st.prefs.unreads_on_top(), active_channel },
        );
        // Discord split: a team shows only its channels; Home (no team) shows only people (DMs/GMs).
        let home = self.team.is_none();
        sections
            .into_iter()
            .filter_map(|mut sec| {
                sec.rows.retain(|id| st.channels.get(id).is_some_and(|c| c.kind.is_dm_or_gm() == home));
                let keep = if home { sec.category.kind == "direct_messages" || !sec.rows.is_empty() } else { sec.category.kind != "direct_messages" };
                keep.then_some(sec)
            })
            .collect()
    }

    /// Channels in display order (for ⌥↑/⌥↓ navigation).
    pub fn visible_channels(&self, cx: &App) -> Vec<String> {
        self.sections(cx).into_iter().flat_map(|s| s.rows).collect()
    }

    fn row_data(&self, id: &str, cx: &App) -> Option<Row> {
        let st = &self.session.as_ref()?.read(cx).state;
        let ch = st.channels.get(id)?;
        let unread = st.unread(id);
        let peer = st.dm_peer_id(id).map(str::to_string);
        let custom = peer.as_deref().and_then(|p| st.custom_status(p));
        let status_emoji = custom.as_ref().and_then(|cs| rustymatter_markdown::emoji::by_name(&cs.emoji).map(|e| SharedString::from(e.unicode)));
        let gm_count = if ch.kind == ChannelType::Group { st.gm_members(id).len() + 1 } else { 0 };
        let subtitle = match ch.kind {
            ChannelType::Group => Some(SharedString::from(format!("{gm_count} members"))),
            ChannelType::Direct => custom.filter(|cs| !cs.text.is_empty()).map(|cs| SharedString::from(cs.text)),
            _ => None,
        };
        Some(Row {
            id: id.to_string(),
            kind: ch.kind,
            name: st.channel_name(id).into(),
            gm_count,
            subtitle,
            peer,
            unread: unread.is_unread,
            mentions: unread.mentions,
            muted: unread.muted,
            draft: st.has_draft(id),
            call: crate::calls::calls(cx).zip(self.session.as_ref()).is_some_and(|(c, s)| c.read(cx).call(s, id, cx).is_some()),
            status_emoji,
        })
    }

    fn render_row(&self, row: Row, category: &crate::session::SidebarCategory, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.clone().expect("rows only render with a session");
        let active = self.active == ActiveItem::Channel(row.id.clone());
        let icon: AnyElement = match (&row.kind, &row.peer) {
            (ChannelType::Direct, Some(peer)) => ui::avatar_on(&session, peer, px(32.), true, color(palette::SIDEBAR), cx),
            (ChannelType::Group, _) => ui::group_avatar(&session, &row.id, px(32.), color(palette::SIDEBAR), cx),
            (kind, _) => ui::channel_icon(*kind, px(18.)).into_any_element(),
        };
        let fav = category.kind == "favorites";
        let (id, id_drop, cat_id) = (row.id.clone(), row.id.clone(), category.id.clone());
        let (s_menu, s_drop) = (session.clone(), session.clone());
        let weak = cx.entity().downgrade();
        let (muted, kind, unread) = (row.muted, row.kind, row.unread || row.mentions > 0);
        let link = {
            let st = &session.read(cx).state;
            st.channels.get(&row.id).map(|ch| {
                let team = st.team(st.channel_team(&row.id)).map(|t| t.name.clone()).unwrap_or_default();
                format!("{}/{}/channels/{}", st.server.url, team, ch.name)
            })
        };
        h_flex()
            .id(SharedString::from(format!("ch-{}", row.id)))
            .group("ch-row")
            .relative()
            .h(px(if kind.is_dm_or_gm() { metrics::DM_ROW_H } else { metrics::ROW_H }))
            .mx(px(8.))
            .px(px(8.))
            .gap(px(10.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(metrics::UI_FONT))
            .text_color(color(if row.unread || active { palette::TEXT } else { palette::MUTED_2 }))
            .when(row.unread, |el| el.font_weight(FontWeight::SEMIBOLD))
            .when(row.muted, |el| el.opacity(0.5))
            .when(active, |el| el.bg(color(palette::SELECTED)))
            .when(!active, |el| el.hover(|s| s.bg(color(palette::HOVER))))
            .when(row.unread && !active, |el| {
                el.child(div().absolute().left(px(-8.)).top(px(if kind.is_dm_or_gm() { 18. } else { 13. })).w(px(4.)).h(px(8.)).rounded_r(px(2.)).bg(color(palette::TEXT)))
            })
            .child(div().w(px(if kind.is_dm_or_gm() { 32. } else { 20. })).flex().flex_none().justify_center().child(icon))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(row.name.clone()))
                    .when_some(row.subtitle.clone(), |el, sub| {
                        el.child(div().truncate().text_size(px(metrics::SMALL_FONT)).font_weight(FontWeight::NORMAL).text_color(color(palette::MUTED)).child(sub))
                    }),
            )
            .when_some(row.status_emoji.clone(), |el, e| el.child(div().flex_none().text_size(px(14.)).child(e)))
            .when(row.call, |el| el.child(ico("phone").with_size(px(13.)).text_color(color(palette::ONLINE))))
            .when(row.draft && !active, |el| el.child(ico("pencil").with_size(px(12.)).text_color(color(palette::MUTED))))
            .when(row.mentions > 0, |el| el.child(ui::unread_badge(row.mentions, true)))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::Channel(id.clone()))))
            .on_drag(DraggedChannel { id: row.id.clone(), name: row.name.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DraggedChannel>(|s, _, _, _| s.border_t_2().border_color(color(palette::ACCENT)))
            .on_drop(move |d: &DraggedChannel, _, cx| {
                if d.id != id_drop {
                    s_drop.update(cx, |s, cx| s.move_channel(&d.id, &cat_id, index, cx));
                }
            })
            .context_menu(move |menu: PopupMenu, _, cx| {
                let id = row.id.clone();
                let on = |item: PopupMenuItem, f: Box<dyn Fn(&mut Session, &str, &mut Context<Session>)>| {
                    let (s, id) = (s_menu.clone(), id.clone());
                    item.on_click(move |_, _, cx| s.update(cx, |s, cx| f(s, &id, cx)))
                };
                // The current notification level carries the check mark.
                let current = s_menu.read(cx).notify_level(&id);
                let notify = |label: &'static str, level: NotifyLevel| {
                    let (s, id) = (s_menu.clone(), id.clone());
                    let icon = match level {
                        NotifyLevel::All => "bell",
                        NotifyLevel::Mention => "at-sign",
                        NotifyLevel::None => "ban",
                        NotifyLevel::Default => "settings",
                    };
                    menu::choice_icon(label, icon, current == level).on_click(move |_, _, cx| s.update(cx, |s, cx| s.set_notify_level(&id, level, cx)))
                };
                let private = matches!(kind, ChannelType::Direct | ChannelType::Group);
                let (weak_info, id_info, link) = (weak.clone(), id.clone(), link.clone());
                let (weak_set, id_set, weak_add, id_add) = (weak.clone(), id.clone(), weak.clone(), id.clone());
                let mut menu = menu::style(menu);
                // Nothing to mark read: the item is left out rather than shown disabled.
                if unread {
                    menu = menu.item(on(menu::item("Mark as Read", "check-check"), Box::new(|s, id, cx| s.mark_read(id, cx)))).separator();
                }
                let mut menu = menu
                    .item(on(menu::item(if fav { "Remove from Favorites" } else { "Add to Favorites" }, if fav { "star-off" } else { "star" }), Box::new(move |s, id, cx| s.set_favorite(id, !fav, cx))))
                    .item(on(menu::item(if muted { "Unmute" } else { "Mute" }, if muted { "bell" } else { "bell-off" }), Box::new(move |s, id, cx| s.set_muted(id, !muted, cx))))
                    .separator()
                    .item(menu::section("Notify me about"))
                    .item(notify("All New Messages", NotifyLevel::All))
                    .item(notify("Mentions Only", NotifyLevel::Mention))
                    .item(notify("Nothing", NotifyLevel::None))
                    .item(notify("Account Default", NotifyLevel::Default))
                    .separator()
                    .item(menu::item(if private { "Conversation Info" } else { "Channel Info" }, "info").on_click(move |_, _, cx| {
                        weak_info.update(cx, |_, cx| cx.emit(SidebarEvent::ChannelInfo(id_info.clone()))).ok();
                    }))
                    .item(menu::item(if private { "Conversation Settings…" } else { "Channel Settings…" }, "settings").on_click(move |_, _, cx| {
                        weak_set.update(cx, |_, cx| cx.emit(SidebarEvent::ChannelSettings(id_set.clone()))).ok();
                    }))
                    .item(menu::item(if private { "Add People…" } else { "Add Members…" }, "user-plus").on_click(move |_, _, cx| {
                        weak_add.update(cx, |_, cx| cx.emit(SidebarEvent::AddMembers(id_add.clone()))).ok();
                    }));
                // Local nickname of a 1:1 DM peer (not for notes-to-self).
                if let Some(peer) = row.peer.as_deref().filter(|p| kind == ChannelType::Direct && *p != s_menu.read(cx).state.me) {
                    menu = crate::dialogs::nickname_menu_items(menu.separator(), &s_menu, peer, cx);
                }
                if let Some(link) = link.filter(|_| !private) {
                    menu = menu.item(menu::item("Copy Link", "link").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))));
                }
                menu.separator().item(if private {
                    // Only hides it from the sidebar (history stays, it comes back with the next
                    // message): not destructive, so neither red nor confirmed.
                    on(menu::item("Close Conversation", "x"), Box::new(|s, id, cx| s.close_dm(id, cx)))
                } else {
                    let (s, id) = (s_menu.clone(), id.clone());
                    menu::danger("Leave Channel…", "log-out").on_click(move |_, window, cx| crate::dialogs::open_leave_channel(&s, &id, window, cx))
                })
            })
            .into_any_element()
    }

    fn fixed_row(&self, id: &'static str, icon: &str, label: &'static str, active: bool, count: u32, mention: bool) -> Stateful<Div> {
        h_flex()
            .id(id)
            .h(px(metrics::ROW_H))
            .mx(px(6.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(metrics::UI_FONT))
            .text_color(color(if active { palette::TEXT } else { palette::MUTED_2 }))
            .when(active, |el| el.bg(color(palette::SELECTED)))
            .when(!active, |el| el.hover(|s| s.bg(color(palette::HOVER))))
            .child(div().w(px(20.)).flex().flex_none().justify_center().child(ico(icon).with_size(px(18.))))
            .child(div().flex_1().child(label))
            .when(count > 0, |el| el.child(ui::unread_badge(count, mention)))
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().bg(color(palette::SIDEBAR)).text_color(color(palette::TEXT));
        let Some(session) = self.session.clone() else { return base };
        let (title, host, connection, threads, drafts, crt): (SharedString, SharedString, Connection, (u32, u32), u32, bool) = {
            let st = &session.read(cx).state;
            let title = match self.team.as_deref().and_then(|t| st.team(t)) {
                Some(t) => t.display_name.clone(),
                None => "Direct messages".to_string(),
            };
            let threads = self
                .team
                .as_ref()
                .and_then(|t| st.followed_threads.get(t))
                .map(|l| (l.total_unread_threads as u32, l.total_unread_mentions as u32))
                .unwrap_or((0, 0));
            (title.into(), st.server.host().to_string().into(), st.connection, threads, st.draft_list().len() as u32, st.crt_enabled())
        };
        let sections = self.sections(cx);
        let team_id = self.team.clone();

        let mut list = v_flex().id("sidebar-list").flex_1().min_h_0().pb(px(8.)).overflow_y_scrollbar();
        let mut body = v_flex().gap(px(1.));
        if self.team.is_some() || crt {
            body = body.child(
                self.fixed_row("row-threads", "messages-square", "Threads", self.active == ActiveItem::Threads, if threads.1 > 0 { threads.1 } else { threads.0 }, threads.1 > 0)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Threads))),
            );
        }
        // Always shown, so the list doesn't jump when the first draft appears.
        body = body.child(
            self.fixed_row("row-drafts", "square-pen", "Drafts", self.active == ActiveItem::Drafts, drafts, false)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Drafts))),
        );
        let mut first_section = true;
        for section in sections {
            let cat = section.category.clone();
            if section.rows.is_empty() && cat.kind == "favorites" {
                continue;
            }
            let collapsed = cat.collapsed;
            let (s_toggle, s_drop, s_menu) = (session.clone(), session.clone(), session.clone());
            let (cat_id, cat_id_drop, cat_team) = (cat.id.clone(), cat.id.clone(), cat.team_id.clone());
            let (cat_menu, weak) = (cat.clone(), cx.entity().downgrade());
            let is_dm = cat.kind == "direct_messages";
            // "+" on Direct messages opens the New message dialog (one or more people).
            let plus_event = if is_dm { SidebarEvent::NewGroup } else { SidebarEvent::Browse };
            // Tighter gap between the fixed rows (Threads, Drafts) and the first section.
            let top_gap = if std::mem::take(&mut first_section) { 6. } else { 14. };
            body = body.child(
                h_flex()
                    .id(SharedString::from(format!("cat-{}", cat.id)))
                    .group("cat")
                    .h(px(28.))
                    .mt(px(top_gap))
                    .mx(px(6.))
                    .px(px(8.))
                    .gap(px(4.))
                    .text_size(px(metrics::SMALL_FONT))
                    .text_color(color(palette::MUTED))
                    // Direct Messages is not collapsible: no chevron, the header does nothing.
                    .when(!is_dm, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.text_color(color(palette::MUTED_2)))
                            .child(ico(if collapsed { "chevron-right" } else { "chevron-down" }).with_size(px(12.)))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(SharedString::from(cat.display_name.clone())))
                    .child(
                        div().opacity(0.).group_hover("cat", |s| s.opacity(1.)).child(
                            ui::icon_button(SharedString::from(format!("cat-add-{}", cat.id)), ico("plus"), crate::actions::label(if is_dm { "New direct message (⌘N)" } else { "Browse or create channels (⇧⌘N)" }))
                                .size(px(18.))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(plus_event.clone())
                                })),
                        ),
                    )
                    .when(!is_dm, |el| el.on_click(move |_, _, cx| s_toggle.update(cx, |s, cx| s.set_category_collapsed(&cat_team, &cat_id, !collapsed, cx))))
                    .drag_over::<DraggedChannel>(|s, _, _, _| s.bg(color(palette::HOVER)))
                    .on_drop(move |d: &DraggedChannel, _, cx| s_drop.update(cx, |s, cx| s.move_channel(&d.id, &cat_id_drop, 0, cx)))
                    .context_menu(move |menu: PopupMenu, _, _| {
                        let c = cat_menu.clone();
                        let sort = |label: &'static str, mode: &'static str| {
                            let (s, c) = (s_menu.clone(), c.clone());
                            menu::choice(label, c.sorting == mode || (mode == "alpha" && c.sorting.is_empty() && c.kind != "direct_messages")).on_click(
                                move |_, _, cx| s.update(cx, |s, cx| s.set_category_sorting(&c.team_id, &c.id, mode, cx)),
                            )
                        };
                        let (s1, c1, s2, c2, w) = (s_menu.clone(), c.clone(), s_menu.clone(), c.clone(), weak.clone());
                        let mut menu = menu::style(menu)
                            .item(menu::section("Sort"))
                            .item(sort("Alphabetically", "alpha"))
                            .item(sort("Recent Activity", "recent"))
                            .item(sort("Manually", "manual"))
                            .separator()
                            .item(menu::item(if c.muted { "Unmute Category" } else { "Mute Category" }, if c.muted { "bell" } else { "bell-off" }).on_click(move |_, _, cx| {
                                s1.update(cx, |s, cx| s.set_category_muted(&c1.team_id, &c1.id, !c1.muted, cx))
                            }))
                            .item(menu::item("Create Channel…", "circle-plus").on_click(move |_, _, cx| {
                                w.update(cx, |_, cx| cx.emit(SidebarEvent::CreateChannel)).ok();
                            }));
                        if c.kind == "custom" {
                            menu = menu.separator().item(
                                menu::danger("Delete Category…", "trash-2").on_click(move |_, window, cx| {
                                    let (s, c) = (s2.clone(), c2.clone());
                                    crate::dialogs::confirm(
                                        format!("Delete the category {}?", c.display_name),
                                        "Its channels move back to Channels. Nobody leaves anything, and only your sidebar changes.",
                                        "Delete category",
                                        true,
                                        move |_, cx| s.update(cx, |s, cx| s.delete_category(&c.team_id, &c.id, cx)),
                                        window,
                                        cx,
                                    )
                                }),
                            );
                        }
                        menu
                    }),
            );
            for (ix, id) in section.rows.iter().enumerate() {
                if let Some(row) = self.row_data(id, cx) {
                    body = body.child(self.render_row(row, &cat, ix, cx));
                }
            }
        }
        list = list.child(body);

        let unreads_only = self.unreads_only;
        let header = h_flex()
            .h(px(metrics::HEADER_H))
            .flex_none()
            .px(px(14.))
            .gap(px(6.))
            .border_b_1()
            .border_color(color(palette::BORDER))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().truncate().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(host)),
            )
            .child(
                ui::icon_button("sb-unreads", ico("filter"), if unreads_only { "Show all channels" } else { "Show unread channels only" })
                    .when(unreads_only, |el| el.text_color(color(palette::ACCENT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.unreads_only = !this.unreads_only;
                        cx.notify();
                    })),
            )
            .when(team_id.is_some(), |el| {
                el.child(ui::icon_button("sb-browse", ico("compass"), crate::actions::label("Browse channels (⇧⌘N)")).on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Browse))))
            })
            // One "new message" button: the New message dialog takes one person (a DM) or more
            // (a group message). ⌘N stays the quick keyboard picker.
            .child(ui::icon_button("sb-new-dm", ico("square-pen"), "New message").on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::NewGroup))));
        // Discord-like server menu: right-click (or the chevron) on the team name.
        let header = match team_id.is_some() {
            false => header.into_any_element(),
            true => {
                let weak = cx.entity().downgrade();
                let team_menu = move |menu: PopupMenu| {
                    let emit = |item: PopupMenuItem, ev: SidebarEvent| {
                        let weak = weak.clone();
                        item.on_click(move |_, _, cx| {
                            weak.update(cx, |_, cx| cx.emit(ev.clone())).ok();
                        })
                    };
                    menu::style(menu)
                        .item(emit(menu::item("Invite People…", "user-plus"), SidebarEvent::Invite))
                        .item(emit(menu::item("Copy Invite Link", "link"), SidebarEvent::CopyInviteLink))
                        .separator()
                        .item(emit(menu::item("Create Channel…", "circle-plus"), SidebarEvent::CreateChannel))
                        .item(emit(menu::item("Browse Channels…", "compass"), SidebarEvent::Browse))
                        .item(emit(menu::item("Mark All as Read", "check-check"), SidebarEvent::MarkAllRead))
                        .separator()
                        .item(emit(menu::danger("Leave Team…", "log-out"), SidebarEvent::LeaveTeam))
                };
                let menu2 = team_menu.clone();
                header.id("sb-header").context_menu(move |menu, _, _| team_menu(menu)).child(
                    gpui_component::button::Button::new("sb-team-menu")
                        .ghost()
                        .small()
                        .icon(ico("chevron-down"))
                        .tooltip("Team menu")
                        .dropdown_menu(move |menu, _, _| menu2(menu)),
                )
                .into_any_element()
            }
        };

        let status_line: Option<(SharedString, bool)> = match connection {
            Connection::Online => None,
            Connection::Connecting => Some(("Connecting…".into(), false)),
            Connection::Reconnecting { attempt, .. } => Some((format!("Reconnecting (attempt {attempt})…").into(), true)),
            Connection::Offline => Some(("Offline".into(), true)),
            Connection::AuthExpired => Some(("Signed out — sign in again".into(), false)),
        };
        let s_retry = session.clone();
        base.child(header).child(list).when_some(status_line, |el, (text, retry)| {
            el.child(
                h_flex()
                    .h(px(28.))
                    .flex_none()
                    .px(px(14.))
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(color(palette::BORDER))
                    .text_size(px(metrics::SMALL_FONT))
                    .text_color(color(palette::WARNING))
                    .child(ico("wifi-off").with_size(px(12.)))
                    .child(div().flex_1().truncate().child(text))
                    .when(retry, |el| {
                        el.child(
                            div()
                                .id("sb-retry")
                                .cursor_pointer()
                                .text_color(color(palette::LINK))
                                .child("Retry now")
                                .on_click(move |_, _, cx| s_retry.update(cx, |s, cx| s.reconnect(cx))),
                        )
                    }),
            )
        })
    }
}
