//! Delta-style dark theme (DESIGN.md §4). Everyone uses `palette::*` and the helpers here.
use gpui::{App, Hsla, Rgba, rgb, rgba};
use gpui_component::input::CursorBlink;
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use std::rc::Rc;

/// Palette from DESIGN.md §4 (u32 RGB; use with `gpui::rgb(palette::BG)`).
pub mod palette {
    pub const BG: u32 = 0x131519;
    pub const SIDEBAR: u32 = 0x191c20;
    pub const TITLEBAR: u32 = 0x17191d;
    pub const RECESSED: u32 = 0x111216;
    pub const POPOVER: u32 = 0x1c1f24;
    pub const BORDER: u32 = 0x23262b;
    pub const HOVER: u32 = 0x24282d;
    pub const SELECTED: u32 = 0x2e3339;
    pub const TEXT: u32 = 0xdee0e2;
    pub const MUTED: u32 = 0x8b8e90;
    pub const MUTED_2: u32 = 0xacaeb0;
    pub const PLACEHOLDER: u32 = 0x5c5e62;
    pub const ACCENT: u32 = 0x4f8ff7;
    pub const LINK: u32 = 0x74ade8;
    pub const ONLINE: u32 = 0x3fb950;
    pub const AWAY: u32 = 0xd29922;
    pub const DND: u32 = 0xe5534b;
    pub const OFFLINE: u32 = 0x5c5e62;
    pub const DANGER: u32 = 0xe5534b;
    pub const MENTION_BADGE: u32 = 0xe5534b;
    pub const WARNING: u32 = 0xd29922;
    pub const SUCCESS: u32 = 0x3fb950;
    /// RGBA (accent @ 18 %): background of @mention pills.
    pub const MENTION_BG: u32 = 0x4f8ff72e;
    /// RGBA (warning @ 12 %): background of messages that mention me / permalink flash.
    pub const HIGHLIGHT_BG: u32 = 0xd299221f;
}

/// Monospace family for code, key ids and shortcut labels: Menlo ships with macOS only.
pub const MONO_FAMILY: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

/// Sizes shared by the shell and the views.
pub mod metrics {
    //! Sizes. Bigger and more readable than Zed (Discord-like density): user request 2026-12-16.
    pub const TITLEBAR_H: f32 = 38.;
    pub const HEADER_H: f32 = 48.;
    pub const RAIL_W: f32 = 64.;
    pub const RAIL_ICON: f32 = 42.;
    pub const SIDEBAR_W: f32 = 264.;
    pub const PANEL_W: f32 = 400.;
    /// Channel row in the sidebar.
    pub const ROW_H: f32 = 34.;
    /// DM/GM row in Home (avatar 32 + optional status line).
    pub const DM_ROW_H: f32 = 44.;
    pub const UI_FONT: f32 = 14.5;
    pub const MESSAGE_FONT: f32 = 15.;
    pub const MESSAGE_LINE: f32 = 22.;
    pub const NAME_FONT: f32 = 15.;
    pub const SMALL_FONT: f32 = 12.5;
    pub const MONO_FONT: f32 = 13.5;
    pub const AVATAR: f32 = 36.;
}

pub fn color(c: u32) -> Hsla {
    rgb(c).into()
}
pub fn color_a(c: u32) -> Hsla {
    Rgba::from(rgba(c)).into()
}
/// Distinct, readable background colors for initials avatars and team tiles (white text on top).
const SEED_COLORS: [u32; 12] = [
    0x5865f2, 0x3ba55d, 0xeb459e, 0xfaa61a, 0x2f9fd0, 0x9b59b6, 0xe67e22, 0x1abc9c, 0xed4245, 0x607d8b, 0xc27c0e, 0x7289da,
];

fn seed_index(seed: &str) -> usize {
    // FNV-1a: ids that differ only slightly still spread over the palette.
    let h = seed.bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
    (h % SEED_COLORS.len() as u32) as usize
}

/// Deterministic color for initials avatars / team icons.
pub fn seed_color(seed: &str) -> Hsla {
    color(SEED_COLORS[seed_index(seed)])
}

/// Muted color for team tiles in the rail (the original look the user preferred).
pub fn team_color(seed: &str) -> Hsla {
    let h = seed.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    gpui::hsla((h % 360) as f32 / 360., 0.42, 0.42, 1.)
}

/// Avatar color for `user_id`, never the same as the signed-in user's own color (user request).
pub fn user_color(user_id: &str, me: &str) -> Hsla {
    let mut ix = seed_index(user_id);
    if !me.is_empty() && user_id != me && ix == seed_index(me) {
        ix = (ix + 1) % SEED_COLORS.len();
    }
    color(SEED_COLORS[ix])
}

const THEME_JSON: &str = r##"{
  "name": "Rustymatter Delta",
  "mode": "dark",
  "font.size": 14.5,
  "mono_font.family": "Menlo",
  "mono_font.size": 14,
  "radius": 4,
  "radius.lg": 6,
  "shadow": false,
  "colors": {
    "background": "#131519",
    "foreground": "#dee0e2",
    "border": "#23262b",
    "input.border": "#23262b",
    "caret": "#dee0e2",
    "ring": "#4f8ff7",
    "selection.background": "#4f8ff74d",
    "overlay": "#0000004d",
    "window.border": "#23262b",

    "muted.background": "#24282d",
    "muted.foreground": "#8b8e90",
    "accent.background": "#2e3339",
    "accent.foreground": "#dee0e2",
    "popover.background": "#1c1f24",
    "popover.foreground": "#dee0e2",

    "primary.background": "#4f8ff7",
    "primary.hover.background": "#639cf8",
    "primary.active.background": "#3f7fe6",
    "primary.foreground": "#ffffff",
    "secondary.background": "#24282d",
    "secondary.hover.background": "#2e3339",
    "secondary.active.background": "#353a41",
    "secondary.foreground": "#dee0e2",

    "button.background": "#00000000",
    "button.hover.background": "#2e3339",
    "button.active.background": "#353a41",
    "button.foreground": "#dee0e2",
    "button.primary.background": "#4f8ff7",
    "button.primary.hover.background": "#639cf8",
    "button.primary.active.background": "#3f7fe6",
    "button.primary.foreground": "#ffffff",
    "button.secondary.background": "#24282d",
    "button.secondary.hover.background": "#2e3339",
    "button.secondary.active.background": "#353a41",
    "button.secondary.foreground": "#dee0e2",
    "button.danger.background": "#e06c75",
    "button.danger.hover.background": "#e57e86",
    "button.danger.active.background": "#c95c65",
    "button.danger.foreground": "#ffffff",

    "danger.background": "#e06c75",
    "danger.foreground": "#ffffff",
    "success.background": "#7ec699",
    "success.foreground": "#191c20",
    "warning.background": "#e5c07b",
    "warning.foreground": "#191c20",
    "info.background": "#74ade8",
    "info.foreground": "#191c20",

    "link": "#74ade8",
    "link.hover": "#95c1ee",
    "link.active": "#74ade8",
    "drag.border": "#4f8ff7",
    "drop_target.background": "#4f8ff726",

    "list.background": "#131519",
    "list.hover.background": "#24282d",
    "list.active.background": "#2e3339",
    "list.active.border": "#4f8ff700",
    "list.even.background": "#131519",
    "list.head.background": "#191c20",
    "list.highlight.foreground": "#4f8ff7",

    "table.background": "#131519",
    "table.head.background": "#191c20",
    "table.head.foreground": "#8b8e90",
    "table.hover.background": "#24282d",
    "table.active.background": "#2e3339",
    "table.row.border": "#23262b",

    "sidebar.background": "#191c20",
    "sidebar.foreground": "#dee0e2",
    "sidebar.border": "#23262b",
    "sidebar.accent.background": "#2e3339",
    "sidebar.accent.foreground": "#dee0e2",
    "sidebar.primary.background": "#4f8ff7",
    "sidebar.primary.foreground": "#ffffff",

    "title_bar.background": "#17191d",
    "title_bar.border": "#23262b",
    "status_bar.background": "#191c20",
    "status_bar.border": "#23262b",

    "tab_bar.background": "#191c20",
    "tab_bar.segmented.background": "#24282d",
    "tab.background": "#00000000",
    "tab.foreground": "#8b8e90",
    "tab.active.background": "#131519",
    "tab.active.foreground": "#dee0e2",

    "scrollbar.background": "#00000000",
    "scrollbar.thumb.background": "#dee0e226",
    "scrollbar.thumb.hover.background": "#dee0e240",

    "switch.background": "#3a3f46",
    "switch.thumb.background": "#dee0e2",
    "slider.background": "#4f8ff7",
    "slider.thumb.background": "#dee0e2",
    "progress.bar.background": "#4f8ff7",
    "skeleton.background": "#24282d",
    "accordion.background": "#131519",
    "group_box.background": "#171a1e",
    "group_box.foreground": "#dee0e2",
    "description_list.label.background": "#191c20",
    "description_list.label.foreground": "#8b8e90",

    "base.red": "#e06c75",
    "base.red.light": "#e88b92",
    "base.green": "#7ec699",
    "base.green.light": "#9dd6b2",
    "base.blue": "#74ade8",
    "base.blue.light": "#95c1ee",
    "base.yellow": "#e5c07b",
    "base.yellow.light": "#ecd09c",
    "base.magenta": "#c678dd",
    "base.magenta.light": "#d498e5",
    "base.cyan": "#56b6c2",
    "base.cyan.light": "#7dc8d1"
  },
  "highlight": {
    "editor.foreground": "#dee0e2",
    "editor.background": "#131519",
    "editor.active_line.background": "#191c20",
    "editor.line_number": "#4a4d52",
    "editor.active_line_number": "#acaeb0",
    "editor.invisible": "#5c5e6266",
    "conflict": "#e5c07b",
    "created": "#7ec699",
    "created.background": "#1f3327",
    "deleted": "#e06c75",
    "deleted.background": "#3a2023",
    "error": "#e06c75",
    "error.background": "#3a2023",
    "error.border": "#e06c75",
    "hidden": "#5c5e62",
    "hint": "#8b8e90",
    "hint.background": "#24282d",
    "hint.border": "#23262b",
    "info": "#74ade8",
    "info.background": "#1f2b3a",
    "info.border": "#4f8ff7",
    "modified": "#e5c07b",
    "modified.background": "#3a3222",
    "predictive": "#5c5e62",
    "success": "#7ec699",
    "success.background": "#1f3327",
    "warning": "#e5c07b",
    "warning.background": "#3a3222",
    "warning.border": "#e5c07b",
    "syntax": {
      "attribute": { "color": "#74ade8" },
      "boolean": { "color": "#d19a66" },
      "comment": { "color": "#5c6370", "font_style": "italic" },
      "comment.doc": { "color": "#6b7280" },
      "constant": { "color": "#d19a66" },
      "constructor": { "color": "#74ade8" },
      "embedded": { "color": "#dee0e2" },
      "emphasis": { "font_style": "italic" },
      "emphasis.strong": { "font_weight": 700 },
      "function": { "color": "#74ade8" },
      "keyword": { "color": "#c678dd" },
      "link_text": { "color": "#74ade8", "font_style": "normal" },
      "link_uri": { "color": "#56b6c2", "font_style": "italic" },
      "number": { "color": "#d19a66" },
      "operator": { "color": "#8b8e90" },
      "property": { "color": "#e06c75" },
      "punctuation": { "color": "#8b8e90" },
      "punctuation.bracket": { "color": "#8b8e90" },
      "punctuation.delimiter": { "color": "#8b8e90" },
      "string": { "color": "#98c379" },
      "string.escape": { "color": "#56b6c2" },
      "string.regex": { "color": "#56b6c2" },
      "string.special": { "color": "#98c379" },
      "string.special.symbol": { "color": "#98c379" },
      "tag": { "color": "#e06c75" },
      "text.literal": { "color": "#98c379" },
      "title": { "color": "#e5c07b", "font_weight": 600 },
      "type": { "color": "#e5c07b" },
      "variable": { "color": "#dee0e2" },
      "variable.special": { "color": "#c678dd" }
    }
  }
}"##;


/// Installs the theme (always dark).
pub fn init(cx: &mut App) {
    let config: ThemeConfig = match serde_json::from_str(THEME_JSON) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("rustymatter: invalid built-in theme: {err}");
            Theme::change(ThemeMode::Dark, None, cx);
            return;
        }
    };
    let config = Rc::new(config);
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        theme.mono_font_family = MONO_FAMILY.into();
        theme.font_size = gpui::px(metrics::UI_FONT);
        theme.radius = gpui::px(4.);
        theme.radius_lg = gpui::px(6.);
        theme.shadow = false;
        theme.focus_ring = false;
        // Blink briefly after activity, then keep the caret steady: no timer while idle.
        theme.cursor_blink = CursorBlink::blinking(std::time::Duration::from_millis(530))
            .with_idle_timeout(std::time::Duration::from_secs(6));
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn built_in_theme_parses() {
        let config: gpui_component::ThemeConfig = serde_json::from_str(super::THEME_JSON).unwrap();
        assert!(config.mode.is_dark());
    }
}
