//! Public views of the conversation (DESIGN.md §3.4): `ConversationView` (header-less channel:
//! list + typing + composer) and `ThreadPanel` (right panel).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::Sizable as _;

use super::pane::{MessagePane, Scope};
use super::*;
use crate::session::{Id, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic};

pub struct ConversationView {
    pane: Entity<MessagePane>,
    channel_id: Id,
    _sub: Subscription,
}

impl EventEmitter<ConversationEvent> for ConversationView {}

impl ConversationView {
    pub fn new(session: Entity<Session>, channel_id: Id, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pane = cx.new(|cx| MessagePane::new(session, Scope::Channel, channel_id.clone(), String::new(), window, cx));
        let sub = cx.subscribe(&pane, |_, _, event: &ConversationEvent, cx| cx.emit(event.clone()));
        Self { pane, channel_id, _sub: sub }
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }

    /// Scrolls to a post (loading around it when it is not in the timeline) and flashes it.
    pub fn scroll_to_post(&mut self, post_id: &str, highlight: bool, cx: &mut Context<Self>) {
        self.pane.update(cx, |p, cx| p.scroll_to_post(post_id, highlight, cx));
    }

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.update(cx, |p, cx| p.focus_composer(window, cx));
    }

    /// Focus handle of the composer field (the shell focuses it when the channel opens).
    pub fn composer_focus(&self, cx: &App) -> FocusHandle {
        self.pane.read(cx).composer_focus(cx)
    }

    /// The last step of Esc: mark the channel read and jump to the newest message.
    pub fn mark_read_and_jump(&mut self, cx: &mut Context<Self>) {
        self.pane.update(cx, |p, cx| p.jump_to_bottom(true, cx));
    }
}

impl Focusable for ConversationView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer_focus(cx)
    }
}

impl Render for ConversationView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.pane.clone())
    }
}

pub struct ThreadPanel {
    session: Entity<Session>,
    root_id: Id,
    pane: Entity<MessagePane>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ConversationEvent> for ThreadPanel {}

impl ThreadPanel {
    pub fn new(session: Entity<Session>, root_id: Id, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let channel_id = session
            .read(cx)
            .state
            .post(&root_id)
            .map(|e| e.post.channel_id.clone())
            .or_else(|| session.read(cx).state.thread(&root_id).map(|t| t.channel_id.clone()))
            .unwrap_or_default();
        let pane = cx.new(|cx| MessagePane::new(session.clone(), Scope::Thread, channel_id, root_id.clone(), window, cx));
        let subs = vec![
            cx.subscribe(&pane, |_, _, event: &ConversationEvent, cx| cx.emit(event.clone())),
            cx.subscribe(&session, |this: &mut Self, _, event: &SessionEvent, cx| match event {
                SessionEvent::Thread { root_id, .. } if *root_id == this.root_id => cx.notify(),
                SessionEvent::Posts { .. } | SessionEvent::Threads { .. } => cx.notify(),
                _ => {}
            }),
        ];
        Self { session, root_id, pane, _subs: subs }
    }

    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.update(cx, |p, cx| p.focus_composer(window, cx));
    }

    pub fn scroll_to_post(&mut self, post_id: &str, highlight: bool, cx: &mut Context<Self>) {
        self.pane.update(cx, |p, cx| p.scroll_to_post(post_id, highlight, cx));
    }
}

impl Focusable for ThreadPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.pane.read(cx).composer_focus(cx)
    }
}

impl Render for ThreadPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (channel, following, channel_id) = {
            let state = &self.session.read(cx).state;
            let channel_id = state.post(&self.root_id).map(|e| e.post.channel_id.clone()).unwrap_or_default();
            let following = state
                .thread(&self.root_id)
                .map(|t| t.following)
                .or_else(|| state.post(&self.root_id).and_then(|e| e.post.is_following))
                .unwrap_or(false);
            let kind = state.channels.get(&channel_id).map(|c| c.kind).unwrap_or_default();
            let name = state.channel_name(&channel_id);
            let label = if kind.is_dm_or_gm() { name } else { format!("#{name}") };
            (label, following, channel_id)
        };
        let root = self.root_id.clone();
        let jump_root = self.root_id.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(palette::BG))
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
                    .child(ui::icon(Ic::Thread).with_size(px(16.)).text_color(color(palette::MUTED)))
                    .child(div().text_size(px(metrics::MESSAGE_FONT - 1.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child("Thread"))
                    .child(div().min_w_0().truncate().text_size(px(metrics::UI_FONT - 1.)).text_color(color(palette::MUTED)).child(SharedString::from(channel)))
                    .child(div().flex_1())
                    .child(
                        Button::new("thread-follow")
                            .xsmall()
                            .when(following, |b| b.ghost())
                            .when(!following, |b| b.outline())
                            .label(if following { "Following" } else { "Follow" })
                            .tooltip(if following { "Stop following this thread" } else { "Get notified about replies" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let root = root.clone();
                                this.session.update(cx, |s, cx| s.follow_thread(&root, !following, cx));
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::icon_button("thread-jump", Ic::ArrowUp, "Open in channel").on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ConversationEvent::OpenPermalink { channel_id: channel_id.clone(), post_id: jump_root.clone() })
                        })),
                    )
                    .child(ui::icon_button_keys("thread-close", Ic::Close, "Close", "escape").on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationEvent::CloseThread)))),
            )
            .child(div().flex_1().min_h_0().child(self.pane.clone()))
    }
}
