//! Live markdown styling of the composer text, Discord-like: inline code, fenced blocks,
//! bold / italic / strikethrough. The textarea can't switch fonts per run, so this styles with
//! colour, background, weight and slant only (`Composer::sync_markdown` turns the spans into
//! decorations).
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Backticks, fences, `**`, `~~`, `*`, `_`: dimmed.
    Marker,
    /// The language after an opening fence.
    Lang,
    InlineCode,
    Bold,
    Italic,
    Strike,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Spans {
    /// Styled ranges, sorted and non-overlapping (block contents are separate).
    pub runs: Vec<(Range<usize>, Kind)>,
    /// Contents of fenced blocks (between the fence lines) with their language.
    pub blocks: Vec<(Range<usize>, String)>,
    /// The text ends inside an unclosed fence.
    pub open: bool,
}

/// Whether a caret after `prefix` is inside an open code fence (Enter then inserts a newline).
pub(super) fn in_open_fence(prefix: &str) -> bool {
    scan(prefix).open
}

/// Scans `text` (UTF-8 byte ranges). An unclosed fence runs to the end, as while typing.
pub(super) fn scan(text: &str) -> Spans {
    let mut spans = Spans::default();
    // (content start, language) of the open fence.
    let mut open: Option<(usize, String)> = None;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let start = offset;
        offset += raw.len();
        let indent = line.len() - line.trim_start().len();
        let trimmed = &line[indent..];
        let ticks = trimmed.bytes().take_while(|b| *b == b'`').count();
        match &open {
            Some((content_start, lang)) => {
                if ticks >= 3 && trimmed[ticks..].trim().is_empty() {
                    if start > *content_start {
                        // The newline before the closing fence isn't part of the code.
                        spans.blocks.push((*content_start..start - 1, lang.clone()));
                    }
                    spans.runs.push((start + indent..start + indent + ticks, Kind::Marker));
                    open = None;
                }
            }
            None if ticks >= 3 && indent <= 3 && !trimmed[ticks..].contains('`') => {
                spans.runs.push((start + indent..start + indent + ticks, Kind::Marker));
                let info = &trimmed[ticks..];
                let lang = info.trim();
                if !lang.is_empty() {
                    let lang_start = start + indent + ticks + (info.len() - info.trim_start().len());
                    spans.runs.push((lang_start..lang_start + lang.len(), Kind::Lang));
                }
                open = Some((offset, lang.split_whitespace().next().unwrap_or("").to_string()));
            }
            None => scan_inline(line, start, &mut spans.runs),
        }
    }
    if let Some((content_start, lang)) = open {
        spans.open = true;
        let end = text.trim_end_matches('\n').len().max(content_start);
        if end > content_start {
            spans.blocks.push((content_start..end, lang));
        }
    }
    spans.runs.sort_by_key(|(r, _)| r.start);
    spans
}

/// Inline code spans of one line, then emphasis in the text between them.
fn scan_inline(line: &str, base: usize, out: &mut Vec<(Range<usize>, Kind)>) {
    let b = line.as_bytes();
    let (mut i, mut plain_start) = (0, 0);
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let n = b[i..].iter().take_while(|c| **c == b'`').count();
        // The closing run must have exactly as many backticks.
        let mut j = i + n;
        let mut close = None;
        while j < b.len() {
            if b[j] == b'`' {
                let m = b[j..].iter().take_while(|c| **c == b'`').count();
                if m == n {
                    close = Some(j);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        match close {
            Some(j) => {
                scan_emphasis(&line[plain_start..i], base + plain_start, out);
                out.push((base + i..base + i + n, Kind::Marker));
                if j > i + n {
                    out.push((base + i + n..base + j, Kind::InlineCode));
                }
                out.push((base + j..base + j + n, Kind::Marker));
                i = j + n;
                plain_start = i;
            }
            None => i += n,
        }
    }
    scan_emphasis(&line[plain_start..], base + plain_start, out);
}

fn scan_emphasis(s: &str, base: usize, out: &mut Vec<(Range<usize>, Kind)>) {
    const DELIMS: [(&str, Kind); 5] =
        [("**", Kind::Bold), ("__", Kind::Bold), ("~~", Kind::Strike), ("*", Kind::Italic), ("_", Kind::Italic)];
    let b = s.as_bytes();
    let word = |ix: usize| b.get(ix).is_some_and(|c| c.is_ascii_alphanumeric());
    let mut i = 0;
    'outer: while i < b.len() {
        for (delim, kind) in DELIMS {
            if !s[i..].starts_with(delim) {
                continue;
            }
            let underscore = delim.starts_with('_');
            let open_end = i + delim.len();
            // Opens before a non-space; `_` only at a word start (snake_case stays plain).
            if open_end >= b.len() || b[open_end].is_ascii_whitespace() || (underscore && i > 0 && word(i - 1)) {
                continue;
            }
            let Some(rel) = s[open_end..].find(delim) else { continue };
            let close = open_end + rel;
            let after = close + delim.len();
            if close == open_end || b[close - 1].is_ascii_whitespace() || (underscore && word(after)) {
                continue;
            }
            // `*a**` / `**a***`: a single delimiter must not be half of a double one.
            if delim.len() == 1 && b.get(after) == Some(&delim.as_bytes()[0]) {
                continue;
            }
            out.push((base + i..base + open_end, Kind::Marker));
            out.push((base + open_end..base + close, kind));
            out.push((base + close..base + after, Kind::Marker));
            i = after;
            continue 'outer;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(text: &str) -> Vec<(&str, Kind)> {
        scan(text).runs.into_iter().map(|(r, k)| (&text[r], k)).collect()
    }

    #[test]
    fn inline_code_and_markers() {
        assert_eq!(runs("a `test` b"), vec![("`", Kind::Marker), ("test", Kind::InlineCode), ("`", Kind::Marker)]);
        assert_eq!(runs("``a ` b``"), vec![("``", Kind::Marker), ("a ` b", Kind::InlineCode), ("``", Kind::Marker)]);
        assert!(runs("open `tick").is_empty());
        // Emphasis inside code stays code.
        assert_eq!(runs("`**x**`").len(), 3);
    }

    #[test]
    fn emphasis() {
        assert_eq!(runs("**b**")[1], ("b", Kind::Bold));
        assert_eq!(runs("an *it* x")[1], ("it", Kind::Italic));
        assert_eq!(runs("~~s~~")[1], ("s", Kind::Strike));
        assert!(runs("snake_case_name").is_empty());
        assert!(runs("2 * 3 * 4").is_empty());
    }

    #[test]
    fn fenced_blocks() {
        let text = "hi\n```php\necho 1;\n$x = 2;\n```\nafter `c`";
        let s = scan(text);
        assert_eq!(s.blocks.len(), 1);
        assert_eq!(&text[s.blocks[0].0.clone()], "echo 1;\n$x = 2;");
        assert_eq!(s.blocks[0].1, "php");
        let r = runs(text);
        assert_eq!(r[0], ("```", Kind::Marker));
        assert_eq!(r[1], ("php", Kind::Lang));
        assert_eq!(r[2], ("```", Kind::Marker));
        assert_eq!(r[4], ("c", Kind::InlineCode));
    }

    #[test]
    fn unclosed_fence_runs_to_the_end() {
        let text = "```\nlet a = `x`;\n";
        let s = scan(text);
        assert_eq!(&text[s.blocks[0].0.clone()], "let a = `x`;");
        assert_eq!(s.runs.len(), 1, "no inline code inside a block");
        // A one-line ```code``` is inline code, not a fence.
        assert_eq!(runs("```x```")[1], ("x", Kind::InlineCode));
    }

    #[test]
    fn open_fence_at_caret() {
        assert!(in_open_fence("```"));
        assert!(in_open_fence("```php\necho 1;"));
        assert!(!in_open_fence("```\nx\n```"));
        assert!(!in_open_fence("```x``` and more"));
        assert!(!in_open_fence("plain"));
    }
}
