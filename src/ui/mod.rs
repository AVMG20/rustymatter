//! Shared widgets used by every view (DESIGN.md §3.4, §4). See `README.md` here.
mod avatar;
pub mod icons;
pub mod menu;
pub mod org_badge;
pub mod safety;
pub mod time;
mod toast;
mod widgets;

/// What the app calls the machine it runs on: "Mac" on macOS ("this Mac"), else "computer".
pub const DEVICE: &str = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
/// Plural of [`DEVICE`].
pub const DEVICES: &str = if cfg!(target_os = "macos") { "Macs" } else { "computers" };

#[allow(unused_imports)]
pub use avatar::{avatar, avatar_on, group_avatar, presence_color, status_dot, team_icon, user_name};
pub use icons::{Ic, icon};
#[allow(unused_imports)] // `org_of` for views that only need the domain
pub use org_badge::{org_badge, org_of};
pub use toast::{Toast, toast_error, toast_info, toast_success};
#[allow(unused_imports)]
pub use widgets::{
    bot_tag, channel_icon, empty_state, hairline, hairline_v, icon_button, icon_button_keys, initials,
    initials_tile, section_header, skeleton_row, tag, tooltip, tooltip_with_keys, unread_badge,
};
