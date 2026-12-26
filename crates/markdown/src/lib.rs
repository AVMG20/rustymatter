//! Mattermost-flavoured markdown, parsed into a small tree the UI renders. No GPUI in here.
//!
//! Built on `pulldown-cmark` (CommonMark + tables, strikethrough, task lists), then adjusted to
//! Mattermost's rules:
//!
//! * a single newline is a line break ([`Inline::SoftBreak`]; render it like [`Inline::HardBreak`]);
//! * bare URLs become links, `@name` mentions, `~channel` links, `#hashtags` and `:emoji:` are tokens;
//! * only `~~text~~` strikes through (a single `~` is literal, it starts channel links);
//! * HTML is never interpreted: it comes out as text.

mod detect;
pub mod emoji;
pub mod highlight;
mod inline;
mod shortcut;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

pub use shortcut::{Wrap, format_shortcut};

/// A parsed message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    /// `lang` is the fence tag as written (see [`highlight::language_for`]); `code` has no trailing newline.
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Table {
        align: Vec<Align>,
        head: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    /// `Some` for task list items (`- [ ]`, `- [x]`).
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Bold(Vec<Inline>),
    Italic(Vec<Inline>),
    Strike(Vec<Inline>),
    Code(String),
    Link {
        url: String,
        title: Option<String>,
        content: Vec<Inline>,
    },
    Image {
        url: String,
        alt: String,
    },
    /// Username without `@`, as typed; includes the specials `all`, `channel`, `here`. The app
    /// decides whether it names a real user (and shows `@name` as plain text otherwise).
    Mention(String),
    /// Channel name without `~`. The app decides whether the channel exists.
    ChannelLink(String),
    /// `:name:`. `unicode` is set for system emoji (skin tone applied); `None` means "maybe a
    /// custom emoji": the app resolves it, or shows `:name:` as text.
    Emoji {
        name: String,
        unicode: Option<String>,
    },
    /// Hashtag without `#`.
    Hashtag(String),
    /// A newline in the source. Mattermost renders it as a line break.
    SoftBreak,
    /// An explicit break (two trailing spaces or a backslash).
    HardBreak,
}

/// Deepest nesting of quotes and lists kept; deeper containers are flattened into the one at
/// this depth (their text stays). A post of nothing but `>` would otherwise build thousands of
/// levels and overflow the stack wherever the tree is walked recursively.
pub const MAX_NESTING: usize = 10;
/// Deepest nesting of bold / italic / strike / links kept; deeper markers become plain.
pub const MAX_INLINE_NESTING: usize = 24;
/// Table body rows kept; a line says how many more there were.
pub const MAX_TABLE_ROWS: usize = 300;
/// Table columns kept.
pub const MAX_TABLE_COLUMNS: usize = 40;

/// Parses a message.
pub fn parse(src: &str) -> Document {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let mut builder = Builder::new(src);
    for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
        builder.event(event, range);
    }
    let mut blocks = builder.finish();
    inline::postprocess_blocks(&mut blocks);
    Document { blocks }
}

// -------------------------------------------------------------------------------------------------
// Tree building
// -------------------------------------------------------------------------------------------------

enum BlockFrame {
    Quote,
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Item {
        checked: Option<bool>,
    },
    Table {
        align: Vec<Align>,
        head: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
        row: Vec<Vec<Inline>>,
        in_head: bool,
        /// Body rows left out (over [`MAX_TABLE_ROWS`]).
        dropped: usize,
    },
    Html,
}

enum InlineFrame {
    Bold,
    Italic,
    Strike { literal: bool },
    Link { url: String, title: Option<String> },
    Image { url: String },
}

/// What the innermost run of inlines belongs to.
enum Leaf {
    Paragraph,
    /// Inline content sitting directly in a tight list item.
    Implicit,
    Heading(u8),
    Cell,
}

struct Builder<'a> {
    src: &'a str,
    /// Finished blocks per open block container (index 0 is the document).
    blocks: Vec<Vec<Block>>,
    frames: Vec<BlockFrame>,
    leaf: Option<Leaf>,
    /// Inline children per open inline container (index 0 is the leaf's content).
    inlines: Vec<Vec<Inline>>,
    inline_frames: Vec<InlineFrame>,
    code: Option<(Option<String>, String)>,
    /// Open quote and list containers.
    nesting: usize,
    /// Open quote / list / item containers that were flattened (over [`MAX_NESTING`]).
    flattened: usize,
    /// Open inline containers that were dropped (over [`MAX_INLINE_NESTING`]).
    flattened_inline: usize,
}

impl<'a> Builder<'a> {
    fn new(src: &'a str) -> Self {
        Builder {
            src,
            blocks: vec![Vec::new()],
            frames: Vec::new(),
            leaf: None,
            inlines: Vec::new(),
            inline_frames: Vec::new(),
            code: None,
            nesting: 0,
            flattened: 0,
            flattened_inline: 0,
        }
    }

    fn push_block(&mut self, block: Block) {
        self.blocks.last_mut().expect("document level").push(block);
    }

    fn open_leaf(&mut self, leaf: Leaf) {
        self.close_implicit();
        self.leaf = Some(leaf);
        self.inlines = vec![Vec::new()];
        self.inline_frames.clear();
        self.flattened_inline = 0;
    }

    fn take_leaf(&mut self) -> Vec<Inline> {
        while !self.inline_frames.is_empty() {
            self.close_inline();
        }
        self.leaf = None;
        self.inlines.pop().unwrap_or_default()
    }

    /// Ends a tight list item's bare inline run when a block starts or the item ends.
    fn close_implicit(&mut self) {
        if matches!(self.leaf, Some(Leaf::Implicit)) {
            let content = self.take_leaf();
            if !content.is_empty() {
                self.push_block(Block::Paragraph(content));
            }
        }
    }

    fn push_inline(&mut self, inline: Inline) {
        if self.leaf.is_none() {
            if matches!(self.frames.last(), Some(BlockFrame::Table { .. })) {
                return;
            }
            self.open_leaf(Leaf::Implicit);
        }
        self.inlines.last_mut().expect("leaf is open").push(inline);
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.leaf.is_none() {
            self.push_inline(Inline::Text(text.to_owned()));
            return;
        }
        match self.inlines.last_mut().and_then(|list| list.last_mut()) {
            Some(Inline::Text(existing)) => existing.push_str(text),
            _ => self.push_inline(Inline::Text(text.to_owned())),
        }
    }

    fn open_inline(&mut self, frame: InlineFrame) {
        if self.leaf.is_none() {
            self.open_leaf(Leaf::Implicit);
        }
        if self.flattened_inline > 0 || self.inline_frames.len() >= MAX_INLINE_NESTING {
            self.flattened_inline += 1;
            return;
        }
        self.inline_frames.push(frame);
        self.inlines.push(Vec::new());
    }

    fn close_inline(&mut self) {
        if self.flattened_inline > 0 {
            self.flattened_inline -= 1;
            return;
        }
        let Some(frame) = self.inline_frames.pop() else {
            return;
        };
        let content = self.inlines.pop().unwrap_or_default();
        match frame {
            InlineFrame::Bold => self.push_inline(Inline::Bold(content)),
            InlineFrame::Italic => self.push_inline(Inline::Italic(content)),
            InlineFrame::Strike { literal: false } => self.push_inline(Inline::Strike(content)),
            InlineFrame::Strike { literal: true } => {
                // `~text~` is not strikethrough in Mattermost: put the tildes back.
                self.push_text("~");
                for inline in content {
                    match inline {
                        Inline::Text(text) => self.push_text(&text),
                        other => self.push_inline(other),
                    }
                }
                self.push_text("~");
            }
            InlineFrame::Link { url, title } => self.push_inline(Inline::Link {
                url,
                title,
                content,
            }),
            InlineFrame::Image { url } => {
                let alt = inline::flatten(&content);
                self.push_inline(Inline::Image { url, alt });
            }
        }
    }

    fn event(&mut self, event: Event<'_>, range: std::ops::Range<usize>) {
        if let Some((_, code)) = self.code.as_mut() {
            match event {
                Event::Text(text) => code.push_str(&text),
                Event::End(TagEnd::CodeBlock) => {
                    let (lang, mut code) = self.code.take().expect("code block is open");
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    self.push_block(Block::CodeBlock { lang, code });
                }
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.push_text(&text),
            Event::Code(code) => self.push_inline(Inline::Code(code.into_string())),
            // HTML is shown, not interpreted.
            Event::Html(html) | Event::InlineHtml(html) => self.push_text(&html),
            Event::SoftBreak => {
                if matches!(self.frames.last(), Some(BlockFrame::Html)) {
                    self.push_text("\n");
                } else {
                    self.push_inline(Inline::SoftBreak);
                }
            }
            Event::HardBreak => self.push_inline(Inline::HardBreak),
            Event::Rule => {
                self.close_implicit();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(BlockFrame::Item { checked }) = self.frames.last_mut() {
                    *checked = Some(done);
                }
            }
            Event::FootnoteReference(name) => self.push_text(&format!("[^{name}]")),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.push_text(&text),
        }
    }

    fn start(&mut self, tag: Tag<'_>, range: std::ops::Range<usize>) {
        // Containers past the nesting limit (and everything inside them) are flattened: their
        // content goes into the innermost kept container.
        let opens_level = matches!(tag, Tag::BlockQuote(_) | Tag::List(_));
        if (opens_level || matches!(tag, Tag::Item)) && (self.flattened > 0 || (opens_level && self.nesting >= MAX_NESTING)) {
            self.close_implicit();
            self.flattened += 1;
            return;
        }
        if opens_level {
            self.nesting += 1;
        }
        match tag {
            Tag::Paragraph => self.open_leaf(Leaf::Paragraph),
            Tag::Heading { level, .. } => self.open_leaf(Leaf::Heading(level as u8)),
            Tag::CodeBlock(kind) => {
                self.close_implicit();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let tag = info.split_whitespace().next().unwrap_or("");
                        (!tag.is_empty()).then(|| tag.to_owned())
                    }
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((lang, String::new()));
            }
            Tag::HtmlBlock => {
                self.open_leaf(Leaf::Paragraph);
                self.frames.push(BlockFrame::Html);
            }
            Tag::BlockQuote(_) => self.open_container(BlockFrame::Quote),
            Tag::List(start) => self.open_container(BlockFrame::List {
                ordered: start.is_some(),
                start: start.unwrap_or(1),
                items: Vec::new(),
            }),
            Tag::Item => self.open_container(BlockFrame::Item { checked: None }),
            Tag::Table(alignments) => {
                let align = alignments
                    .iter()
                    .map(|a| match a {
                        Alignment::None => Align::None,
                        Alignment::Left => Align::Left,
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                    })
                    .collect();
                self.close_implicit();
                self.frames.push(BlockFrame::Table {
                    align,
                    head: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                    in_head: false,
                    dropped: 0,
                });
            }
            Tag::TableHead => {
                if let Some(BlockFrame::Table { in_head, row, .. }) = self.frames.last_mut() {
                    *in_head = true;
                    row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(BlockFrame::Table { row, .. }) = self.frames.last_mut() {
                    row.clear();
                }
            }
            Tag::TableCell => self.open_leaf(Leaf::Cell),
            Tag::Emphasis => self.open_inline(InlineFrame::Italic),
            Tag::Strong => self.open_inline(InlineFrame::Bold),
            Tag::Strikethrough => {
                let literal = !self.src.get(range).is_some_and(|s| s.starts_with("~~"));
                self.open_inline(InlineFrame::Strike { literal });
            }
            Tag::Link {
                dest_url, title, ..
            } => self.open_inline(InlineFrame::Link {
                url: dest_url.into_string(),
                title: (!title.is_empty()).then(|| title.into_string()),
            }),
            Tag::Image { dest_url, .. } => self.open_inline(InlineFrame::Image {
                url: dest_url.into_string(),
            }),
            // Not enabled; treated as transparent containers if they ever show up.
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_)
            | Tag::Superscript
            | Tag::Subscript => {}
        }
    }

    fn open_container(&mut self, frame: BlockFrame) {
        self.close_implicit();
        self.frames.push(frame);
        self.blocks.push(Vec::new());
    }

    fn end(&mut self, tag: TagEnd) {
        let closes_level = matches!(tag, TagEnd::BlockQuote(_) | TagEnd::List(_));
        if (closes_level || matches!(tag, TagEnd::Item)) && self.flattened > 0 {
            self.close_implicit();
            self.flattened -= 1;
            return;
        }
        if closes_level {
            self.nesting = self.nesting.saturating_sub(1);
        }
        match tag {
            TagEnd::Paragraph => {
                let content = self.take_leaf();
                self.push_block(Block::Paragraph(content));
            }
            TagEnd::Heading(_) => {
                let level = match self.leaf {
                    Some(Leaf::Heading(level)) => level,
                    _ => 1,
                };
                let content = self.take_leaf();
                self.push_block(Block::Heading { level, content });
            }
            TagEnd::HtmlBlock => {
                if matches!(self.frames.last(), Some(BlockFrame::Html)) {
                    self.frames.pop();
                }
                let mut content = self.take_leaf();
                if let Some(Inline::Text(text)) = content.last_mut() {
                    let trimmed = text.trim_end_matches('\n').len();
                    text.truncate(trimmed);
                }
                // Lines of an HTML block are separate text events; keep them on separate lines.
                let content = inline::split_lines(content);
                if !content.is_empty() {
                    self.push_block(Block::Paragraph(content));
                }
            }
            TagEnd::CodeBlock => {}
            TagEnd::BlockQuote(_) => {
                self.close_implicit();
                let blocks = self.blocks.pop().unwrap_or_default();
                self.frames.pop();
                self.push_block(Block::Quote(blocks));
            }
            TagEnd::Item => {
                self.close_implicit();
                let blocks = self.blocks.pop().unwrap_or_default();
                let checked = match self.frames.pop() {
                    Some(BlockFrame::Item { checked }) => checked,
                    _ => None,
                };
                if let Some(BlockFrame::List { items, .. }) = self.frames.last_mut() {
                    items.push(ListItem { checked, blocks });
                }
            }
            TagEnd::List(_) => {
                self.close_implicit();
                self.blocks.pop();
                if let Some(BlockFrame::List {
                    ordered,
                    start,
                    items,
                }) = self.frames.pop()
                {
                    self.push_block(Block::List {
                        ordered,
                        start,
                        items,
                    });
                }
            }
            TagEnd::TableCell => {
                let content = self.take_leaf();
                if let Some(BlockFrame::Table { row, .. }) = self.frames.last_mut()
                    && row.len() < MAX_TABLE_COLUMNS
                {
                    row.push(content);
                }
            }
            TagEnd::TableHead => {
                if let Some(BlockFrame::Table {
                    head, row, in_head, ..
                }) = self.frames.last_mut()
                {
                    *head = std::mem::take(row);
                    *in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(BlockFrame::Table {
                    rows,
                    row,
                    in_head: false,
                    dropped,
                    ..
                }) = self.frames.last_mut()
                {
                    if rows.len() < MAX_TABLE_ROWS {
                        rows.push(std::mem::take(row));
                    } else {
                        row.clear();
                        *dropped += 1;
                    }
                }
            }
            TagEnd::Table => {
                if let Some(BlockFrame::Table {
                    mut align,
                    head,
                    rows,
                    dropped,
                    ..
                }) = self.frames.pop()
                {
                    align.truncate(MAX_TABLE_COLUMNS);
                    self.push_block(Block::Table { align, head, rows });
                    if dropped > 0 {
                        let s = if dropped == 1 { "" } else { "s" };
                        self.push_block(Block::Paragraph(vec![Inline::Italic(vec![Inline::Text(format!(
                            "… {dropped} more row{s} not shown"
                        ))])]));
                    }
                }
            }
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => self.close_inline(),
            TagEnd::FootnoteDefinition
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_)
            | TagEnd::Superscript
            | TagEnd::Subscript => {}
        }
    }

    fn finish(mut self) -> Vec<Block> {
        if self.leaf.is_some() {
            let content = self.take_leaf();
            if !content.is_empty() {
                self.push_block(Block::Paragraph(content));
            }
        }
        while self.blocks.len() > 1 {
            let inner = self.blocks.pop().unwrap_or_default();
            self.blocks
                .last_mut()
                .expect("document level")
                .extend(inner);
        }
        self.blocks.pop().unwrap_or_default()
    }
}

// -------------------------------------------------------------------------------------------------
// Plain text and emoji-only detection
// -------------------------------------------------------------------------------------------------

/// The message as plain text, for notifications, sidebar previews and reply bars: formatting
/// is dropped, `:emoji:` becomes the emoji itself, mentions keep their `@`. Blocks and line
/// breaks are separated by `\n` (callers that need one line replace those with spaces).
pub fn plain_text(src: &str) -> String {
    let doc = parse(src);
    let mut out = String::new();
    plain_blocks(&doc.blocks, &mut out);
    out.trim().to_owned()
}

fn plain_blocks(blocks: &[Block], out: &mut String) {
    for block in blocks {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        match block {
            Block::Paragraph(content) | Block::Heading { content, .. } => {
                out.push_str(&inline::flatten(content))
            }
            Block::CodeBlock { code, .. } => out.push_str(code),
            Block::Quote(inner) => plain_blocks(inner, out),
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (index, item) in items.iter().enumerate() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    match (ordered, item.checked) {
                        (true, _) => out.push_str(&format!("{}. ", start + index as u64)),
                        (false, Some(true)) => out.push_str("☑ "),
                        (false, Some(false)) => out.push_str("☐ "),
                        (false, None) => out.push_str("• "),
                    }
                    let mut text = String::new();
                    plain_blocks(&item.blocks, &mut text);
                    out.push_str(text.trim_end());
                }
            }
            Block::Table { head, rows, .. } => {
                for row in std::iter::once(head).chain(rows.iter()) {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    let cells: Vec<String> = row.iter().map(|cell| inline::flatten(cell)).collect();
                    out.push_str(&cells.join(" | "));
                }
            }
            Block::Rule => {}
        }
    }
}

/// For jumbo emoji: `Some(count)` when the message is nothing but emoji (and whitespace), in a
/// single paragraph. The caller picks the limit (see [`is_jumbo`]).
/// Only system emoji count; see [`is_emoji_only_with`] to include custom ones.
pub fn is_emoji_only(doc: &Document) -> Option<usize> {
    is_emoji_only_with(doc, |_| false)
}

/// [`is_emoji_only`], where `:name:` tokens that are not system emoji count when `is_custom(name)`.
pub fn is_emoji_only_with(doc: &Document, is_custom: impl Fn(&str) -> bool) -> Option<usize> {
    let [Block::Paragraph(content)] = doc.blocks.as_slice() else {
        return None;
    };
    let mut count = 0;
    for inline in content {
        match inline {
            Inline::Emoji {
                unicode: Some(_), ..
            } => count += 1,
            Inline::Emoji {
                name,
                unicode: None,
            } if is_custom(name) => count += 1,
            Inline::Text(text) => {
                for (cluster, found) in emoji::segments(text) {
                    if found.is_some() && emoji::presents_as_emoji(cluster) {
                        count += 1;
                    } else if !cluster.chars().all(char::is_whitespace) {
                        return None;
                    }
                }
            }
            Inline::SoftBreak | Inline::HardBreak => {}
            _ => return None,
        }
    }
    (count > 0).then_some(count)
}

/// Most emoji a message may hold and still show them jumbo-sized (Discord's limit).
pub const JUMBO_MAX_EMOJI: usize = 27;

/// Whether the message shows as jumbo emoji: nothing but emoji and whitespace (system emoji,
/// including skin tones, ZWJ sequences and flags, `:shortcode:`s, and custom emoji the app
/// knows, as told by `is_custom`), at most [`JUMBO_MAX_EMOJI`] of them. Code spans, links and
/// any other text rule it out, as do plain digits and punctuation.
pub fn is_jumbo(doc: &Document, is_custom: impl Fn(&str) -> bool) -> bool {
    is_emoji_only_with(doc, is_custom).is_some_and(|n| n <= JUMBO_MAX_EMOJI)
}

/// The emoji a message uses, as shortcodes in order of appearance: `:name:`s (system emoji, and
/// others when `is_custom(name)`) and emoji typed as characters. Code is skipped. Used to keep
/// "recently used" emoji up to date when a message is sent.
pub fn emoji_used(doc: &Document, is_custom: impl Fn(&str) -> bool) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation as _;
    fn inlines(list: &[Inline], is_custom: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
        for inline in list {
            match inline {
                Inline::Emoji { name, unicode } => {
                    if unicode.is_some() || is_custom(name) {
                        out.push(name.clone());
                    }
                }
                Inline::Text(text) => {
                    out.extend(text.graphemes(true).filter_map(emoji::shortcode_of));
                }
                Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) | Inline::Link { content: c, .. } => {
                    inlines(c, is_custom, out)
                }
                _ => {}
            }
        }
    }
    fn blocks(list: &[Block], is_custom: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
        for block in list {
            match block {
                Block::Paragraph(c) | Block::Heading { content: c, .. } => inlines(c, is_custom, out),
                Block::Quote(b) => blocks(b, is_custom, out),
                Block::List { items, .. } => {
                    for item in items {
                        blocks(&item.blocks, is_custom, out);
                    }
                }
                Block::Table { head, rows, .. } => {
                    for cell in head.iter().chain(rows.iter().flatten()) {
                        inlines(cell, is_custom, out);
                    }
                }
                Block::CodeBlock { .. } | Block::Rule => {}
            }
        }
    }
    let mut out = Vec::new();
    blocks(&doc.blocks, &is_custom, &mut out);
    out
}

#[cfg(test)]
mod tests;
