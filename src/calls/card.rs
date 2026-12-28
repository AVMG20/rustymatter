//! The message of a call in the conversation: a card that follows the call from ringing to its end.

use super::Calls;
use crate::rail::ico;
use crate::session::{Id, Post, Session};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, time};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Sizable as _, h_flex, v_flex};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct CallCard {
    channel_id: Id,
    title: &'static str,
    detail: String,
    /// The call is going on.
    ongoing: bool,
    /// Nobody picked up: shown to the one who was called.
    missed: bool,
    /// …and I'm not in it.
    can_join: bool,
}

impl CallCard {
    /// `None` when `post` isn't the message of a call.
    pub fn new(post: &Post, session: &Entity<Session>, cx: &App) -> Option<Self> {
        if post.kind != mm_api::calls::POST_TYPE {
            return None;
        }
        let calls = super::calls(cx);
        let calls: Option<&Calls> = calls.as_ref().map(|c| c.read(cx));
        let people = calls.and_then(|c| c.call(session, &post.channel_id, cx)).filter(|c| c.post_id == post.id).map(|c| c.sessions.len());
        let inside = calls.is_some_and(|c| c.is_active(session, &post.channel_id));
        Some(Self::describe(post, session.read(cx).state.me == post.user_id, people, inside))
    }

    /// `people` = how many are in the call, if it is still going on.
    fn describe(post: &Post, mine: bool, people: Option<usize>, inside: bool) -> Self {
        let number = |key: &str| post.props.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64;
        let (start, end) = (number("start_at"), number("end_at"));
        let start = if start > 0 { start } else { post.create_at };
        let status = post.props.get("call_status").and_then(Value::as_str).unwrap_or("");
        let started = format!("Started at {}", time::clock(start));
        let (title, detail) = match (status, people) {
            _ if end == 0 && people.is_some_and(|n| n > 1 || status != "calling") => {
                let n = people.unwrap_or(0);
                ("Call in progress", format!("{started} · {n} {}", if n == 1 { "person" } else { "people" }))
            }
            _ if end == 0 && people.is_some() => (if mine { "Calling…" } else { "Incoming call" }, started),
            _ if end == 0 => ("Call", started),
            ("no_answer", _) => (if mine { "No answer" } else { "Missed call" }, format!("At {}", time::clock(start))),
            ("canceled_by_caller", _) => (if mine { "Call canceled" } else { "Missed call" }, format!("At {}", time::clock(start))),
            ("declined", _) => ("Call declined", format!("At {}", time::clock(start))),
            _ => ("Call ended", format!("Ended at {} · Lasted {}", time::clock(end), lasted(end - start))),
        };
        let ongoing = end == 0 && people.is_some();
        Self { channel_id: post.channel_id.clone(), title, detail, ongoing, missed: title == "Missed call", can_join: ongoing && !inside }
    }

    pub fn render(&self, post_id: &str, session: &Entity<Session>) -> AnyElement {
        let (icon, tint) = match (self.ongoing, self.missed) {
            (true, _) => ("phone", palette::ONLINE),
            (_, true) => ("phone-off", palette::DANGER),
            _ => ("phone-off", palette::MUTED),
        };
        let (session, channel_id) = (session.clone(), self.channel_id.clone());
        h_flex()
            .w_full()
            .max_w(px(420.))
            .my(px(2.))
            .p(px(12.))
            .gap(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::SIDEBAR))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(36.))
                    .rounded_full()
                    .bg(color(palette::HOVER))
                    .child(ico(icon).with_size(px(17.)).text_color(color(tint))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(px(metrics::NAME_FONT)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(self.title))
                    .child(div().truncate().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(self.detail.clone())),
            )
            .when(self.can_join, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!("call-card-join-{post_id}")))
                        .flex_none()
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(color(palette::ONLINE))
                        .text_color(gpui::white())
                        .text_size(px(metrics::SMALL_FONT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|s| s.opacity(0.85))
                        .tooltip(ui::tooltip("Join this call"))
                        .child("Join")
                        .on_click(move |_, _, cx| {
                            if let Some(calls) = super::calls(cx) {
                                calls.update(cx, |c, cx| c.accept(&session, &channel_id, cx));
                            }
                        }),
                )
            })
            .into_any_element()
    }
}

fn lasted(ms: i64) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match ms.max(0) / 60_000 {
        0 => "a few seconds".into(),
        m if m < 60 => count(m, "minute"),
        m if m % 60 == 0 => count(m / 60, "hour"),
        m => format!("{} {}", count(m / 60, "hour"), count(m % 60, "minute")),
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: gpui has a `test` attribute of its own.
    use super::{CallCard, lasted};
    use crate::session::Post;

    fn post(props: serde_json::Value) -> Post {
        Post { kind: mm_api::calls::POST_TYPE.into(), create_at: 1_000, props: props.as_object().unwrap().clone(), ..Default::default() }
    }

    #[test]
    fn follows_the_call() {
        let title = |status: &str, end: i64, mine, people| {
            let p = post(serde_json::json!({ "start_at": 1_000, "end_at": end, "call_status": status }));
            let c = CallCard::describe(&p, mine, people, false);
            (c.title, c.can_join)
        };
        assert_eq!(title("calling", 0, true, Some(1)), ("Calling…", true));
        assert_eq!(title("calling", 0, false, Some(1)), ("Incoming call", true));
        assert_eq!(title("calling", 0, false, Some(2)), ("Call in progress", true));
        assert_eq!(title("", 0, true, Some(1)).0, "Call in progress", "a channel's call doesn't ring");
        assert_eq!(title("", 0, true, None), ("Call", false));
        assert_eq!(title("no_answer", 9_000, true, None).0, "No answer");
        assert_eq!(title("no_answer", 9_000, false, None).0, "Missed call");
        assert_eq!(title("declined", 9_000, false, None).0, "Call declined");
        // Older plugins don't send a status.
        assert_eq!(title("", 9_000, false, None), ("Call ended", false));
    }

    #[test]
    fn durations() {
        assert_eq!(lasted(-5), "a few seconds");
        assert_eq!(lasted(59_000), "a few seconds");
        assert_eq!(lasted(60_000), "1 minute");
        assert_eq!(lasted(61 * 60_000), "1 hour 1 minute");
        assert_eq!(lasted(120 * 60_000), "2 hours");
    }
}
