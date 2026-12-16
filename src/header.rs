//! Channel header above the conversation (DESIGN.md §4 layout, §5.3).
use crate::rail::ico;
use crate::session::{ChannelType, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Sizable as _, h_flex};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeaderEvent {
    Search,
    Pinned,
    Files,
    Members,
    CompareKeys,
}
impl EventEmitter<HeaderEvent> for Header {}

pub struct Header {
    session: Entity<Session>,
    channel_id: String,
    _subs: Vec<Subscription>,
}

impl Header {
    pub fn new(session: Entity<Session>, channel_id: String, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&session, |_, _, ev: &SessionEvent, cx| match ev {
            SessionEvent::Sidebar | SessionEvent::Users(_) | SessionEvent::Image(_) => cx.notify(),
            _ => {}
        });
        let mut subs = vec![sub];
        // Verifying (or a key change) updates the E2EE registry: redraw the shield.
        if let Some(registry) = crate::e2ee::registry(cx) {
            subs.push(cx.observe(&registry, |_, _, cx| cx.notify()));
        }
        Self { session, channel_id, _subs: subs }
    }
}

impl Render for Header {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.channel_id.clone();
        let (kind, name, detail, peer, members, favorite, muted, e2ee): (ChannelType, SharedString, SharedString, Option<String>, i64, bool, bool, bool) = {
            let st = &self.session.read(cx).state;
            let ch = st.channels.get(&id);
            let kind = ch.map(|c| c.kind).unwrap_or_default();
            let peer = st.dm_peer_id(&id).map(str::to_string);
            let detail = match (kind, &peer) {
                (ChannelType::Direct, Some(p)) => {
                    let presence = st.presence(p).label().to_string();
                    match st.custom_status(p) {
                        Some(cs) if !cs.text.is_empty() => format!("{presence} · {}", cs.text),
                        _ => presence,
                    }
                }
                _ => ch.map(|c| rustymatter_markdown::plain_text(if c.header.is_empty() { &c.purpose } else { &c.header })).unwrap_or_default(),
            };
            let favorite = st.categories.values().flatten().any(|c| c.kind == "favorites" && c.channel_ids.contains(&id));
            let e2ee = peer.as_deref().and_then(|p| st.user(p)).is_some_and(|u| u.props.contains_key(rustymatter_crypto::PROP_ENCRYPTED));
            (kind, st.channel_name(&id).into(), detail.lines().next().unwrap_or("").to_string().into(), peer, st.member_counts.get(&id).copied().unwrap_or(0), favorite, st.is_muted(&id), e2ee)
        };
        let verified = e2ee && peer.as_deref().is_some_and(|p| crate::e2ee::is_verified(&self.session, p, cx));
        let icon: AnyElement = match &peer {
            Some(p) if kind == ChannelType::Direct => ui::avatar(&self.session, p, px(28.), true, cx),
            _ if kind == ChannelType::Group => ui::group_avatar(&self.session, &id, px(28.), color(palette::BG), cx),
            _ => ui::channel_icon(kind, px(20.)).into_any_element(),
        };
        let (s_fav, id_fav) = (self.session.clone(), id.clone());
        let is_channel = matches!(kind, ChannelType::Open | ChannelType::Private);
        h_flex()
            .h(px(metrics::HEADER_H))
            .flex_none()
            .w_full()
            .px(px(14.))
            .gap(px(8.))
            .border_b_1()
            .border_color(color(palette::BORDER))
            .child(
                // In a DM the avatar and name open the other person's profile (like the ⓘ button).
                h_flex()
                    .id("hdr-title")
                    .flex_none()
                    .gap(px(8.))
                    .child(icon)
                    .child(div().flex_none().max_w(px(360.)).truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(name))
                    .when(kind == ChannelType::Direct, |el| el.cursor_pointer().on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Members)))),
            )
            .when(muted, |el| el.child(ico("bell-off").with_size(px(15.)).text_color(color(palette::MUTED))))
            .child(
                ui::icon_button("hdr-fav", ico(if favorite { "star-off" } else { "star" }), if favorite { "Remove from favorites" } else { "Add to favorites" })
                    .when(favorite, |el| el.text_color(color(palette::WARNING)))
                    .on_click(move |_, _, cx| s_fav.update(cx, |s, cx| s.set_favorite(&id_fav, !favorite, cx))),
            )
            .when(is_channel && members > 0, |el| {
                el.child(
                    h_flex()
                        .id("hdr-count")
                        .gap(px(3.))
                        .text_size(px(12.))
                        .text_color(color(palette::MUTED))
                        .cursor_pointer()
                        .child(ico("users").with_size(px(13.)))
                        .child(members.to_string())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Members))),
                )
            })
            .child(div().flex_1().min_w_0().truncate().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::MUTED)).child(detail))
            .when(e2ee, |el| {
                // Yellow until the keys are compared: the server could have swapped them.
                let (icon, tip) = if verified {
                    ("shield-check", "Keys verified · Compare encryption keys")
                } else {
                    ("shield-alert", "Keys not verified yet · Compare encryption keys")
                };
                el.child(
                    ui::icon_button("hdr-keys", ico(icon), tip)
                        .when(!verified, |b| b.text_color(color(palette::WARNING)))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::CompareKeys))),
                )
            })
            .child(ui::icon_button_keys("hdr-search", ico("search"), "Search this conversation", "cmd-f").on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Search))))
            .child(ui::icon_button("hdr-pin", ico("pin"), "Pinned messages").on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Pinned))))
            .child(ui::icon_button("hdr-files", ico("paperclip"), "Files").on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Files))))
            .child(ui::icon_button_keys("hdr-members", ico("info"), if kind == ChannelType::Direct { "Profile" } else { "Info and members" }, "cmd-shift-i").on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::Members))))
    }
}
