//! Emoji picker: search, category tabs, recents, custom emoji, skin tone, keyboard grid
//! navigation, hover preview (DESIGN.md §5.8). Used for reactions and the composer.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::Sizable as _;
use std::ops::Range;

use super::md::emoji::{self, SkinTone};
use super::pane::custom_emoji_path;
use super::*;
use crate::session::Session;
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon};

const COLS: usize = 9;
const CELL: f32 = 34.;
const WIDTH: f32 = COLS as f32 * CELL + 16.;
const HEIGHT: f32 = 400.;

/// Emitted when an emoji is chosen. `keep_open` when ⇧ was held (pick several).
#[derive(Clone, Debug, PartialEq)]
pub struct EmojiPicked {
    pub name: String,
    pub keep_open: bool,
}

/// Emitted on Escape / close.
#[derive(Clone, Debug, PartialEq)]
pub struct EmojiPickerClosed;

#[derive(Clone, Debug)]
struct Item {
    name: String,
    /// Unicode glyph; None for custom emoji.
    glyph: Option<String>,
}

#[derive(Clone, Debug)]
enum Row {
    Header(SharedString),
    Items(Range<usize>),
}

/// Skin tone preference shared by all pickers (persisted for the session).
#[derive(Default)]
pub struct SkinToneGlobal(pub Option<SkinTone>);
impl Global for SkinToneGlobal {}

pub struct EmojiPicker {
    session: Entity<Session>,
    search: Entity<InputState>,
    items: Vec<Item>,
    rows: Vec<Row>,
    /// Row index of each section header, for the tabs.
    sections: Vec<(SharedString, String, usize)>,
    selected: usize,
    hovered: Option<usize>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EmojiPicked> for EmojiPicker {}
impl EventEmitter<EmojiPickerClosed> for EmojiPicker {}

impl Focusable for EmojiPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Line icon of an emoji category tab.
fn category_icon(category: emoji::Category) -> &'static str {
    use emoji::Category::*;
    match category {
        SmileysEmotion => "smile",
        PeopleBody => "hand",
        AnimalsNature => "leaf",
        FoodDrink => "utensils",
        TravelPlaces => "plane",
        Activities => "trophy",
        Objects => "lightbulb",
        Symbols => "heart",
        Flags => "flag",
    }
}

fn tone(cx: &App) -> Option<SkinTone> {
    cx.try_global::<SkinToneGlobal>().and_then(|g| g.0)
}

fn glyph_for(e: &emoji::Emoji, tone: Option<SkinTone>) -> String {
    match tone {
        Some(t) if e.skin_tones => e.with_skin_tone(t),
        _ => e.unicode.to_string(),
    }
}

fn name_for(e: &emoji::Emoji, tone: Option<SkinTone>) -> String {
    match tone {
        Some(t) if e.skin_tones => format!("{}{}", e.name, t.suffix()),
        _ => e.name.to_string(),
    }
}

impl EmojiPicker {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search emoji"));
        let subs = vec![cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.rebuild(cx);
                this.selected = 0;
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })];
        let mut this = Self {
            session,
            search,
            items: Vec::new(),
            rows: Vec::new(),
            sections: Vec::new(),
            selected: 0,
            hovered: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        this.rebuild(cx);
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    fn push_section(&mut self, label: &str, tab: String, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        self.sections.push((label.to_string().into(), tab, self.rows.len()));
        self.rows.push(Row::Header(label.to_string().into()));
        let start = self.items.len();
        self.items.extend(items);
        let end = self.items.len();
        let mut at = start;
        while at < end {
            let next = (at + COLS).min(end);
            self.rows.push(Row::Items(at..next));
            at = next;
        }
    }

    fn rebuild(&mut self, cx: &App) {
        self.items.clear();
        self.rows.clear();
        self.sections.clear();
        let tone = tone(cx);
        let query = self.search.read(cx).value().trim().trim_matches(':').to_lowercase();
        let custom: Vec<String> = {
            let mut v: Vec<String> = self.session.read(cx).state.custom_emoji.keys().cloned().collect();
            v.sort();
            v
        };
        let item_for = |name: &str| -> Item {
            match emoji::resolve(name) {
                Some((_, glyph)) => Item { name: name.to_string(), glyph: Some(glyph.into_owned()) },
                None => Item { name: name.to_string(), glyph: None },
            }
        };
        if !query.is_empty() {
            let mut found: Vec<Item> = custom.iter().filter(|n| n.contains(&query)).take(40).map(|n| item_for(n)).collect();
            found.extend(emoji::search(&query, 200).into_iter().map(|e| Item { name: name_for(e, tone), glyph: Some(glyph_for(e, tone)) }));
            self.push_section("Search results", String::new(), found);
            // Results are one list: no category tabs while searching.
            self.sections.clear();
            return;
        }
        let recents = super::recent_emoji::recent_with_popular(&self.session, cx);
        let recent_items: Vec<Item> = recents.iter().map(|n| item_for(n)).collect();
        self.push_section("Recently used", "clock".into(), recent_items);
        if !custom.is_empty() {
            self.push_section("Custom", "sparkles".into(), custom.iter().map(|n| item_for(n)).collect());
        }
        for (category, list) in emoji::categories() {
            let tab = category_icon(*category).to_string();
            // Emoji the system font can't draw would show as a missing-glyph box.
            let items = list.iter().filter(|e| e.drawable()).map(|e| Item { name: name_for(e, tone), glyph: Some(glyph_for(e, tone)) }).collect();
            self.push_section(category.label(), tab, items);
        }
    }

    fn pick(&mut self, ix: usize, keep_open: bool, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(ix) {
            cx.emit(EmojiPicked { name: item.name.clone(), keep_open });
        }
    }

    fn row_of_item(&self, ix: usize) -> usize {
        self.rows.iter().position(|r| matches!(r, Row::Items(range) if range.contains(&ix))).unwrap_or(0)
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, self.items.len() as isize - 1) as usize;
        self.hovered = None;
        let row = self.row_of_item(self.selected);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn move_vertical(&mut self, down: bool, cx: &mut Context<Self>) {
        let row = self.row_of_item(self.selected);
        let Some(Row::Items(current)) = self.rows.get(row).cloned() else { return };
        let col = self.selected - current.start;
        let mut r = row as isize;
        loop {
            r += if down { 1 } else { -1 };
            if r < 0 || r as usize >= self.rows.len() {
                return;
            }
            if let Row::Items(range) = &self.rows[r as usize] {
                self.selected = (range.start + col).min(range.end - 1);
                break;
            }
        }
        self.hovered = None;
        self.scroll.scroll_to_item(r as usize, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn cycle_tone(&mut self, cx: &mut Context<Self>) {
        let next = match tone(cx) {
            None => Some(SkinTone::ALL[0]),
            Some(t) => SkinTone::ALL.iter().position(|x| *x == t).and_then(|i| SkinTone::ALL.get(i + 1).copied()),
        };
        cx.set_global(SkinToneGlobal(next));
        self.rebuild(cx);
        cx.notify();
    }

    fn glyph_el(&self, item: &Item, size: Pixels, cx: &mut App) -> AnyElement {
        match &item.glyph {
            Some(g) => div().text_size(size).line_height(size + px(4.)).child(SharedString::from(g.clone())).into_any_element(),
            None => match custom_emoji_path(&self.session, &item.name, cx) {
                Some(path) => img(path).id(SharedString::from(format!("emoji-{}", item.name))).size(size + px(2.)).object_fit(ObjectFit::Contain).into_any_element(),
                None => div().size(size).rounded(px(4.)).bg(color(palette::HOVER)).into_any_element(),
            },
        }
    }
}

impl Render for EmojiPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview_ix = self.hovered.unwrap_or(self.selected);
        let preview = self.items.get(preview_ix).cloned();
        let tone_glyph: SharedString = match tone(cx) {
            Some(t) => emoji::by_name("hand").map(|e| e.with_skin_tone(t)).unwrap_or_else(|| "✋".into()).into(),
            None => "✋".into(),
        };
        // The section whose rows are at the top of the list is the active tab.
        let top_row = {
            let y = -f32::from(self.scroll.0.borrow().base_handle.offset().y);
            (y.max(0.) / CELL + 0.5) as usize
        };
        let active = self.sections.iter().rposition(|(_, _, row)| *row <= top_row).unwrap_or(0);
        // Monochrome line icons (colour emoji here read as pickable emoji).
        let tabs = div().flex().items_center().gap(px(2.)).px(px(6.)).children(self.sections.iter().enumerate().map(|(ix, (label, tab, row))| {
            let row = *row;
            let on = ix == active;
            div()
                .id(("tab", ix))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .text_color(color(if on { palette::ACCENT } else { palette::MUTED }))
                .when(on, |s| s.bg(color(palette::SELECTED)))
                .when(!on, |s| s.hover(|s| s.text_color(color(palette::TEXT)).bg(color(palette::HOVER))))
                .child(crate::rail::ico(tab).with_size(px(16.)))
                .tooltip(ui::tooltip(label.clone()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.scroll.scroll_to_item(row, ScrollStrategy::Top);
                    cx.notify();
                }))
        }));

        let list = uniform_list(
            "emoji-rows",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _window, cx| {
                range
                    .map(|r| match this.rows[r].clone() {
                        Row::Header(label) => div()
                            .h(px(CELL))
                            .flex()
                            .items_end()
                            .pb(px(4.))
                            .px(px(4.))
                            .text_size(px(metrics::SMALL_FONT))
                            .text_color(color(palette::MUTED))
                            .child(label)
                            .into_any_element(),
                        Row::Items(range) => div()
                            .h(px(CELL))
                            .flex()
                            .children(range.map(|ix| {
                                let item = this.items[ix].clone();
                                let selected = ix == this.selected && this.hovered.is_none();
                                let glyph = this.glyph_el(&item, px(22.), cx);
                                div()
                                    .id(("emoji", ix))
                                    .size(px(CELL))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .when(selected, |s| s.bg(color(palette::SELECTED)))
                                    .hover(|s| s.bg(color(palette::HOVER)))
                                    .child(glyph)
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        if *hovered && this.hovered != Some(ix) {
                                            this.hovered = Some(ix);
                                            cx.notify();
                                        }
                                    }))
                                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                        this.pick(ix, event.modifiers().shift, cx);
                                    }))
                            }))
                            .into_any_element(),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .px(px(8.));

        div()
            .key_context("EmojiPicker")
            .track_focus(&self.focus)
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::POPOVER))
            .shadow_lg()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &PickerLeft, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &PickerRight, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &PickerUp, _, cx| this.move_vertical(false, cx)))
            .on_action(cx.listener(|this, _: &PickerDown, _, cx| this.move_vertical(true, cx)))
            .on_action(cx.listener(|this, _: &PickerConfirm, window, cx| {
                let keep = window.modifiers().shift;
                let ix = this.selected;
                this.pick(ix, keep, cx);
            }))
            .on_action(cx.listener(|_, _: &PickerClose, _, cx| cx.emit(EmojiPickerClosed)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .p(px(8.))
                    .child(div().flex_1().child(Input::new(&self.search).small().prefix(icon(Ic::Search).with_size(px(14.)).text_color(color(palette::MUTED)))))
                    .child(
                        div()
                            .id("skin-tone")
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(color(palette::BORDER))
                            .cursor_pointer()
                            .text_size(px(16.))
                            .hover(|s| s.bg(color(palette::HOVER)))
                            .child(tone_glyph)
                            .tooltip(ui::tooltip("Skin tone"))
                            .on_click(cx.listener(|this, _, _, cx| this.cycle_tone(cx))),
                    ),
            )
            .when(!self.sections.is_empty(), |this| this.child(tabs))
            .child(div().h(px(1.)).bg(color(palette::BORDER)).mt(px(4.)))
            .child(list)
            .child(
                div()
                    .h(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .border_t_1()
                    .border_color(color(palette::BORDER))
                    .bg(color(palette::SIDEBAR))
                    .when_some(preview, |this, item| {
                        let glyph = self.glyph_el(&item, px(22.), cx);
                        this.child(glyph).child(
                            div().text_size(px(metrics::UI_FONT - 1.)).text_color(color(palette::MUTED_2)).child(SharedString::from(format!(":{}:", item.name))),
                        )
                    })
                    .when(self.items.is_empty(), |this| this.child(div().text_size(px(metrics::UI_FONT - 1.)).text_color(color(palette::MUTED)).child("No emoji found"))),
            )
    }
}
