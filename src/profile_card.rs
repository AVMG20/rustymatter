//! Profiles, Discord-style. Two views share one header (coloured banner, large avatar with its
//! status dot, names, status and custom status):
//! - [`ProfilePanel`]: anyone's profile in the right panel slot, opened by clicking a name or an
//!   avatar (messages, members list, DM header info button);
//! - [`MeCard`]: the signed-in account's card, a popover over the rail avatar, with the status
//!   choices, custom status, Edit profile, Settings and Sign out.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable as _, h_flex, v_flex};
use rustymatter_markdown::emoji;

use crate::rail::ico;
use crate::session::{CustomStatus, Id, Presence, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, time};

const BANNER_H: f32 = 60.;
const AVATAR: f32 = 80.;

/// What the header and the panel show of a user, copied out of the store.
struct Facts {
    name: String,
    username: String,
    nickname: String,
    position: String,
    email: String,
    presence: Presence,
    custom: Option<CustomStatus>,
    timezone: Option<String>,
    bot: bool,
    bot_description: String,
    is_me: bool,
    /// The server-side name when `name` is a local nickname (only this device shows it).
    real_name: Option<String>,
}

fn facts(session: &Entity<Session>, user_id: &str, cx: &App) -> Facts {
    let state = &session.read(cx).state;
    let user = state.user(user_id);
    let text = |f: fn(&mm_api::models::User) -> &String| user.map(|u| f(u).clone()).unwrap_or_default();
    Facts {
        name: state.display_name(user_id),
        username: text(|u| &u.username),
        nickname: text(|u| &u.nickname),
        position: text(|u| &u.position),
        email: text(|u| &u.email),
        presence: state.presence(user_id),
        custom: state.custom_status(user_id),
        timezone: user.and_then(|u| u.timezone_name().map(str::to_string)),
        bot: user.is_some_and(|u| u.is_bot),
        bot_description: text(|u| &u.bot_description),
        is_me: user_id == state.me,
        real_name: state.local_nickname(user_id).and(user).map(|u| state.real_name(u)),
    }
}

pub fn presence_label(p: Presence) -> &'static str {
    match p {
        Presence::Online => "Online",
        Presence::Away => "Away",
        Presence::Dnd => "Do not disturb",
        Presence::Offline => "Offline",
    }
}

/// "😀 In a meeting" of a custom status.
fn custom_text(cs: &CustomStatus) -> String {
    let glyph = emoji::by_name(&cs.emoji).map(|e| e.unicode).unwrap_or("");
    format!("{glyph} {}", cs.text).trim().to_string()
}

/// "until 5:00 PM" (today) / "until 18 Dec" for a custom status that clears itself.
fn custom_expiry(cs: &CustomStatus, now: i64) -> Option<String> {
    if cs.expires_at.is_empty() || cs.expires_at.starts_with("0001-") {
        return None;
    }
    let at = cs.expires_at.parse::<jiff::Timestamp>().ok()?.as_millisecond();
    Some(until_label(at, now))
}

/// "until 5:00 PM" today, "until 18 Dec 9:00 AM" on another day.
fn until_label(at: i64, now: i64) -> String {
    if time::same_day(at, now) { format!("until {}", time::clock(at)) } else { format!("until {} {}", time::short(at), time::clock(at)) }
}

/// "4:36 PM local time" in the user's time zone.
fn local_time(zone: &str, now: i64) -> Option<String> {
    let tz = jiff::tz::TimeZone::get(zone).ok()?;
    let there = jiff::Timestamp::from_millisecond(now).ok()?.to_zoned(tz);
    let fmt = if time::clock24() { "%H:%M" } else { "%-I:%M %p" };
    Some(format!("{} local time", there.strftime(fmt)))
}

/// Banner, avatar overlapping it, names, status and custom status. `surface` is the background
/// the card sits on (the avatar ring and status dot ring use it).
fn profile_header(session: &Entity<Session>, user_id: &str, f: &Facts, surface: Hsla, cx: &mut App) -> Div {
    let me = session.read(cx).state.me.clone();
    let dnd_end_ms = session.read(cx).state.my_dnd_end_time * 1000;
    let dnd_until = (user_id == me && f.presence == Presence::Dnd && dnd_end_ms > 0).then(|| until_label(dnd_end_ms, time::now_ms()));
    let banner = crate::theme::user_color(user_id, &me);
    let handle = match &f.real_name {
        // A local nickname is the main name: the real name and @username under it say who it is.
        Some(real) if *real != f.username => format!("{real} · @{}", f.username),
        Some(_) => format!("@{}", f.username),
        None if f.nickname.is_empty() || f.nickname == f.name => format!("@{}", f.username),
        None => format!("@{} · {}", f.username, f.nickname),
    };
    let custom = f.custom.as_ref().map(|cs| (custom_text(cs), custom_expiry(cs, time::now_ms())));
    let org = session.read(cx).state.user(user_id).and_then(|u| ui::org_badge(u, cx));
    v_flex()
        .w_full()
        .child(div().h(px(BANNER_H)).w_full().flex_none().bg(banner))
        .child(
            div().px(px(14.)).mt(px(-(AVATAR / 2. + 4.))).child(
                div()
                    .size(px(AVATAR + 8.))
                    .rounded_full()
                    .bg(surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::avatar_on(session, user_id, px(AVATAR), true, surface, cx)),
            ),
        )
        .child(
            v_flex()
                .px(px(16.))
                .pt(px(6.))
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .min_w_0()
                        .child(div().min_w_0().truncate().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(SharedString::from(f.name.clone())))
                        .children(org)
                        .when(f.bot, |el| el.child(ui::bot_tag())),
                )
                .child(div().text_size(px(metrics::UI_FONT)).text_color(color(palette::MUTED_2)).child(SharedString::from(handle)))
                .child(
                    h_flex()
                        .pt(px(6.))
                        .gap(px(6.))
                        .text_size(px(metrics::UI_FONT - 0.5))
                        .text_color(color(palette::MUTED_2))
                        .child(div().size(px(8.)).flex_none().rounded_full().bg(ui::presence_color(f.presence)))
                        .child(presence_label(f.presence))
                        // My own timed Do not disturb says when it ends (the server tells only me).
                        .when_some(dnd_until, |el, until| el.child(div().text_color(color(palette::MUTED)).child(SharedString::from(until)))),
                )
                .when_some(custom, |el, (text, expiry)| {
                    el.child(
                        h_flex()
                            .gap(px(6.))
                            .text_size(px(metrics::UI_FONT - 0.5))
                            .text_color(color(palette::TEXT))
                            .child(div().min_w_0().truncate().child(SharedString::from(text)))
                            .when_some(expiry, |el, e| el.child(div().flex_none().text_color(color(palette::MUTED)).child(SharedString::from(e)))),
                    )
                }),
        )
}

fn section(label: &'static str, value: String) -> Div {
    v_flex()
        .px(px(16.))
        .gap(px(2.))
        .child(ui::section_header(label).px_0())
        .child(div().text_size(px(metrics::UI_FONT - 0.5)).text_color(color(palette::TEXT)).child(SharedString::from(value)))
}

// ---- profile panel ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum ProfileEvent {
    /// Open (creating if needed) the DM with this user.
    Message(Id),
    CompareKeys(Id),
    EditProfile,
    /// "←": back to the members list the profile was opened from.
    Back,
    Close,
}

impl EventEmitter<ProfileEvent> for ProfilePanel {}

/// Anyone's profile in the right panel.
pub struct ProfilePanel {
    session: Entity<Session>,
    user_id: Id,
    /// Opened from the members list: show "←" back to it.
    back: bool,
    _sub: Subscription,
}

impl ProfilePanel {
    pub fn new(session: Entity<Session>, user_id: Id, back: bool, cx: &mut Context<Self>) -> Self {
        session.update(cx, |s, cx| s.ensure_users(std::slice::from_ref(&user_id), cx));
        let sub = cx.subscribe(&session, |_, _, ev: &SessionEvent, cx| match ev {
            SessionEvent::Users(_) | SessionEvent::Image(_) => cx.notify(),
            _ => {}
        });
        Self { session, user_id, back, _sub: sub }
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn has_back(&self) -> bool {
        self.back
    }
}

impl Render for ProfilePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = facts(&self.session, &self.user_id, cx);
        let surface = color(palette::SIDEBAR);
        let header = profile_header(&self.session, &self.user_id, &f, surface, cx);
        let has_e2ee = crate::conversation::encryption_control(cx).is_some() && !f.is_me && !f.bot;
        let local = f.timezone.as_deref().and_then(|z| local_time(z, time::now_ms()));
        let (msg, keys, copy) = (self.user_id.clone(), self.user_id.clone(), f.username.clone());
        let actions = h_flex()
            .px(px(16.))
            .gap(px(6.))
            .flex_wrap()
            .when(!f.is_me, |el| {
                el.child(Button::new("profile-message").primary().small().label("Message").on_click(cx.listener(move |_, _, _, cx| cx.emit(ProfileEvent::Message(msg.clone())))))
            })
            .when(f.is_me, |el| el.child(Button::new("profile-edit").primary().small().label("Edit profile").on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::EditProfile)))))
            .child(Button::new("profile-copy").ghost().small().label("Copy @username").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(format!("@{copy}")));
                ui::toast_info("Copied username", cx);
            }))
            .when(!f.is_me, |el| {
                let (s, uid) = (self.session.clone(), self.user_id.clone());
                el.child(
                    Button::new("profile-nickname")
                        .ghost()
                        .small()
                        .label(if f.real_name.is_some() { "Change nickname" } else { "Set nickname" })
                        .tooltip("Only you can see this nickname")
                        .on_click(move |_, window, cx| crate::dialogs::open_set_nickname(&s, &uid, window, cx)),
                )
                .when(f.real_name.is_some(), |el| {
                    let (s, uid) = (self.session.clone(), self.user_id.clone());
                    el.child(
                        Button::new("profile-nickname-remove")
                            .ghost()
                            .small()
                            .label("Remove nickname")
                            .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set_local_nickname(&uid, "", cx))),
                    )
                })
            })
            .when(has_e2ee, |el| {
                el.child(Button::new("profile-keys").ghost().small().label("Compare keys").on_click(cx.listener(move |_, _, _, cx| cx.emit(ProfileEvent::CompareKeys(keys.clone())))))
            });
        let back = self.back;
        v_flex()
            .size_full()
            .bg(surface)
            .child(
                h_flex()
                    .h(px(metrics::HEADER_H))
                    .flex_none()
                    .px(px(10.))
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .when(back, |el| el.child(ui::icon_button("profile-back", ico("arrow-left"), "Back to members (esc)").on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::Back)))))
                    .child(div().flex_1().min_w_0().pl(px(if back { 2. } else { 4. })).truncate().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child("Profile"))
                    .child(ui::icon_button("profile-close", ico("x"), "Close").on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::Close)))),
            )
            .child(
                v_flex()
                    .id("profile-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .gap(px(14.))
                    .pb(px(16.))
                    .child(header)
                    .child(actions)
                    .child(div().mx(px(16.)).h(px(1.)).flex_none().bg(color(palette::BORDER)))
                    .when(!f.position.is_empty(), |el| el.child(section("Position", f.position.clone())))
                    .when(!f.bot_description.is_empty(), |el| el.child(section("About", f.bot_description.clone())))
                    .when(!f.email.is_empty(), |el| el.child(section("Email", f.email.clone())))
                    .when_some(local, |el, t| el.child(section("Local time", t))),
            )
    }
}

// ---- my profile card -------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum MeCardEvent {
    Close,
    CustomStatus,
    EditProfile,
    Settings,
    SignOut,
}

impl EventEmitter<MeCardEvent> for MeCard {}

/// The signed-in account's card over the rail avatar.
pub struct MeCard {
    session: Entity<Session>,
    focus: FocusHandle,
    /// "Do not disturb" expanded to its durations.
    dnd_open: bool,
    _sub: Subscription,
}

impl MeCard {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&session, |_, _, ev: &SessionEvent, cx| match ev {
            SessionEvent::Users(_) | SessionEvent::Image(_) => cx.notify(),
            _ => {}
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { session, focus, dnd_open: false, _sub: sub }
    }
}

fn menu_row(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(32.))
        .mx(px(6.))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(metrics::UI_FONT))
        .text_color(color(palette::TEXT))
        .hover(|s| s.bg(color(palette::HOVER)))
}

fn separator() -> Div {
    div().mx(px(12.)).my(px(4.)).h(px(1.)).flex_none().bg(color(palette::BORDER))
}

impl Render for MeCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = self.session.read(cx).state.me.clone();
        let f = facts(&self.session, &me, cx);
        let surface = color(palette::POPOVER);
        let header = profile_header(&self.session, &me, &f, surface, cx);
        let check = |on: bool| div().w(px(14.)).flex_none().when(on, |el| el.child(ico("check").with_size(px(14.)).text_color(color(palette::TEXT))));

        let mut status = v_flex().py(px(4.));
        let choices = crate::dialogs::status_choices();
        let mut dnd_shown = false;
        for (ix, (presence, label)) in choices.into_iter().enumerate() {
            if presence == Presence::Dnd {
                if !dnd_shown {
                    dnd_shown = true;
                    let open = self.dnd_open;
                    status = status.child(
                        menu_row("me-dnd")
                            .child(check(f.presence == Presence::Dnd))
                            .child(ui::status_dot(Presence::Dnd, px(10.), surface))
                            .child(div().flex_1().child("Do not disturb"))
                            .child(ico(if open { "chevron-down" } else { "chevron-right" }).with_size(px(14.)).text_color(color(palette::MUTED)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dnd_open = !this.dnd_open;
                                cx.notify();
                            })),
                    );
                }
                if self.dnd_open {
                    let short = label.trim_start_matches("Do not disturb · ");
                    status = status.child(
                        menu_row(("me-dnd-for", ix))
                            .pl(px(58.))
                            .text_color(color(palette::MUTED_2))
                            .child(SharedString::from(short.to_string()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::dialogs::apply_status_choice(&this.session, ix, cx);
                                cx.emit(MeCardEvent::Close);
                            })),
                    );
                }
                continue;
            }
            status = status.child(
                menu_row(("me-status", ix))
                    .child(check(f.presence == presence))
                    .child(ui::status_dot(presence, px(10.), surface))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::dialogs::apply_status_choice(&this.session, ix, cx);
                        cx.emit(MeCardEvent::Close);
                    })),
            );
        }

        let custom = match &f.custom {
            Some(cs) => menu_row("me-custom")
                .child(div().flex_1().min_w_0().truncate().child(SharedString::from(custom_text(cs))))
                .child(
                    Button::new("me-custom-clear").ghost().xsmall().label("Clear").on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.session.update(cx, |s, cx| s.set_custom_status(None, cx));
                    })),
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::CustomStatus))),
            None => menu_row("me-custom")
                .text_color(color(palette::MUTED_2))
                .child(ico("smile").with_size(px(15.)))
                .child("Set a custom status")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::CustomStatus))),
        };

        v_flex()
            .id("me-card")
            .key_context("MeCard")
            .track_focus(&self.focus)
            .w(px(300.))
            .pb(px(6.))
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(surface)
            .shadow_lg()
            .occlude()
            // Esc is the shell's Dismiss binding; the focused card handles it first.
            .on_action(cx.listener(|_, _: &crate::actions::Dismiss, _, cx| cx.emit(MeCardEvent::Close)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::Close)))
            .child(header)
            .child(div().h(px(8.)))
            .child(separator())
            .child(status)
            .child(separator())
            .child(custom)
            .child(separator())
            .child(menu_row("me-edit").child(ico("pencil").with_size(px(15.)).text_color(color(palette::MUTED))).child("Edit profile…").on_click(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::EditProfile))))
            .child(menu_row("me-settings").child(ico("settings").with_size(px(15.)).text_color(color(palette::MUTED))).child("Settings…").on_click(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::Settings))))
            .child(separator())
            .child(
                menu_row("me-signout")
                    .text_color(color(palette::DANGER))
                    .child(ico("log-out").with_size(px(15.)))
                    .child("Sign out…")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(MeCardEvent::SignOut))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{custom_expiry, local_time};
    use crate::session::CustomStatus;

    #[test]
    fn custom_status_expiry() {
        let cs = |at: &str| CustomStatus { emoji: "calendar".into(), text: "In a meeting".into(), duration: "one_hour".into(), expires_at: at.into() };
        let now = jiff::Timestamp::from_second(1_797_343_351).unwrap().as_millisecond();
        assert_eq!(custom_expiry(&cs(""), now), None);
        assert_eq!(custom_expiry(&cs("0001-01-01T00:00:00Z"), now), None);
        assert!(custom_expiry(&cs("2026-12-15T15:00:00Z"), now).is_some_and(|s| s.starts_with("until ")));
    }

    #[test]
    fn local_time_reads_like_a_clock() {
        let t = local_time("Europe/Amsterdam", 1_797_343_351_000).unwrap();
        assert!(t.ends_with(" local time"), "{t}");
        assert_eq!(local_time("Not/AZone", 0), None);
    }
}
