//! User avatars with presence dot, team icons, user names.
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::widgets::{bot_tag, initials, initials_tile};
use crate::session::{ImageKey, ImageState, Presence, Session};
use crate::theme::{color, palette};

/// Color of a presence dot (offline is drawn as a hollow ring in this color).
pub fn presence_color(presence: Presence) -> Hsla {
    color(match presence {
        Presence::Online => palette::ONLINE,
        Presence::Away => palette::AWAY,
        Presence::Dnd => palette::DND,
        Presence::Offline => palette::OFFLINE,
    })
}

/// Presence dot of `size` px with a ring in `ring` (the color behind the avatar).
pub fn status_dot(presence: Presence, size: Pixels, ring: Hsla) -> Div {
    let c = presence_color(presence);
    div()
        .flex_none()
        .size(size + px(4.))
        .rounded_full()
        .bg(ring)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(size)
                .rounded_full()
                .when(presence == Presence::Offline, |this| this.border_2().border_color(c))
                .when(presence != Presence::Offline, |this| this.bg(c)),
        )
}

fn image_state(session: &Entity<Session>, key: ImageKey, cx: &mut App) -> ImageState {
    match session.read(cx).image_cached(&key) {
        ImageState::Loading => session.update(cx, |s, cx| s.image(key, cx)),
        other => other,
    }
}

/// Round avatar of a user: profile image, or initials on a deterministic color while it loads.
/// With `show_status` a presence dot sits bottom-right, ringed in the message background.
pub fn avatar(session: &Entity<Session>, user_id: &str, size: Pixels, show_status: bool, cx: &mut App) -> AnyElement {
    avatar_on(session, user_id, size, show_status, color(palette::BG), cx)
}

/// Like [`avatar`], with the ring color of the surface it sits on (`SIDEBAR`, `TITLEBAR`, …).
pub fn avatar_on(
    session: &Entity<Session>,
    user_id: &str,
    size: Pixels,
    show_status: bool,
    ring: Hsla,
    cx: &mut App,
) -> AnyElement {
    let (name, presence, bg, uploaded) = {
        let state = &session.read(cx).state;
        (
            state.display_name(user_id),
            state.presence(user_id),
            crate::theme::user_color(user_id, &state.me),
            // Only a real upload; Mattermost's generated default avatars all look alike.
            state.user(user_id).is_some_and(|u| u.last_picture_update > 0),
        )
    };
    let image = if user_id.is_empty() || !uploaded {
        ImageState::Failed
    } else {
        image_state(session, ImageKey::Avatar(user_id.to_string()), cx)
    };
    let face = match image {
        ImageState::Ready(path) => img(path).size(size).rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
        _ => div()
            .size(size)
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_color(gpui::white())
            .text_size(size * 0.36)
            .line_height(size)
            .font_weight(FontWeight::MEDIUM)
            .child(SharedString::from(initials(&name)))
            .into_any_element(),
    };
    let dot = (size * 0.28).max(px(6.)).min(px(14.));
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(face)
        .when(show_status, |this| {
            this.child(div().absolute().right(px(-3.)).bottom(px(-3.)).child(status_dot(presence, dot, ring)))
        })
        .into_any_element()
}

/// Avatar of a group message: two of its members (not me) stacked diagonally in a `size` box,
/// the back one top-left, the front one bottom-right ringed in `ring` (the surface colour). No
/// status dot. One member left: that member's avatar.
pub fn group_avatar(session: &Entity<Session>, channel_id: &str, size: Pixels, ring: Hsla, cx: &mut App) -> AnyElement {
    let members: Vec<String> = session.read(cx).state.gm_members(channel_id).iter().take(2).map(|u| u.id.clone()).collect();
    match members.as_slice() {
        [] => div()
            .size(size)
            .flex_none()
            .rounded_full()
            .bg(crate::theme::seed_color(channel_id))
            .flex()
            .items_center()
            .justify_center()
            .child(gpui_component::Sizable::with_size(crate::ui::icon(crate::ui::Ic::Users), size * 0.5).text_color(gpui::white()))
            .into_any_element(),
        [one] => avatar_on(session, one, size, false, ring, cx),
        [back, front, ..] => {
            let inner = size * 0.68;
            let border = (size * 0.06).max(px(1.5));
            div()
                .relative()
                .flex_none()
                .size(size)
                .child(div().absolute().top_0().left_0().child(avatar_on(session, back, inner, false, ring, cx)))
                .child(
                    div()
                        .absolute()
                        .right(-border)
                        .bottom(-border)
                        .p(border)
                        .rounded_full()
                        .bg(ring)
                        .child(avatar_on(session, front, inner, false, ring, cx)),
                )
                .into_any_element()
        }
    }
}

/// Rounded-square team icon: the uploaded image, or initials on a deterministic color.
pub fn team_icon(session: &Entity<Session>, team_id: &str, size: Pixels, radius: Pixels, cx: &mut App) -> AnyElement {
    let (name, has_icon) = {
        let state = &session.read(cx).state;
        match state.team(team_id) {
            Some(team) => (team.display_name.clone(), team.last_team_icon_update > 0),
            None => (String::new(), false),
        }
    };
    if has_icon {
        if let ImageState::Ready(path) = image_state(session, ImageKey::TeamIcon(team_id.to_string()), cx) {
            return img(path).size(size).rounded(radius).object_fit(ObjectFit::Cover).flex_none().into_any_element();
        }
    }
    initials_tile(team_id, &initials(&name), size, radius).into_any_element()
}

/// Display name (semibold) followed by a BOT tag for bots.
pub fn user_name(session: &Entity<Session>, user_id: &str, cx: &App) -> Div {
    let state = &session.read(cx).state;
    let name: SharedString = state.display_name(user_id).into();
    let is_bot = state.user(user_id).is_some_and(|u| u.is_bot);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(name))
        .when(is_bot, |this| this.child(bot_tag()))
}
