//! "Recently used" emoji, kept in Mattermost's own preference so the list is shared with the
//! official web and mobile apps: category `recent_emojis`, name = the user's id, value = a JSON
//! array `[{"name":"+1","usageCount":3}, …]`.
//!
//! The web app keeps that array sorted by `usageCount` ascending and shows it reversed (last =
//! first in the picker). Rustymatter writes it in recency order (most recent last) with the
//! counts kept up to date, so both clients read the end of the array as "most relevant". Older
//! servers stored a plain array of names (`["smile","+1"]`); that form is read too.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::Preference;
use crate::state::{ServerState, pref};

/// Entries kept in the preference (the web app keeps 27).
pub const MAX_STORED: usize = 27;
/// Entries shown in the picker's "Recently used" section.
pub const SHOWN: usize = 20;
/// Filler for new users (and users with only a few recents): the most used emoji in chat apps,
/// by their Mattermost short names.
pub const POPULAR: [&str; 20] = [
    "+1",
    "heart",
    "joy",
    "pray",
    "blush",
    "tada",
    "fire",
    "eyes",
    "white_check_mark",
    "heart_eyes",
    "thinking_face",
    "sweat_smile",
    "clap",
    "sob",
    "100",
    "raised_hands",
    "grin",
    "wink",
    "ok_hand",
    "rocket",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEmoji {
    pub name: String,
    #[serde(rename = "usageCount")]
    pub usage_count: u64,
}

/// Parses the preference value, in stored order (most recent last). Unreadable values give an
/// empty list; duplicate names keep their last position.
pub fn parse(value: &str) -> Vec<RecentEmoji> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(value) else { return Vec::new() };
    let mut out: Vec<RecentEmoji> = Vec::new();
    for item in items {
        let entry = match item {
            Value::String(name) => RecentEmoji { name, usage_count: 1 },
            Value::Object(map) => {
                let Some(name) = map.get("name").and_then(Value::as_str) else { continue };
                let usage_count = map.get("usageCount").and_then(Value::as_u64).unwrap_or(1).max(1);
                RecentEmoji { name: name.to_string(), usage_count }
            }
            _ => continue,
        };
        if entry.name.is_empty() {
            continue;
        }
        out.retain(|e| e.name != entry.name);
        out.push(entry);
    }
    out
}

pub fn serialize(list: &[RecentEmoji]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".into())
}

/// Records one use of `name`: it moves to the end (most recent) with its count raised, and the
/// oldest entries beyond [`MAX_STORED`] are dropped.
pub fn record(list: &mut Vec<RecentEmoji>, name: &str) {
    let usage_count = match list.iter().position(|e| e.name == name) {
        Some(ix) => list.remove(ix).usage_count + 1,
        None => 1,
    };
    list.push(RecentEmoji { name: name.to_string(), usage_count });
    if list.len() > MAX_STORED {
        list.drain(..list.len() - MAX_STORED);
    }
}

/// Names, most recent first.
pub fn names(list: &[RecentEmoji]) -> Vec<String> {
    list.iter().rev().map(|e| e.name.clone()).collect()
}

/// The first `n` of `recent` that `keep` accepts, then [`POPULAR`] emoji that aren't in there yet,
/// up to `n` in all.
pub fn with_popular(recent: &[String], n: usize, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(n);
    for name in recent.iter().map(String::as_str).chain(POPULAR) {
        if out.len() >= n {
            break;
        }
        if keep(name) && !out.iter().any(|e| e == name) {
            out.push(name.to_string());
        }
    }
    out
}

impl ServerState {
    /// The stored recents (most recent last).
    pub fn recent_emoji(&self) -> Vec<RecentEmoji> {
        self.prefs.get(pref::RECENT_EMOJIS, &self.me).map(parse).unwrap_or_default()
    }

    /// Recently used emoji names, most recent first (no popular filler).
    pub fn recent_emoji_names(&self) -> Vec<String> {
        names(&self.recent_emoji())
    }

    /// The preference holding `list`.
    pub fn recent_emoji_pref(&self, list: &[RecentEmoji]) -> Preference {
        Preference { user_id: self.me.clone(), category: pref::RECENT_EMOJIS.into(), name: self.me.clone(), value: serialize(list) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, usage_count: u64) -> RecentEmoji {
        RecentEmoji { name: name.into(), usage_count }
    }

    #[test]
    fn parses_web_app_format() {
        let list = parse(r#"[{"name":"smile","usageCount":1},{"name":"+1","usageCount":4}]"#);
        assert_eq!(list, vec![e("smile", 1), e("+1", 4)]);
        assert_eq!(names(&list), vec!["+1".to_string(), "smile".to_string()]);
    }

    #[test]
    fn parses_legacy_names_and_skips_junk() {
        assert_eq!(parse(r#"["tada","+1"]"#), vec![e("tada", 1), e("+1", 1)]);
        assert_eq!(parse(r#"[{"name":"a"},{"usageCount":3},7,null,{"name":""},"tada","a"]"#), vec![e("tada", 1), e("a", 1)]);
        assert!(parse("").is_empty());
        assert!(parse("{}").is_empty());
        assert!(parse("not json").is_empty());
    }

    #[test]
    fn serialises_round_trip() {
        let list = vec![e("tada", 2), e("+1", 1)];
        let json = serialize(&list);
        assert_eq!(json, r#"[{"name":"tada","usageCount":2},{"name":"+1","usageCount":1}]"#);
        assert_eq!(parse(&json), list);
        assert_eq!(serialize(&[]), "[]");
    }

    #[test]
    fn record_moves_to_end_and_counts() {
        let mut list = vec![e("tada", 2), e("+1", 1)];
        record(&mut list, "tada");
        assert_eq!(list, vec![e("+1", 1), e("tada", 3)]);
        record(&mut list, "fire");
        assert_eq!(list, vec![e("+1", 1), e("tada", 3), e("fire", 1)]);
        assert_eq!(names(&list)[0], "fire");
    }

    #[test]
    fn record_caps_the_list() {
        let mut list = Vec::new();
        for i in 0..40 {
            record(&mut list, &format!("e{i}"));
        }
        assert_eq!(list.len(), MAX_STORED);
        assert_eq!(list.first().unwrap().name, format!("e{}", 40 - MAX_STORED));
        assert_eq!(list.last().unwrap().name, "e39");
    }

    #[test]
    fn fills_with_popular() {
        let fresh = with_popular(&[], SHOWN, |_| true);
        assert_eq!(fresh, POPULAR.iter().map(|s| s.to_string()).collect::<Vec<_>>());

        let recent = vec!["fire".to_string(), "parrot".to_string(), "+1".to_string()];
        let shown = with_popular(&recent, SHOWN, |_| true);
        assert_eq!(shown.len(), SHOWN);
        assert_eq!(&shown[..4], &["fire", "parrot", "+1", "heart"]);
        let mut dedup = shown.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), SHOWN);

        // Unknown names (a deleted custom emoji) are skipped; the list is still full.
        let shown = with_popular(&recent, SHOWN, |n| n != "parrot");
        assert_eq!(&shown[..3], &["fire", "+1", "heart"]);
        assert_eq!(shown.len(), SHOWN);

        // Enough recents: no filler, newest first, capped.
        let many: Vec<String> = (0..25).map(|i| format!("e{i}")).collect();
        assert_eq!(with_popular(&many, SHOWN, |_| true), many[..SHOWN].to_vec());
        assert_eq!(with_popular(&many, 3, |_| true), many[..3].to_vec());
    }

    #[test]
    fn state_reads_its_own_pref() {
        let mut state = ServerState { me: "u1".into(), ..Default::default() };
        assert!(state.recent_emoji_names().is_empty());
        let mut list = state.recent_emoji();
        record(&mut list, "tada");
        record(&mut list, "+1");
        let p = state.recent_emoji_pref(&list);
        assert_eq!((p.category.as_str(), p.name.as_str()), ("recent_emojis", "u1"));
        state.upsert_prefs(&[p]);
        assert_eq!(state.recent_emoji_names(), vec!["+1".to_string(), "tada".to_string()]);
        // Another user's recents are not ours.
        state.upsert_prefs(&[Preference { user_id: "u2".into(), category: "recent_emojis".into(), name: "u2".into(), value: r#"["fire"]"#.into() }]);
        assert_eq!(state.recent_emoji_names(), vec!["+1".to_string(), "tada".to_string()]);
    }
}
