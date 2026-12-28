//! The panel of the call I'm in (bottom of the sidebar) and the card of an incoming call.

use super::{Calls, Phase};
use crate::rail::ico;
use crate::session::{ChannelType, Id, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable as _, h_flex, v_flex};

/// Show the conversation a call is in.
#[derive(Clone)]
pub struct OpenCall {
    pub session: Entity<Session>,
    pub channel_id: Id,
}

/// Redraws for new names and pictures of the sessions a view shows.
fn watch(session: &Entity<Session>, subs: &mut Vec<(EntityId, Subscription)>, cx: &mut Context<impl Render>) {
    if !subs.iter().any(|(id, _)| *id == session.entity_id()) {
        let sub = cx.subscribe(session, |_, _, ev: &SessionEvent, cx| {
            if matches!(ev, SessionEvent::Users(_) | SessionEvent::Image(_)) {
                cx.notify();
            }
        });
        subs.push((session.entity_id(), sub));
    }
}

fn round_button(id: impl Into<ElementId>, icon: &str, tip: &'static str, bg: u32) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(30.))
        .rounded_full()
        .cursor_pointer()
        .bg(color(bg))
        .text_color(gpui::white())
        .hover(|s| s.opacity(0.85))
        .tooltip(ui::tooltip(tip))
        .child(ico(icon).with_size(px(16.)))
}

// ---- my call -----------------------------------------------------------------------------------

pub struct CallBar {
    calls: Entity<Calls>,
    subs: Vec<(EntityId, Subscription)>,
}

impl EventEmitter<OpenCall> for CallBar {}

struct Person {
    session_id: Id,
    user_id: Id,
    name: SharedString,
    unmuted: bool,
    speaking: bool,
}

impl CallBar {
    pub fn new(calls: Entity<Calls>, cx: &mut Context<Self>) -> Self {
        cx.observe(&calls, |_, _, cx| cx.notify()).detach();
        Self { calls, subs: Vec::new() }
    }

    fn person(&self, session: &Entity<Session>, p: &Person, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("call-person-{}", p.session_id)))
            .h(px(28.))
            .flex_none()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(if p.speaking { color(palette::ONLINE) } else { gpui::transparent_black() })
                    .child(ui::avatar_on(session, &p.user_id, px(20.), false, color(palette::SIDEBAR), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(metrics::SMALL_FONT + 0.5))
                    .text_color(color(if p.speaking { palette::TEXT } else { palette::MUTED_2 }))
                    .child(p.name.clone()),
            )
            .when(!p.unmuted, |el| el.child(ico("mic-off").with_size(px(13.)).text_color(color(palette::MUTED))))
            .into_any_element()
    }
}

impl Render for CallBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().w_full().flex_none();
        let calls = self.calls.read(cx);
        let Some(active) = calls.active() else { return base };
        let (session, channel_id, phase, muted) = (active.session.clone(), active.channel_id.clone(), active.phase, active.muted);
        let st = &session.read(cx).state;
        let mut people: Vec<Person> = calls
            .call(&session, &channel_id, cx)
            .map(|c| c.sessions.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|s| {
                let mine = s.session_id == active.session_id;
                Person {
                    session_id: s.session_id.clone(),
                    user_id: s.user_id.clone(),
                    name: st.display_name(&s.user_id).into(),
                    // My own switch answers at once, not after the round trip.
                    unmuted: if mine { !muted } else { s.unmuted },
                    speaking: s.speaking && !(mine && muted),
                }
            })
            .collect();
        people.sort_by_cached_key(|p| (p.name.to_lowercase(), p.session_id.clone()));
        let direct = st.channels.get(&channel_id).is_some_and(|c| c.kind == ChannelType::Direct);
        let (title, tint) = match phase {
            Phase::Connecting => ("Connecting…", palette::WARNING),
            Phase::Reconnecting => ("Reconnecting…", palette::WARNING),
            Phase::Connected if direct && people.len() < 2 => ("Calling…", palette::ONLINE),
            Phase::Connected => ("In call", palette::ONLINE),
        };
        let name: SharedString = st.channel_name(&channel_id).into();
        watch(&session, &mut self.subs, cx);
        let (mute, leave) = (self.calls.clone(), self.calls.clone());
        let open = OpenCall { session: session.clone(), channel_id };
        let rows: Vec<AnyElement> = people.iter().map(|p| self.person(&session, p, cx)).collect();
        base.border_t_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::SIDEBAR))
            .px(px(14.))
            .py(px(8.))
            .gap(px(6.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(ico("phone").with_size(px(16.)).flex_none().text_color(color(tint)))
                    .child(
                        v_flex()
                            .id("call-open")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .child(div().text_size(px(metrics::SMALL_FONT + 0.5)).font_weight(FontWeight::SEMIBOLD).text_color(color(tint)).child(title))
                            .child(div().truncate().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(name))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(open.clone()))),
                    )
                    .child(
                        ui::icon_button("call-mute", ico(if muted { "mic-off" } else { "mic" }), if muted { "Unmute" } else { "Mute" })
                            .size(px(30.))
                            .rounded_full()
                            .bg(color(palette::SELECTED))
                            .text_color(color(if muted { palette::DANGER } else { palette::TEXT }))
                            .on_click(move |_, _, cx| mute.update(cx, |c, cx| c.toggle_mute(cx))),
                    )
                    .child(round_button("call-leave", "phone-off", "Leave call", palette::DANGER).on_click(move |_, _, cx| leave.update(cx, |c, cx| c.leave(cx)))),
            )
            .when(!rows.is_empty(), |el| {
                el.child(div().w_full().max_h(px(28. * 6.)).child(v_flex().id("call-people").size_full().overflow_y_scrollbar().children(rows)))
            })
    }
}

// ---- incoming calls ----------------------------------------------------------------------------

pub struct IncomingCalls {
    calls: Entity<Calls>,
    subs: Vec<(EntityId, Subscription)>,
}

impl EventEmitter<OpenCall> for IncomingCalls {}

impl IncomingCalls {
    pub fn new(calls: Entity<Calls>, cx: &mut Context<Self>) -> Self {
        cx.observe(&calls, |_, _, cx| cx.notify()).detach();
        Self { calls, subs: Vec::new() }
    }
}

impl Render for IncomingCalls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list: Vec<(Entity<Session>, Id, Id, SharedString, SharedString)> = self
            .calls
            .read(cx)
            .incoming()
            .iter()
            .map(|i| {
                let st = &i.session.read(cx).state;
                let group = st.channels.get(&i.channel_id).is_some_and(|c| c.kind == ChannelType::Group);
                let about = if group { format!("Calling {}", st.channel_name(&i.channel_id)) } else { "Incoming call".to_string() };
                (i.session.clone(), i.channel_id.clone(), i.caller_id.clone(), st.display_name(&i.caller_id).into(), about.into())
            })
            .collect();
        let mut cards = v_flex().gap(px(8.));
        for (session, channel_id, caller, name, about) in list {
            watch(&session, &mut self.subs, cx);
            let open = OpenCall { session: session.clone(), channel_id: channel_id.clone() };
            let open_name = open.clone();
            let (accept, decline) = (self.calls.clone(), self.calls.clone());
            let id = |what: &str| SharedString::from(format!("incoming-{what}-{channel_id}"));
            cards = cards.child(
                h_flex()
                    .w(px(320.))
                    .p(px(12.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color(palette::BORDER))
                    .bg(color(palette::POPOVER))
                    .shadow_lg()
                    .occlude()
                    .child(ui::avatar_on(&session, &caller, px(40.), false, color(palette::POPOVER), cx))
                    .child(
                        v_flex()
                            .id(id("open"))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .child(div().truncate().text_size(px(metrics::NAME_FONT)).font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(div().truncate().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(about))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(open_name.clone()))),
                    )
                    .child(round_button(id("decline"), "phone-off", "Decline", palette::DANGER).on_click({
                        let open = open.clone();
                        move |_, _, cx| decline.update(cx, |c, cx| c.decline(&open.session, &open.channel_id, cx))
                    }))
                    .child(round_button(id("accept"), "phone", "Accept", palette::ONLINE).on_click(cx.listener(move |_, _, _, cx| {
                        accept.update(cx, |c, cx| c.accept(&open.session, &open.channel_id, cx));
                        cx.emit(open.clone());
                    }))),
            );
        }
        cards
    }
}
