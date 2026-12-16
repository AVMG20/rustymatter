//! Spacing of the message list in one place (Discord "cozy" rhythm).
use crate::theme::metrics;

/// Gap above a new author group.
pub const GROUP_GAP: f32 = 16.;
/// Vertical padding of every message row (continuations: the only space between them).
pub const ROW_PAD_Y: f32 = 2.;
/// Left page padding of a row (before the avatar column).
pub const ROW_PAD_L: f32 = 16.;
/// Right page padding (room for the hover toolbar).
pub const ROW_PAD_R: f32 = 48.;
/// Avatar of a group header.
pub const AVATAR: f32 = metrics::AVATAR;
/// Between the avatar column and the text column.
pub const AVATAR_GAP: f32 = 16.;
/// Compact mode (no avatars): width of the time gutter, its gap to the text, group gap.
pub const COMPACT_GUTTER: f32 = 58.;
pub const COMPACT_GUTTER_GAP: f32 = 10.;
pub const COMPACT_GROUP_GAP: f32 = 6.;
/// Height of the name line.
pub const NAME_LINE: f32 = 22.;
/// Between the name line and the first body line.
pub const NAME_BODY_GAP: f32 = 2.;
/// Between the reply quote line and the name line.
pub const REPLY_LINE_GAP: f32 = 4.;
/// Between blocks of a message body (text, attachments, embeds, reactions).
pub const BODY_GAP: f32 = 6.;
/// Vertical margin of date separators.
pub const DATE_MARGIN: f32 = 24.;
/// Vertical margin of the "New messages" divider.
pub const NEW_DIVIDER_MARGIN: f32 = 16.;
/// Reaction chips.
pub const CHIP_H: f32 = 28.;
pub const CHIP_GAP: f32 = 4.;
pub const CHIP_EMOJI: f32 = 18.;
/// Messages of only emoji (up to 27) show them this big, like Discord.
pub const JUMBO_EMOJI: f32 = 48.;
/// The same in the compact message layout.
pub const JUMBO_EMOJI_COMPACT: f32 = 32.;
/// Hover toolbar.
pub const TOOLBAR_H: f32 = 34.;
pub const TOOLBAR_RAISE: f32 = 16.;
pub const TOOLBAR_RIGHT: f32 = 16.;

// ---- composer (one container: reply bar / uploads / field row)
/// Height of the field row for a single line.
pub const FIELD_H: f32 = 44.;
pub const COMPOSER_RADIUS: f32 = 10.;
/// Icons inside the container ("+", lock, GIF, emoji) and their hit targets.
pub const FIELD_ICON: f32 = 20.;
pub const FIELD_ICON_HIT: f32 = 30.;
/// Gap between the right-hand icons.
pub const FIELD_ICON_GAP: f32 = 6.;
/// Inner horizontal padding of the container.
pub const FIELD_PAD_X: f32 = 8.;
/// Between the left icons' hairline and the text.
pub const TEXT_INSET: f32 = 10.;
/// Outer horizontal margin of the composer.
pub const COMPOSER_PAD_X: f32 = 16.;
