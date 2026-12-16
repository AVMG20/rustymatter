//! Single switch point for the markdown AST (`rustymatter-markdown`).
pub use rustymatter_markdown::*;

/// Unicode glyph for a system emoji shortcode (`+1`, `tada`, `thumbsup_tone3` …).
pub fn emoji_unicode(name: &str) -> Option<String> {
    emoji::resolve(name).map(|(_, glyph)| glyph.into_owned())
}

/// Plain single-paragraph text of a message (formatting dropped, emoji as glyphs).
pub fn plain(src: &str) -> String {
    plain_text(src)
}
