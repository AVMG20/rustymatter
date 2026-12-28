//! Settings (⌘,) — DESIGN.md §5.12.
//!
//! `SettingsView::new(window, cx)`. App-level options live in [`AppSettings`] (a GPUI global,
//! persisted in the SQLite `settings` table); options Mattermost has a preference for (name
//! format, 24-hour clock, compact messages, collapsed reply threads, unreads on top) are
//! Mattermost preferences, so they roam between devices and clients.
//!
//! Other modules read options with [`settings`]`(cx)` and re-render on change with
//! `cx.observe_global::<AppSettings>(..)`.

use crate::theme::ThemeChoice;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::switch::Switch;
use gpui_component::{Selectable as _, Sizable as _, h_flex, v_flex};

use crate::session::{Connection, Preference, Session, Sessions};
use crate::theme::{color, metrics, palette};

// ---- app-level settings ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyMode {
    All,
    Mentions,
    Off,
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GifMode {
    Always,
    Hover,
    Never,
}

/// Options that belong to this Mac, not to a Mattermost account.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    /// Desktop notifications.
    pub notify: NotifyMode,
    /// Notification sound: "none", "default" or a sound name from `crate::notify::SOUNDS`.
    pub sound: String,
    /// Microphone and speakers for calls (`rustymatter_calls::Device::id`); `None` = the system's.
    pub call_input: Option<String>,
    pub call_output: Option<String>,
    /// "Encrypted message" / "New message" instead of the text.
    pub hide_content: bool,
    /// Dock badge shows a dot (not a count) when there are only unreads.
    pub badge_dot: bool,
    pub bounce_on_mention: bool,
    /// ⌘↵ sends, ↵ inserts a newline.
    pub send_with_cmd_enter: bool,
    /// Light, dark or following the system.
    pub theme: ThemeChoice,
    pub font_size: u8,
    pub link_previews: bool,
    pub inline_images: bool,
    pub animate_gifs: GifMode,
    pub jumbo_emoji: bool,
    /// Company badge after names, from the domain of their email address (`ui::org_badge`).
    pub org_badges: bool,
    /// Company badge colour per email domain (`example.com` → 0x2563eb); other domains get one
    /// from the automatic palette. Settings ▸ Appearance ▸ Company badges.
    pub org_colors: std::collections::BTreeMap<String, u32>,
    /// Keep decrypted text in the local cache (DESIGN.md §5.9).
    pub keep_decrypted_history: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            notify: NotifyMode::Mentions,
            sound: "default".into(),
            call_input: None,
            call_output: None,
            hide_content: false,
            badge_dot: true,
            bounce_on_mention: false,
            send_with_cmd_enter: false,
            theme: ThemeChoice::System,
            font_size: 14,
            link_previews: true,
            inline_images: true,
            animate_gifs: GifMode::Always,
            jumbo_emoji: true,
            org_badges: true,
            org_colors: default_org_colors(),
            keep_decrypted_history: true,
        }
    }
}

impl Global for AppSettings {}

/// No company has a chosen colour until the user picks one in Settings.
fn default_org_colors() -> std::collections::BTreeMap<String, u32> {
    std::collections::BTreeMap::new()
}

/// `domain=rrggbb;domain=rrggbb` ⇄ map. Unknown / malformed parts are skipped.
fn parse_org_colors(v: &str) -> std::collections::BTreeMap<String, u32> {
    v.split(';')
        .filter_map(|part| {
            let (d, c) = part.split_once('=')?;
            Some((d.trim().to_lowercase(), u32::from_str_radix(c.trim(), 16).ok()?))
        })
        .filter(|(d, c)| !d.is_empty() && *c <= 0xffffff)
        .collect()
}
fn format_org_colors(m: &std::collections::BTreeMap<String, u32>) -> String {
    m.iter().map(|(d, c)| format!("{d}={c:06x}")).collect::<Vec<_>>().join(";")
}

fn flag(v: bool) -> &'static str {
    if v { "1" } else { "0" }
}

impl AppSettings {
    fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        let d = AppSettings::default();
        let b = |k: &str, default: bool| get(k).map(|v| v == "1").unwrap_or(default);
        AppSettings {
            notify: match get("notify.mode").as_deref() {
                Some("all") => NotifyMode::All,
                Some("off") => NotifyMode::Off,
                Some("mentions") => NotifyMode::Mentions,
                _ => d.notify,
            },
            sound: match get("notify.sound").as_deref() {
                // Before 0.1.6 the only sound besides the default was "ping".
                Some("ping") => "Ping".into(),
                Some(v) if v == "none" || crate::notify::SOUNDS.iter().any(|(n, _)| *n == v) => v.into(),
                _ => d.sound,
            },
            call_input: get("calls.input").filter(|v| !v.is_empty()),
            call_output: get("calls.output").filter(|v| !v.is_empty()),
            hide_content: b("notify.hide_content", d.hide_content),
            badge_dot: b("notify.badge_dot", d.badge_dot),
            bounce_on_mention: b("notify.bounce", d.bounce_on_mention),
            send_with_cmd_enter: b("messages.cmd_enter", d.send_with_cmd_enter),
            theme: match get("display.theme").as_deref() {
                Some("light") => ThemeChoice::Light,
                Some("dark") => ThemeChoice::Dark,
                Some("system") => ThemeChoice::System,
                _ => d.theme,
            },
            font_size: get("display.font_size").and_then(|v| v.parse().ok()).filter(|s| (12..=16).contains(s)).unwrap_or(d.font_size),
            link_previews: b("display.link_previews", d.link_previews),
            inline_images: b("display.inline_images", d.inline_images),
            animate_gifs: match get("display.gifs").as_deref() {
                Some("hover") => GifMode::Hover,
                Some("never") => GifMode::Never,
                Some("always") => GifMode::Always,
                _ => d.animate_gifs,
            },
            jumbo_emoji: b("display.jumbo_emoji", d.jumbo_emoji),
            org_badges: b("display.org_badges", d.org_badges),
            org_colors: get("display.org_colors").map(|v| parse_org_colors(&v)).unwrap_or(d.org_colors),
            keep_decrypted_history: b("e2ee.keep_history", d.keep_decrypted_history),
        }
    }

    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("notify.mode", match self.notify {
                NotifyMode::All => "all",
                NotifyMode::Mentions => "mentions",
                NotifyMode::Off => "off",
            }
            .into()),
            ("notify.sound", self.sound.clone()),
            ("calls.input", self.call_input.clone().unwrap_or_default()),
            ("calls.output", self.call_output.clone().unwrap_or_default()),
            ("notify.hide_content", flag(self.hide_content).into()),
            ("notify.badge_dot", flag(self.badge_dot).into()),
            ("notify.bounce", flag(self.bounce_on_mention).into()),
            ("messages.cmd_enter", flag(self.send_with_cmd_enter).into()),
            ("display.theme", match self.theme {
                ThemeChoice::System => "system",
                ThemeChoice::Light => "light",
                ThemeChoice::Dark => "dark",
            }
            .into()),
            ("display.font_size", self.font_size.to_string()),
            ("display.link_previews", flag(self.link_previews).into()),
            ("display.inline_images", flag(self.inline_images).into()),
            ("display.gifs", match self.animate_gifs {
                GifMode::Always => "always",
                GifMode::Hover => "hover",
                GifMode::Never => "never",
            }
            .into()),
            ("display.jumbo_emoji", flag(self.jumbo_emoji).into()),
            ("display.org_badges", flag(self.org_badges).into()),
            ("display.org_colors", format_org_colors(&self.org_colors)),
            ("e2ee.keep_history", flag(self.keep_decrypted_history).into()),
        ]
    }
}

/// Loads the settings from the database into the global. Call once after `session::init`.
pub fn init(cx: &mut App) {
    let loaded = match Sessions::db(cx) {
        Some(db) => AppSettings::load(|k| db.setting(k)),
        None => AppSettings::default(),
    };
    let theme = loaded.theme;
    cx.set_global(loaded);
    crate::theme::apply(theme, cx);
    // Follow the setting; with System, `main.rs` also re-applies when the OS appearance changes.
    cx.observe_global::<AppSettings>(|cx| crate::theme::apply(settings(cx).theme, cx)).detach();
}

/// The current app settings (defaults before [`init`]).
pub fn settings(cx: &App) -> AppSettings {
    cx.try_global::<AppSettings>().cloned().unwrap_or_default()
}

/// Changes app settings, persists the changed keys in the background and notifies observers.
pub fn update(cx: &mut App, change: impl FnOnce(&mut AppSettings)) {
    let before = settings(cx);
    let mut after = before.clone();
    change(&mut after);
    if after == before {
        return;
    }
    let changed: Vec<(&'static str, String)> =
        after.pairs().into_iter().zip(before.pairs()).filter(|(a, b)| a != b).map(|(a, _)| a).collect();
    cx.set_global(after);
    if let Some(db) = Sessions::db(cx) {
        cx.background_spawn(async move {
            for (key, value) in changed {
                if let Err(e) = db.set_setting(key, Some(&value)) {
                    log::warn!("settings: could not save {key}: {e}");
                }
            }
        })
        .detach();
    }
    cx.refresh_windows();
}

// ---- Mattermost preferences ---------------------------------------------------------------------

const DISPLAY: &str = "display_settings";
const SIDEBAR: &str = "sidebar_settings";

fn pref(session: &Entity<Session>, category: &str, name: &str, cx: &App) -> Option<String> {
    session.read(cx).state.prefs.get(category, name).map(str::to_owned)
}

fn set_pref(session: &Entity<Session>, category: &str, name: &str, value: &str, cx: &mut App) {
    let me = session.read(cx).state.me.clone();
    let p = Preference { user_id: me, category: category.into(), name: name.into(), value: value.into() };
    session.update(cx, |s, cx| s.set_preferences(vec![p], cx));
}

// ---- view ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Accounts,
    Appearance,
    Messages,
    Notifications,
    Calls,
    Encryption,
    Shortcuts,
    About,
}

const PAGES: &[(Page, &str)] = &[
    (Page::Accounts, "Accounts"),
    (Page::Appearance, "Appearance"),
    (Page::Messages, "Messages"),
    (Page::Notifications, "Notifications"),
    (Page::Calls, "Calls"),
    (Page::Encryption, "Encryption"),
    (Page::Shortcuts, "Keyboard shortcuts"),
    (Page::About, "About"),
];

impl Page {
    #[cfg(test)]
    pub const ALL: &[Page] = &[Page::Accounts, Page::Appearance, Page::Messages, Page::Notifications, Page::Calls, Page::Encryption, Page::Shortcuts, Page::About];

    pub fn label(self) -> &'static str {
        PAGES.iter().find(|(p, _)| *p == self).map(|(_, l)| *l).unwrap_or("")
    }

    /// The first part of the anchor ids of the page's rows.
    #[cfg(test)]
    pub fn key(self) -> &'static str {
        match self {
            Page::Accounts => "accounts",
            Page::Appearance => "appearance",
            Page::Messages => "messages",
            Page::Notifications => "notifications",
            Page::Calls => "calls",
            Page::Encryption => "encryption",
            Page::Shortcuts => "shortcuts",
            Page::About => "about",
        }
    }
}

/// A row to scroll into view and highlight briefly after it was picked in the settings search.
#[derive(Clone)]
pub struct Reveal {
    pub anchor: &'static str,
    seq: usize,
    scroll: ScrollHandle,
    /// Still to scroll into view (done once, on the first frame that lays the row out).
    pending: std::rc::Rc<std::cell::Cell<bool>>,
}

/// How long the highlight of a revealed row takes to fade.
const REVEAL_FADE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Wraps a settings row that has the index anchor(s) `anchors` (see `settings_index`): when it is
/// the row being revealed, scrolls it into view and gives it a soft accent background that fades.
pub fn anchored(anchors: &[&'static str], reveal: Option<&Reveal>, el: impl IntoElement) -> AnyElement {
    let Some(r) = reveal.filter(|r| anchors.contains(&r.anchor)) else { return el.into_any_element() };
    let (scroll, pending) = (r.scroll.clone(), r.pending.clone());
    let accent = color(palette::ACCENT);
    v_flex()
        .relative()
        .child(
            div()
                .absolute()
                .top(px(-2.))
                .bottom(px(-2.))
                .left(px(-10.))
                .right(px(-10.))
                .rounded(px(6.))
                .with_animation(
                    ElementId::NamedInteger("settings-reveal".into(), r.seq as u64),
                    Animation::new(REVEAL_FADE),
                    move |el, t| {
                        // Full strength for the first third, then fade out.
                        let fade = ((t - 0.33) / 0.67).clamp(0., 1.);
                        el.bg(accent.alpha(0.24 * (1. - fade * fade)))
                    },
                ),
        )
        .child(el)
        .child(
            canvas(
                move |bounds, window, _| {
                    if !pending.replace(false) {
                        return;
                    }
                    let view = scroll.bounds();
                    let margin = px(24.);
                    if bounds.top() >= view.top() + margin && bounds.bottom() <= view.bottom() - margin {
                        return;
                    }
                    let offset = scroll.offset();
                    let y = (bounds.top() - view.top() - offset.y - margin * 2.).max(px(0.)).min(scroll.max_offset().y);
                    scroll.set_offset(point(offset.x, -y));
                    window.refresh();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
}

pub struct SettingsView {
    page: Page,
    encryption: Entity<crate::e2ee::SettingsSection>,
    /// (microphones, speakers), listed when the Calls page opens.
    audio_devices: (Vec<rustymatter_calls::Device>, Vec<rustymatter_calls::Device>),
    search: Entity<InputState>,
    /// The settings search results (empty query: the page list shows instead).
    results: Vec<crate::settings_index::Hit>,
    selected: usize,
    results_scroll: ScrollHandle,
    scroll: ScrollHandle,
    reveal: Option<Reveal>,
    reveal_seq: usize,
    _clear_reveal: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let encryption = cx.new(|cx| crate::e2ee::SettingsSection::new(window, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let mut subs = vec![
            cx.observe_global::<AppSettings>(|_, cx| cx.notify()),
            cx.observe_global::<crate::notify::NotifyPermission>(|_, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    this.results = crate::settings_index::search(&q);
                    this.selected = 0;
                    this.results_scroll.scroll_to_item(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.open_result(this.selected, cx),
                _ => {}
            }),
        ];
        crate::notify::refresh_permission();
        for session in cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default() {
            subs.push(cx.subscribe(&session, |_, _, _: &crate::session::SessionEvent, cx| cx.notify()));
        }
        SettingsView {
            page: Page::Accounts,
            encryption,
            audio_devices: Default::default(),
            search,
            results: Vec::new(),
            selected: 0,
            results_scroll: ScrollHandle::new(),
            scroll: ScrollHandle::new(),
            reveal: None,
            reveal_seq: 0,
            _clear_reveal: None,
            _subs: subs,
        }
    }

    /// Opens a specific page ("encryption", "shortcuts", …), e.g. from ⌘/.
    pub fn show(&mut self, page: &str, cx: &mut Context<Self>) {
        let page = PAGES.iter().find(|(_, label)| label.to_lowercase().contains(&page.to_lowercase())).map(|(p, _)| *p);
        if let Some(page) = page {
            self.set_page(page, cx);
        }
    }

    fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Notifications {
            // The user may have changed it in System Settings since.
            crate::notify::refresh_permission();
        }
        if page == Page::Calls {
            let list = cx.background_spawn(async { rustymatter_calls::devices() });
            cx.spawn(async move |this, cx| {
                let devices = list.await;
                this.update(cx, |this, cx| {
                    this.audio_devices = devices;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        if page != self.page {
            self.scroll.set_offset(Point::default());
        }
        self.page = page;
        cx.notify();
    }

    /// ⌘F while Settings is open.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Opens the page of the index entry `anchor`, scrolls its row into view and highlights it.
    pub fn reveal(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let Some(entry) = crate::settings_index::entry(anchor) else { return };
        self.set_page(entry.page, cx);
        self.reveal_seq += 1;
        let reveal = Reveal { anchor: entry.anchor, seq: self.reveal_seq, scroll: self.scroll.clone(), pending: std::rc::Rc::new(std::cell::Cell::new(true)) };
        self.reveal = Some(reveal.clone());
        self.encryption.update(cx, |s, cx| s.set_reveal(Some(reveal), cx));
        let seq = self.reveal_seq;
        self._clear_reveal = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REVEAL_FADE + std::time::Duration::from_millis(200)).await;
            this.update(cx, |this, cx| {
                if this.reveal_seq == seq {
                    this.reveal = None;
                    this.encryption.update(cx, |s, cx| s.set_reveal(None, cx));
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn open_result(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(anchor) = self.results.get(ix).map(|h| h.entry.anchor) else { return };
        self.selected = ix;
        self.reveal(anchor, cx);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        let len = self.results.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.results_scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// A settings row with its index anchor (`settings_index::INDEX`).
    fn row(&self, anchor: &'static str, title: &'static str, hint: Option<&'static str>, control: impl IntoElement) -> AnyElement {
        anchored(&[anchor], self.reveal.as_ref(), row(title, hint, control))
    }
}

/// Settings ▸ Appearance ▸ Company badges: every company domain seen on the connected servers (and
/// every domain that has a chosen colour), each with its badge and a row of colours to pick from.
fn company_colors(s: &AppSettings, cx: &App) -> Div {
    use crate::ui::org_badge::{PICKER_COLORS, auto_color, org_of, tile};
    let mut counts: std::collections::BTreeMap<String, (String, usize)> = std::collections::BTreeMap::new();
    for session in cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default() {
        for u in session.read(cx).state.users.values().filter(|u| !u.is_bot && u.delete_at == 0) {
            if let Some(org) = org_of(&u.email) {
                counts.entry(org.domain).or_insert((org.letter, 0)).1 += 1;
            }
        }
    }
    for domain in s.org_colors.keys() {
        counts.entry(domain.clone()).or_insert_with(|| (domain.chars().next().map(String::from).unwrap_or_default(), 0));
    }
    let mut domains: Vec<(String, String, usize)> = counts.into_iter().map(|(d, (l, n))| (d, l, n)).collect();
    domains.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut list = v_flex().pb_2().border_b_1().border_color(color(palette::BORDER));
    list = list.child(
        v_flex()
            .pt_2()
            .pb_1()
            .gap_0p5()
            .child(div().text_color(color(palette::TEXT)).child("Company badge colours"))
            .child(div().text_size(px(12.)).text_color(color(palette::MUTED)).child("Pick a colour per company; Auto picks one from the domain.")),
    );
    if domains.is_empty() {
        return list.child(muted("No companies yet: badges appear once people from a company domain show up."));
    }
    for (ix, (domain, letter, people)) in domains.into_iter().enumerate() {
        let chosen = s.org_colors.get(&domain).copied();
        let current = chosen.unwrap_or_else(|| auto_color(&domain));
        let swatches = PICKER_COLORS.iter().enumerate().map(|(i, c)| {
            let (c, d) = (*c, domain.clone());
            let selected = chosen == Some(c);
            div()
                .id(SharedString::from(format!("org-color-{ix}-{i}")))
                .size(px(18.))
                .rounded(px(4.))
                .bg(color(c))
                .cursor_pointer()
                .border_2()
                .border_color(if selected { color(palette::TEXT) } else { gpui::transparent_black() })
                .hover(|st| st.border_color(color(palette::MUTED_2)))
                .on_click(move |_, _, cx| update(cx, |s| {
                    s.org_colors.insert(d.clone(), c);
                }))
        });
        let d_auto = domain.clone();
        list = list.child(
            h_flex()
                .py_1()
                .gap_2()
                .child(tile(&letter, current, metrics::NAME_FONT))
                .child(div().min_w(px(150.)).text_color(color(palette::TEXT)).child(domain.clone()))
                .child(div().flex_1().text_size(px(12.)).text_color(color(palette::MUTED)).child(match people {
                    0 => String::new(),
                    1 => "1 person".to_string(),
                    n => format!("{n} people"),
                }))
                .child(h_flex().gap_1().children(swatches))
                .child(
                    Button::new(SharedString::from(format!("org-auto-{ix}")))
                        .label("Auto")
                        .small()
                        .ghost()
                        .selected(chosen.is_none())
                        .on_click(move |_, _, cx| update(cx, |s| {
                            s.org_colors.remove(&d_auto);
                        })),
                ),
        );
    }
    list
}

/// Settings ▸ Notifications ▸ Sound: a menu of the sounds this platform has; picking one plays it
/// (on macOS) so you hear what you chose.
fn sound_menu(current: &str) -> impl IntoElement {
    use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
    let label = if current == "none" {
        "None"
    } else {
        crate::notify::SOUNDS.iter().find(|(n, _)| *n == current).map(|(_, l)| *l).unwrap_or("Default")
    };
    let current = current.to_string();
    Button::new("sound")
        .label(label)
        .small()
        .outline()
        .dropdown_caret(true)
        .dropdown_menu(move |menu, _, _| {
            let item = |name: &'static str, label: &'static str| {
                PopupMenuItem::new(label).checked(current == name).on_click(move |_, _, cx| {
                    update(cx, |s| s.sound = name.into());
                    crate::notify::preview_sound(name);
                })
            };
            let mut menu = menu.item(item("none", "None")).separator();
            for (name, label) in crate::notify::SOUNDS {
                menu = menu.item(item(name, label));
            }
            menu.max_h(px(360.)).scrollable(true)
        })
}

/// Picks an audio device. One that was chosen but isn't connected stays chosen; calls use the
/// system's device until it is back.
fn device_menu(
    id: &'static str,
    devices: &[rustymatter_calls::Device],
    current: Option<&str>,
    set: impl Fn(&mut AppSettings, Option<String>) + Copy + 'static,
) -> impl IntoElement {
    use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
    const SYSTEM: &str = "System default";
    let label = match current {
        None => SYSTEM.to_string(),
        Some(c) => devices.iter().find(|d| d.id == c).map_or("Not connected".to_string(), |d| d.name.clone()),
    };
    let (devices, current) = (devices.to_vec(), current.map(str::to_string));
    Button::new(id).label(label).small().outline().dropdown_caret(true).dropdown_menu(move |menu, _, _| {
        let item = |label: String, id: Option<String>| {
            PopupMenuItem::new(label).checked(current == id).on_click(move |_, _, cx| update(cx, |s| set(s, id.clone())))
        };
        let mut menu = menu.item(item(SYSTEM.into(), None)).separator();
        for d in &devices {
            menu = menu.item(item(d.name.clone(), Some(d.id.clone())));
        }
        menu.max_h(px(360.)).scrollable(true)
    })
}

fn section_title(text: &'static str) -> Div {
    div().pt_2().pb_1().text_size(px(12.)).text_color(color(palette::MUTED)).child(text)
}

/// Use [`SettingsView::row`], which gives the row its search anchor.
fn row(title: &'static str, hint: Option<&'static str>, control: impl IntoElement) -> Div {
    h_flex()
        .gap_4()
        .py_2()
        .border_b_1()
        .border_color(color(palette::BORDER))
        .child(
            v_flex()
                .flex_1()
                .gap_0p5()
                .child(div().text_color(color(palette::TEXT)).child(title))
                .when_some(hint, |this, hint| this.child(div().text_size(px(12.)).text_color(color(palette::MUTED)).child(hint))),
        )
        .child(control)
}

fn toggle(id: &'static str, value: bool, set: impl Fn(&mut AppSettings, bool) + 'static) -> Switch {
    Switch::new(id).checked(value).small().on_click(move |on: &bool, _, cx| {
        let on = *on;
        update(cx, |s| set(s, on));
    })
}

/// A row of small buttons, one selected.
fn segmented<T: Copy + PartialEq + 'static>(id: &'static str, options: &[(T, &'static str)], current: T, set: impl Fn(T, &mut App) + 'static) -> Div {
    let set = std::rc::Rc::new(set);
    h_flex().gap_1().children(options.iter().enumerate().map(|(i, (value, label))| {
        let (value, set) = (*value, set.clone());
        Button::new((id, i)).label(*label).small().ghost().selected(value == current).on_click(move |_, _, cx| set(value, cx))
    }))
}

/// "Are you sure?" for Sign out / Remove: the app-wide destructive confirmation (Cancel
/// focused, red button, ↵ and ⎋ cancel).
fn confirm(
    title: String,
    message: &'static str,
    ok: &'static str,
    on_ok: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    crate::dialogs::confirm(title, message, ok, true, move |_, cx| on_ok(cx), window, cx);
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_color(color(palette::MUTED)).line_height(px(18.)).child(text.into())
}

impl SettingsView {
    fn accounts(&self, cx: &mut Context<Self>) -> Div {
        let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
        let page = v_flex().child(section_title("Servers"));
        let mut servers = v_flex();
        if sessions.is_empty() {
            servers = servers.child(muted("No servers yet."));
        }
        for (i, session) in sessions.iter().enumerate() {
            let state = &session.read(cx).state;
            let host = state.server.url.split("://").nth(1).unwrap_or(&state.server.url).to_owned();
            let name = if state.server.name.is_empty() { host.clone() } else { state.server.name.clone() };
            let who = state.me().map(|u| format!("@{}", u.username)).unwrap_or_default();
            let connection = match &state.connection {
                Connection::Online => "Connected".to_owned(),
                Connection::Connecting => "Connecting…".to_owned(),
                Connection::Reconnecting { .. } => "Reconnecting…".to_owned(),
                Connection::Offline => "Offline".to_owned(),
                Connection::AuthExpired => "Signed out".to_owned(),
            };
            let server_id = state.server.id.clone();
            let signed_out = matches!(state.connection, Connection::AuthExpired);
            let host2 = host.clone();
            let (s1, s2) = (session.clone(), server_id.clone());
            servers = servers.child(
                h_flex()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_0p5()
                            .child(h_flex().gap_2().child(div().text_color(color(palette::TEXT)).child(name)).child(muted(who)))
                            .child(div().text_size(px(12.)).text_color(color(palette::MUTED)).child(format!("{host} · {connection}"))),
                    )
                    .child(if signed_out {
                        Button::new(("acct-signin", i))
                            .label("Sign in…")
                            .small()
                            .ghost()
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::AddServer), cx))
                    } else {
                        let host = host.clone();
                        Button::new(("acct-signout", i)).label("Sign out").small().ghost().on_click(move |_, window, cx| {
                            let s1 = s1.clone();
                            confirm(
                                format!("Sign out of {host}?"),
                                if cfg!(target_os = "macos") { "You'll stop receiving messages and notifications from this server until you sign in again. Drafts and cached messages stay on this Mac." } else { "You'll stop receiving messages and notifications from this server until you sign in again. Drafts and cached messages stay on this computer." },
                                "Sign out",
                                move |cx| s1.update(cx, |s, cx| s.sign_out(cx)),
                                window,
                                cx,
                            );
                        })
                    })
                    .child(Button::new(("acct-remove", i)).label("Remove").small().danger().on_click(move |_, window, cx| {
                        let s2 = s2.clone();
                        confirm(
                            format!("Remove {host2}?"),
                            if cfg!(target_os = "macos") { "Signs out and deletes this server's cached messages, files and drafts from this Mac. Your account and messages on the server are not affected." } else { "Signs out and deletes this server's cached messages, files and drafts from this computer. Your account and messages on the server are not affected." },
                            "Remove server",
                            move |cx| Sessions::remove(&s2, cx),
                            window,
                            cx,
                        );
                    })),
            );
        }
        page.child(anchored(&["accounts.servers", "accounts.sign_out", "accounts.remove_server"], self.reveal.as_ref(), servers)).child(anchored(
            &["accounts.add_server"],
            self.reveal.as_ref(),
            h_flex().pt_3().child(
                Button::new("acct-add")
                    .label("Add server…")
                    .small()
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::AddServer), cx)),
            ),
        ))
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Div {
        let s = settings(cx);
        let mut page = v_flex();
        if let Some(session) = crate::session::active_session(cx) {
            let name_format = pref(&session, DISPLAY, "name_format", cx)
                .unwrap_or_else(|| session.read(cx).state.config().teammate_name_display().to_owned());
            let clock24 = pref(&session, DISPLAY, "use_military_time", cx).is_some_and(|v| v == "true");
            let compact = pref(&session, DISPLAY, "message_display", cx).is_some_and(|v| v == "compact");
            let (a, b, c) = (session.clone(), session.clone(), session.clone());
            page = page
                .child(section_title("Account (applies on every device)"))
                .child(self.row(
                    "appearance.name_format",
                    "Show names as",
                    None,
                    segmented(
                        "name-format",
                        &[("username", "Username"), ("nickname_full_name", "Nickname"), ("full_name", "Full name")],
                        match name_format.as_str() {
                            "username" => "username",
                            "nickname_full_name" => "nickname_full_name",
                            _ => "full_name",
                        },
                        move |v, cx| set_pref(&a, DISPLAY, "name_format", v, cx),
                    ),
                ))
                .child(self.row(
                    "appearance.clock24",
                    "24-hour clock",
                    Some("14:02 instead of 2:02 PM"),
                    Switch::new("clock24").checked(clock24).small().on_click(move |on: &bool, _, cx| {
                        set_pref(&b, DISPLAY, "use_military_time", if *on { "true" } else { "false" }, cx)
                    }),
                ))
                .child(self.row(
                    "appearance.compact",
                    "Compact messages",
                    Some("Denser rows without avatars"),
                    Switch::new("compact").checked(compact).small().on_click(move |on: &bool, _, cx| {
                        set_pref(&c, DISPLAY, "message_display", if *on { "compact" } else { "clean" }, cx)
                    }),
                ));
        }
        page.child(section_title(if cfg!(target_os = "macos") { "This Mac" } else { "This computer" }))
            .child(self.row(
                "appearance.theme",
                "Theme",
                None,
                segmented(
                    "theme",
                    &[(ThemeChoice::System, "System"), (ThemeChoice::Light, "Light"), (ThemeChoice::Dark, "Dark")],
                    s.theme,
                    |v, cx| update(cx, |s| s.theme = v),
                ),
            ))
            .child(self.row(
                "appearance.font_size",
                "Message text size",
                None,
                segmented("font-size", &[(12u8, "12"), (13, "13"), (14, "14"), (15, "15"), (16, "16")], s.font_size, |v, cx| {
                    update(cx, |s| s.font_size = v)
                }),
            ))
            .child(self.row("appearance.link_previews", "Link previews", None, toggle("link-previews", s.link_previews, |s, v| s.link_previews = v)))
            .child(self.row("appearance.inline_images", "Inline images", None, toggle("inline-images", s.inline_images, |s, v| s.inline_images = v)))
            .child(self.row(
                "appearance.gifs",
                "Animate GIFs",
                None,
                segmented(
                    "gifs",
                    &[(GifMode::Always, "Always"), (GifMode::Hover, "On hover"), (GifMode::Never, "Never")],
                    s.animate_gifs,
                    |v, cx| update(cx, |s| s.animate_gifs = v),
                ),
            ))
            .child(self.row("appearance.jumbo_emoji", "Large emoji", Some("Messages of only emoji (up to 27) show them big"), toggle("jumbo", s.jumbo_emoji, |s, v| s.jumbo_emoji = v)))
            .child(self.row(
                "appearance.org_badges",
                "Show company badges",
                Some("A small badge after names, based on the domain of their email address."),
                toggle("org-badges", s.org_badges, |s, v| s.org_badges = v),
            ))
            .when(s.org_badges, |page| page.child(anchored(&["appearance.org_colors"], self.reveal.as_ref(), company_colors(&s, cx))))
    }

    fn messages(&self, cx: &mut Context<Self>) -> Div {
        let s = settings(cx);
        let mut page = v_flex().child(section_title("Composer")).child(self.row(
            "messages.cmd_enter",
            if cfg!(target_os = "macos") { "Send with ⌘↵" } else { "Send with Ctrl+Enter" },
            Some("↵ inserts a new line"),
            toggle("cmd-enter", s.send_with_cmd_enter, |s, v| s.send_with_cmd_enter = v),
        ));
        if let Some(session) = crate::session::active_session(cx) {
            let crt = session.read(cx).state.prefs.collapsed_reply_threads().unwrap_or(false);
            let unreads = session.read(cx).state.prefs.unreads_on_top();
            let (a, b) = (session.clone(), session.clone());
            page = page
                .child(section_title("Account (applies on every device)"))
                .child(self.row(
                    "messages.crt",
                    "Collapsed reply threads",
                    Some("Replies stay in threads instead of the channel"),
                    Switch::new("crt").checked(crt).small().on_click(move |on: &bool, _, cx| {
                        set_pref(&a, DISPLAY, "collapsed_reply_threads", if *on { "on" } else { "off" }, cx)
                    }),
                ))
                .child(self.row(
                    "messages.unreads_top",
                    "Group unread channels",
                    Some("Unread channels at the top of the sidebar"),
                    Switch::new("unreads-top").checked(unreads).small().on_click(move |on: &bool, _, cx| {
                        set_pref(&b, SIDEBAR, "show_unread_section", if *on { "true" } else { "false" }, cx)
                    }),
                ));
        }
        page
    }

    fn notifications(&self, cx: &mut Context<Self>) -> Div {
        let s = settings(cx);
        let blocked = match crate::notify::permission(cx) {
            crate::notify::Permission::Denied => Some(("Notifications are off for Rustymatter", "Allow them in System Settings to get banners")),
            crate::notify::Permission::NotDetermined => Some(("Notifications aren't allowed yet", "Allow Rustymatter in System Settings to get banners")),
            _ => None,
        };
        v_flex()
            .child(section_title("Desktop notifications"))
            .when_some(blocked, |page, (title, hint)| {
                page.child(self.row(
                    "notifications.permission",
                    title,
                    Some(hint),
                    Button::new("open-notification-settings")
                        .label("Open System Settings")
                        .small()
                        .on_click(|_, _, cx| crate::notify::open_system_settings(cx)),
                ))
            })
            .child(self.row(
                "notifications.mode",
                "Notify me about",
                None,
                segmented(
                    "notify-mode",
                    &[(NotifyMode::All, "All messages"), (NotifyMode::Mentions, "Mentions and DMs"), (NotifyMode::Off, "Nothing")],
                    s.notify,
                    |v, cx| update(cx, |s| s.notify = v),
                ),
            ))
            .child(self.row(
                "notifications.sound",
                "Sound",
                None,
                sound_menu(&s.sound),
            ))
            .child(self.row(
                "notifications.hide_content",
                "Hide message text",
                Some("Notifications say “New message” instead of the text"),
                toggle("hide-content", s.hide_content, |s, v| s.hide_content = v),
            ))
            .child(section_title(if cfg!(windows) { "Taskbar" } else { "Dock" }))
            .child(self.row("notifications.badge_dot", "Dot for unread messages", Some("Otherwise the badge counts mentions only"), toggle("badge-dot", s.badge_dot, |s, v| s.badge_dot = v)))
            .child(self.row(
                "notifications.bounce",
                if cfg!(windows) { "Flash on mention" } else { "Bounce on mention" },
                None,
                toggle("bounce", s.bounce_on_mention, |s, v| s.bounce_on_mention = v),
            ))
    }

    fn calls(&self, cx: &mut Context<Self>) -> Div {
        let s = settings(cx);
        let (inputs, outputs) = &self.audio_devices;
        v_flex()
            .child(section_title("Voice calls"))
            .child(self.row(
                "calls.input",
                "Microphone",
                None,
                device_menu("call-input", inputs, s.call_input.as_deref(), |s, id| s.call_input = id),
            ))
            .child(self.row(
                "calls.output",
                "Speakers",
                Some("Also for the ringtone"),
                device_menu("call-output", outputs, s.call_output.as_deref(), |s, id| s.call_output = id),
            ))
    }

    fn encryption_page(&self, cx: &mut Context<Self>) -> Div {
        let s = settings(cx);
        v_flex()
            .gap_3()
            .child(self.encryption.clone())
            .child(self.row(
                "encryption.keep_history",
                if cfg!(target_os = "macos") { "Keep decrypted history on this Mac" } else { "Keep decrypted history on this computer" },
                Some("Encrypted messages open instantly and can be searched; stored in Rustymatter's local database"),
                toggle("keep-history", s.keep_decrypted_history, |s, v| s.keep_decrypted_history = v),
            ))
    }
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("⌘K / ⌘T", "Quick switcher"),
    ("⌘F", "Search in channel"),
    ("⌘⇧F", "Search everywhere"),
    ("⌥↑ / ⌥↓", "Previous / next channel"),
    ("⌥⇧↑ / ⌥⇧↓", "Previous / next unread channel"),
    ("⌘[ / ⌘]", "Back / forward"),
    ("⌘⌥↑ / ⌘⌥↓", "Previous / next team"),
    ("⌘1 … ⌘9", "Team 1 … 9"),
    ("⌘⇧A", "Threads"),
    ("⌘⇧D", "Drafts"),
    ("⌘⇧M", "Recent mentions"),
    ("⌘⇧S", "Saved messages"),
    ("⌘.", "Toggle right panel"),
    ("⌘\\ / ⌘⇧L", "Toggle sidebar"),
    ("⌘⇧U", "Upload file"),
    ("⌘⇧E", "Emoji picker"),
    ("⌘N", "New direct message"),
    ("⌘⇧N", "New channel / browse"),
    ("⌘⇧I", "Members panel"),
    ("Esc", "Close panel → cancel reply/edit → mark read and jump to bottom"),
    ("⇧Esc", "Mark all channels read"),
    ("↑ (empty composer)", "Edit last message"),
    ("⇧↑", "Reply to last message"),
    ("⌘B ⌘I ⌘⇧X ⌘E ⌘⌥C ⌘⇧K", "Bold, italic, strike, code, code block, link"),
    ("⌘↵", "Send (in a code block or with ⌘↵ sending)"),
    ("E R T C L P U S ⌫ +", "On a selected message: edit, reply, thread, copy, link, pin, unread, save, delete, react"),
    ("⌘⇧K", "Compare keys (in a direct message)"),
    ("⌘/", "Shortcut list"),
    ("⌘,", "Settings"),
    ("⌘⇧O", "Add server"),
    ("⌘+ ⌘− ⌘0", "Zoom"),
    ("⌘R", "Reconnect and refresh"),
    ("⌘W / ⌘Q", "Hide window / quit"),
];

fn shortcuts() -> Div {
    v_flex().children(SHORTCUTS.iter().map(|(keys, what)| {
        h_flex()
            .gap_4()
            .py_1p5()
            .border_b_1()
            .border_color(color(palette::BORDER))
            .child(div().w(px(200.)).flex_none().font_family(crate::theme::MONO_FAMILY).text_size(px(metrics::MONO_FONT)).text_color(color(palette::MUTED_2)).child(crate::actions::label(keys)))
            // The description takes the rest of the row and wraps inside it.
            .child(div().flex_1().min_w_0().text_color(color(palette::TEXT)).child(*what))
    }))
}

fn about(reveal: Option<&Reveal>) -> Div {
    v_flex()
        .gap_2()
        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Rustymatter"))
        .child(anchored(&["about.version"], reveal, muted(format!("Version {}", env!("CARGO_PKG_VERSION")))))
        .child(muted(if cfg!(target_os = "macos") {
            "A native Mattermost client built with GPUI, with end-to-end encrypted direct and group messages."
        } else if cfg!(target_os = "windows") {
            "A native Mattermost client for Windows, built with GPUI, with end-to-end encrypted direct and group messages."
        } else {
            "A native Mattermost client for Linux, built with GPUI, with end-to-end encrypted direct and group messages."
        }))
}

impl SettingsView {
    /// The settings search results that replace the page list while the search field has text.
    fn search_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.search.read(cx).value().to_string();
        if self.results.is_empty() {
            return div()
                .px(px(8.))
                .py(px(6.))
                .text_size(px(13.))
                .text_color(color(palette::MUTED))
                .child(format!("No settings match “{}”", query.trim()))
                .into_any_element();
        }
        let words = crate::settings_index::words(&query);
        let mark = HighlightStyle { color: Some(color(palette::TEXT)), background_color: Some(color(palette::ACCENT).alpha(0.3)), ..Default::default() };
        let marked = |text: String| {
            let ranges = crate::settings_index::highlight_ranges(&text, &words);
            StyledText::new(text).with_highlights(ranges.into_iter().map(|r| (r, mark)))
        };
        v_flex()
            .id("settings-search-results")
            .flex_1()
            .min_h_0()
            .gap_0p5()
            .track_scroll(&self.results_scroll)
            .overflow_y_scroll()
            .children(self.results.iter().enumerate().map(|(ix, hit)| {
                let e = hit.entry;
                let selected = ix == self.selected;
                let detail = match hit.keyword {
                    Some(k) => format!("{} · {k}", e.description),
                    None => e.description.to_string(),
                };
                v_flex()
                    .id(ix)
                    .flex_none()
                    .px(px(8.))
                    .py(px(5.))
                    .gap_0p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(color(palette::SELECTED)))
                    .when(!selected, |d| d.hover(|s| s.bg(color(palette::HOVER))))
                    .child(div().text_size(px(13.5)).text_color(color(palette::MUTED_2)).child(marked(format!("{} › {}", e.page.label(), e.title))))
                    .child(div().text_size(px(12.)).text_color(color(palette::MUTED)).line_clamp(2).child(marked(detail)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_result(ix, cx)))
            }))
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.search.read(cx).value().trim().is_empty();
        let search = self.search.clone();
        let field = div()
            .pb_1()
            // Esc clears the field first; on an empty field it passes on and closes Settings.
            .on_action(move |_: &Escape, window, cx| {
                if search.read(cx).value().is_empty() {
                    cx.propagate();
                    return;
                }
                search.update(cx, |input, cx| input.set_value("", window, cx));
            })
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if !this.results.is_empty() {
                    this.move_selection(-1, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if !this.results.is_empty() {
                    this.move_selection(1, cx);
                    cx.stop_propagation();
                }
            }))
            .child(Input::new(&self.search).small().cleanable(true).prefix(crate::rail::ico("search").with_size(px(14.)).text_color(color(palette::MUTED))));
        let nav = v_flex().w(px(240.)).flex_none().gap_0p5().p_2().bg(color(palette::SIDEBAR)).border_r_1().border_color(color(palette::BORDER)).child(field);
        let nav = if searching { nav.child(self.search_results(cx)) } else { nav.children(
            PAGES.iter().map(|(page, label)| {
                let page = *page;
                let active = page == self.page;
                div()
                    .id(*label)
                    .h(px(metrics::ROW_H))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(color(if active { palette::TEXT } else { palette::MUTED_2 }))
                    .when(active, |d| d.bg(color(palette::SELECTED)))
                    .when(!active, |d| d.hover(|s| s.bg(color(palette::HOVER))))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_page(page, cx)))
            }),
        ) };
        let title = PAGES.iter().find(|(p, _)| *p == self.page).map(|(_, l)| *l).unwrap_or("");
        let content: AnyElement = match self.page {
            Page::Accounts => self.accounts(cx).into_any_element(),
            Page::Appearance => self.appearance(cx).into_any_element(),
            Page::Messages => self.messages(cx).into_any_element(),
            Page::Notifications => self.notifications(cx).into_any_element(),
            Page::Calls => self.calls(cx).into_any_element(),
            Page::Encryption => self.encryption_page(cx).into_any_element(),
            Page::Shortcuts => anchored(&["shortcuts.list"], self.reveal.as_ref(), shortcuts()),
            Page::About => about(self.reveal.as_ref()).into_any_element(),
        };
        h_flex()
            .size_full()
            .items_start()
            .bg(color(palette::BG))
            .text_size(px(metrics::UI_FONT))
            .text_color(color(palette::TEXT))
            .child(nav.h_full())
            .child(
                div().id("settings-scroll").flex_1().h_full().track_scroll(&self.scroll).overflow_y_scroll().child(
                    v_flex()
                        .max_w(px(640.))
                        .px_6()
                        .py_5()
                        .gap_1()
                        .child(div().pb_2().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(content),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{AppSettings, GifMode, NotifyMode};
    use std::collections::HashMap;

    #[test]
    fn settings_round_trip_through_key_values() {
        let custom = AppSettings {
            notify: NotifyMode::Off,
            // Each platform has its own sounds; the first is the default.
            sound: crate::notify::SOUNDS[1].0.into(),
            hide_content: true,
            font_size: 16,
            animate_gifs: GifMode::Hover,
            keep_decrypted_history: false,
            ..AppSettings::default()
        };
        let stored: HashMap<&str, String> = custom.pairs().into_iter().collect();
        assert_eq!(AppSettings::load(|k| stored.get(k).cloned()), custom);
        assert_eq!(AppSettings::load(|_| None), AppSettings::default());
        assert_eq!(AppSettings::load(|k| (k == "display.font_size").then(|| "99".into())).font_size, 14);
    }
}
