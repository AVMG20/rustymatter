//! Markdown → cached render model → elements (DESIGN.md §5.6 "Markdown").
//!
//! Parsing, flattening and syntax highlighting happen once per (post id, text) and are kept in
//! an LRU of 2 000 entries, so scrolling only builds cheap elements from the cached model.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use gpui_component::{ActiveTheme as _, Rope, Sizable as _};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use super::md::{self, Align, Block, Document, Inline};
use super::rich_text::{LinkClick, RichText};
use crate::theme::{color, color_a, metrics, palette};
use crate::ui::icons::{Ic, icon};
use rustymatter_store::ServerState;

const CACHE_CAP: usize = 2000;
const MAX_HIGHLIGHT_BYTES: usize = 24_000;
const CODE_COLLAPSED_LINES: usize = 20;
/// Characters per row assumed by [`wrapped_rows`].
const CODE_WRAP_COLUMNS: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    Mention(String),
    Channel(String),
    Hashtag(String),
    /// The inline "(edited)" marker of this post: open its edit history.
    Edited(String),
}

pub struct RText {
    pub text: SharedString,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub mono: Vec<Range<usize>>,
    pub links: Rc<[Range<usize>]>,
    pub targets: Rc<[LinkTarget]>,
    /// Custom emoji occurrences: byte range of the `:name:` text and the emoji name.
    pub custom: Vec<(Range<usize>, String)>,
}

pub enum RBlock {
    Text(RText),
    Heading(u8, RText),
    Code { lang: SharedString, code: SharedString, highlights: Vec<(Range<usize>, HighlightStyle)>, lines: usize },
    Quote(Vec<RBlock>),
    List { ordered: bool, start: u64, items: Vec<(Option<bool>, Vec<RBlock>)> },
    Table { align: Vec<Align>, head: Vec<RText>, rows: Vec<Vec<RText>> },
    Rule,
}

pub struct Rendered {
    pub blocks: Vec<RBlock>,
    pub jumbo: bool,
    /// Single-line plain text (previews, reply references, notifications).
    pub plain: SharedString,
    pub mentions_me: bool,
    /// Inline `![alt](url)` images, rendered as attachments below the text.
    pub images: Vec<(String, String)>,
    /// First plain URLs in the text (for link previews of encrypted posts etc.).
    pub urls: Vec<String>,
}

// ------------------------------------------------------------------ cache

#[derive(Default)]
pub struct MdCache {
    map: HashMap<(String, u64), Rc<Rendered>>,
    order: VecDeque<(String, u64)>,
    expanded: HashSet<u64>,
}

impl Global for MdCache {}

fn text_hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Cached render model for `text` of post `id` (parse + highlight on first use only).
pub fn rendered(id: &str, text: &str, state: &ServerState, cx: &mut App) -> Rc<Rendered> {
    let key = (id.to_string(), text_hash(text));
    if let Some(hit) = cx.default_global::<MdCache>().map.get(&key) {
        return hit.clone();
    }
    let built = Rc::new(build(text, state, cx));
    insert(key, built.clone(), cx);
    built
}

/// Drop everything (user directory changed: mention pills may resolve differently).
pub fn clear_cache(cx: &mut App) {
    let cache = cx.default_global::<MdCache>();
    cache.map.clear();
    cache.order.clear();
}

/// Plain single-line text of a message without caching the render model.
pub fn plain_preview(text: &str, max_chars: usize) -> String {
    truncate_chars(&collapse_ws(&md::plain_text(text)), max_chars)
}

/// Cached render model of a post's visible text (revealed text for E2EE posts).
pub fn rendered_post(session: &Entity<crate::session::Session>, id: &str, cx: &mut App) -> Rc<Rendered> {
    let text = session.read(cx).state.post_text(id).to_string();
    let key = (id.to_string(), text_hash(&text));
    if let Some(hit) = cx.default_global::<MdCache>().map.get(&key) {
        return hit.clone();
    }
    let built = Rc::new(build(&text, &session.read(cx).state, cx));
    insert(key, built.clone(), cx);
    built
}

/// Cached render model of arbitrary text (attachment fields, previews) under `key`.
pub fn rendered_text(session: &Entity<crate::session::Session>, key: &str, text: &str, cx: &mut App) -> Rc<Rendered> {
    let k = (key.to_string(), text_hash(text));
    if let Some(hit) = cx.default_global::<MdCache>().map.get(&k) {
        return hit.clone();
    }
    let built = Rc::new(build(text, &session.read(cx).state, cx));
    insert(k, built.clone(), cx);
    built
}

fn insert(key: (String, u64), built: Rc<Rendered>, cx: &mut App) {
    let cache = cx.default_global::<MdCache>();
    cache.map.insert(key.clone(), built);
    cache.order.push_back(key);
    while cache.order.len() > CACHE_CAP {
        if let Some(old) = cache.order.pop_front() {
            cache.map.remove(&old);
        }
    }
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for c in s.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim_end().to_string()
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ------------------------------------------------------------------ build

struct Builder<'a> {
    state: &'a ServerState,
    my_username: String,
    mentions_me: bool,
    images: Vec<(String, String)>,
    urls: Vec<String>,
}

#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
    mention: bool,
    mention_me: bool,
}

impl Style {
    fn is_plain(&self) -> bool {
        !(self.bold || self.italic || self.strike || self.code || self.link || self.mention)
    }

    fn highlight(&self) -> HighlightStyle {
        let mut h = HighlightStyle::default();
        if self.bold {
            h.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if self.italic {
            h.font_style = Some(FontStyle::Italic);
        }
        if self.strike {
            h.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
        }
        if self.code {
            h.background_color = Some(color(palette::HOVER));
            h.color = Some(color(palette::MUTED_2));
        }
        if self.link {
            h.color = Some(color(palette::LINK));
        }
        if self.mention {
            h.color = Some(color(palette::LINK));
            h.background_color = Some(if self.mention_me {
                color_a(palette::WARNING << 8 | 0x3d)
            } else {
                color_a(palette::MENTION_BG)
            });
            h.font_weight = Some(FontWeight::MEDIUM);
        }
        h
    }
}

#[derive(Default)]
struct Flat {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    mono: Vec<Range<usize>>,
    links: Vec<Range<usize>>,
    targets: Vec<LinkTarget>,
    custom: Vec<(Range<usize>, String)>,
}

impl Flat {
    fn push(&mut self, s: &str, style: Style) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(s);
        let range = start..self.text.len();
        if !style.is_plain() && !range.is_empty() {
            self.highlights.push((range.clone(), style.highlight()));
            if style.code {
                self.mono.push(range.clone());
            }
        }
        range
    }

    fn link(&mut self, range: Range<usize>, target: LinkTarget) {
        if range.is_empty() {
            return;
        }
        // Merge with the previous range when one link spans several styled runs.
        if let (Some(last), Some(last_target)) = (self.links.last_mut(), self.targets.last()) {
            if last.end == range.start && *last_target == target {
                last.end = range.end;
                return;
            }
        }
        self.links.push(range);
        self.targets.push(target);
    }

    fn finish(mut self) -> RText {
        // Trailing whitespace never needs layout.
        let trimmed = self.text.trim_end().len();
        self.text.truncate(trimmed);
        self.highlights.retain_mut(|(r, _)| {
            r.end = r.end.min(trimmed);
            r.start < r.end
        });
        self.mono.retain_mut(|r| {
            r.end = r.end.min(trimmed);
            r.start < r.end
        });
        RText {
            text: self.text.into(),
            highlights: self.highlights,
            mono: self.mono,
            links: self.links.into(),
            targets: self.targets.into(),
            custom: self.custom,
        }
    }
}

const SPECIAL_MENTIONS: [&str; 3] = ["channel", "all", "here"];

impl Builder<'_> {
    fn inlines(&mut self, flat: &mut Flat, inlines: &[Inline], style: Style, link: Option<&LinkTarget>) {
        for inline in inlines {
            match inline {
                Inline::Text(t) => {
                    let r = flat.push(t, style);
                    if let Some(target) = link {
                        flat.link(r, target.clone());
                    }
                }
                Inline::Bold(c) => self.inlines(flat, c, Style { bold: true, ..style }, link),
                Inline::Italic(c) => self.inlines(flat, c, Style { italic: true, ..style }, link),
                Inline::Strike(c) => self.inlines(flat, c, Style { strike: true, ..style }, link),
                Inline::Code(t) => {
                    let r = flat.push(t, Style { code: true, ..style });
                    if let Some(target) = link {
                        flat.link(r, target.clone());
                    }
                }
                Inline::Link { url, content, .. } => {
                    let target = LinkTarget::Url(url.clone());
                    if self.urls.len() < 4 && (url.starts_with("http://") || url.starts_with("https://")) {
                        self.urls.push(url.clone());
                    }
                    if content.is_empty() {
                        let r = flat.push(url, Style { link: true, ..style });
                        flat.link(r, target);
                    } else {
                        self.inlines(flat, content, Style { link: true, ..style }, Some(&target));
                    }
                }
                Inline::Image { url, alt } => {
                    self.images.push((url.clone(), alt.clone()));
                }
                Inline::Mention(name) => self.mention(flat, name, style),
                Inline::ChannelLink(name) => {
                    let known = self.state.channels.values().find(|c| c.name == *name);
                    match known {
                        Some(channel) => {
                            let label = format!("~{}", channel.display_name);
                            let r = flat.push(&label, Style { link: true, ..style });
                            flat.link(r, LinkTarget::Channel(name.clone()));
                        }
                        None => {
                            flat.push(&format!("~{name}"), style);
                        }
                    }
                }
                Inline::Emoji { name, unicode } => match unicode {
                    Some(u) => {
                        flat.push(u, Style::default());
                    }
                    None => {
                        let r = flat.push(&format!(":{name}:"), style);
                        if self.state.custom_emoji.contains_key(name) {
                            flat.custom.push((r, name.clone()));
                        }
                    }
                },
                Inline::Hashtag(tag) => {
                    let r = flat.push(&format!("#{tag}"), Style { link: true, ..style });
                    flat.link(r, LinkTarget::Hashtag(tag.clone()));
                }
                Inline::SoftBreak | Inline::HardBreak => {
                    flat.push("\n", Style::default());
                }
            }
        }
    }

    fn mention(&mut self, flat: &mut Flat, name: &str, style: Style) {
        let lower = name.to_lowercase();
        // "@bruno." → the trailing punctuation belongs to the sentence.
        let mut candidate = lower.as_str();
        let mut found = None;
        loop {
            if SPECIAL_MENTIONS.contains(&candidate) || self.state.usernames.contains_key(candidate) {
                found = Some(candidate.len());
                break;
            }
            match candidate.strip_suffix(['.', '-', '_']) {
                Some(shorter) if !shorter.is_empty() => candidate = shorter,
                _ => break,
            }
        }
        let Some(len) = found else {
            flat.push(&format!("@{name}"), style);
            return;
        };
        let username = &name[..len];
        let special = SPECIAL_MENTIONS.contains(&candidate);
        let me = special || candidate == self.my_username;
        if me {
            self.mentions_me = true;
        }
        let r = flat.push(&format!("@{username}"), Style { mention: true, mention_me: me, ..style });
        if !special {
            flat.link(r, LinkTarget::Mention(candidate.to_string()));
        }
        if len < name.len() {
            flat.push(&name[len..], style);
        }
    }

    fn text(&mut self, inlines: &[Inline]) -> RText {
        let mut flat = Flat::default();
        self.inlines(&mut flat, inlines, Style::default(), None);
        flat.finish()
    }

    fn blocks(&mut self, blocks: &[Block], cx: &App) -> Vec<RBlock> {
        blocks
            .iter()
            .filter_map(|block| {
                Some(match block {
                    Block::Paragraph(inlines) => {
                        let text = self.text(inlines);
                        if text.text.is_empty() {
                            return None;
                        }
                        RBlock::Text(text)
                    }
                    Block::Heading { level, content } => RBlock::Heading(*level, self.text(content)),
                    Block::CodeBlock { lang, code } => {
                        let lang = lang.as_deref().unwrap_or("").trim();
                        let code = code.trim_end_matches('\n').to_string();
                        let highlights = highlight_code(lang, &code, cx);
                        RBlock::Code {
                            lang: lang.split(|c: char| c.is_whitespace() || c == ',').next().unwrap_or("").to_string().into(),
                            lines: code.lines().count().max(1),
                            code: code.into(),
                            highlights,
                        }
                    }
                    Block::Quote(inner) => RBlock::Quote(self.blocks(inner, cx)),
                    Block::List { ordered, start, items } => RBlock::List {
                        ordered: *ordered,
                        start: *start,
                        items: items.iter().map(|item| (item.checked, self.blocks(&item.blocks, cx))).collect(),
                    },
                    Block::Table { align, head, rows } => RBlock::Table {
                        align: align.clone(),
                        head: head.iter().map(|cell| self.text(cell)).collect(),
                        rows: rows.iter().map(|row| row.iter().map(|cell| self.text(cell)).collect()).collect(),
                    },
                    Block::Rule => RBlock::Rule,
                })
            })
            .collect()
    }
}

fn build(text: &str, state: &ServerState, cx: &App) -> Rendered {
    let doc: Document = md::parse(text);
    let mut builder = Builder {
        state,
        my_username: state.me().map(|u| u.username.to_lowercase()).unwrap_or_default(),
        mentions_me: false,
        images: Vec::new(),
        urls: Vec::new(),
    };
    let blocks = builder.blocks(&doc.blocks, cx);
    let plain = collapse_ws(&md::plain_text(text));
    let mentions_me = builder.mentions_me || state.mentions_me(text);
    Rendered {
        jumbo: md::is_jumbo(&doc, |name| state.custom_emoji.contains_key(name)),
        blocks,
        plain: plain.into(),
        mentions_me,
        images: builder.images,
        urls: builder.urls,
    }
}

pub(super) fn highlight_code(lang: &str, code: &str, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
    if code.len() > MAX_HIGHLIGHT_BYTES {
        return Vec::new();
    }
    let Some(lang) = md::highlight::language_for(lang) else { return Vec::new() };
    if LanguageRegistry::singleton().language(lang).is_none() {
        return Vec::new();
    }
    // The PHP grammar highlights only after `<?php`, which pasted snippets rarely have: parse
    // with a hidden opening tag and shift the ranges back.
    let prefix = if lang == "php" && !code.trim_start().starts_with("<?") { "<?php\n" } else { "" };
    let source = format!("{prefix}{code}");
    let mut highlighter = SyntaxHighlighter::new(lang);
    highlighter.update(None, &Rope::from(source.as_str()), None);
    let theme = cx.theme().highlight_theme.clone();
    let shift = prefix.len();
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (range, style) in highlighter.styles(&(shift..source.len()), &*theme) {
        let range = range.start.saturating_sub(shift)..range.end.saturating_sub(shift);
        // Keep the list sorted, non-overlapping and on char boundaries (StyledText requires it).
        let start = range.start.max(out.last().map_or(0, |(r, _)| r.end));
        let end = range.end.min(code.len());
        if start >= end || style == HighlightStyle::default() {
            continue;
        }
        if !code.is_char_boundary(start) || !code.is_char_boundary(end) {
            continue;
        }
        out.push((start..end, style));
    }
    out
}

// ------------------------------------------------------------------ render

/// What a rendered document needs from its host row.
#[derive(Clone)]
pub struct MdRender {
    /// Unique per rendered document in the window (element ids).
    pub id: SharedString,
    /// Base reading order for text selection (row index × 1000).
    pub order: u64,
    pub on_link: Rc<dyn Fn(&LinkTarget, &MouseUpEvent, &mut Window, &mut App)>,
    /// Resolves a custom emoji name to a local image path (None while loading).
    pub emoji_image: Rc<dyn Fn(&str, &mut App) -> Option<std::sync::Arc<std::path::Path>>>,
    pub selectable: bool,
    /// Append a muted "(edited)" run after the last paragraph (post id for the history).
    pub edited: Option<String>,
    /// Animated custom emoji play (Settings ▸ Appearance ▸ Animate GIFs); otherwise they show
    /// their first frame.
    pub animate_emoji: bool,
    /// Size of custom emoji images ([`EMOJI_IMAGE`] in text, the emoji size when jumbo).
    pub emoji_image_size: f32,
}

/// Size of a custom emoji image in running text.
pub const EMOJI_IMAGE: f32 = 20.;

struct Counter(u64);

const EDITED: &str = " (edited)";

/// `text` plus a trailing muted "(edited)" link run.
fn with_edited(text: &RText, post_id: &str) -> RText {
    let start = text.text.len();
    let full = format!("{}{EDITED}", text.text);
    let mut highlights = text.highlights.clone();
    let range = start + 1..full.len();
    highlights.push((range.clone(), HighlightStyle { color: Some(color(palette::PLACEHOLDER)), ..Default::default() }));
    let mut links: Vec<Range<usize>> = text.links.to_vec();
    links.push(range);
    let mut targets: Vec<LinkTarget> = text.targets.to_vec();
    targets.push(LinkTarget::Edited(post_id.to_string()));
    RText { text: full.into(), highlights, mono: text.mono.clone(), links: links.into(), targets: targets.into(), custom: text.custom.clone() }
}

impl Counter {
    fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// Renders `doc`. `jumbo` is the emoji size when large emoji are allowed here; a message of
/// only emoji ([`Rendered::jumbo`]) then shows them at that size.
pub fn render(doc: &Rendered, r: &MdRender, jumbo: Option<f32>, cx: &mut App) -> Div {
    let mut counter = Counter(0);
    let jumbo = jumbo.filter(|_| doc.jumbo);
    let mut root = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(metrics::MESSAGE_FONT))
        .line_height(px(metrics::MESSAGE_LINE))
        .text_color(color(palette::TEXT));
    let jumbo_r;
    let r = match jumbo {
        Some(size) => {
            // The row grows to the emoji's line; custom emoji images match the glyphs.
            root = root.gap(px(2.)).py(px(2.)).text_size(px(size)).line_height(px((size * 1.2).round()));
            jumbo_r = MdRender { emoji_image_size: size, ..r.clone() };
            &jumbo_r
        }
        None => r,
    };
    let Some(post_id) = r.edited.clone() else {
        return root.children(render_blocks(&doc.blocks, r, &mut counter, cx));
    };
    // "(edited)" sits inline after the last paragraph; after other blocks, and under large
    // emoji (where it would be emoji-sized), it gets its own line.
    let (last, rest) = match doc.blocks.split_last() {
        Some((RBlock::Text(t), rest)) if jumbo.is_none() => (Some(t), rest),
        _ => (None, doc.blocks.as_slice()),
    };
    root = root.children(render_blocks(rest, r, &mut counter, cx));
    match last {
        Some(text) => root.child(render_text(&with_edited(text, &post_id), r, &mut counter, cx)),
        None => {
            let edited = RText {
                text: EDITED.trim_start().into(),
                highlights: vec![(0..EDITED.len() - 1, HighlightStyle { color: Some(color(palette::PLACEHOLDER)), ..Default::default() })],
                mono: Vec::new(),
                links: vec![0..EDITED.len() - 1].into(),
                targets: vec![LinkTarget::Edited(post_id)].into(),
                custom: Vec::new(),
            };
            root.child(div().text_size(px(12.)).line_height(px(16.)).child(render_text(&edited, r, &mut counter, cx)))
        }
    }
}

fn render_blocks(blocks: &[RBlock], r: &MdRender, counter: &mut Counter, cx: &mut App) -> Vec<AnyElement> {
    blocks.iter().map(|block| render_block(block, r, counter, cx)).collect()
}

fn render_block(block: &RBlock, r: &MdRender, counter: &mut Counter, cx: &mut App) -> AnyElement {
    match block {
        RBlock::Text(text) => render_text(text, r, counter, cx),
        RBlock::Heading(level, text) => {
            let size = match level {
                1 => 18.,
                2 => 16.,
                _ => 15.,
            };
            div()
                .text_size(px(size))
                .line_height(px(size + 8.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(render_text(text, r, counter, cx))
                .into_any_element()
        }
        RBlock::Code { lang, code, highlights, lines } => render_code(lang, code, highlights, *lines, r, counter, cx),
        RBlock::Quote(inner) => div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pl(px(10.))
            .border_l_2()
            .border_color(color(palette::SELECTED))
            .text_color(color(palette::MUTED_2))
            .children(render_blocks(inner, r, counter, cx))
            .into_any_element(),
        RBlock::List { ordered, start, items } => {
            let marker_w = if *ordered { 12. + 8. * ((*start as usize + items.len()).to_string().len() as f32) } else { 18. };
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(items.iter().enumerate().map(|(ix, (checked, blocks))| {
                    let marker = match checked {
                        Some(done) => task_box(*done),
                        None => {
                            let text: SharedString = if *ordered { format!("{}.", *start as usize + ix).into() } else { "•".into() };
                            div()
                                .flex_none()
                                .w(px(marker_w))
                                .pr(px(6.))
                                .text_color(color(palette::MUTED))
                                .when(*ordered, |this| this.text_right())
                                .when(!*ordered, |this| this.pl(px(4.)))
                                .child(text)
                                .into_any_element()
                        }
                    };
                    div()
                        .flex()
                        .items_start()
                        .child(marker)
                        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(4.)).children(render_blocks(blocks, r, counter, cx)))
                }))
                .into_any_element()
        }
        RBlock::Table { align, head, rows } => render_table(align, head, rows, r, counter, cx),
        RBlock::Rule => div().my(px(4.)).h(px(1.)).w_full().bg(color(palette::BORDER)).into_any_element(),
    }
}

/// Checkbox of a task list item (`- [ ]` / `- [x]`), centred on the item's first line.
fn task_box(done: bool) -> AnyElement {
    let square = div()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .when(done, |this| this.bg(color(palette::ACCENT)).border_color(color(palette::ACCENT)))
        .when(!done, |this| this.border_color(color(palette::MUTED)))
        .when(done, |this| this.child(icon(Ic::Check).with_size(px(11.)).text_color(gpui::white())));
    div()
        .flex_none()
        .relative()
        .w(px(24.))
        .pl(px(2.))
        // An empty line of text gives the cell the item's line height; the box sits centred on it.
        .child("\u{200b}")
        .child(div().absolute().top_0().bottom_0().left(px(2.)).flex().items_center().child(square))
        .into_any_element()
}

fn rich(text: &RText, range: Range<usize>, r: &MdRender, counter: &mut Counter) -> RichText {
    let n = counter.next();
    let base = range.start;
    let slice = |ranges: &mut dyn Iterator<Item = Range<usize>>| -> Vec<Range<usize>> {
        ranges.filter(|x| x.start >= range.start && x.end <= range.end).map(|x| x.start - base..x.end - base).collect()
    };
    let highlights: Vec<(Range<usize>, HighlightStyle)> = text
        .highlights
        .iter()
        .filter(|(x, _)| x.start >= range.start && x.end <= range.end)
        .map(|(x, s)| (x.start - base..x.end - base, *s))
        .collect();
    let mono = slice(&mut text.mono.iter().cloned());
    let body: SharedString =
        if range == (0..text.text.len()) { text.text.clone() } else { text.text[range.clone()].to_string().into() };
    let mut el = RichText::new(ElementId::Name(format!("{}-t{}", r.id, n).into()), body, highlights)
        .order(r.order + n)
        .selectable(r.selectable)
        .mono(mono);
    // Link ranges inside this slice, remembering which target each one maps to.
    let mut link_ranges = Vec::new();
    let mut link_targets = Vec::new();
    for (ix, x) in text.links.iter().enumerate() {
        if x.start >= range.start && x.end <= range.end {
            link_ranges.push(x.start - base..x.end - base);
            link_targets.push(ix);
        }
    }
    if !link_ranges.is_empty() {
        let targets = text.targets.clone();
        let on_link = r.on_link.clone();
        let on_click: LinkClick = Rc::new(move |ix, event, window, cx| {
            if let Some(target) = link_targets.get(ix).and_then(|t| targets.get(*t)) {
                on_link(target, event, window, cx);
            }
        });
        el = el.links(link_ranges.into(), on_click);
    }
    el
}

fn render_text(text: &RText, r: &MdRender, counter: &mut Counter, cx: &mut App) -> AnyElement {
    if text.custom.is_empty() {
        return div().w_full().min_w_0().child(rich(text, 0..text.text.len(), r, counter)).into_any_element();
    }
    // Custom emoji are images, so the paragraph becomes a wrapping row of text pieces and images.
    let mut row = div().w_full().min_w_0().flex().flex_wrap().items_center();
    let mut at = 0;
    for (range, name) in &text.custom {
        if range.start > at {
            row = row.child(div().min_w_0().child(rich(text, at..range.start, r, counter)));
        }
        match (r.emoji_image)(name, cx) {
            Some(path) => {
                let tip: SharedString = format!(":{name}:").into();
                let source = if r.animate_emoji { ImageSource::from(path) } else { super::media::still_source(path) };
                let size = r.emoji_image_size;
                row = row.child(
                    div()
                        .id(ElementId::Name(format!("{}-e{}", r.id, counter.next()).into()))
                        .flex_none()
                        .tooltip(crate::ui::tooltip(tip))
                        .child(img(source).id("emoji").size(px(size)).object_fit(ObjectFit::Contain)),
                );
            }
            None => row = row.child(div().min_w_0().child(rich(text, range.clone(), r, counter))),
        }
        at = range.end;
    }
    if at < text.text.len() {
        row = row.child(div().min_w_0().child(rich(text, at..text.text.len(), r, counter)));
    }
    row.into_any_element()
}

fn code_key(id: &str, n: u64) -> u64 {
    text_hash(id).wrapping_mul(31).wrapping_add(n)
}

/// Rows `code` takes once its long lines wrap, estimated for a wide pane (no layout pass).
fn wrapped_rows(code: &str) -> usize {
    code.lines().map(|line| line.chars().count().div_ceil(CODE_WRAP_COLUMNS).max(1)).sum()
}

fn render_code(
    lang: &SharedString,
    code: &SharedString,
    highlights: &[(Range<usize>, HighlightStyle)],
    lines: usize,
    r: &MdRender,
    counter: &mut Counter,
    cx: &mut App,
) -> AnyElement {
    let n = counter.next();
    let key = code_key(&r.id, n);
    let collapsible = lines > CODE_COLLAPSED_LINES || wrapped_rows(code) > CODE_COLLAPSED_LINES;
    let expanded = collapsible && cx.default_global::<MdCache>().expanded.contains(&key);
    let mono = cx.theme().mono_font_family.clone();
    let line_h = metrics::MONO_FONT + 6.;
    let copy_text = code.clone();
    let label: SharedString = if lang.is_empty() { "text".into() } else { lang.clone() };
    let body = RichText::new(ElementId::Name(format!("{}-c{}", r.id, n).into()), code.clone(), highlights.iter().cloned())
        .order(r.order + n)
        .selectable(r.selectable);
    div()
        .w_full()
        .min_w_0()
        .rounded(px(4.))
        .border_1()
        .border_color(color(palette::BORDER))
        .bg(color(palette::RECESSED))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(24.))
                .pl(px(10.))
                .pr(px(4.))
                .border_b_1()
                .border_color(color(palette::BORDER))
                .text_size(px(metrics::SMALL_FONT))
                .line_height(px(16.))
                .text_color(color(palette::MUTED))
                .child(label)
                .child(
                    div()
                        .id(ElementId::Name(format!("{}-cc{}", r.id, n).into()))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(6.))
                        .h(px(18.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                        .child(icon(Ic::Copy).with_size(px(12.)))
                        .child("Copy")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.to_string()));
                            crate::ui::toast_info("Copied code", cx);
                        }),
                ),
        )
        .child(
            div()
                .id(ElementId::Name(format!("{}-cs{}", r.id, n).into()))
                .w_full()
                .when(collapsible && !expanded, |this| this.max_h(px(line_h * CODE_COLLAPSED_LINES as f32 + 8.)).overflow_y_hidden())
                .child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .font_family(mono)
                        .text_size(px(metrics::MONO_FONT))
                        .line_height(px(line_h))
                        .whitespace_normal()
                        .text_color(color(palette::TEXT))
                        .child(body),
                ),
        )
        .when(collapsible, |this| {
            let label: SharedString =
                if expanded {
                    "Show less".into()
                } else if lines > CODE_COLLAPSED_LINES {
                    format!("Show all {lines} lines").into()
                } else {
                    "Show all".into()
                };
            this.child(
                div()
                    .id(ElementId::Name(format!("{}-cx{}", r.id, n).into()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(22.))
                    .border_t_1()
                    .border_color(color(palette::BORDER))
                    .text_size(px(metrics::SMALL_FONT))
                    .line_height(px(16.))
                    .text_color(color(palette::MUTED))
                    .cursor_pointer()
                    .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                    .child(label)
                    .on_click(move |_, window, cx| {
                        let cache = cx.default_global::<MdCache>();
                        if !cache.expanded.remove(&key) {
                            cache.expanded.insert(key);
                        }
                        window.refresh();
                    }),
            )
        })
        .into_any_element()
}

fn render_table(
    align: &[Align],
    head: &[RText],
    rows: &[Vec<RText>],
    r: &MdRender,
    counter: &mut Counter,
    cx: &mut App,
) -> AnyElement {
    let cols = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
    let n = counter.next();
    // Column widths from content length, so narrow columns stay narrow without a layout pass.
    let mut widths = vec![0usize; cols];
    for row in std::iter::once(head).chain(rows.iter().map(Vec::as_slice)) {
        for (ix, cell) in row.iter().enumerate() {
            widths[ix] = widths[ix].max(cell.text.chars().count());
        }
    }
    let widths: Vec<f32> = widths.iter().map(|w| (*w as f32 * 7.6 + 22.).clamp(56., 320.)).collect();
    let total: f32 = widths.iter().sum();
    let cell = |text: Option<&RText>, col: usize, header: bool, last_row: bool, counter: &mut Counter, cx: &mut App| {
        let a = align.get(col).copied().unwrap_or(Align::None);
        div()
            .flex_none()
            .w(px(widths[col]))
            .px(px(8.))
            .py(px(4.))
            .when(col + 1 < cols, |this| this.border_r_1())
            .when(!last_row, |this| this.border_b_1())
            .border_color(color(palette::BORDER))
            .when(header, |this| this.font_weight(FontWeight::SEMIBOLD).bg(color(palette::SIDEBAR)))
            .when(a == Align::Center, |this| this.text_center())
            .when(a == Align::Right, |this| this.text_right())
            .when_some(text, |this, text| this.child(render_text(text, r, counter, cx)))
    };
    let mut table = div().flex().flex_col().w(px(total + 2.)).rounded(px(4.)).border_1().border_color(color(palette::BORDER)).overflow_hidden();
    let mut header = div().flex();
    for col in 0..cols {
        header = header.child(cell(head.get(col), col, true, rows.is_empty(), counter, cx));
    }
    table = table.child(header);
    for (ix, row) in rows.iter().enumerate() {
        let mut line = div().flex();
        for col in 0..cols {
            line = line.child(cell(row.get(col), col, false, ix + 1 == rows.len(), counter, cx));
        }
        table = table.child(line);
    }
    div()
        .id(ElementId::Name(format!("{}-tb{}", r.id, n).into()))
        .w_full()
        .overflow_x_scroll()
        .text_size(px(metrics::UI_FONT))
        .child(table)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Flat, LinkTarget, Style, collapse_ws, truncate_chars, wrapped_rows};

    #[test]
    fn counts_wrapped_code_rows() {
        assert_eq!(wrapped_rows("a\n\nb"), 3);
        assert_eq!(wrapped_rows(&"x".repeat(160)), 1);
        assert_eq!(wrapped_rows(&format!("{}\nb", "x".repeat(161))), 3);
    }

    #[test]
    fn collapses_whitespace_and_truncates() {
        assert_eq!(collapse_ws("a  b\n\nc "), "a b c");
        assert_eq!(truncate_chars("hello world", 6), "hello…");
        assert_eq!(truncate_chars("hi", 6), "hi");
    }

    #[test]
    fn flat_merges_link_runs_and_trims() {
        let mut flat = Flat::default();
        let target = LinkTarget::Url("https://x".into());
        let a = flat.push("bold", Style { bold: true, link: true, ..Style::default() });
        flat.link(a, target.clone());
        let b = flat.push(" plain  ", Style { link: true, ..Style::default() });
        flat.link(b, target);
        let text = flat.finish();
        assert_eq!(&*text.text, "bold plain");
        assert_eq!(text.links.len(), 1);
        assert_eq!(text.highlights.last().unwrap().0.end, text.text.len());
    }
}
