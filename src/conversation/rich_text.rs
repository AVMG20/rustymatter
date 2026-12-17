//! Styled text that is selectable (window-scoped selection, ⌘C) and has clickable ranges.
//!
//! Like `gpui_base::SelectableText`, plus link ranges with a pointing-hand cursor and a click
//! callback. The view is only notified when the pointer enters or leaves a link, never per move.
use gpui::*;
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use crate::theme::{color_a, palette};

pub type LinkClick = Rc<dyn Fn(usize, &MouseUpEvent, &mut Window, &mut App)>;

pub struct RichText {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    order: u64,
    selectable: bool,
    links: Rc<[Range<usize>]>,
    on_click: Option<LinkClick>,
}

/// Monospace family used for inline code ranges.
pub const MONO_FAMILY: &str = crate::theme::MONO_FAMILY;

struct Retained {
    handle: Option<TextSelectionHandle>,
    _refresh: Option<Subscription>,
    down_link: Rc<Cell<Option<usize>>>,
    hovered_link: Rc<Cell<Option<usize>>>,
}

pub struct RichLayout {
    handle: Option<TextSelectionHandle>,
    down_link: Rc<Cell<Option<usize>>>,
    hovered_link: Rc<Cell<Option<usize>>>,
}

impl RichText {
    pub fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        highlights: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    ) -> Self {
        let text: SharedString = text.into();
        Self {
            id: id.into(),
            styled: StyledText::new(text.clone()).with_highlights(highlights),
            text,
            order: 0,
            selectable: true,
            links: Rc::from(Vec::new()),
            on_click: None,
        }
    }

    /// Reading order among all selectable texts in the window (row index × 1000 + block index).
    pub fn order(mut self, order: u64) -> Self {
        self.order = order;
        self
    }

    pub fn selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Byte ranges rendered in the monospace family (inline code). Sorted, non-overlapping, and
    /// each one must coincide with a highlight range.
    pub fn mono(mut self, ranges: Vec<Range<usize>>) -> Self {
        if !ranges.is_empty() {
            let family: SharedString = MONO_FAMILY.into();
            self.styled = self.styled.with_font_family_overrides(ranges.into_iter().map(|r| (r, family.clone())));
        }
        self
    }

    /// Byte ranges that act as links; `on_click` receives the index of the clicked range.
    pub fn links(mut self, links: Rc<[Range<usize>]>, on_click: LinkClick) -> Self {
        self.links = links;
        self.on_click = Some(on_click);
        self
    }
}

fn link_at(links: &[Range<usize>], layout: &TextLayout, position: Point<Pixels>) -> Option<usize> {
    if links.is_empty() {
        return None;
    }
    let ix = layout.index_for_position(position).ok()?;
    links.iter().position(|r| r.contains(&ix))
}

fn selection_quads(start: Point<Pixels>, end: Point<Pixels>, bounds: Bounds<Pixels>, line_height: Pixels) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(start, point(end.x, end.y + line_height))];
    }
    let mut quads = vec![Bounds::from_corners(start, point(bounds.right(), start.y + line_height))];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(point(bounds.left(), start.y + line_height), point(bounds.right(), end.y)));
    }
    quads.push(Bounds::from_corners(point(bounds.left(), end.y), point(end.x, end.y + line_height)));
    quads
}

impl Element for RichText {
    type RequestLayoutState = RichLayout;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let selectable = self.selectable;
        let text = self.text.clone();
        let state = window.with_element_state(
            global_id.expect("RichText has an id"),
            |retained: Option<Retained>, window| {
                let mut retained = retained.unwrap_or_else(|| Retained {
                    handle: None,
                    _refresh: None,
                    down_link: Rc::new(Cell::new(None)),
                    hovered_link: Rc::new(Cell::new(None)),
                });
                if selectable && retained.handle.is_none() {
                    let handle = TextSelectionHandle::new(text.clone(), cx);
                    retained._refresh = Some(handle.refresh_window_on_change(window, cx));
                    retained.handle = Some(handle);
                }
                let layout = RichLayout {
                    handle: retained.handle.clone(),
                    down_link: retained.down_link.clone(),
                    hovered_link: retained.hovered_link.clone(),
                };
                (layout, retained)
            },
        );
        let (layout_id, ()) = self.styled.request_layout(None, inspector_id, window, cx);
        (layout_id, state)
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled.prepaint(None, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        if let Some(handle) = &state.handle {
            let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_document_order(self.order)
                .with_text_bounds(vec![bounds])
                .with_rendered_element(handle, window, cx);
            handle.register(registration, window, cx);
        }
        hitbox
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();

        self.styled.paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);

        // Over the text, not under it: inline code and mentions paint their own background,
        // which would otherwise hide the selection there. The color is translucent.
        if let Some(handle) = &state.handle {
            let projection = handle.update_runs(
                &[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds).with_document_order(self.order)],
                cx,
            );
            let selection = color_a(palette::ACCENT << 8 | 0x4d);
            for range in projection.ranges().iter().flatten() {
                if let (Some(start), Some(end)) = (layout.position_for_index(range.start), layout.position_for_index(range.end)) {
                    for quad in selection_quads(start, end, layout.bounds(), layout.line_height()) {
                        window.paint_quad(fill(quad, selection));
                    }
                }
            }
        }

        if self.links.is_empty() {
            return;
        }
        let Some(on_click) = self.on_click.clone() else { return };

        if hitbox.is_hovered(window) && link_at(&self.links, &layout, window.mouse_position()).is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }

        let current_view = window.current_view();
        window.on_mouse_event({
            let links = self.links.clone();
            let layout = layout.clone();
            let hitbox = hitbox.clone();
            let hovered = state.hovered_link.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let now = if hitbox.is_hovered(window) { link_at(&links, &layout, event.position) } else { None };
                if hovered.get() != now {
                    hovered.set(now);
                    cx.notify(current_view);
                }
            }
        });
        window.on_mouse_event({
            let links = self.links.clone();
            let layout = layout.clone();
            let hitbox = hitbox.clone();
            let down = state.down_link.clone();
            move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    down.set(if hitbox.is_hovered(window) { link_at(&links, &layout, event.position) } else { None });
                }
            }
        });
        window.on_mouse_event({
            let links = self.links.clone();
            let hitbox = hitbox.clone();
            let down = state.down_link.clone();
            move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                let Some(started) = down.take() else { return };
                if !hitbox.is_hovered(window) {
                    return;
                }
                if link_at(&links, &layout, event.position) == Some(started) && !TextSelection::has_selection(window, cx) {
                    on_click(started, event, window, cx);
                }
            }
        });
    }
}
