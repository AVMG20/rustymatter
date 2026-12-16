//! Drafts view (main area): every unsent draft, newest first; click opens it, × deletes it.
//! Emits `DraftsEvent::Open{channel_id, root_id}` (DESIGN.md §3.4).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;

use crate::conversation::plain_preview;
use crate::session::{DraftKey, Id, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon, time};

#[derive(Clone, Debug, PartialEq)]
pub enum DraftsEvent {
    /// `root_id` is "" for a channel draft.
    Open { channel_id: Id, root_id: Id },
}

pub struct DraftsView {
    session: Entity<Session>,
    scroll: ScrollHandle,
    _sub: Subscription,
}

impl EventEmitter<DraftsEvent> for DraftsView {}

impl DraftsView {
    pub fn new(session: Entity<Session>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
            if matches!(event, SessionEvent::Drafts | SessionEvent::Sidebar | SessionEvent::Users(_) | SessionEvent::Upload { .. }) {
                cx.notify();
            }
        });
        Self { session, scroll: ScrollHandle::new(), _sub: sub }
    }
}

impl Render for DraftsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<(DraftKey, String, String, i64, usize, Option<String>)> = {
            let state = &self.session.read(cx).state;
            state
                .draft_list()
                .into_iter()
                .map(|(key, draft)| {
                    let kind = state.channels.get(&key.channel_id).map(|c| c.kind).unwrap_or_default();
                    let name = state.channel_name(&key.channel_id);
                    let place = match (kind.is_dm_or_gm(), key.root_id.is_empty()) {
                        (true, true) => name,
                        (false, true) => format!("#{name}"),
                        (true, false) => format!("Thread with {name}"),
                        (false, false) => format!("Thread in #{name}"),
                    };
                    let peer = state.dm_peer_id(&key.channel_id).map(str::to_string);
                    (key.clone(), place, plain_preview(&draft.text, 240), draft.updated_at, draft.files.len(), peer)
                })
                .collect()
        };
        let mut list = div().id("drafts-list").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).py(px(8.));
        if rows.is_empty() {
            list = list.child(ui::empty_state(Ic::Pencil, "No drafts", "Messages you start but don't send are kept here, per channel and thread."));
        }
        for (ix, (key, place, preview, at, files, peer)) in rows.into_iter().enumerate() {
            let leading = match peer {
                Some(peer) => ui::avatar(&self.session, &peer, px(28.), true, cx),
                None => div().size(px(28.)).rounded(px(6.)).bg(color(palette::HOVER)).flex().items_center().justify_center().child(icon(if key.root_id.is_empty() { Ic::Hash } else { Ic::Thread }).with_size(px(14.)).text_color(color(palette::MUTED))).into_any_element(),
            };
            let (open_key, delete_key) = (key.clone(), key.clone());
            list = list.child(
                div()
                    .id(("draft", ix))
                    .group("draft")
                    .mx(px(12.))
                    .mb(px(6.))
                    .p(px(12.))
                    .flex()
                    .gap(px(12.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color(palette::BORDER))
                    .bg(color(palette::SIDEBAR))
                    .cursor_pointer()
                    .hover(|s| s.border_color(color(palette::SELECTED)))
                    .child(leading)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(metrics::UI_FONT - 1.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).truncate().child(SharedString::from(place)))
                                    .child(div().text_color(color(palette::MUTED)).text_size(px(metrics::SMALL_FONT)).child(SharedString::from(time::relative(at)))),
                            )
                            .child(div().text_size(px(metrics::UI_FONT)).line_height(px(18.)).text_color(color(palette::MUTED_2)).line_clamp(3).child(SharedString::from(preview)))
                            .when(files > 0, |d| d.child(div().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::LINK)).child(SharedString::from(format!("📎 {files} attachment{}", if files == 1 { "" } else { "s" }))))),
                    )
                    .child(
                        div().invisible().group_hover("draft", |s| s.visible()).child(
                            ui::icon_button(("draft-delete", ix), Ic::Trash, "Delete draft").on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let (key, session, weak) = (delete_key.clone(), this.session.clone(), cx.weak_entity());
                                crate::dialogs::confirm(
                                    "Delete this draft?",
                                    "The unsent text and attachments are deleted. This can't be undone.",
                                    "Delete draft",
                                    true,
                                    move |_, cx| {
                                        session.update(cx, |s, cx| s.set_draft(key.clone(), None, cx));
                                        weak.update(cx, |_, cx| cx.notify()).ok();
                                    },
                                    window,
                                    cx,
                                );
                            })),
                        ),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(DraftsEvent::Open { channel_id: open_key.channel_id.clone(), root_id: open_key.root_id.clone() }))),
            );
        }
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
                    .px(px(16.))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .child(div().text_size(px(metrics::MESSAGE_FONT - 1.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child("Drafts")),
            )
            .child(list)
    }
}
