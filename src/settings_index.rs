//! Settings search (DESIGN.md §5.12): one static index of every row on the Settings pages, and
//! the matcher behind the Settings sidebar search and the "Settings" group of the ⌘K switcher.
//!
//! Every row the Settings pages draw is wrapped with its anchor id (`SettingsView::row`,
//! `settings::anchored`); `tests::every_row_is_indexed` fails when a row has no entry here.

use crate::settings::Page;
use rustymatter_store::search::match_rank;
use std::ops::Range;

pub struct Entry {
    pub page: Page,
    pub section: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Synonyms and words people may search for that are not in the title.
    pub keywords: &'static [&'static str],
    /// Stable id of the row, `<page>.<setting>`.
    pub anchor: &'static str,
}

const MAC: bool = cfg!(target_os = "macos");
const THIS_DEVICE: &str = if MAC { "This Mac" } else { "This computer" };
const ACCOUNT: &str = "Account (applies on every device)";

macro_rules! entry {
    ($page:ident, $section:expr, $title:expr, $description:expr, [$($kw:expr),* $(,)?], $anchor:expr) => {
        Entry { page: Page::$page, section: $section, title: $title, description: $description, keywords: &[$($kw),*], anchor: $anchor }
    };
}

/// The section with the app icon's badge.
const DOCK: &str = if cfg!(windows) { "Taskbar" } else { "Dock" };

pub static INDEX: &[Entry] = &[
    // ---- Accounts
    entry!(Accounts, "Servers", "Servers", "The servers you're signed in to and whether they're connected", ["account", "server", "connection", "status", "online", "offline", "workspace"], "accounts.servers"),
    entry!(Accounts, "Servers", "Sign out", "Sign out of a server; drafts and cached messages stay", ["logout", "log out", "sign off", "session", "account"], "accounts.sign_out"),
    entry!(Accounts, "Servers", "Remove server", "Sign out and delete a server's cached messages, files and drafts", ["delete", "forget", "cache", "clear data", "account"], "accounts.remove_server"),
    entry!(Accounts, "Servers", "Add server…", "Sign in to another Mattermost server", ["login", "log in", "sign in", "new account", "connect", "workspace"], "accounts.add_server"),
    // ---- Appearance
    entry!(Appearance, ACCOUNT, "Show names as", "Username, nickname or full name", ["display name", "username", "nickname", "full name", "teammate", "format"], "appearance.name_format"),
    entry!(Appearance, ACCOUNT, "24-hour clock", "14:02 instead of 2:02 PM", ["time", "format", "am pm", "12-hour", "military", "clock", "timestamp"], "appearance.clock24"),
    entry!(Appearance, ACCOUNT, "Compact messages", "Denser rows without avatars", ["density", "layout", "theme", "dense", "cozy", "avatars", "display mode"], "appearance.compact"),
    entry!(Appearance, THIS_DEVICE, "Theme", "Light, dark or the same as the system", ["light", "dark", "mode", "dark mode", "light mode", "system", "appearance", "colours", "colors", "night"], "appearance.theme"),
    entry!(Appearance, THIS_DEVICE, "Message text size", "Font size of the messages", ["font", "text", "zoom", "bigger", "smaller", "scale", "theme", "layout"], "appearance.font_size"),
    entry!(Appearance, THIS_DEVICE, "Link previews", "A preview card under messages with links", ["url", "embed", "unfurl", "opengraph", "website"], "appearance.link_previews"),
    entry!(Appearance, THIS_DEVICE, "Inline images", "Show images in the conversation", ["pictures", "photos", "attachments", "media", "thumbnails"], "appearance.inline_images"),
    entry!(Appearance, THIS_DEVICE, "Animate GIFs", "Always, on hover or never", ["gif", "animation", "autoplay", "motion", "play"], "appearance.gifs"),
    entry!(Appearance, THIS_DEVICE, "Large emoji", "Messages of only emoji (up to 27) show them big", ["jumbo", "emoji", "big", "emoticon", "smiley"], "appearance.jumbo_emoji"),
    entry!(Appearance, THIS_DEVICE, "Show company badges", "A small badge after names, based on the domain of their email address", ["badge", "domain", "org", "organization", "company", "email"], "appearance.org_badges"),
    entry!(Appearance, THIS_DEVICE, "Company badge colours", "Pick a colour per company badge", ["badge", "colour", "color", "company", "domain", "label", "org"], "appearance.org_colors"),
    // ---- Messages
    entry!(Messages, "Composer", if MAC { "Send with ⌘↵" } else { "Send with Ctrl+Enter" }, "↵ inserts a new line", ["enter", "return", "newline", "cmd", "ctrl", "send", "shortcut"], "messages.cmd_enter"),
    entry!(Messages, ACCOUNT, "Collapsed reply threads", "Replies stay in threads instead of the channel", ["threads", "replies", "crt", "collapse"], "messages.crt"),
    entry!(Messages, ACCOUNT, "Group unread channels", "Unread channels at the top of the sidebar", ["sidebar", "unread", "sort", "order", "top"], "messages.unreads_top"),
    // ---- Notifications
    entry!(Notifications, "Desktop notifications", "Allow notifications", "Shown when notifications are off for Rustymatter in System Settings", ["permission", "system settings", "banners", "blocked", "allow"], "notifications.permission"),
    entry!(Notifications, "Desktop notifications", "Notify me about", "All messages, mentions and DMs, or nothing", ["alerts", "banners", "mentions", "dm", "mute", "desktop", "do not disturb"], "notifications.mode"),
    entry!(Notifications, "Desktop notifications", "Sound", "The sound a notification plays", ["audio", "ping", "chime", "silent", "alert", "glass", "pop", "tink", "purr", "submarine", "effect"], "notifications.sound"),
    entry!(Notifications, "Desktop notifications", "Hide message text", "Notifications say “New message” instead of the text", ["privacy", "preview", "content", "private"], "notifications.hide_content"),
    entry!(Notifications, DOCK, "Dot for unread messages", "Otherwise the badge counts mentions only", ["dock", "taskbar", "badge", "dot", "unread", "count", "icon"], "notifications.badge_dot"),
    entry!(
        Notifications,
        DOCK,
        if cfg!(windows) { "Flash on mention" } else { "Bounce on mention" },
        if cfg!(windows) { "The taskbar button flashes when someone mentions you" } else { "The Dock icon bounces when someone mentions you" },
        ["dock", "taskbar", "flash", "attention", "jump", "icon"],
        "notifications.bounce"
    ),
    // ---- Calls
    entry!(Calls, "Voice calls", "Microphone", "The microphone voice calls use", ["audio", "input", "device", "headset", "call", "voice"], "calls.input"),
    entry!(Calls, "Voice calls", "Speakers", "Where voice calls and the ringtone play", ["audio", "output", "device", "headphones", "headset", "call", "voice", "ring"], "calls.output"),
    // ---- Encryption
    entry!(Encryption, "Encryption", if MAC { "Encryption on this Mac" } else { "Encryption on this computer" }, "End-to-end encryption for direct and group messages", ["e2ee", "end-to-end", "encrypt", "security", "privacy", "lock", "enable"], "encryption.enabled"),
    entry!(Encryption, "Encryption", "Set up encryption", "Create keys, or get them from your other device", ["setup", "keys", "new device", "transfer", "request keys"], "encryption.setup"),
    entry!(Encryption, "Encryption", "Devices in your profile", "The devices that have encryption keys for your account", ["devices", "computers", "sessions", "keys"], "encryption.devices"),
    entry!(Encryption, "Encryption", "Fingerprint", "Your key's fingerprint, to compare with someone", ["verify", "verification", "safety number", "compare keys", "key"], "encryption.fingerprint"),
    entry!(Encryption, "Encryption", "Copy key…", "Copy your private key to use it on another device", ["export", "backup", "transfer"], "encryption.copy_key"),
    entry!(Encryption, "Encryption", "Paste key…", "Use a key copied from another device", ["import", "restore", "transfer"], "encryption.paste_key"),
    entry!(Encryption, "Encryption", "Reset keys…", "Replace your encryption keys with new ones", ["regenerate", "new keys", "lost"], "encryption.reset_keys"),
    entry!(Encryption, "Encryption", if MAC { "Keep decrypted history on this Mac" } else { "Keep decrypted history on this computer" }, "Encrypted messages open instantly and can be searched", ["cache", "history", "search", "local", "database", "storage"], "encryption.keep_history"),
    // ---- Keyboard shortcuts
    entry!(Shortcuts, "Keyboard shortcuts", "Shortcut list", "Every keyboard shortcut in Rustymatter", ["keys", "hotkeys", "keybindings", "shortcuts", "keyboard"], "shortcuts.list"),
    // ---- About
    entry!(About, "About", "Version", "Rustymatter's version", ["about", "build", "release", "update"], "about.version"),
];

pub fn entry(anchor: &str) -> Option<&'static Entry> {
    INDEX.iter().find(|e| e.anchor == anchor)
}

/// The lowercase words of a query.
pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(|w| w.trim_matches(|c: char| matches!(c, '›' | '>' | ',')).to_lowercase()).filter(|w| !w.is_empty()).collect()
}

/// A word of the query rank at or below this is a fuzzy (subsequence) match.
const FUZZY: u32 = 7;
/// Word ranks at or below this are good enough to show in the ⌘K switcher.
const STRONG: u32 = 3;

pub struct Hit {
    pub entry: &'static Entry,
    /// Lower is better.
    pub score: u32,
    /// Every word matched the start of a word in the title or a keyword (or the page name).
    pub strong: bool,
    /// A keyword that matched but is not in the title or description, to show why it matched.
    pub keyword: Option<&'static str>,
}

/// How well `word` matches `entry` (lower is better), and the keyword it matched if that was best.
fn word_rank(e: &'static Entry, word: &str) -> Option<(u32, Option<&'static str>)> {
    let mut best: Option<(u32, Option<&'static str>)> = None;
    let mut consider = |rank: Option<u32>, max: u32, penalty: u32, keyword: Option<&'static str>| {
        if let Some(r) = rank.filter(|r| *r <= max)
            && best.is_none_or(|(b, _)| r + penalty < b)
        {
            best = Some((r + penalty, keyword));
        }
    };
    consider(match_rank(e.title, word), FUZZY, 0, None);
    for k in e.keywords {
        // Behind a title match of the same quality.
        consider(match_rank(k, word), 2, 3, Some(*k));
    }
    consider(match_rank(e.page.label(), word), 2, 2, None);
    consider(match_rank(e.section, word), 2, 3, None);
    consider(match_rank(e.description, word), 2, 3, None);
    best
}

/// The index entries matching `query`, best first. An empty query matches nothing.
pub fn search(query: &str) -> Vec<Hit> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(Hit, u32, usize)> = Vec::new();
    'entries: for (ix, e) in INDEX.iter().enumerate() {
        let (mut score, mut worst, mut keyword) = (0, 0, None);
        for w in &words {
            let Some((r, k)) = word_rank(e, w) else { continue 'entries };
            score += r;
            worst = worst.max(r);
            // Only worth showing when the visible text doesn't explain the match.
            if let Some(k) = k.filter(|_| keyword.is_none()) {
                let visible = |t: &str| t.to_lowercase().contains(w.as_str());
                if !visible(e.title) && !visible(e.description) && !visible(e.page.label()) {
                    keyword = Some(k);
                }
            }
        }
        hits.push((Hit { entry: e, score, strong: worst <= STRONG, keyword }, worst, ix));
    }
    // Fuzzy matches only when nothing matches better.
    if hits.iter().any(|(_, worst, _)| *worst < FUZZY) {
        hits.retain(|(_, worst, _)| *worst < FUZZY);
    }
    hits.sort_by_key(|(h, _, ix)| (h.score, *ix));
    hits.into_iter().map(|(h, _, _)| h).collect()
}

/// Byte ranges of `text` to highlight for the query `words`: each word where it starts a word in
/// the text, else its first occurrence anywhere. Sorted and merged.
pub fn highlight_ranges(text: &str, words: &[String]) -> Vec<Range<usize>> {
    // Lowercased chars with the byte range of the original char they come from.
    let mut low: Vec<(char, usize, usize, bool)> = Vec::new();
    let mut prev_alnum = false;
    for (i, ch) in text.char_indices() {
        let word_start = !prev_alnum;
        for l in ch.to_lowercase() {
            low.push((l, i, i + ch.len_utf8(), word_start));
        }
        prev_alnum = ch.is_alphanumeric();
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    for w in words {
        let w: Vec<char> = w.chars().collect();
        if w.is_empty() || w.len() > low.len() {
            continue;
        }
        let at = |s: usize| low[s..s + w.len()].iter().zip(&w).all(|(a, b)| a.0 == *b);
        let starts: Vec<usize> = (0..=low.len() - w.len()).filter(|&s| at(s)).collect();
        let word_starts: Vec<usize> = starts.iter().copied().filter(|&s| low[s].3).collect();
        let chosen = if word_starts.is_empty() { starts.into_iter().take(1).collect() } else { word_starts };
        out.extend(chosen.into_iter().map(|s| low[s].1..low[s + w.len() - 1].2));
    }
    out.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for r in out {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The anchor literals in a source file: the first string argument of every `.row(` call and
    /// every string in an `anchored(&[..]` list.
    fn source_anchors(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = src;
        while let Some(pos) = rest.find("row(").into_iter().chain(rest.find("anchored(")).min() {
            let is_row = rest[pos..].starts_with("row(");
            let after = &rest[pos + if is_row { 4 } else { 9 }..];
            rest = after;
            // `fn row(` / `fn anchored(` definitions and other `row(` calls (e.g. `device_row(`).
            let before = &src[..src.len() - after.len() - if is_row { 4 } else { 9 }];
            if before.ends_with("fn ") || (is_row && !before.ends_with(".") && !before.ends_with("self.")) {
                continue;
            }
            let args = after.trim_start();
            if is_row {
                if let Some(lit) = args.strip_prefix('"') {
                    out.push(lit[..lit.find('"').unwrap()].to_string());
                } else {
                    out.push(format!("<row without a literal anchor: {}>", &args[..args.len().min(40)]));
                }
            } else if let Some(list) = args.strip_prefix("&[") {
                let list = &list[..list.find(']').unwrap()];
                // String literals only (`SettingsView::row` passes its `anchor` parameter on).
                out.extend(list.split(',').map(str::trim).filter(|s| s.starts_with('"')).map(|s| s.trim_matches('"').to_string()));
            }
        }
        out
    }

    #[test]
    fn every_row_is_indexed() {
        let mut used: BTreeSet<String> = BTreeSet::new();
        for src in [include_str!("settings.rs"), include_str!("e2ee/settings_section.rs")] {
            used.extend(source_anchors(src));
        }
        let indexed: BTreeSet<String> = INDEX.iter().map(|e| e.anchor.to_string()).collect();
        let missing: Vec<&String> = used.difference(&indexed).collect();
        assert!(missing.is_empty(), "settings rows without an index entry: {missing:?}");
        let unused: Vec<&String> = indexed.difference(&used).collect();
        assert!(unused.is_empty(), "index entries without a row: {unused:?}");
        assert_eq!(indexed.len(), INDEX.len(), "duplicate anchors");
        for page in crate::settings::Page::ALL {
            assert!(INDEX.iter().any(|e| e.page == *page), "page {} has no index entry", page.label());
        }
        for e in INDEX {
            assert!(e.anchor.starts_with(&format!("{}.", e.page.key())), "{} is not on page {}", e.anchor, e.page.key());
        }
    }

    fn titles(q: &str) -> Vec<&'static str> {
        search(q).iter().map(|h| h.entry.title).collect()
    }

    #[test]
    fn finds_settings_by_title_keyword_and_page() {
        assert_eq!(titles("badge")[0], "Show company badges");
        assert!(titles("badge").contains(&"Dot for unread messages"));
        assert_eq!(titles("gif")[0], "Animate GIFs");
        assert_eq!(titles("autoplay"), ["Animate GIFs"]);
        assert_eq!(titles("CLOCK")[0], "24-hour clock");
        assert_eq!(titles("am pm"), ["24-hour clock"]);
        assert!(titles("density").contains(&"Compact messages"));
        assert!(titles("notif").len() >= 5);
        assert!(titles("key").contains(&"Reset keys…"));
        assert!(titles("key")[0].contains("key"), "title matches first: {:?}", titles("key"));
        assert!(titles("key").contains(&"Shortcut list"));
        assert!(titles("theme").contains(&"Compact messages"));
        assert!(titles("domain").contains(&"Show company badges"));
        assert!(titles("zzzz").is_empty());
        assert!(search("").is_empty());
        // A keyword that isn't visible is reported; a visible title word is not.
        assert_eq!(search("autoplay")[0].keyword, Some("autoplay"));
        assert_eq!(search("gif")[0].keyword, None);
        assert!(search("gif")[0].strong);
        // Fuzzy only as a fallback.
        assert_eq!(titles("cmpct"), ["Compact messages"]);
        assert!(!search("cmpct")[0].strong);
    }

    #[test]
    fn highlights_word_starts_case_insensitively() {
        let w = words("gif");
        assert_eq!(highlight_ranges("Appearance › Animate GIFs", &w), vec![23..26]);
        assert_eq!(highlight_ranges("Notifications", &words("cat")), vec![6..9]);
        assert_eq!(highlight_ranges("24-hour clock", &words("hour clo")), vec![3..7, 8..11]);
        assert!(highlight_ranges("abc", &words("x")).is_empty());
        assert_eq!(highlight_ranges("Ünïcode ünï", &words("ünï")), vec![0..5, 10..15]);
    }
}
