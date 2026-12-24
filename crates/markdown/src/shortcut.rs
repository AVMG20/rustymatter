//! Composer formatting shortcuts (⌘B, ⌘I, …): toggling markdown around the selection.

use std::ops::Range;

/// What a shortcut wraps the selection in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    /// `**text**`
    Bold,
    /// `*text*`
    Italic,
    /// `~~text~~`
    Strike,
    /// `` `text` ``
    Code,
    /// `[text](url)`
    Link,
    /// `> ` in front of every selected line
    Quote,
    /// A fenced block around the selected lines
    CodeBlock,
}

/// Applies a formatting shortcut to `text` with the selection `sel` (byte offsets; an empty
/// range is a cursor). Returns the new text and the new selection. Applying the same shortcut
/// twice gives the original text and selection back.
pub fn format_shortcut(text: &str, sel: Range<usize>, kind: Wrap) -> (String, Range<usize>) {
    let sel = clamp(text, sel);
    match kind {
        Wrap::Bold => toggle_marker(text, sel, "**"),
        Wrap::Italic => toggle_marker(text, sel, "*"),
        Wrap::Strike => toggle_marker(text, sel, "~~"),
        Wrap::Code => toggle_marker(text, sel, "`"),
        Wrap::Link => link(text, sel),
        Wrap::Quote => quote(text, sel),
        Wrap::CodeBlock => code_block(text, sel),
    }
}

fn clamp(text: &str, sel: Range<usize>) -> Range<usize> {
    let floor = |mut i: usize| {
        i = i.min(text.len());
        while !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let start = floor(sel.start);
    let end = floor(sel.end).max(start);
    start..end
}

/// Number of `c` characters directly before `at`.
fn run_before(text: &str, at: usize, c: char) -> usize {
    text[..at].chars().rev().take_while(|x| *x == c).count()
}

/// Number of `c` characters directly after `at`.
fn run_after(text: &str, at: usize, c: char) -> usize {
    text[at..].chars().take_while(|x| *x == c).count()
}

/// Whether a run of `count` marker characters contains this marker: `*` is in `*` and `***`
/// but not in `**` (that is bold alone); `**` is in `**` and `***`.
fn run_has(marker: &str, count: usize) -> bool {
    match marker {
        "*" => count == 1 || count >= 3,
        _ => count >= marker.len(),
    }
}

fn toggle_marker(text: &str, sel: Range<usize>, marker: &str) -> (String, Range<usize>) {
    let c = marker.chars().next().expect("marker is not empty");
    let m = marker.len();

    // Markers just outside the selection: `**|text|**`.
    if run_has(marker, run_before(text, sel.start, c))
        && run_has(marker, run_after(text, sel.end, c))
    {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..sel.start - m]);
        out.push_str(&text[sel.clone()]);
        out.push_str(&text[sel.end + m..]);
        return (out, sel.start - m..sel.end - m);
    }
    // Markers inside the selection: `|**text**|`.
    let inner = &text[sel.clone()];
    if inner.len() >= 2 * m
        && run_has(marker, run_after(inner, 0, c))
        && run_has(marker, run_before(inner, inner.len(), c))
        && inner.len() > run_after(inner, 0, c)
    {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..sel.start]);
        out.push_str(&inner[m..inner.len() - m]);
        out.push_str(&text[sel.end..]);
        return (out, sel.start..sel.end - 2 * m);
    }
    // Add. Surrounding whitespace stays outside the markers, or the markdown would not apply.
    let lead = inner.len() - inner.trim_start().len();
    let trail = inner.len() - inner.trim_end().len();
    let (start, end) = if inner.trim().is_empty() {
        (sel.start, sel.end)
    } else {
        (sel.start + lead, sel.end - trail)
    };
    let mut out = String::with_capacity(text.len() + 2 * m);
    out.push_str(&text[..start]);
    out.push_str(marker);
    out.push_str(&text[start..end]);
    out.push_str(marker);
    out.push_str(&text[end..]);
    (out, start + m..end + m)
}

fn looks_like_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !text.contains(char::is_whitespace)
        && (lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("www.")
            || lower.starts_with("mailto:"))
}

fn link(text: &str, sel: Range<usize>) -> (String, Range<usize>) {
    let inner = &text[sel.clone()];
    // Toggle off: the selection is the `url` part of `[label](url)`, or the whole link.
    let before = &text[..sel.start];
    if before.ends_with("](")
        && text[sel.end..].starts_with(')')
        && let Some(open) = before[..before.len() - 2].rfind('[')
        && !before[open..before.len() - 2].contains(['\n', ']'])
    {
        let label = &before[open + 1..before.len() - 2];
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..open]);
        out.push_str(label);
        out.push_str(&text[sel.end + 1..]);
        return (out, open..open + label.len());
    }
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(&text[..sel.start]);
    let selection = if looks_like_url(inner) {
        // A selected URL becomes the target; the cursor goes to the label.
        out.push_str("[](");
        out.push_str(inner);
        out.push(')');
        sel.start + 1..sel.start + 1
    } else {
        out.push('[');
        out.push_str(inner);
        out.push_str("](url)");
        let url = sel.end + 3;
        url..url + 3
    };
    out.push_str(&text[sel.end..]);
    (out, selection)
}

/// The byte range of the whole lines the selection touches.
fn line_span(text: &str, sel: &Range<usize>) -> Range<usize> {
    let start = text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
    // A selection ending right after a newline does not include the next line.
    let last = if sel.end > sel.start && text[..sel.end].ends_with('\n') {
        sel.end - 1
    } else {
        sel.end
    };
    let end = text[last..].find('\n').map_or(text.len(), |i| last + i);
    start..end.max(start)
}

fn quote(text: &str, sel: Range<usize>) -> (String, Range<usize>) {
    let span = line_span(text, &sel);
    let lines: Vec<&str> = text[span.clone()].split('\n').collect();
    let quoted = lines.iter().all(|line| line.starts_with('>'));
    let new_lines: Vec<String> = lines
        .iter()
        .map(|line| {
            if quoted {
                let rest = &line[1..];
                rest.strip_prefix(' ').unwrap_or(rest).to_owned()
            } else {
                format!("> {line}")
            }
        })
        .collect();
    let block = new_lines.join("\n");
    let mut out = String::with_capacity(text.len() + 2 * lines.len());
    out.push_str(&text[..span.start]);
    out.push_str(&block);
    out.push_str(&text[span.end..]);
    let selection = if sel.is_empty() {
        // Keep the cursor at the same place in its line.
        let removed_or_added = block.len() as isize - (span.end - span.start) as isize;
        let cursor = (sel.start as isize + removed_or_added).max(span.start as isize) as usize;
        cursor..cursor
    } else {
        span.start..span.start + block.len()
    };
    (out, selection)
}

fn code_block(text: &str, sel: Range<usize>) -> (String, Range<usize>) {
    let span = line_span(text, &sel);
    let block = &text[span.clone()];
    let lines: Vec<&str> = block.split('\n').collect();

    // Toggle off when the selected lines are a whole fenced block…
    if lines.len() >= 2 && lines[0].starts_with("```") && lines[lines.len() - 1].trim_end() == "```"
    {
        let inner = lines[1..lines.len() - 1].join("\n");
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..span.start]);
        out.push_str(&inner);
        out.push_str(&text[span.end..]);
        return (out, span.start..span.start + inner.len());
    }
    // …or sit directly inside one.
    let above = text[..span.start]
        .strip_suffix('\n')
        .map(|before| before.rsplit('\n').next().unwrap_or(""));
    let below = text[span.end..]
        .strip_prefix('\n')
        .map(|after| after.split('\n').next().unwrap_or(""));
    if let (Some(above), Some(below)) = (above, below)
        && above.starts_with("```")
        && below.trim_end() == "```"
    {
        let open = span.start - above.len() - 1;
        let close = span.end + 1 + below.len();
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..open]);
        out.push_str(block);
        out.push_str(&text[close..]);
        return (out, open..open + block.len());
    }

    // Tag the block with its language when that is clear, so every client highlights it.
    let lang = crate::detect::detect(block).unwrap_or("");
    let mut out = String::with_capacity(text.len() + 8 + lang.len());
    out.push_str(&text[..span.start]);
    out.push_str("```");
    out.push_str(lang);
    out.push('\n');
    out.push_str(block);
    out.push_str("\n```");
    out.push_str(&text[span.end..]);
    let start = span.start + 4 + lang.len();
    (out, start..start + block.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, sel: Range<usize>, kind: Wrap) -> (String, Range<usize>) {
        format_shortcut(text, sel, kind)
    }

    /// Applying twice restores text and selection.
    fn round_trip(text: &str, sel: Range<usize>, kind: Wrap) -> (String, Range<usize>) {
        let (once, once_sel) = apply(text, sel.clone(), kind);
        let (twice, twice_sel) = apply(&once, once_sel.clone(), kind);
        assert_eq!(
            (twice.as_str(), twice_sel),
            (text, sel),
            "{kind:?} twice on {text:?}"
        );
        (once, once_sel)
    }

    #[test]
    fn bold_and_friends() {
        assert_eq!(
            round_trip("hello world", 6..11, Wrap::Bold),
            ("hello **world**".into(), 8..13)
        );
        assert_eq!(
            round_trip("hello world", 6..11, Wrap::Italic),
            ("hello *world*".into(), 7..12)
        );
        assert_eq!(
            round_trip("hello world", 6..11, Wrap::Strike),
            ("hello ~~world~~".into(), 8..13)
        );
        assert_eq!(
            round_trip("hello world", 6..11, Wrap::Code),
            ("hello `world`".into(), 7..12)
        );
        // Cursor only: markers appear around it.
        assert_eq!(round_trip("ab", 1..1, Wrap::Bold), ("a****b".into(), 3..3));
        assert_eq!(round_trip("", 0..0, Wrap::Code), ("``".into(), 1..1));
    }

    #[test]
    fn markers_inside_the_selection_are_removed() {
        assert_eq!(apply("a **b** c", 2..7, Wrap::Bold), ("a b c".into(), 2..3));
        assert_eq!(apply("`x`", 0..3, Wrap::Code), ("x".into(), 0..1));
        assert_eq!(apply("~~x~~", 0..5, Wrap::Strike), ("x".into(), 0..1));
    }

    #[test]
    fn bold_and_italic_do_not_confuse_each_other() {
        // Italic on bold text adds a star instead of eating the bold.
        let (text, sel) = apply("**x**", 2..3, Wrap::Italic);
        assert_eq!((text.as_str(), sel.clone()), ("***x***", 3..4));
        assert_eq!(
            apply(&text, sel.clone(), Wrap::Italic),
            ("**x**".into(), 2..3)
        );
        assert_eq!(apply(&text, sel, Wrap::Bold), ("*x*".into(), 1..2));
        // Bold on italic text.
        assert_eq!(apply("*x*", 1..2, Wrap::Bold), ("***x***".into(), 3..4));
    }

    #[test]
    fn whitespace_stays_outside() {
        assert_eq!(
            apply("a word b", 1..7, Wrap::Bold),
            ("a **word** b".into(), 4..8)
        );
        assert_eq!(apply("a   b", 1..4, Wrap::Bold), ("a**   **b".into(), 3..6));
    }

    #[test]
    fn links() {
        assert_eq!(
            round_trip("see docs now", 4..8, Wrap::Link),
            ("see [docs](url) now".into(), 11..14)
        );
        assert_eq!(
            round_trip("ab", 1..1, Wrap::Link),
            ("a[](url)b".into(), 4..7)
        );
        assert_eq!(
            apply("go https://x.io/a now", 3..17, Wrap::Link),
            ("go [](https://x.io/a) now".into(), 4..4)
        );
    }

    #[test]
    fn quotes() {
        assert_eq!(
            round_trip("one\ntwo\nthree", 0..7, Wrap::Quote),
            ("> one\n> two\nthree".into(), 0..11)
        );
        assert_eq!(
            apply("one\ntwo", 5..5, Wrap::Quote),
            ("one\n> two".into(), 7..7)
        );
        assert_eq!(
            apply("one\n> two", 7..7, Wrap::Quote),
            ("one\ntwo".into(), 5..5)
        );
        assert_eq!(apply(">a\n> b", 0..6, Wrap::Quote), ("a\nb".into(), 0..3));
        assert_eq!(apply("", 0..0, Wrap::Quote), ("> ".into(), 2..2));
        // A selection ending at a line start does not quote the next line.
        assert_eq!(apply("one\ntwo", 0..4, Wrap::Quote).0, "> one\ntwo");
    }

    #[test]
    fn code_blocks() {
        assert_eq!(
            round_trip("a\nlet x;\nb", 2..8, Wrap::CodeBlock),
            ("a\n```\nlet x;\n```\nb".into(), 6..12)
        );
        assert_eq!(
            apply("```\nx\n```", 0..9, Wrap::CodeBlock),
            ("x".into(), 0..1)
        );
        assert_eq!(
            apply("```rust\nx\ny\n```", 0..15, Wrap::CodeBlock),
            ("x\ny".into(), 0..3)
        );
        assert_eq!(
            round_trip("", 0..0, Wrap::CodeBlock),
            ("```\n\n```".into(), 4..4)
        );
        // A recognised language becomes the tag, and goes away with the block.
        let php = "<?php\necho 'hoi';\n?>";
        assert_eq!(
            round_trip(php, 0..php.len(), Wrap::CodeBlock),
            (format!("```php\n{php}\n```"), 7..7 + php.len())
        );
        // Partial line selection covers the whole line.
        assert_eq!(
            apply("hello world", 2..4, Wrap::CodeBlock).0,
            "```\nhello world\n```"
        );
    }

    #[test]
    fn selections_are_clamped() {
        assert_eq!(
            apply("héllo", 2..99, Wrap::Bold),
            ("h**éllo**".into(), 3..8)
        );
        assert_eq!(
            apply("abc", Range { start: 7, end: 2 }, Wrap::Bold),
            ("abc****".into(), 5..5)
        );
    }
}
