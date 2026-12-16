//! Threads view (main area, DESIGN.md §5.7): followed threads of a team with All | Unread tabs;
//! selecting one opens it beside the list. Emits `ConversationEvent` (forwarded from the thread
//! panel, plus `OpenPermalink` for "Open in channel").
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use mm_api::models::ChannelType;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::Sizable as _;

use crate::conversation::{ConversationEvent, ThreadPanel, affects_lists, plain_preview};
use crate::session::{Id, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, time};

const LIST_W: f32 = 360.;

pub struct ThreadsView {
    session: Entity<Session>,
    team_id: Id,
    unread_only: bool,
    selected: Option<Id>,
    panel: Option<(Entity<ThreadPanel>, Subscription)>,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ConversationEvent> for ThreadsView {}

impl ThreadsView {
    pub fn new(session: Entity<Session>, team_id: Id, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.subscribe(&session, |this: &mut Self, _, event: &SessionEvent, cx| {
            if affects_lists(event) {
                let _ = this;
                cx.notify();
            }
        })];
        let team = team_id.clone();
        session.update(cx, |s, cx| s.load_threads(&team, false, cx));
        Self { session, team_id, unread_only: false, selected: None, panel: None, scroll: ScrollHandle::new(), _subs: subs }
    }

    fn select(&mut self, root_id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(root_id.as_str()) {
            return;
        }
        let panel = cx.new(|cx| ThreadPanel::new(self.session.clone(), root_id.clone(), window, cx));
        let sub = cx.subscribe_in(&panel, window, |this, _, event: &ConversationEvent, _, cx| match event {
            ConversationEvent::CloseThread => {
                this.selected = None;
                this.panel = None;
                cx.notify();
            }
            other => cx.emit(other.clone()),
        });
        panel.update(cx, |p, cx| p.focus_composer(window, cx));
        self.selected = Some(root_id);
        self.panel = Some((panel, sub));
        cx.notify();
    }

    fn set_unread_only(&mut self, unread: bool, cx: &mut Context<Self>) {
        self.unread_only = unread;
        let team = self.team_id.clone();
        self.session.update(cx, |s, cx| s.load_threads(&team, unread, cx));
        cx.notify();
    }

    /// Root ids to list: the server's followed threads (CRT), or threads from the cache I took part in.
    fn roots(&self, cx: &App) -> (Vec<Id>, bool) {
        let state = &self.session.read(cx).state;
        let crt = state.crt_enabled() || state.followed_threads.get(&self.team_id).is_some_and(|l| !l.order.is_empty());
        let mut roots: Vec<Id> = match state.followed_threads.get(&self.team_id) {
            Some(list) if crt => list.order.clone(),
            _ => {
                let mut v: Vec<(&Id, i64)> = state
                    .threads
                    .iter()
                    .filter(|(_, t)| t.participants.iter().any(|p| *p == state.me) || t.following)
                    .filter(|(_, t)| state.channel_team(&t.channel_id) == self.team_id || state.channel_team(&t.channel_id).is_empty())
                    .map(|(id, t)| (id, t.last_reply_at))
                    .collect();
                v.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
                v.into_iter().map(|(id, _)| id.clone()).collect()
            }
        };
        if self.unread_only {
            roots.retain(|id| state.thread(id).is_some_and(|t| t.unread_replies > 0 || t.unread_mentions > 0));
        }
        (roots, crt)
    }

    fn render_row(&self, ix: usize, root_id: &Id, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.clone();
        let (channel, author_id, author, preview, last_reply, replies, unread, mentions, participants, last_text) = {
            let state = &session.read(cx).state;
            let entry = state.post(root_id);
            let thread = state.thread(root_id);
            let channel_id = entry.map(|e| e.post.channel_id.clone()).or_else(|| thread.map(|t| t.channel_id.clone())).unwrap_or_default();
            let kind = state.channels.get(&channel_id).map(|c| c.kind).unwrap_or_default();
            // A 1:1 DM's "channel name" is the other person's name, which usually is the author
            // as well: say what kind of conversation it is instead.
            let channel = match kind {
                ChannelType::Direct => "Direct message".to_string(),
                ChannelType::Group => format!("Group · {}", state.channel_name(&channel_id)),
                _ if channel_id.is_empty() || !state.channels.contains_key(&channel_id) => "Channel".to_string(),
                _ => format!("#{}", state.channel_name(&channel_id)),
            };
            let author_id = entry.map(|e| e.post.user_id.clone()).unwrap_or_default();
            let last_reply_id = thread.and_then(|t| t.order.last()).filter(|id| *id != root_id).cloned();
            let last_text = last_reply_id.and_then(|id| {
                let e = state.post(&id)?;
                Some(format!("{}: {}", state.display_name(&e.post.user_id), plain_preview(e.text(), 120)))
            });
            (
                channel,
                author_id.clone(),
                state.display_name(&author_id),
                entry.map(|e| plain_preview(e.text(), 200)).unwrap_or_else(|| "Loading…".into()),
                thread.map(|t| t.last_reply_at).or(entry.map(|e| e.post.last_reply_at)).unwrap_or(0),
                thread.map(|t| t.reply_count).or(entry.map(|e| e.post.reply_count)).unwrap_or(0),
                thread.is_some_and(|t| t.unread_replies > 0),
                thread.map(|t| t.unread_mentions).unwrap_or(0).max(0) as u32,
                thread.map(|t| t.participants.iter().take(4).cloned().collect::<Vec<_>>()).unwrap_or_default(),
                last_text,
            )
        };
        let selected = self.selected.as_deref() == Some(root_id.as_str());
        let avatar = ui::avatar_on(&session, &author_id, px(28.), false, color(palette::SIDEBAR), cx);
        let faces: Vec<AnyElement> = participants.iter().map(|p| ui::avatar_on(&session, p, px(16.), false, color(palette::SIDEBAR), cx)).collect();
        let id = root_id.clone();
        div()
            .id(("thread-row", ix))
            .relative()
            .flex()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(palette::BORDER))
            .cursor_pointer()
            .when(selected, |d| d.bg(color(palette::SELECTED)))
            .when(!selected, |d| d.hover(|s| s.bg(color(palette::HOVER))))
            .when(unread, |d| d.child(div().absolute().left(px(4.)).top(px(18.)).size(px(6.)).rounded_full().bg(color(palette::TEXT))))
            .child(div().flex_none().pt(px(2.)).child(avatar))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(metrics::SMALL_FONT))
                            .text_color(color(palette::MUTED))
                            .child(div().truncate().child(SharedString::from(channel)))
                            .child(div().flex_1())
                            .when(last_reply > 0, |d| d.child(div().flex_none().child(SharedString::from(time::relative(last_reply)))))
                            .child(ui::unread_badge(mentions, true)),
                    )
                    .child(
                        div()
                            .text_size(px(metrics::UI_FONT))
                            .text_color(color(palette::TEXT))
                            .when(unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(SharedString::from(author)))
                            .child(div().line_clamp(2).text_color(color(palette::MUTED_2)).child(SharedString::from(preview))),
                    )
                    .when_some(last_text, |d, t| d.child(div().truncate().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::MUTED)).child(SharedString::from(t))))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .pt(px(2.))
                            .children(faces)
                            .child(
                                div()
                                    .ml(px(4.))
                                    .text_size(px(metrics::SMALL_FONT + 1.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(palette::LINK))
                                    .child(SharedString::from(if replies == 1 { "1 reply".to_string() } else { format!("{replies} replies") })),
                            ),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(id.clone(), window, cx)))
            .into_any_element()
    }
}

impl Render for ThreadsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (roots, crt) = self.roots(cx);
        let unread_total = {
            let state = &self.session.read(cx).state;
            state.followed_threads.get(&self.team_id).map(|l| l.total_unread_threads).unwrap_or(0)
        };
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
        let mut list = div().id("threads-list").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll);
        if roots.is_empty() {
            let (title, body) = match (crt, self.unread_only) {
                (_, true) => ("No unread threads", "You're all caught up."),
                (true, false) => ("No followed threads yet", "Threads you start, reply to or follow show up here."),
                (false, false) => (
                    "Collapsed reply threads are off",
                    "This server has collapsed reply threads disabled, so there is no followed-threads list. Threads you took part in appear here once they are loaded.",
                ),
            };
            list = list.child(ui::empty_state(Ic::Threads, title, body));
        } else {
            for (ix, id) in roots.iter().enumerate() {
                list = list.child(self.render_row(ix, id, cx));
            }
        }
        let team = self.team_id.clone();
        div()
            .size_full()
            .flex()
            .bg(color(palette::BG))
            .child(
                div()
                    .w(px(LIST_W))
                    .when(self.panel.is_none(), |d| d.flex_1())
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(color(palette::BORDER))
                    .bg(color(palette::SIDEBAR))
                    .child(
                        div()
                            .h(px(metrics::HEADER_H))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(12.))
                            .border_b_1()
                            .border_color(color(palette::BORDER))
                            .child(div().text_size(px(metrics::MESSAGE_FONT - 1.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).mr(px(8.)).child("Threads"))
                            .child(tab("threads-all", "All", !self.unread_only).on_click(cx.listener(|this, _, _, cx| this.set_unread_only(false, cx))))
                            .child(tab("threads-unread", "Unread", self.unread_only).on_click(cx.listener(|this, _, _, cx| this.set_unread_only(true, cx))))
                            .child(div().flex_1())
                            .when(unread_total > 0, |d| {
                                d.child(Button::new("threads-read-all").ghost().xsmall().label("Mark all as read").on_click(cx.listener(move |this, _, _, cx| {
                                    let team = team.clone();
                                    this.session.update(cx, |s, cx| s.mark_all_threads_read(&team, cx));
                                })))
                            }),
                    )
                    .child(list),
            )
            .when_some(self.panel.as_ref(), |d, (panel, _)| d.child(div().flex_1().min_w_0().h_full().child(panel.clone())))
    }
}
