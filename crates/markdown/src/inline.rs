//! Mattermost's inline tokens inside text: bare URLs, `@mentions`, `~channels`, `#hashtags`
//! and `:emoji:`. Runs after the markdown structure is known, so code spans and code blocks are
//! never touched.

use crate::{Block, Inline, emoji};

pub(crate) fn postprocess_blocks(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Paragraph(content) | Block::Heading { content, .. } => {
                postprocess(content, Mode::Full)
            }
            Block::Quote(inner) => postprocess_blocks(inner),
            Block::List { items, .. } => items
                .iter_mut()
                .for_each(|item| postprocess_blocks(&mut item.blocks)),
            Block::Table { head, rows, .. } => {
                head.iter_mut()
                    .for_each(|cell| postprocess(cell, Mode::Full));
                rows.iter_mut()
                    .flatten()
                    .for_each(|cell| postprocess(cell, Mode::Full));
            }
            Block::CodeBlock { .. } | Block::Rule => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Full,
    /// Inside a link: its text stays one link, only emoji are recognised.
    EmojiOnly,
}

fn postprocess(inlines: &mut Vec<Inline>, mode: Mode) {
    let mut out: Vec<Inline> = Vec::with_capacity(inlines.len());
    for inline in std::mem::take(inlines) {
        match inline {
            Inline::Text(text) => {
                // What comes right before decides whether `@x` or `:x:` may start here.
                let before = match out.last() {
                    None | Some(Inline::SoftBreak | Inline::HardBreak) => None,
                    Some(Inline::Text(previous)) => previous.chars().next_back(),
                    Some(Inline::Code(_)) => Some('`'),
                    Some(_) => Some('*'),
                };
                tokenize(&text, before, mode, &mut out);
            }
            Inline::Bold(mut content) => {
                postprocess(&mut content, mode);
                out.push(Inline::Bold(content));
            }
            Inline::Italic(mut content) => {
                postprocess(&mut content, mode);
                out.push(Inline::Italic(content));
            }
            Inline::Strike(mut content) => {
                postprocess(&mut content, mode);
                out.push(Inline::Strike(content));
            }
            Inline::Link {
                url,
                title,
                mut content,
            } => {
                postprocess(&mut content, Mode::EmojiOnly);
                out.push(Inline::Link {
                    url,
                    title,
                    content,
                });
            }
            other => out.push(other),
        }
    }
    *inlines = out;
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(Inline::Text(existing)) => existing.push_str(text),
        _ => out.push(Inline::Text(text.to_owned())),
    }
}

fn tokenize(text: &str, before: Option<char>, mode: Mode, out: &mut Vec<Inline>) {
    let mut previous = before;
    let mut pending = 0; // start of text not yet emitted
    let mut position = 0;
    while position < text.len() {
        let rest = &text[position..];
        let current = rest.chars().next().expect("position is inside the text");
        let token = match current {
            ':' => emoji_at(rest, previous),
            '@' if mode == Mode::Full => mention_at(rest, previous),
            '~' if mode == Mode::Full => channel_at(rest, previous),
            '#' if mode == Mode::Full => hashtag_at(rest, previous),
            'h' | 'H' | 'f' | 'F' | 'w' | 'W' if mode == Mode::Full => url_at(rest, previous),
            _ => None,
        };
        match token {
            Some((length, inline)) => {
                push_text(out, &text[pending..position]);
                out.push(inline);
                position += length;
                pending = position;
                previous = text[..position].chars().next_back();
            }
            None => {
                position += current.len_utf8();
                previous = Some(current);
            }
        }
    }
    push_text(out, &text[pending..]);
}

/// `:name:` with a non-word character (or nothing) on both sides.
fn emoji_at(rest: &str, previous: Option<char>) -> Option<(usize, Inline)> {
    if previous.is_some_and(is_word) {
        return None;
    }
    let body = &rest[1..];
    let length = body
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
        .count();
    if length == 0 || body.as_bytes().get(length) != Some(&b':') {
        return None;
    }
    if body[length + 1..].chars().next().is_some_and(is_word) {
        return None;
    }
    let name = &body[..length];
    let unicode = emoji::resolve(name).map(|(_, unicode)| unicode.into_owned());
    Some((
        length + 2,
        Inline::Emoji {
            name: name.to_owned(),
            unicode,
        },
    ))
}

/// Length of the longest prefix made of `allowed` bytes that starts and ends alphanumeric.
fn name_length(body: &str, allowed: impl Fn(u8) -> bool) -> usize {
    let bytes = body.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphanumeric) {
        return 0;
    }
    let mut length = bytes.iter().take_while(|b| allowed(**b)).count();
    while length > 0 && !bytes[length - 1].is_ascii_alphanumeric() {
        length -= 1;
    }
    length
}

/// Mention rule: `(?:^|[^\w@/])@([a-zA-Z0-9][a-zA-Z0-9._-]*[a-zA-Z0-9]|[a-zA-Z0-9])`.
/// Trailing dots, dashes and underscores stay outside the mention.
fn mention_at(rest: &str, previous: Option<char>) -> Option<(usize, Inline)> {
    if previous.is_some_and(|c| is_word(c) || c == '@' || c == '/') {
        return None;
    }
    let body = &rest[1..];
    let length = name_length(body, |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
    });
    (length > 0).then(|| (length + 1, Inline::Mention(body[..length].to_owned())))
}

/// `~channel-name`.
fn channel_at(rest: &str, previous: Option<char>) -> Option<(usize, Inline)> {
    if previous.is_some_and(|c| is_word(c) || c == '~' || c == '/') {
        return None;
    }
    let body = &rest[1..];
    let length = name_length(body, |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
    });
    // `~5 minutes` is an approximation, not a channel.
    if length == 0 || body[..length].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((length + 1, Inline::ChannelLink(body[..length].to_owned())))
}

/// `#tag`: starts with a letter, at least three characters, not glued to a preceding word.
fn hashtag_at(rest: &str, previous: Option<char>) -> Option<(usize, Inline)> {
    if previous.is_some_and(|c| is_word(c) || matches!(c, '#' | '/' | '&' | ':' | '=' | '.')) {
        return None;
    }
    let body = &rest[1..];
    if !body.chars().next().is_some_and(char::is_alphabetic) {
        return None;
    }
    let mut end = 0;
    for (index, c) in body.char_indices() {
        if is_word(c) || c == '-' || c == '.' {
            end = index + c.len_utf8();
        } else {
            break;
        }
    }
    let tag = body[..end].trim_end_matches(['.', '-', '_']);
    (tag.chars().count() >= 3).then(|| (tag.len() + 1, Inline::Hashtag(tag.to_owned())))
}

/// A bare `http://`, `https://`, `ftp://` or `www.` URL.
fn url_at(rest: &str, previous: Option<char>) -> Option<(usize, Inline)> {
    if previous.is_some_and(|c| is_word(c) || matches!(c, '/' | '@' | '.' | '-' | ':')) {
        return None;
    }
    let starts = |prefix: &str| {
        rest.len() >= prefix.len()
            && rest.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };
    let (scheme_length, needs_scheme) = if starts("https://") {
        (8, false)
    } else if starts("http://") {
        (7, false)
    } else if starts("ftp://") {
        (6, false)
    } else if starts("www.") {
        (4, true)
    } else {
        return None;
    };

    let mut end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
        .unwrap_or(rest.len());
    // Trailing punctuation belongs to the sentence; a closing bracket only if it has no opener.
    loop {
        let candidate = &rest[..end];
        let Some(last) = candidate.chars().next_back() else {
            break;
        };
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '~' => true,
            ')' => candidate.matches(')').count() > candidate.matches('(').count(),
            ']' => candidate.matches(']').count() > candidate.matches('[').count(),
            '}' => candidate.matches('}').count() > candidate.matches('{').count(),
            _ => false,
        };
        if !trim {
            break;
        }
        end -= last.len_utf8();
    }
    if end <= scheme_length {
        return None;
    }
    let host = &rest[scheme_length..end];
    if !host.chars().next().is_some_and(char::is_alphanumeric) {
        return None;
    }
    if needs_scheme && !host.contains('.') {
        return None;
    }
    let shown = &rest[..end];
    let url = if needs_scheme {
        format!("http://{shown}")
    } else {
        shown.to_owned()
    };
    Some((
        end,
        Inline::Link {
            url,
            title: None,
            content: vec![Inline::Text(shown.to_owned())],
        },
    ))
}

/// Inline content as plain text.
pub(crate) fn flatten(inlines: &[Inline]) -> String {
    let mut out = String::new();
    flatten_into(inlines, &mut out);
    out
}

fn flatten_into(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => out.push_str(text),
            Inline::Bold(content)
            | Inline::Italic(content)
            | Inline::Strike(content)
            | Inline::Link { content, .. } => flatten_into(content, out),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::Mention(name) => {
                out.push('@');
                out.push_str(name);
            }
            Inline::ChannelLink(name) => {
                out.push('~');
                out.push_str(name);
            }
            Inline::Hashtag(tag) => {
                out.push('#');
                out.push_str(tag);
            }
            Inline::Emoji {
                unicode: Some(unicode),
                ..
            } => out.push_str(unicode),
            Inline::Emoji {
                name,
                unicode: None,
            } => {
                out.push(':');
                out.push_str(name);
                out.push(':');
            }
            Inline::SoftBreak | Inline::HardBreak => out.push('\n'),
        }
    }
}

/// Turns newlines inside text nodes into [`Inline::SoftBreak`]s (used for raw HTML blocks).
pub(crate) fn split_lines(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in inlines {
        match inline {
            Inline::Text(text) if text.contains('\n') => {
                for (index, line) in text.split('\n').enumerate() {
                    if index > 0 {
                        out.push(Inline::SoftBreak);
                    }
                    if !line.is_empty() {
                        out.push(Inline::Text(line.to_owned()));
                    }
                }
            }
            other => out.push(other),
        }
    }
    out
}
