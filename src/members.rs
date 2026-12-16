//! Right panel: conversation info and member list (DESIGN.md §4 layout).
use crate::rail::ico;
use std::collections::HashSet;

use crate::session::{ImageKey, Presence, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};

#[derive(Clone, Debug, PartialEq)]
pub enum MembersEvent {
    OpenUser(String),
    Close,
}
impl EventEmitter<MembersEvent> for MembersPanel {}

pub struct MembersPanel {
    session: Entity<Session>,
    channel_id: String,
    members: Vec<String>,
    member_set: HashSet<String>,
    /// Sorted rows (section headers and people), rebuilt when members or users change, not
    /// per frame; rendered through a virtual list, so a 2 000-member channel builds only the
    /// rows on screen.
    rows: Vec<MemberRow>,
    scroll: UniformListScrollHandle,
    loading: bool,
    _task: Task<()>,
    _sub: Subscription,
}

#[derive(Clone)]
enum MemberRow {
    Header(SharedString),
    Person { id: String, label: SharedString, presence: Presence, bot: bool },
}

/// Fixed height of every list row (headers included), as the virtual list needs.
const ROW_H: f32 = 31.;

impl MembersPanel {
    pub fn new(session: Entity<Session>, channel_id: String, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&session, |this, _, ev: &SessionEvent, cx| match ev {
            // Presence and profile changes of people in this list (empty = preferences).
            SessionEvent::Users(ids) if ids.is_empty() || ids.iter().any(|id| this.member_set.contains(id)) => {
                this.rebuild_rows(cx);
                cx.notify();
            }
            SessionEvent::Sidebar => {
                this.rebuild_rows(cx);
                cx.notify();
            }
            // Only avatars of people listed here.
            SessionEvent::Image(ImageKey::Avatar(id)) if this.member_set.contains(id) => cx.notify(),
            _ => {}
        });
        let fetch = session.update(cx, |s, cx| s.channel_members(&channel_id, cx));
        let s2 = session.clone();
        let task = cx.spawn(async move |this, cx| {
            let ids = fetch.await.unwrap_or_default();
            s2.update(cx, |s, cx| s.ensure_users(&ids, cx));
            this.update(cx, |this, cx| {
                this.member_set = ids.iter().cloned().collect();
                this.members = ids;
                this.loading = false;
                this.rebuild_rows(cx);
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            channel_id,
            members: Vec::new(),
            member_set: HashSet::new(),
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            loading: true,
            _task: task,
            _sub: sub,
        }
    }

    fn rebuild_rows(&mut self, cx: &App) {
        let st = &self.session.read(cx).state;
        let mut people: Vec<(String, SharedString, String, Presence, bool)> = self
            .members
            .iter()
            .filter(|id| st.user(id).is_none_or(|u| u.delete_at == 0))
            .map(|id| {
                let name = st.display_name(id);
                let key = name.to_lowercase();
                (id.clone(), SharedString::from(name), key, st.presence(id), st.user(id).is_some_and(|u| u.is_bot))
            })
            .collect();
        people.sort_by(|a, b| (a.3 == Presence::Offline, &a.2).cmp(&(b.3 == Presence::Offline, &b.2)));
        let online = people.iter().filter(|p| p.3 != Presence::Offline).count();
        let mut rows = Vec::with_capacity(people.len() + 2);
        if online > 0 {
            rows.push(MemberRow::Header(format!("Online — {online}").into()));
        }
        let mut offline_header = false;
        for (id, label, _, presence, bot) in people {
            if presence == Presence::Offline && !offline_header {
                offline_header = true;
                rows.push(MemberRow::Header(format!("Offline — {}", self.members.len().saturating_sub(online)).into()));
            }
            rows.push(MemberRow::Person { id, label, presence, bot });
        }
        self.rows = rows;
    }

    fn render_member(&self, ix: usize, id: &str, label: SharedString, presence: Presence, bot: bool, cx: &mut Context<Self>) -> AnyElement {
        let uid = id.to_string();
        h_flex()
            .id(("member", ix))
            .h(px(ROW_H - 1.))
            .mb(px(1.))
            .mx(px(6.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(metrics::UI_FONT))
            .text_color(color(palette::MUTED_2))
            .when(presence == Presence::Offline, |el| el.opacity(0.55))
            .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
            .child(ui::avatar_on(&self.session, id, px(22.), true, color(palette::SIDEBAR), cx))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(bot, |el| el.child(ui::bot_tag()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(MembersEvent::OpenUser(uid.clone()))))
            .context_menu({
                let (weak, session, uid) = (cx.entity().downgrade(), self.session.clone(), id.to_string());
                move |menu: PopupMenu, _, cx| {
                    let open = uid.clone();
                    let weak = weak.clone();
                    let menu = ui::menu::style(menu).item(ui::menu::item("View Profile", "user").on_click(move |_, _, cx| {
                        weak.update(cx, |_, cx| cx.emit(MembersEvent::OpenUser(open.clone()))).ok();
                    }));
                    if uid == session.read(cx).state.me {
                        return menu;
                    }
                    crate::dialogs::nickname_menu_items(menu.separator(), &session, &uid, cx)
                }
            })
            .into_any_element()
    }
}

impl Render for MembersPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, purpose, header): (SharedString, String, String) = {
            let st = &self.session.read(cx).state;
            let ch = st.channels.get(&self.channel_id);
            (
                st.channel_name(&self.channel_id).into(),
                ch.map(|c| rustymatter_markdown::plain_text(&c.purpose)).unwrap_or_default(),
                ch.map(|c| rustymatter_markdown::plain_text(&c.header)).unwrap_or_default(),
            )
        };
        let list = uniform_list(
            "members-rows",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|ix| match this.rows[ix].clone() {
                        MemberRow::Header(label) => div()
                            .h(px(ROW_H))
                            .flex()
                            .items_end()
                            .pb(px(4.))
                            .child(ui::section_header(label).px(px(14.)))
                            .into_any_element(),
                        MemberRow::Person { id, label, presence, bot } => this.render_member(ix, &id, label, presence, bot, cx),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .pb(px(10.));
        let info = |label: &'static str, text: String| {
            v_flex()
                .px(px(14.))
                .pt(px(10.))
                .gap(px(2.))
                .child(ui::section_header(label))
                .child(div().text_size(px(12.5)).text_color(color(palette::MUTED_2)).child(SharedString::from(text)))
        };
        v_flex()
            .size_full()
            .bg(color(palette::SIDEBAR))
            .child(
                h_flex()
                    .h(px(metrics::HEADER_H))
                    .flex_none()
                    .px(px(14.))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(name))
                    .child(ui::icon_button("members-close", ico("x"), "Close (esc)").on_click(cx.listener(|_, _, _, cx| cx.emit(MembersEvent::Close)))),
            )
            .when(!purpose.is_empty(), |el| el.child(info("Purpose", purpose)))
            .when(!header.is_empty(), |el| el.child(info("Header", header)))
            .when(self.loading, |el| el.child(div().px(px(14.)).pt(px(12.)).text_size(px(12.)).text_color(color(palette::PLACEHOLDER)).child("Loading members…")))
            .child(div().id("members-list").relative().flex_1().min_h_0().flex().flex_col().child(list).vertical_scrollbar(&self.scroll))
    }
}
