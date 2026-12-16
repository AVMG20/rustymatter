//! App-level actions, key bindings and the macOS menu bar (DESIGN.md §5.13).
//!
//! Bindings are written with `cmd-`; [`key`] turns that into `ctrl-` on Linux / Windows (GPUI's
//! "secondary" modifier, which `KeyBinding::new` can't parse itself). Shortcut text shown in the
//! UI goes through [`label`].
use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions};
use gpui_component::input;

actions!(
    rustymatter,
    [
        Quit,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        Minimize,
        Zoom,
        CloseWindow,
        ToggleSidebar,
        TogglePanel,
        QuickSwitcher,
        PrevChannel,
        NextChannel,
        PrevUnread,
        NextUnread,
        GoBack,
        GoForward,
        PrevTeam,
        NextTeam,
        SelectTeam1,
        SelectTeam2,
        SelectTeam3,
        SelectTeam4,
        SelectTeam5,
        SelectTeam6,
        SelectTeam7,
        SelectTeam8,
        SelectTeam9,
        OpenThreads,
        OpenDrafts,
        OpenMentions,
        OpenSaved,
        OpenPinned,
        OpenChannelFiles,
        SearchChannel,
        SearchAll,
        NewDirectMessage,
        BrowseChannels,
        OpenSettings,
        AddServer,
        Reconnect,
        MarkAllRead,
        ToggleMembers,
        CompareKeys,
        OpenEncryptionSettings,
        ShowShortcuts,
        FocusComposer,
        Dismiss,
    ]
);

pub fn init(cx: &mut App) {
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOtherApps, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new(key("cmd-q"), Quit, None),
        KeyBinding::new(key("cmd-w"), CloseWindow, None),
        KeyBinding::new(key("cmd-\\"), ToggleSidebar, None),
        KeyBinding::new(key("cmd-shift-l"), ToggleSidebar, None),
        KeyBinding::new(key("cmd-."), TogglePanel, None),
        KeyBinding::new(key("cmd-k"), QuickSwitcher, None),
        KeyBinding::new(key("cmd-t"), QuickSwitcher, None),
        KeyBinding::new("alt-up", PrevChannel, None),
        KeyBinding::new("alt-down", NextChannel, None),
        KeyBinding::new("alt-shift-up", PrevUnread, None),
        KeyBinding::new("alt-shift-down", NextUnread, None),
        KeyBinding::new(key("cmd-["), GoBack, None),
        KeyBinding::new(key("cmd-]"), GoForward, None),
        KeyBinding::new(key("cmd-alt-up"), PrevTeam, None),
        KeyBinding::new(key("cmd-alt-down"), NextTeam, None),
        KeyBinding::new(key("cmd-1"), SelectTeam1, None),
        KeyBinding::new(key("cmd-2"), SelectTeam2, None),
        KeyBinding::new(key("cmd-3"), SelectTeam3, None),
        KeyBinding::new(key("cmd-4"), SelectTeam4, None),
        KeyBinding::new(key("cmd-5"), SelectTeam5, None),
        KeyBinding::new(key("cmd-6"), SelectTeam6, None),
        KeyBinding::new(key("cmd-7"), SelectTeam7, None),
        KeyBinding::new(key("cmd-8"), SelectTeam8, None),
        KeyBinding::new(key("cmd-9"), SelectTeam9, None),
        KeyBinding::new(key("cmd-shift-a"), OpenThreads, None),
        KeyBinding::new(key("cmd-shift-d"), OpenDrafts, None),
        KeyBinding::new(key("cmd-shift-m"), OpenMentions, None),
        KeyBinding::new(key("cmd-shift-s"), OpenSaved, None),
        KeyBinding::new(key("cmd-f"), SearchChannel, None),
        KeyBinding::new(key("cmd-shift-f"), SearchAll, None),
        KeyBinding::new(key("cmd-n"), NewDirectMessage, None),
        KeyBinding::new(key("cmd-shift-n"), BrowseChannels, None),
        KeyBinding::new(key("cmd-,"), OpenSettings, None),
        KeyBinding::new(key("cmd-shift-o"), AddServer, None),
        KeyBinding::new(key("cmd-r"), Reconnect, None),
        KeyBinding::new("shift-escape", MarkAllRead, None),
        KeyBinding::new(key("cmd-shift-i"), ToggleMembers, None),
        KeyBinding::new(key("cmd-/"), ShowShortcuts, None),
        KeyBinding::new("escape", Dismiss, Some("Shell")),
    ]);

    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
    // ⌘W hides the app (it keeps running for notifications); the dock icon brings it back.
    // Linux / Windows have no dock to bring it back from: minimize instead.
    if cfg!(target_os = "macos") {
        cx.on_action(|_: &CloseWindow, cx| cx.hide());
    } else {
        cx.on_action(|_: &CloseWindow, cx| {
            cx.defer(|cx| {
                if let Some(window) = cx.active_window() {
                    window.update(cx, |_, window, _| window.minimize_window()).ok();
                }
            })
        });
    }
    cx.on_action(|_: &Minimize, cx| {
        cx.defer(|cx| {
            if let Some(window) = cx.active_window() {
                window.update(cx, |_, window, _| window.minimize_window()).ok();
            }
        })
    });
    cx.on_action(|_: &Zoom, cx| {
        cx.defer(|cx| {
            if let Some(window) = cx.active_window() {
                window.update(cx, |_, window, _| window.zoom_window()).ok();
            }
        })
    });
    set_menus(cx);
}

/// A binding written for macOS (`cmd-k`) with `cmd` as ctrl on Linux / Windows.
pub fn key(keystrokes: &'static str) -> &'static str {
    if cfg!(target_os = "macos") || !keystrokes.contains("cmd") {
        return keystrokes;
    }
    // Built once per binding at startup.
    Box::leak(keystrokes.split(' ').map(ctrl_for_cmd).collect::<Vec<_>>().join(" ").into_boxed_str())
}

/// `cmd-shift-k` → `ctrl-shift-k` (one keystroke; `cmd--` keeps its `-` key).
pub fn ctrl_for_cmd(keystroke: &str) -> String {
    let mut parts: Vec<&str> = keystroke.split('-').collect();
    let n = parts.len();
    for (i, p) in parts.iter_mut().enumerate() {
        // Only modifiers: the last component is the key itself.
        if i + 1 < n && p.eq_ignore_ascii_case("cmd") {
            *p = "ctrl";
        }
    }
    parts.join("-")
}

/// Shortcut text as the user should read it: macOS glyphs (`⇧⌘N`) unchanged on macOS,
/// `Ctrl+Shift+N` on Linux / Windows. Handles lists like `⌘B ⌘I` and `⌘[ / ⌘]`.
pub fn label(text: &str) -> String {
    if cfg!(target_os = "macos") {
        return text.to_string();
    }
    to_pc_label(text)
}

fn to_pc_label(text: &str) -> String {
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '⌘' | '⌃' => ctrl = true,
            '⌥' => alt = true,
            '⇧' => shift = true,
            _ => {
                if ctrl || alt || shift {
                    let mods: Vec<&str> = [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")].iter().filter(|m| m.0).map(|m| m.1).collect();
                    out.push_str(&mods.join("+"));
                    // "⇧-click" stays "Shift-click".
                    if c != '-' {
                        out.push('+');
                    }
                    (ctrl, alt, shift) = (false, false, false);
                }
                match c {
                    '↵' => out.push_str("Enter"),
                    '−' => out.push('-'),
                    _ => out.push(c),
                }
            }
        }
    }
    out
}

fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Rustymatter").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Add Server…", AddServer),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Rustymatter", HideApp),
            MenuItem::action("Hide Others", HideOtherApps),
            MenuItem::action("Show All", ShowAllApps),
            MenuItem::separator(),
            MenuItem::action("Quit Rustymatter", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Direct Message…", NewDirectMessage),
            MenuItem::action("Browse Channels…", BrowseChannels),
            MenuItem::separator(),
            MenuItem::action("Quick Switcher…", QuickSwitcher),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find in Channel…", SearchChannel),
            MenuItem::action("Search Everywhere…", SearchAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Right Panel", TogglePanel),
            MenuItem::action("Members", ToggleMembers),
            MenuItem::separator(),
            MenuItem::action("Threads", OpenThreads),
            MenuItem::action("Drafts", OpenDrafts),
            MenuItem::action("Recent Mentions", OpenMentions),
            MenuItem::action("Saved Messages", OpenSaved),
            MenuItem::action("Pinned Messages", OpenPinned),
            MenuItem::action("Channel Files", OpenChannelFiles),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Back", GoBack),
            MenuItem::action("Forward", GoForward),
            MenuItem::separator(),
            MenuItem::action("Previous Channel", PrevChannel),
            MenuItem::action("Next Channel", NextChannel),
            MenuItem::action("Previous Unread Channel", PrevUnread),
            MenuItem::action("Next Unread Channel", NextUnread),
            MenuItem::separator(),
            MenuItem::action("Previous Team", PrevTeam),
            MenuItem::action("Next Team", NextTeam),
            MenuItem::separator(),
            MenuItem::action("Mark All as Read", MarkAllRead),
            MenuItem::action("Reconnect", Reconnect),
        ]),
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
        Menu::new("Help").items([MenuItem::action("Keyboard Shortcuts", ShowShortcuts)]),
    ]);
}

#[cfg(test)]
mod tests {
    use super::{ctrl_for_cmd, to_pc_label};

    #[test]
    fn pc_labels() {
        assert_eq!(to_pc_label("⇧⌘N"), "Ctrl+Shift+N");
        assert_eq!(to_pc_label("⌘K / ⌘T"), "Ctrl+K / Ctrl+T");
        assert_eq!(to_pc_label("⌘⌥↑ / ⌘⌥↓"), "Ctrl+Alt+↑ / Ctrl+Alt+↓");
        assert_eq!(to_pc_label("⌘B ⌘I ⌘⇧X"), "Ctrl+B Ctrl+I Ctrl+Shift+X");
        assert_eq!(to_pc_label("Send with ⌘↵"), "Send with Ctrl+Enter");
        assert_eq!(to_pc_label("⇧-click"), "Shift-click");
        assert_eq!(to_pc_label("⇧Esc"), "Shift+Esc");
        assert_eq!(to_pc_label("Zoom out (⌘−)"), "Zoom out (Ctrl+-)");
    }

    #[test]
    fn ctrl_bindings() {
        assert_eq!(ctrl_for_cmd("cmd-shift-k"), "ctrl-shift-k");
        assert_eq!(ctrl_for_cmd("alt-cmd-h"), "alt-ctrl-h");
        assert_eq!(ctrl_for_cmd("cmd--"), "ctrl--");
        assert_eq!(ctrl_for_cmd("shift-escape"), "shift-escape");
    }
}
