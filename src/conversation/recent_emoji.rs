//! "Recently used" emoji (picker section, quick reactions, `:emoji:` autocomplete ranking), kept
//! per server in Mattermost's `recent_emojis` preference (see `rustymatter_store::recent_emoji`)
//! so the list survives restarts and is shared with the official apps.
use gpui::{App, Entity};
use rustymatter_store::recent_emoji::{self as store, SHOWN};

use super::md::{self, emoji};
use crate::session::Session;

/// One name per emoji: system emoji by their primary shortcode (`thumbsup` → `+1`, also with a
/// skin tone suffix), custom emoji unchanged.
fn canonical(name: &str) -> String {
    if let Some(e) = emoji::by_name(name) {
        return e.name.to_string();
    }
    for tone in emoji::SkinTone::ALL {
        if let Some(e) = name.strip_suffix(tone.suffix()).and_then(emoji::by_name).filter(|e| e.skin_tones) {
            return format!("{}{}", e.name, tone.suffix());
        }
    }
    name.to_string()
}

/// Records uses of emoji (picked, reacted, accepted from autocomplete).
pub(super) fn remember(session: &Entity<Session>, names: &[String], cx: &mut App) {
    let names: Vec<String> = names.iter().filter(|n| !n.is_empty()).map(|n| canonical(n)).collect();
    if !names.is_empty() {
        session.update(cx, |s, cx| s.record_emoji_use(&names, cx));
    }
}

/// Records the emoji a sent message uses (`:name:`s, custom ones included, and typed emoji), as
/// Mattermost's web app does.
pub(super) fn remember_sent(session: &Entity<Session>, message: &str, cx: &mut App) {
    let used = {
        let state = &session.read(cx).state;
        md::emoji_used(&md::parse(message), |n| state.custom_emoji.contains_key(n))
    };
    remember(session, &used, cx);
}

/// Recently used emoji, most recent first (no filler).
pub(super) fn recent(session: &Entity<Session>, cx: &App) -> Vec<String> {
    session.read(cx).state.recent_emoji_names()
}

/// The picker's "Recently used" section: the last [`SHOWN`] emoji, filled up with popular ones
/// for new users. Names the picker can't show (deleted custom emoji, undrawable glyphs) are
/// skipped.
pub(super) fn recent_with_popular(session: &Entity<Session>, cx: &App) -> Vec<String> {
    let state = &session.read(cx).state;
    let recent = state.recent_emoji_names();
    store::with_popular(&recent, SHOWN, |n| match emoji::resolve(n) {
        Some((e, _)) => e.drawable(),
        None => state.custom_emoji.contains_key(n),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names() {
        assert_eq!(canonical("thumbsup"), "+1");
        assert_eq!(canonical("+1"), "+1");
        assert_eq!(canonical("thinking"), "thinking_face");
        assert_eq!(canonical("thumbsup_medium_skin_tone"), "+1_medium_skin_tone");
        assert_eq!(canonical("parrot"), "parrot");
    }

    #[test]
    fn popular_emoji_all_resolve() {
        for name in store::POPULAR {
            let (e, _) = emoji::resolve(name).unwrap_or_else(|| panic!("{name} is not in the emoji table"));
            assert_eq!(e.name, name, "{name} is not a primary shortcode");
            assert!(e.drawable());
        }
    }
}
