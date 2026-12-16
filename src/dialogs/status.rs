//! "Set status" (online / away / do not disturb for a while / offline) and "Set a custom
//! status" (emoji, text, clear after).

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::{Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use jiff::{Timestamp, ToSpan as _, Zoned};
use rustymatter_markdown::emoji;

use super::{field, footer, input, label};
use crate::session::{CustomStatus, Presence, Session};
use crate::theme::{color, metrics, palette};
use crate::ui;

// ---- presence ------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Online,
    Away,
    /// Do not disturb for this many minutes (0 = until turned off, -1 = until tomorrow 09:00).
    Dnd(i64),
    Offline,
}

const CHOICES: &[(Choice, &str)] = &[
    (Choice::Online, "Online"),
    (Choice::Away, "Away"),
    (Choice::Dnd(30), "Do not disturb · 30 minutes"),
    (Choice::Dnd(60), "Do not disturb · 1 hour"),
    (Choice::Dnd(120), "Do not disturb · 2 hours"),
    (Choice::Dnd(-1), "Do not disturb · until tomorrow 9:00"),
    (Choice::Dnd(0), "Do not disturb · until I turn it off"),
    (Choice::Offline, "Offline"),
];

fn dnd_end_s(minutes: i64) -> i64 {
    let now = Zoned::now();
    if minutes > 0 {
        return now.timestamp().as_second() + minutes * 60;
    }
    let tomorrow = now.date().tomorrow().ok().and_then(|d| d.at(9, 0, 0, 0).to_zoned(now.time_zone().clone()).ok());
    tomorrow.map(|z| z.timestamp().as_second()).unwrap_or_else(|| now.timestamp().as_second() + 12 * 3600)
}

fn apply(session: &Entity<Session>, choice: Choice, cx: &mut App) {
    session.update(cx, |s, cx| match choice {
        Choice::Online => s.set_status(Presence::Online, cx),
        Choice::Away => s.set_status(Presence::Away, cx),
        Choice::Offline => s.set_status(Presence::Offline, cx),
        Choice::Dnd(0) => s.set_status(Presence::Dnd, cx),
        Choice::Dnd(m) => s.set_dnd_until(dnd_end_s(m), cx),
    });
}

/// The picker's choices as (presence, label) for other status menus (the profile card).
pub fn status_choices() -> Vec<(Presence, &'static str)> {
    CHOICES.iter().map(|(c, label)| (choice_presence(*c), *label)).collect()
}

/// Applies the `ix`-th of [`status_choices`].
pub fn apply_status_choice(session: &Entity<Session>, ix: usize, cx: &mut App) {
    if let Some((choice, _)) = CHOICES.get(ix) {
        apply(session, *choice, cx);
    }
}

fn choice_presence(c: Choice) -> Presence {
    match c {
        Choice::Online => Presence::Online,
        Choice::Away => Presence::Away,
        Choice::Dnd(_) => Presence::Dnd,
        Choice::Offline => Presence::Offline,
    }
}

/// Status picker: ↑/↓ and ↵, or click. Includes a link to the custom status dialog.
pub fn open_set_status(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| StatusPicker::new(session.clone(), cx));
    let focus = view.read(cx).focus.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title("Set your status")
            .w(px(380.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| this.choose(this.highlight, window, cx));
                false
            })
            .child(v.clone())
    });
    window.focus(&focus, cx);
}

struct StatusPicker {
    session: Entity<Session>,
    focus: FocusHandle,
    highlight: usize,
    done: bool,
}

impl StatusPicker {
    fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let st = &session.read(cx).state;
        let current = st.presence(&st.me);
        let highlight = CHOICES
            .iter()
            .position(|(c, _)| match (c, current) {
                (Choice::Online, Presence::Online) | (Choice::Away, Presence::Away) | (Choice::Offline, Presence::Offline) => true,
                (Choice::Dnd(0), Presence::Dnd) => true,
                _ => false,
            })
            .unwrap_or(0);
        StatusPicker { session, focus: cx.focus_handle(), highlight, done: false }
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        if let Some((choice, _)) = CHOICES.get(ix) {
            self.done = true;
            apply(&self.session, *choice, cx);
            window.close_dialog(cx);
        }
    }
}

impl Focusable for StatusPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for StatusPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = &self.session.read(cx).state;
        let me = st.me.clone();
        let custom = st.custom_status(&me);
        let dnd_end = (st.presence(&me) == Presence::Dnd).then_some(st.my_dnd_end_time);
        let mut list = v_flex().gap(px(2.));
        for (i, (choice, text)) in CHOICES.iter().enumerate() {
            let presence = match choice {
                Choice::Online => Presence::Online,
                Choice::Away => Presence::Away,
                Choice::Dnd(_) => Presence::Dnd,
                Choice::Offline => Presence::Offline,
            };
            let hi = i == self.highlight;
            list = list.child(
                h_flex()
                    .id(("status-choice", i))
                    .gap_2()
                    .px_2()
                    .h(px(30.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(hi, |el| el.bg(color(palette::SELECTED)))
                    .when(!hi, |el| el.hover(|s| s.bg(color(palette::HOVER))))
                    .child(ui::status_dot(presence, px(10.), color(palette::POPOVER)))
                    .child(div().text_color(color(palette::TEXT)).child(*text))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx))),
            );
        }
        let session = self.session.clone();
        v_flex()
            .key_context("StatusPicker")
            .track_focus(&self.focus)
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let n = CHOICES.len();
                match ev.keystroke.key.as_str() {
                    "up" => this.highlight = (this.highlight + n - 1) % n,
                    "down" => this.highlight = (this.highlight + 1) % n,
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .when_some(dnd_end.filter(|e| *e > 0), |el, end| {
                el.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(format!(
                    "Do not disturb until {}",
                    crate::ui::time::short(end * 1000)
                )))
            })
            .child(list)
            .child(div().h(px(1.)).bg(color(palette::BORDER)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().text_color(color(palette::MUTED_2)).truncate().child(match &custom {
                            Some(cs) => {
                                let e = emoji::by_name(&cs.emoji).map(|e| e.unicode).unwrap_or("");
                                SharedString::from(format!("{e} {}", cs.text).trim().to_string())
                            }
                            None => SharedString::from("No custom status"),
                        }),
                    )
                    .child(Button::new("status-custom").label("Custom status…").small().ghost().on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        open_custom_status(&session, window, cx);
                    })),
            )
    }
}

// ---- custom status -------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
enum Clear {
    Never,
    Minutes30,
    Hour1,
    Hours4,
    Today,
    ThisWeek,
}

const CLEARS: &[(Clear, &str)] = &[
    (Clear::Never, "Don't clear"),
    (Clear::Minutes30, "30 min"),
    (Clear::Hour1, "1 hour"),
    (Clear::Hours4, "4 hours"),
    (Clear::Today, "Today"),
    (Clear::ThisWeek, "This week"),
];

const SUGGESTIONS: &[(&str, &str, Clear)] = &[
    ("calendar", "In a meeting", Clear::Hour1),
    ("hamburger", "Out for lunch", Clear::Minutes30),
    ("sneezing_face", "Out sick", Clear::Today),
    ("house", "Working from home", Clear::Today),
    ("palm_tree", "On vacation", Clear::ThisWeek),
];

const QUICK_EMOJI: &[&str] =
    &["speech_balloon", "calendar", "coffee", "hamburger", "house", "car", "palm_tree", "sneezing_face", "headphones", "computer", "zzz", "tada"];

impl Clear {
    fn duration(self) -> &'static str {
        match self {
            Clear::Never => "",
            Clear::Minutes30 => "thirty_minutes",
            Clear::Hour1 => "one_hour",
            Clear::Hours4 => "four_hours",
            Clear::Today => "today",
            Clear::ThisWeek => "this_week",
        }
    }

    fn expires_at(self) -> String {
        let now = Zoned::now();
        let at: Option<Timestamp> = match self {
            Clear::Never => None,
            Clear::Minutes30 => now.checked_add(30.minutes()).ok().map(|z| z.timestamp()),
            Clear::Hour1 => now.checked_add(1.hour()).ok().map(|z| z.timestamp()),
            Clear::Hours4 => now.checked_add(4.hours()).ok().map(|z| z.timestamp()),
            Clear::Today => now.end_of_day().ok().map(|z| z.timestamp()),
            Clear::ThisWeek => {
                let days_to_sunday = 7 - now.weekday().to_monday_one_offset() as i64;
                now.checked_add(days_to_sunday.days()).ok().and_then(|z| z.end_of_day().ok()).map(|z| z.timestamp())
            }
        };
        at.map(|t| t.round(jiff::Unit::Second).map(|t| t.to_string()).unwrap_or_default()).unwrap_or_default()
    }
}

/// "Clear after" picked last time a status was set (this run), the default for a new status.
/// Starts at "Today", like Mattermost's web app.
static LAST_CLEAR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(Clear::Today as u8);

fn last_clear() -> Clear {
    let v = LAST_CLEAR.load(std::sync::atomic::Ordering::Relaxed);
    CLEARS.iter().map(|(k, _)| *k).find(|k| *k as u8 == v).unwrap_or(Clear::Today)
}

pub fn open_custom_status(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| CustomStatusView::new(session.clone(), window, cx));
    let text = view.read(cx).text.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title("Set a custom status")
            .w(px(480.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| {
                    if !super::typing_in(&[&this.emoji, &this.text], window, cx) {
                        this.save(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    text.update(cx, |i, cx| i.focus(window, cx));
}

struct CustomStatusView {
    session: Entity<Session>,
    emoji: Entity<InputState>,
    text: Entity<InputState>,
    clear: Clear,
    had_status: bool,
    done: bool,
    _subs: Vec<Subscription>,
}

/// The emoji's shortcode from what the user typed: `:coffee:`, `coffee` or `☕`.
fn emoji_name(typed: &str) -> Option<String> {
    let t = typed.trim().trim_matches(':');
    if t.is_empty() {
        return None;
    }
    emoji::by_name(t).or_else(|| emoji::by_unicode(t)).map(|e| e.name.to_string()).or_else(|| {
        // Custom emoji names are accepted as typed.
        t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '+').then(|| t.to_string())
    })
}

impl CustomStatusView {
    fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = {
            let st = &session.read(cx).state;
            st.custom_status(&st.me)
        };
        let shown = current.as_ref().and_then(|c| emoji::by_name(&c.emoji).map(|e| e.unicode.to_string()).or(Some(c.emoji.clone()))).unwrap_or_default();
        let emoji = input(window, cx, "😀 or :smile:", &shown);
        let text = input(window, cx, "What's your status?", current.as_ref().map(|c| c.text.as_str()).unwrap_or(""));
        let clear = current
            .as_ref()
            .and_then(|c| CLEARS.iter().find(|(k, _)| k.duration() == c.duration).map(|(k, _)| *k))
            .unwrap_or_else(last_clear);
        let mut subs = Vec::new();
        for f in [&emoji, &text] {
            subs.push(cx.subscribe_in(f, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.save(window, cx);
                }
            }));
        }
        CustomStatusView { session, emoji, text, clear, had_status: current.is_some(), done: false, _subs: subs }
    }

    fn set_fields(&mut self, emoji_name: &str, text: &str, clear: Clear, window: &mut Window, cx: &mut Context<Self>) {
        let shown = emoji::by_name(emoji_name).map(|e| e.unicode.to_string()).unwrap_or_else(|| format!(":{emoji_name}:"));
        self.emoji.update(cx, |i, cx| i.set_value(shown, window, cx));
        let text = text.to_owned();
        self.text.update(cx, |i, cx| i.set_value(text, window, cx));
        self.clear = clear;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        let text = self.text.read(cx).value().trim().to_string();
        let typed = self.emoji.read(cx).value().to_string();
        if text.is_empty() && typed.trim().is_empty() {
            self.clear_status(window, cx);
            return;
        }
        let status = CustomStatus {
            emoji: emoji_name(&typed).unwrap_or_else(|| "speech_balloon".into()),
            text: text.chars().take(100).collect(),
            duration: self.clear.duration().into(),
            expires_at: self.clear.expires_at(),
        };
        self.done = true;
        LAST_CLEAR.store(self.clear as u8, std::sync::atomic::Ordering::Relaxed);
        self.session.update(cx, |s, cx| s.set_custom_status(Some(status), cx));
        window.close_dialog(cx);
    }

    fn clear_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        self.session.update(cx, |s, cx| s.set_custom_status(None, cx));
        window.close_dialog(cx);
    }
}

impl Render for CustomStatusView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.clear;
        let quick = h_flex().flex_wrap().gap_1().children(QUICK_EMOJI.iter().enumerate().filter_map(|(i, name)| {
            let e = emoji::by_name(name)?;
            Some(
                div()
                    .id(("quick-emoji", i))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(17.))
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .tooltip(ui::tooltip(format!(":{name}:")))
                    .child(e.unicode)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let unicode = e.unicode.to_string();
                        this.emoji.update(cx, |i, cx| i.set_value(unicode, window, cx));
                    })),
            )
        }));
        let suggestions = v_flex().gap(px(2.)).children(SUGGESTIONS.iter().enumerate().map(|(i, (name, text, clear))| {
            let e = emoji::by_name(name).map(|e| e.unicode).unwrap_or("");
            let when = CLEARS.iter().find(|(k, _)| k == clear).map(|(_, l)| *l).unwrap_or("");
            h_flex()
                .id(("suggestion", i))
                .gap_2()
                .px_2()
                .h(px(30.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(color(palette::HOVER)))
                .child(div().w(px(20.)).child(e))
                .child(div().text_color(color(palette::TEXT)).child(*text))
                .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(format!("· {}", when.to_lowercase())))
                .on_click(cx.listener(move |this, _, window, cx| this.set_fields(name, text, *clear, window, cx)))
        }));
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .on_action(|_: &Escape, window, cx| window.close_dialog(cx))
            .child(h_flex().gap_2().items_end().child(div().w(px(110.)).child(field("Emoji", &self.emoji, None))).child(div().flex_1().child(field("Status", &self.text, None))))
            .child(quick)
            .child(v_flex().gap_1().child(label("Suggestions")).child(suggestions))
            .child(
                v_flex().gap_1().child(label("Clear after")).child(h_flex().flex_wrap().gap_1().children(CLEARS.iter().enumerate().map(|(i, (clear, text))| {
                    let clear = *clear;
                    // The chosen expiry is a filled accent chip, the others ghost: easy to tell apart.
                    Button::new(("clear-after", i))
                        .label(*text)
                        .small()
                        .when(clear == current, |b| b.primary())
                        .when(clear != current, |b| b.ghost())
                        .selected(clear == current)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.clear = clear;
                            cx.notify();
                        }))
                }))),
            )
            .child(
                footer()
                    .when(self.had_status, |el| {
                        el.child(Button::new("custom-clear").label("Clear status").ghost().on_click(cx.listener(|this, _, window, cx| this.clear_status(window, cx))))
                    })
                    .child(div().flex_1())
                    .child(Button::new("custom-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("custom-save").label("Set status").primary().on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))),
            )
    }
}

