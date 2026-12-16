//! Composer autocomplete: `@` users, `~` channels, `:` emoji, `/` slash commands (DESIGN.md §5.8).
//! Trigger detection and ranking are pure functions over `ServerState`.
use std::ops::Range;

use super::md;
use crate::session::{ChannelType, Id, ServerState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    User,
    Channel,
    Emoji,
    Command,
}

/// The token being completed: its kind, byte range in the text (including the sigil) and query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub trigger: Trigger,
    pub range: Range<usize>,
    pub query: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Suggestion {
    User { id: Id, in_channel: bool },
    /// `@channel`, `@all`, `@here`.
    Special(&'static str),
    Channel { id: Id },
    Emoji { name: String, glyph: Option<String> },
    Command { complete: String, hint: String, description: String },
}

impl Suggestion {
    /// Text that replaces the token (a trailing space is added by the composer).
    pub fn replacement(&self, state: &ServerState) -> String {
        match self {
            Suggestion::User { id, .. } => format!("@{}", state.user(id).map(|u| u.username.as_str()).unwrap_or("")),
            Suggestion::Special(name) => format!("@{name}"),
            Suggestion::Channel { id } => format!("~{}", state.channels.get(id).map(|c| c.name.as_str()).unwrap_or("")),
            Suggestion::Emoji { name, .. } => format!(":{name}:"),
            Suggestion::Command { complete, .. } => {
                if complete.starts_with('/') { complete.clone() } else { format!("/{complete}") }
            }
        }
    }
}

/// Finds the token under the caret (`cursor` is a byte offset into `text`).
pub fn token_at(text: &str, cursor: usize) -> Option<Token> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    // Slash commands: the whole message starts with "/" and the caret is in the first word.
    if let Some(rest) = before.strip_prefix('/') {
        if !rest.contains(char::is_whitespace) && !rest.starts_with('/') {
            return Some(Token { trigger: Trigger::Command, range: 0..cursor, query: rest.to_string() });
        }
    }
    let start = before.rfind(|c: char| c.is_whitespace() || c == '(' || c == '[').map(|i| i + before[i..].chars().next().map_or(1, char::len_utf8)).unwrap_or(0);
    let word = &before[start..];
    let mut chars = word.chars();
    let sigil = chars.next()?;
    let query: String = chars.collect();
    let trigger = match sigil {
        '@' => Trigger::User,
        '~' => Trigger::Channel,
        ':' if query.chars().count() >= 2 && !query.contains(':') => Trigger::Emoji,
        _ => return None,
    };
    if query.contains(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))) {
        return None;
    }
    Some(Token { trigger, range: start..cursor, query })
}

fn score(hay: &str, needle: &str) -> Option<u32> {
    if needle.is_empty() {
        return Some(1);
    }
    let hay = hay.to_lowercase();
    if hay == needle {
        Some(100)
    } else if hay.starts_with(needle) {
        Some(80)
    } else if hay.split([' ', '.', '_', '-']).any(|w| w.starts_with(needle)) {
        Some(60)
    } else if hay.contains(needle) {
        Some(30)
    } else {
        None
    }
}

const SPECIALS: [(&str, &str); 3] =
    [("here", "Notifies everyone online in this channel"), ("channel", "Notifies everyone in this channel"), ("all", "Notifies everyone in this channel")];

pub fn special_description(name: &str) -> &'static str {
    SPECIALS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d).unwrap_or("")
}

/// Users matching `query`: channel members first, then everyone else we know; then specials.
pub fn users(state: &ServerState, channel_id: &str, query: &str, limit: usize) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let kind = state.channels.get(channel_id).map(|c| c.kind);
    let members: Option<Vec<Id>> = match kind {
        Some(ChannelType::Direct) => Some(state.dm_peer_id(channel_id).into_iter().map(str::to_string).chain([state.me.clone()]).collect()),
        _ => state.channel_users.get(channel_id).cloned(),
    };
    // Membership unknown (not loaded yet): don't claim anyone is missing.
    let is_member = |id: &str| members.as_ref().is_none_or(|m| m.iter().any(|x| x == id));
    let mut ranked: Vec<(u32, bool, String, Id)> = state
        .users
        .values()
        .filter(|u| u.delete_at == 0)
        .filter_map(|u| {
            let best = [&u.username, &u.first_name, &u.last_name, &u.nickname]
                .iter()
                .filter_map(|f| score(f, &q))
                .chain(score(&u.full_name(), &q))
                .chain(state.local_nickname(&u.id).and_then(|n| score(n, &q)))
                .max()?;
            let in_channel = is_member(&u.id);
            Some((best + if in_channel { 200 } else { 0 }, in_channel, u.username.to_lowercase(), u.id.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut out: Vec<Suggestion> =
        ranked.into_iter().take(limit).map(|(_, in_channel, _, id)| Suggestion::User { id, in_channel }).collect();
    // @here / @channel / @all only make sense in channels.
    if !kind.is_some_and(|k| k.is_dm_or_gm()) {
        for (name, _) in SPECIALS {
            if name.starts_with(&q) && out.len() < limit + 3 {
                out.push(Suggestion::Special(name));
            }
        }
    }
    out
}

/// Channels matching `query`, those of the current team first.
pub fn channels(state: &ServerState, channel_id: &str, query: &str, limit: usize) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let team = state.channel_team(channel_id).to_string();
    let mut ranked: Vec<(u32, String, Id)> = state
        .channels
        .values()
        .filter(|c| !c.kind.is_dm_or_gm() && c.delete_at == 0)
        .filter_map(|c| {
            let s = score(&c.name, &q).max(score(&c.display_name, &q))?;
            let bonus = if c.team_id == team { 100 } else { 0 } + if state.is_member(&c.id) { 50 } else { 0 };
            Some((s + bonus, c.display_name.to_lowercase(), c.id.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().take(limit).map(|(_, _, id)| Suggestion::Channel { id }).collect()
}

/// System + custom emoji, recently used first.
pub fn emoji(state: &ServerState, recents: &[String], query: &str, limit: usize) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let mut out: Vec<Suggestion> = Vec::new();
    let push = |name: String, glyph: Option<String>, out: &mut Vec<Suggestion>| {
        if out.len() < limit && !out.iter().any(|s| matches!(s, Suggestion::Emoji { name: n, .. } if *n == name)) {
            out.push(Suggestion::Emoji { name, glyph });
        }
    };
    for recent in recents.iter().filter(|r| r.starts_with(&q)) {
        push(recent.clone(), md::emoji_unicode(recent), &mut out);
    }
    let mut custom: Vec<&String> = state.custom_emoji.keys().filter(|n| n.starts_with(&q)).collect();
    custom.sort();
    for name in custom.into_iter().take(limit / 2) {
        push(name.clone(), None, &mut out);
    }
    for e in md::emoji::search(&q, limit) {
        push(e.name.to_string(), Some(e.unicode.to_string()), &mut out);
    }
    out
}

/// Commands handled locally or always available; merged with the server's list.
pub const BUILTIN_COMMANDS: [(&str, &str, &str); 15] = [
    ("gif", "[search]", "Find a GIF and send it"),
    ("away", "", "Set your status to away"),
    ("dnd", "", "Do not disturb: no notifications"),
    ("offline", "", "Set your status to offline"),
    ("online", "", "Set your status to online"),
    ("header", "[text]", "Edit the channel header"),
    ("purpose", "[text]", "Edit the channel purpose"),
    ("join", "~[channel]", "Join a channel"),
    ("leave", "", "Leave the current channel"),
    ("me", "[message]", "Do an action"),
    ("mute", "", "Mute notifications for this channel"),
    ("search", "[text]", "Search messages"),
    ("shrug", "[message]", "Adds ¯\\_(ツ)_/¯ to your message"),
    ("status", "", "Show your status"),
    ("msg", "@[username] [message]", "Send a direct message"),
];

pub fn builtin_commands(query: &str) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    BUILTIN_COMMANDS
        .iter()
        .filter(|(name, ..)| name.starts_with(&q))
        .map(|(name, hint, description)| Suggestion::Command {
            complete: format!("/{name}"),
            hint: hint.to_string(),
            description: description.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tokens() {
        let t = token_at("hi @je", 6).unwrap();
        assert_eq!(t.trigger, Trigger::User);
        assert_eq!(t.range, 3..6);
        assert_eq!(t.query, "je");
        assert_eq!(token_at("hi @", 4).unwrap().query, "");
        assert_eq!(token_at("see ~dev", 8).unwrap().trigger, Trigger::Channel);
        assert!(token_at("hi :t", 5).is_none());
        assert_eq!(token_at("hi :ta", 6).unwrap().trigger, Trigger::Emoji);
        assert!(token_at("a:b", 3).is_none());
        assert_eq!(token_at("/shr", 4).unwrap(), Token { trigger: Trigger::Command, range: 0..4, query: "shr".into() });
        assert!(token_at("/shrug hi", 9).is_none());
        assert!(token_at("email me@x", 10).is_none());
        assert!(token_at("", 0).is_none());
    }

    #[test]
    fn builtins() {
        assert!(matches!(&builtin_commands("shr")[0], Suggestion::Command { complete, .. } if complete == "/shrug"));
        assert_eq!(builtin_commands("zzz").len(), 0);
    }
}
