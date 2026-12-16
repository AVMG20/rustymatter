//! Context and dropdown menu items in one style (Discord-like): 32 px rows, a 16 px Lucide icon
//! column in the muted colour, danger items in red, a check mark on the current choice, small
//! muted section labels. Every menu in the app builds its items with these helpers and passes
//! its `PopupMenu` through [`style`].
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use crate::theme::{color, metrics, palette};

const ROW_H: f32 = 32.;
const MIN_W: f32 = 224.;

fn row(label: SharedString, fg: Hsla) -> Div {
    div().h(px(ROW_H)).flex().items_center().pl(px(4.)).pr(px(8.)).text_size(px(metrics::UI_FONT)).text_color(fg).child(label)
}

fn icon(name: &str, fg: Hsla) -> gpui_component::Icon {
    crate::rail::ico(name).with_size(px(16.)).text_color(fg)
}

/// An empty 16 px icon: keeps items without an icon in line with the others.
fn blank() -> gpui_component::Icon {
    gpui_component::Icon::empty().with_size(px(16.))
}

/// Applies the shared menu frame (minimum width). Use on every `PopupMenu` before adding items.
pub fn style(menu: PopupMenu) -> PopupMenu {
    menu.min_w(px(MIN_W))
}

/// An item with an icon (`assets/icons/<icon>.svg`). Chain `.on_click` / `.action` as usual.
pub fn item(label: impl Into<SharedString>, icon_name: &str) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| row(label.clone(), color(palette::TEXT))).icon(icon(icon_name, color(palette::MUTED)))
}

/// An item with its keyboard shortcut right-aligned in muted text ("Reply   R").
pub fn item_key(label: impl Into<SharedString>, icon_name: &str, key: &'static str) -> PopupMenuItem {
    keyed(label, key, color(palette::TEXT)).icon(icon(icon_name, color(palette::MUTED)))
}

/// [`danger`] with a shortcut hint.
pub fn danger_key(label: impl Into<SharedString>, icon_name: &str, key: &'static str) -> PopupMenuItem {
    keyed(label, key, color(palette::DANGER)).icon(icon(icon_name, color(palette::DANGER)))
}

fn keyed(label: impl Into<SharedString>, key: &'static str, fg: Hsla) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| {
        row(label.clone(), fg)
            .flex_1()
            .justify_between()
            .gap(px(16.))
            .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(key))
    })
}

/// An item without an icon; it still lines up with the icon column of the others.
pub fn plain(label: impl Into<SharedString>) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| row(label.clone(), color(palette::TEXT))).icon(blank())
}

/// A destructive item (leave, close, delete): red text and icon. Put it last, after a separator.
pub fn danger(label: impl Into<SharedString>, icon_name: &str) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| row(label.clone(), color(palette::DANGER))).icon(icon(icon_name, color(palette::DANGER)))
}

/// One of a set of choices; `current` shows the check mark in the icon column.
pub fn choice(label: impl Into<SharedString>, current: bool) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| row(label.clone(), color(palette::TEXT))).icon(if current { icon("check", color(palette::TEXT)) } else { blank() })
}

/// A choice with its own icon (like the rest of the menu); the check mark of the current one
/// goes at the right end.
pub fn choice_icon(label: impl Into<SharedString>, icon_name: &str, current: bool) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| {
        row(label.clone(), color(palette::TEXT))
            .flex_1()
            .justify_between()
            .gap(px(16.))
            .children(current.then(|| icon("check", color(palette::TEXT))))
    })
    .icon(icon(icon_name, color(palette::MUTED)))
}

/// A small muted section label ("Notify me about").
pub fn section(label: impl Into<SharedString>) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| {
        div()
            .pt(px(6.))
            .pb(px(2.))
            .pl(px(4.))
            .text_size(px(metrics::SMALL_FONT))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(palette::MUTED))
            .child(label.clone())
    })
    .icon(blank())
    .disabled(true)
}

/// An item that is shown but can't be used right now: muted, still readable.
pub fn disabled(label: impl Into<SharedString>, icon_name: &str) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, _| row(label.clone(), color(palette::MUTED)))
        .icon(icon(icon_name, color(palette::PLACEHOLDER)))
        .disabled(true)
}
