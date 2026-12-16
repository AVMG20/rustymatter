//! Small shared widgets (DESIGN.md §4 look).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::kbd::Kbd;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};

use super::icons::{Ic, icon};
use crate::theme::{color, metrics, palette};
use mm_api::models::ChannelType;

/// Tooltip view builder for `.tooltip(..)`: plain text.
pub fn tooltip<T: Into<SharedString>>(text: T) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<T> {
    let text: SharedString = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// Tooltip view builder with a shortcut hint, e.g. `tooltip_with_keys("Bold", "cmd-b")`.
pub fn tooltip_with_keys<T: Into<SharedString>>(
    text: T,
    keystroke: &str,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<T> {
    let text: SharedString = text.into();
    // Written as `cmd-…`; Ctrl on Linux / Windows like the bindings (crate::actions::key).
    let keystroke = if cfg!(target_os = "macos") { keystroke.to_string() } else { crate::actions::ctrl_for_cmd(keystroke) };
    let keystroke: Option<Keystroke> = Keystroke::parse_with_os(&keystroke, OperatingSystem::Mac).ok();
    move |window, cx| Tooltip::new(text.clone()).key_binding(keystroke.clone().map(Kbd::new)).build(window, cx)
}

/// Ghost icon button, 24 px (use `.size(px(28.))` for the large variant). Chain `.on_click(..)`.
pub fn icon_button(id: impl Into<ElementId>, ic: impl Into<Icon>, tip: impl Into<SharedString>) -> Stateful<Div> {
    icon_button_base(id, ic).tooltip(tooltip(tip))
}

/// Ghost icon button whose tooltip shows a shortcut.
pub fn icon_button_keys(
    id: impl Into<ElementId>,
    ic: impl Into<Icon>,
    tip: impl Into<SharedString>,
    keystroke: &str,
) -> Stateful<Div> {
    icon_button_base(id, ic).tooltip(tooltip_with_keys(tip, keystroke))
}

fn icon_button_base(id: impl Into<ElementId>, ic: impl Into<Icon>) -> Stateful<Div> {
    let ic: Icon = ic.into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(color(palette::MUTED))
        .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
        .active(|s| s.bg(color(palette::SELECTED)))
        .child(ic.with_size(px(16.)))
}

/// Unread indicator: red count badge for mentions ("99+"), small muted count otherwise.
/// Renders nothing for zero.
pub fn unread_badge(count: u32, mention: bool) -> AnyElement {
    if count == 0 {
        return Empty.into_any_element();
    }
    let label: SharedString = if count > 99 { "99+".into() } else { count.to_string().into() };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(16.))
        .min_w(px(16.))
        .px(px(4.))
        .rounded(px(8.))
        .text_size(px(10.5))
        .line_height(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(mention, |this| this.bg(color(palette::MENTION_BADGE)).text_color(gpui::white()))
        .when(!mention, |this| this.bg(color(palette::SELECTED)).text_color(color(palette::MUTED_2)))
        .child(label)
        .into_any_element()
}

/// 1 px horizontal divider.
pub fn hairline() -> Div {
    div().w_full().h(px(1.)).flex_none().bg(color(palette::BORDER))
}

/// 1 px vertical divider.
pub fn hairline_v() -> Div {
    div().h_full().w(px(1.)).flex_none().bg(color(palette::BORDER))
}

/// Small muted sentence-case section header ("Favorites", "Direct messages").
pub fn section_header(label: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .px(px(8.))
        .text_size(px(metrics::SMALL_FONT))
        .text_color(color(palette::MUTED))
        .child(label.into())
}

/// Tiny "BOT" tag shown after bot names.
pub fn bot_tag() -> Div {
    tag("BOT")
}

/// Tiny neutral tag (bot, "GIF", "Only visible to you" …).
pub fn tag(label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(4.))
        .h(px(14.))
        .rounded(px(3.))
        .bg(color(palette::SELECTED))
        .text_size(px(9.5))
        .line_height(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(palette::MUTED_2))
        .child(label.into())
}

/// Centered placeholder for empty panels: icon, title, optional description.
pub fn empty_state(ic: Ic, title: impl Into<SharedString>, description: impl Into<SharedString>) -> Div {
    let description: SharedString = description.into();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(24.))
        .child(icon(ic).with_size(px(28.)).text_color(color(palette::PLACEHOLDER)))
        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(color(palette::MUTED_2)).child(title.into()))
        .when(!description.is_empty(), |this| {
            this.child(
                div().max_w(px(360.)).text_size(px(12.5)).text_center().text_color(color(palette::MUTED)).child(description),
            )
        })
}

/// Static loading placeholder for a message row (no animation: idle CPU stays 0).
pub fn skeleton_row(seed: usize) -> Div {
    let widths = [0.62, 0.38, 0.8, 0.5, 0.7];
    let w1 = widths[seed % widths.len()];
    let w2 = widths[(seed + 2) % widths.len()];
    let bar = |frac: f32, h: f32| div().h(px(h)).w(relative(frac)).rounded(px(3.)).bg(color(palette::HOVER));
    div()
        .w_full()
        .flex()
        .gap(px(12.))
        .px(px(16.))
        .py(px(8.))
        .child(div().flex_none().size(px(metrics::AVATAR)).rounded_full().bg(color(palette::HOVER)))
        .child(div().flex_1().flex().flex_col().gap(px(7.)).pt(px(3.)).child(bar(0.18, 10.)).child(bar(w1, 10.)).child(bar(w2, 10.)))
}

/// Icon for a channel type: `#` open, lock private, user for DM, users for group.
pub fn channel_icon(kind: ChannelType, size: Pixels) -> Icon {
    let ic = match kind {
        ChannelType::Open => Ic::Hash,
        ChannelType::Private => Ic::Lock,
        ChannelType::Direct => Ic::At,
        ChannelType::Group => Ic::Users,
    };
    icon(ic).with_size(size).text_color(color(palette::MUTED))
}

/// 1–2 letter initials for a display name ("Bruno Castaneda" → "BC", "gitlab" → "G").
pub fn initials(name: &str) -> String {
    let mut words = name.split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-').filter(|w| !w.is_empty());
    let first = words.next().and_then(|w| w.chars().find(|c| c.is_alphanumeric()));
    let second = words.last().and_then(|w| w.chars().find(|c| c.is_alphanumeric()));
    let mut out = String::new();
    if let Some(c) = first {
        out.extend(c.to_uppercase());
    }
    if let Some(c) = second {
        out.extend(c.to_uppercase());
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// Rounded-square initials tile on a deterministic muted color (team icons, GM icons).
pub fn initials_tile(seed: &str, label: &str, size: Pixels, radius: Pixels) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(radius)
        .bg(crate::theme::team_color(seed))
        .text_color(gpui::white())
        .text_size(size * 0.4)
        .line_height(size)
        .font_weight(FontWeight::SEMIBOLD)
        .child(SharedString::from(label.to_string()))
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Bruno Castaneda"), "BC");
        assert_eq!(initials("gitlab"), "G");
        assert_eq!(initials("anna maria de vries"), "AV");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("cleo.hartwell"), "CH");
    }
}
