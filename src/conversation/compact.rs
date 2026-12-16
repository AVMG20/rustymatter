//! Compact, read-only post row for lists outside the conversation (search results, saved,
//! mentions, threads list): avatar, author, channel, time, highlighted text preview.
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use std::rc::Rc;

use super::markdown_view::{self, MdRender, plain_preview};
use crate::session::{Session, SessionEvent};
use crate::theme::{color, color_a, palette, metrics};
use crate::ui::{self, time};

/// Options for [`compact_post`].
#[derive(Clone, Default)]
pub struct CompactOptions {
    /// Show "in #channel" next to the time.
    pub show_channel: bool,
    /// Lower-cased words to highlight in the preview.
    pub highlight: Vec<String>,
    /// Max characters of the preview.
    pub max_chars: usize,
    /// Show a message of only emoji as large emoji of this size (when Settings allow it)
    /// instead of the text preview.
    pub jumbo: Option<f32>,
}

/// Highlight ranges for `words` in `text` (case-insensitive, non-overlapping, char boundaries).
pub fn highlight_ranges(text: &str, words: &[String]) -> Vec<std::ops::Range<usize>> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return Vec::new();
    }
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for w in words.iter().filter(|w| !w.is_empty()) {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(w.as_str()) {
            let s = start + pos;
            let e = s + w.len();
            if text.is_char_boundary(s) && text.is_char_boundary(e) {
                ranges.push(s..e);
            }
            start = e;
        }
    }
    ranges.sort_by_key(|r| r.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for r in ranges {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

/// Words of a search query worth highlighting (no filters, quotes or exclusions).
pub fn query_words(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .filter(|w| !w.contains(':') && !w.starts_with('-'))
        .map(|w| w.trim_matches(|c: char| c == '"' || c == '*' || c == '#').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect()
}

/// A compact row for `post_id` (caller adds id/click handling around it).
pub fn compact_post(session: &Entity<Session>, post_id: &str, opts: &CompactOptions, cx: &mut App) -> AnyElement {
    let (user_id, name, channel, at, text, files, sealed) = {
        let state = &session.read(cx).state;
        let Some(entry) = state.post(post_id) else {
            return div().into_any_element();
        };
        let p = &entry.post;
        let channel = {
            let kind = state.channels.get(&p.channel_id).map(|c| c.kind).unwrap_or_default();
            let name = state.channel_name(&p.channel_id);
            if kind.is_dm_or_gm() { name } else { format!("#{name}") }
        };
        let mut text = plain_preview(entry.text(), if opts.max_chars == 0 { 300 } else { opts.max_chars });
        let sealed = entry.post.is_encrypted() && entry.revealed.is_none();
        if sealed {
            text = "Encrypted message".into();
        }
        let files: Vec<String> = entry.files().iter().map(|f| f.name.clone()).collect();
        (p.user_id.clone(), state.display_name(&p.user_id), channel, p.create_at, text, files, sealed)
    };
    let jumbo = opts.jumbo.filter(|_| !sealed && !text.is_empty()).and_then(|size| jumbo_emoji(session, post_id, size, cx));
    let show_text = jumbo.is_none() && !text.is_empty();
    let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = highlight_ranges(&text, &opts.highlight)
        .into_iter()
        .map(|r| (r, HighlightStyle { background_color: Some(color_a(palette::HIGHLIGHT_BG | 0x30)), color: Some(color(palette::TEXT)), ..Default::default() }))
        .collect();
    let avatar = ui::avatar(session, &user_id, px(28.), false, cx);
    div()
        .w_full()
        .flex()
        .gap(px(10.))
        .child(div().flex_none().pt(px(2.)).child(avatar))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(metrics::UI_FONT - 1.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).truncate().child(SharedString::from(name)))
                        .child(div().flex_none().text_color(color(palette::MUTED)).text_size(px(metrics::SMALL_FONT)).child(SharedString::from(time::short(at))))
                        .when(opts.show_channel, |this| {
                            this.child(div().flex_1().min_w_0().truncate().text_right().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(SharedString::from(channel)))
                        }),
                )
                .when_some(jumbo, |this, jumbo| this.child(jumbo))
                .when(show_text, |this| {
                    this.child(
                        div()
                            .text_size(px(metrics::UI_FONT))
                            .line_height(px(18.))
                            .text_color(color(palette::MUTED_2))
                            .child(StyledText::new(SharedString::from(text)).with_highlights(highlights)),
                    )
                })
                .when(!files.is_empty(), |this| {
                    this.child(div().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::LINK)).truncate().child(SharedString::from(format!("📎 {}", files.join(", ")))))
                }),
        )
        .into_any_element()
}

/// The post as large emoji when it is nothing but emoji and large emoji are on.
fn jumbo_emoji(session: &Entity<Session>, post_id: &str, size: f32, cx: &mut App) -> Option<AnyElement> {
    let app = crate::settings::settings(cx);
    if !(app.jumbo_emoji && super::settings(cx).jumbo_emoji) {
        return None;
    }
    let doc = markdown_view::rendered_post(session, post_id, cx);
    if !doc.jumbo {
        return None;
    }
    let emoji_session = session.clone();
    let r = MdRender {
        id: format!("compact-{post_id}").into(),
        order: 0,
        on_link: Rc::new(|_, _, _, _| {}),
        emoji_image: Rc::new(move |name, cx| super::pane::custom_emoji_path(&emoji_session, name, cx)),
        selectable: false,
        edited: None,
        animate_emoji: app.animate_gifs == crate::settings::GifMode::Always,
        emoji_image_size: markdown_view::EMOJI_IMAGE,
    };
    Some(markdown_view::render(&doc, &r, Some(size), cx).into_any_element())
}

/// Whether a session event can change what a compact list shows.
pub fn affects_lists(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::Posts { .. } | SessionEvent::Users(_) | SessionEvent::Image(_) | SessionEvent::Sidebar | SessionEvent::Thread { .. } | SessionEvent::Threads { .. } | SessionEvent::Drafts)
}

#[cfg(test)]
mod tests {
    use super::{highlight_ranges, query_words};

    #[test]
    fn highlights_words() {
        assert_eq!(highlight_ranges("Deploy the deploy", &["deploy".into()]), vec![0..6, 11..17]);
        assert!(highlight_ranges("abc", &[]).is_empty());
        assert_eq!(query_words("from:@bruno deploy \"exact\" -skip in:~dev x"), vec!["deploy", "exact"]);
    }
}
