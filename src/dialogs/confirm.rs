//! Confirmations: sign out, remove server, leave team, leave channel, and a generic [`confirm`]
//! that every destructive action uses (see `docs/qa/r7-verified.md` for the list).

use std::rc::Rc;

use gpui::*;
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::v_flex;

use super::{footer, muted};
use crate::session::{Session, Sessions};
use crate::theme::metrics;

/// "Are you sure?" with Cancel and an OK button. ⎋ cancels.
///
/// With `danger` (everything that deletes, leaves, removes, signs out or archives) the OK button
/// is red, Cancel is the first button and so holds the focus, and ↵ cancels too: only a click
/// on the red button goes ahead. Otherwise ↵ confirms.
pub fn confirm(
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    ok_label: impl Into<SharedString>,
    danger: bool,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, message, ok_label) = (title.into(), message.into(), ok_label.into());
    let fired = Rc::new(std::cell::Cell::new(false));
    let on_ok: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |window, cx| {
        if !fired.replace(true) {
            on_ok(window, cx);
        }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let (on_enter, on_click) = (on_ok.clone(), on_ok.clone());
        let ok = Button::new("confirm-ok").label(ok_label.clone()).on_click(move |_, window, cx| {
            window.close_dialog(cx);
            on_click(window, cx);
        });
        let ok = if danger { ok.danger() } else { ok.primary() };
        dialog
            .title(title.clone())
            .w(px(420.))
            .on_ok(move |_, window, cx| {
                if !danger {
                    on_enter(window, cx);
                }
                true
            })
            .child(
                v_flex()
                    .gap_3()
                    .text_size(px(metrics::UI_FONT))
                    .child(muted(message.clone()))
                    .child(
                        footer()
                            .child(Button::new("confirm-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                            .child(ok),
                    ),
            )
    });
}

fn host(session: &Entity<Session>, cx: &App) -> String {
    let url = &session.read(cx).state.server.url;
    url.split("://").nth(1).unwrap_or(url).trim_end_matches('/').to_owned()
}

/// Sign out of one server: the token is revoked and deleted, cached data stays until the
/// user signs in again or removes the server.
pub fn open_sign_out(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let host = host(session, cx);
    let session = session.clone();
    confirm(
        format!("Sign out of {host}?"),
        "You'll stop receiving messages and notifications from this server until you sign in again. Your drafts and cached messages stay on this Mac.",
        "Sign out",
        true,
        move |_, cx| session.update(cx, |s, cx| s.sign_out(cx)),
        window,
        cx,
    );
}

/// Remove a server: sign out and delete its cached data and drafts.
pub fn open_remove_server(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let host = host(session, cx);
    let server_id = session.read(cx).state.server.id.clone();
    confirm(
        format!("Remove {host}?"),
        "Signs out and deletes this server's cached messages, files and drafts from this Mac. Your account and messages on the server are not affected.",
        "Remove server",
        true,
        move |_, cx| Sessions::remove(&server_id, cx),
        window,
        cx,
    );
}

/// Leave a team (all its channels). Mattermost: `DELETE /teams/{team}/members/{me}`.
pub fn open_leave_team(session: &Entity<Session>, team_id: &str, window: &mut Window, cx: &mut App) {
    let state = &session.read(cx).state;
    let name = state.team(team_id).map(|t| t.display_name.clone()).unwrap_or_else(|| "this team".into());
    let (team_id, session) = (team_id.to_owned(), session.clone());
    confirm(
        format!("Leave {name}?"),
        format!("You'll leave all of {name}'s channels. To come back, someone has to invite you again unless the team is open."),
        "Leave team",
        true,
        move |_, cx| {
            let task = session.update(cx, |s, cx| s.leave_team(&team_id, cx));
            cx.spawn(async move |cx| {
                let result = task.await;
                cx.update(|cx| match result {
                    Ok(()) => crate::ui::toast_success("You left the team", cx),
                    Err(e) => crate::ui::toast_error(format!("Couldn't leave the team: {e}"), cx),
                });
            })
            .detach();
        },
        window,
        cx,
    );
}

/// Leave a channel or group message (sidebar menu). DMs only close (nothing is lost).
pub fn open_leave_channel(session: &Entity<Session>, channel_id: &str, window: &mut Window, cx: &mut App) {
    use mm_api::models::ChannelType;
    let state = &session.read(cx).state;
    let kind = state.channels.get(channel_id).map(|c| c.kind);
    let name = state.channel_name(channel_id);
    let (channel_id, session) = (channel_id.to_owned(), session.clone());
    let (title, message, ok) = match kind {
        Some(ChannelType::Group) => (
            "Leave this group message?".to_string(),
            "You'll stop getting its messages and can only come back if someone adds you again.",
            "Leave group",
        ),
        Some(ChannelType::Private) => (
            format!("Leave {name}?"),
            "This is a private channel: you can only come back if someone adds you again.",
            "Leave channel",
        ),
        _ => (format!("Leave {name}?"), "You can join again from Browse channels.", "Leave channel"),
    };
    confirm(title, message, ok, true, move |_, cx| session.update(cx, |s, cx| s.leave_channel(&channel_id, cx)), window, cx);
}
