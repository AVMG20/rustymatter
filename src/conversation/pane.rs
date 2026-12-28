//! `MessagePane`: virtualized message list + typing line + composer for one channel or one
//! thread (DESIGN.md §5.6, §5.7). `ConversationView` and `ThreadPanel` are thin wrappers.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::scroll::ScrollableElement as _;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use super::composer::{Composer, ComposerEvent, ComposerMode};
use super::emoji_picker::{EmojiPicked, EmojiPicker, EmojiPickerClosed};
use super::lightbox::{Lightbox, LightboxEvent, LightboxImage};
use super::markdown_view::{self, LinkTarget};
use super::rows::{self, Row, RowsInput};
use super::*;
use crate::session::{Id, ImageKey, ImageState, PostsChange, Session, SessionEvent, UploadSource};
use crate::theme::{color, metrics, color_a, palette};
use crate::ui::{self, Ic, icon, time};

const LOAD_MORE_ROWS: usize = 12;
/// Avatar size of a message row (Discord-like 40 px).
pub(crate) const AVATAR: f32 = super::layout::AVATAR;
const FLASH_MS: u64 = 2500;
/// Frames during which a new inline editor keeps (re)claiming focus until it is rendered.
const EDITOR_FOCUS_FRAMES: u8 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Channel,
    Thread,
}

#[derive(Clone, PartialEq, Debug)]
pub enum EmojiTarget {
    React(Id),
    Composer,
    Editor,
}

pub enum Overlay {
    None,
    Emoji { target: EmojiTarget, at: Point<Pixels>, picker: Entity<EmojiPicker>, _subs: [Subscription; 2] },
    Lightbox { view: Entity<Lightbox>, _sub: Subscription },
    Gif { at: Point<Pixels>, picker: Entity<super::gif_picker::GifPicker>, _subs: [Subscription; 2] },
}

pub enum Download {
    Running,
    Done(PathBuf),
    Failed(String),
}

pub struct MessagePane {
    pub(super) session: Entity<Session>,
    pub(super) scope: Scope,
    pub(super) channel_id: Id,
    /// Root post of the thread ("" for a channel pane).
    pub(super) root_id: Id,
    pub(super) list: ListState,
    pub(super) rows: Vec<Row>,
    pub(super) composer: Entity<Composer>,
    pub(super) editing: Option<(Id, Entity<Composer>, Subscription)>,
    pub(super) focus: FocusHandle,
    /// Focused by a click anywhere in the conversation that nothing else takes, so typing
    /// afterwards still goes to the composer. Has no key bindings of its own.
    click_focus: FocusHandle,
    pub(super) selected: Option<Id>,
    pub(super) hovered: Option<Id>,
    /// Row whose hover toolbar is under the pointer (keeps it open while the pointer is outside the row).
    pub(super) toolbar_hover: Option<Id>,
    /// Pending hover change, delayed so the pointer can reach the toolbar (see `row_hover`).
    pub(super) hover_grace: Option<Task<()>>,
    pub(super) menu_row: Option<Id>,
    /// Replies per root in the channel timeline (rebuilt with the rows, read by every row).
    pub(super) reply_index: HashMap<Id, Vec<Id>>,
    pub(super) flash: Option<Id>,
    flash_task: Option<Task<()>>,
    pub(super) overlay: Overlay,
    new_while_away: usize,
    typing_names: Vec<Id>,
    typing_task: Option<Task<()>>,
    pending_jump: Option<(Id, bool)>,
    pub(super) collapsed_previews: HashSet<Id>,
    pub(super) downloads: HashMap<Id, Download>,
    pill_dismissed: bool,
    /// Collapsed reply threads as of the last row build (prefs can change it later).
    crt: bool,
    last_viewport_h: Pixels,
    /// Where the "New messages" divider was painted in the last frame (None = not on screen).
    divider_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    positioned: bool,
    at_bottom: bool,
    divider_above: bool,
    read_check_pending: bool,
    /// What the session was last told by `set_viewing_scrolled_up`.
    told_scrolled_up: bool,
    /// Compact mode, clock, text size, large emoji (rows remeasure when it changes).
    pub(super) display: super::Display,
    /// GIF tile under the pointer ("Animate GIFs: On hover" animates only that one).
    pub(super) hovered_gif: Option<SharedString>,
    /// Window active as of the last render (GIFs animate only in the active window).
    pub(super) gif_active: bool,
    /// Prefix for element ids, unique per pane.
    pub(super) seed: SharedString,
    pub(super) on_link: Rc<dyn Fn(&LinkTarget, &MouseUpEvent, &mut Window, &mut App)>,
    pub(super) emoji_image: Rc<dyn Fn(&str, &mut App) -> Option<std::sync::Arc<std::path::Path>>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ConversationEvent> for MessagePane {}

impl Focusable for MessagePane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MessagePane {
    pub fn new(
        session: Entity<Session>,
        scope: Scope,
        channel_id: Id,
        root_id: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Channels grow from the bottom (chat); a thread reads top-down from its root.
        let align = if scope == Scope::Thread { ListAlignment::Top } else { ListAlignment::Bottom };
        let list = ListState::new(0, align, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        {
            let weak = cx.weak_entity();
            list.set_scroll_handler(move |event: &ListScrollEvent, _, cx| {
                // The list is borrowed while it dispatches the scroll: update afterwards.
                let weak = weak.clone();
                let range = event.visible_range.clone();
                cx.defer(move |cx| {
                    weak.update(cx, |this, cx| this.scrolled(range, cx)).ok();
                });
            });
        }

        let composer = cx.new(|cx| {
            Composer::new(session.clone(), channel_id.clone(), root_id.clone(), ComposerMode::New, window, cx)
        });
        let mut subs = vec![
            cx.subscribe(&session, Self::session_event),
            cx.subscribe_in(&composer, window, Self::composer_event),
            cx.observe_window_activation(window, |this, window, cx| {
                this.sync_viewing(crate::devdrive::window_active(window), cx);
                this.read_check_pending = true;
                cx.notify();
            }),
        ];
        // Appearance settings apply live: text size, large emoji (and the server display prefs,
        // see `SessionEvent::Sidebar`).
        subs.push(cx.observe_global::<crate::settings::AppSettings>(|this, cx| this.refresh_display(cx)));
        // The cards of ongoing calls.
        if let Some(calls) = crate::calls::calls(cx) {
            subs.push(cx.observe(&calls, |_, _, cx| cx.notify()));
        }
        // The E2EE registry changes when keys load or the lock toggles: re-render posts.
        if let Some(registry) = crate::e2ee::registry(cx) {
            subs.push(cx.observe(&registry, |_, _, cx| cx.notify()));
        }
        subs.push(cx.on_release(|this, cx| {
            this.composer.update(cx, |c, cx| c.flush_draft(cx));
            if this.scope == Scope::Thread {
                let session = this.session.clone();
                session.update(cx, |s, cx| {
                    let channel = s.state.viewing_channel.clone();
                    s.set_viewing(channel, None, true, cx);
                });
            }
        }));

        let on_link: Rc<dyn Fn(&LinkTarget, &MouseUpEvent, &mut Window, &mut App)> = {
            let weak = cx.weak_entity();
            Rc::new(move |target, event, window, cx| {
                weak.update(cx, |this, cx| this.open_link(target, event.position, window, cx)).ok();
            })
        };
        let emoji_image: Rc<dyn Fn(&str, &mut App) -> Option<std::sync::Arc<std::path::Path>>> = {
            let session = session.clone();
            Rc::new(move |name, cx| custom_emoji_path(&session, name, cx))
        };

        let seed: SharedString = match scope {
            Scope::Channel => format!("c-{channel_id}").into(),
            Scope::Thread => format!("t-{root_id}").into(),
        };
        let mut this = Self {
            session: session.clone(),
            scope,
            channel_id: channel_id.clone(),
            root_id: root_id.clone(),
            list,
            rows: Vec::new(),
            composer,
            editing: None,
            focus: cx.focus_handle(),
            click_focus: cx.focus_handle(),
            selected: None,
            hovered: None,
            toolbar_hover: None,
            hover_grace: None,
            menu_row: None,
            reply_index: HashMap::new(),
            flash: None,
            flash_task: None,
            overlay: Overlay::None,
            new_while_away: 0,
            typing_names: Vec::new(),
            typing_task: None,
            pending_jump: None,
            collapsed_previews: HashSet::new(),
            downloads: HashMap::new(),
            pill_dismissed: false,
            crt: false,
            last_viewport_h: px(0.),
            divider_bounds: Rc::new(std::cell::Cell::new(None)),
            positioned: false,
            at_bottom: true,
            divider_above: false,
            read_check_pending: true,
            told_scrolled_up: false,
            display: super::display(&session, cx),
            hovered_gif: None,
            gif_active: crate::devdrive::window_active(window),
            seed,
            on_link,
            emoji_image,
            _subs: subs,
        };
        session.update(cx, |s, cx| match scope {
            Scope::Channel => s.open_channel(&channel_id, cx),
            Scope::Thread => s.open_thread(&root_id, cx),
        });
        this.sync_viewing(crate::devdrive::window_active(window), cx);
        this.rebuild_rows(cx);
        this
    }

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    /// Moves a typed character (no ⌘/ctrl/alt) into the composer and focuses it.
    fn type_into_composer(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        let Some(ch) = k.key_char.clone().filter(|c| !c.is_empty() && !c.chars().any(char::is_control)) else { return };
        self.selected = None;
        self.composer.update(cx, |c, cx| {
            c.focus(window, cx);
            c.insert_text(&ch, window, cx);
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub fn composer_focus(&self, cx: &App) -> FocusHandle {
        self.composer.read(cx).focus_handle(cx)
    }

    // ------------------------------------------------------------------ state sync

    fn sync_viewing(&mut self, active: bool, cx: &mut Context<Self>) {
        let (scope, channel_id, root_id) = (self.scope, self.channel_id.clone(), self.root_id.clone());
        self.session.update(cx, |s, cx| match scope {
            Scope::Channel => {
                let thread = s
                    .state
                    .viewing_thread
                    .clone()
                    .filter(|t| s.state.thread(t).is_some_and(|ts| ts.channel_id == channel_id));
                s.set_viewing(Some(channel_id), thread, active, cx);
            }
            Scope::Thread => {
                let channel = s.state.viewing_channel.clone();
                s.set_viewing(channel, Some(root_id), active, cx);
            }
        });
    }

    fn session_event(&mut self, _: Entity<Session>, event: &SessionEvent, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Posts { channel_id, change } if self.scope == Scope::Channel && *channel_id == self.channel_id => {
                self.posts_changed(change, cx);
            }
            SessionEvent::Thread { root_id, change } => {
                if self.scope == Scope::Thread && *root_id == self.root_id {
                    self.posts_changed(change, cx);
                } else if self.scope == Scope::Channel && self.rows.iter().any(|r| r.contains(root_id)) {
                    // Thread footer of a visible root changed.
                    cx.notify();
                }
            }
            SessionEvent::Posts { channel_id, change } if self.scope == Scope::Thread && *channel_id == self.channel_id => {
                // Reactions/edits on thread posts arrive as channel updates as well.
                if let PostsChange::Updated(id) | PostsChange::Removed(id) = change {
                    if self.rows.iter().any(|r| r.contains(id)) {
                        self.rebuild_rows(cx);
                    }
                }
            }
            SessionEvent::Typing { channel_id, root_id } if *channel_id == self.channel_id && *root_id == self.root_id => {
                self.typing_changed(cx);
            }
            SessionEvent::Users(ids) => {
                // Most of these are presence flips: the rendered messages only change when a name
                // that mentions resolve to changed.
                if names_changed(&self.session, ids, cx) {
                    markdown_view::clear_cache(cx);
                }
                self.refresh_display(cx);
                cx.notify();
            }
            SessionEvent::Image(key) => {
                // An image without a server-given size (link in an encrypted message) gets its real
                // shape once downloaded: its row changes height.
                if matches!(key, crate::session::ImageKey::Direct(_) | crate::session::ImageKey::External(_)) {
                    self.list.remeasure();
                }
                cx.notify()
            }
            SessionEvent::Sidebar => {
                // Unread state (pill, mark-read) may have changed; prefs may have toggled CRT,
                // compact mode or the clock.
                self.read_check_pending = true;
                self.refresh_display(cx);
                if self.session.read(cx).state.crt_enabled() != self.crt {
                    self.rebuild_rows(cx);
                    self.list.remeasure();
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn posts_changed(&mut self, change: &PostsChange, cx: &mut Context<Self>) {
        if let PostsChange::Appended(n) = change {
            if !self.at_bottom {
                let state = &self.session.read(cx).state;
                let order = self.order(state);
                let foreign = order.iter().rev().take(*n).filter(|id| state.post(id).is_some_and(|e| e.post.user_id != state.me)).count();
                self.new_while_away += foreign;
            }
        }
        if let PostsChange::Removed(id) = change {
            if self.selected.as_deref() == Some(id.as_str()) {
                self.selected = None;
            }
            if self.editing.as_ref().is_some_and(|(e, ..)| e == id) {
                self.editing = None;
            }
        }
        self.rebuild_rows(cx);
        // A jump waiting for its post: resolve it as soon as the post is in the rows (the page
        // around it may arrive as a reset or as a prepend/append to the cached window).
        if let Some((id, highlight)) = self.pending_jump.clone() {
            if self.row_of(&id).is_some() {
                self.pending_jump = None;
                self.scroll_to_post(&id, highlight, cx);
            }
        }
        // My own new post always brings the view back to the bottom.
        if let PostsChange::Appended(_) = change {
            let state = &self.session.read(cx).state;
            let mine = self.order(state).last().and_then(|id| state.post(id)).is_some_and(|e| e.post.user_id == state.me && e.is_pending());
            if mine && !self.at_bottom {
                self.jump_to_bottom(false, cx);
            }
        }
        self.read_check_pending = true;
        cx.notify();
    }

    /// Re-reads the display options; a change re-renders and remeasures every row.
    fn refresh_display(&mut self, cx: &mut Context<Self>) {
        let display = super::display(&self.session, cx);
        if display != self.display {
            self.display = display;
            self.list.remeasure();
            cx.notify();
        }
    }

    fn order<'a>(&self, state: &'a crate::session::ServerState) -> &'a [Id] {
        match self.scope {
            Scope::Channel => state.timeline(&self.channel_id).map(|t| t.order.as_slice()).unwrap_or(&[]),
            Scope::Thread => state.thread(&self.root_id).map(|t| t.order.as_slice()).unwrap_or(&[]),
        }
    }

    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let state = &self.session.read(cx).state;
        self.crt = state.crt_enabled();
        let new_rows = match self.scope {
            Scope::Channel => {
                let timeline = state.timeline(&self.channel_id);
                rows::build_rows(
                    state,
                    &RowsInput {
                        order: timeline.map(|t| t.order.as_slice()).unwrap_or(&[]),
                        loaded: timeline.is_some_and(|t| t.loaded),
                        has_older: timeline.is_some_and(|t| t.has_older),
                        has_newer: timeline.is_some_and(|t| t.has_newer),
                        new_from: timeline.and_then(|t| t.new_messages_from),
                        thread_root: None,
                        // CRT on (server config + user preference): roots only, replies live in threads.
                        hide_replies: state.crt_enabled(),
                    },
                )
            }
            Scope::Thread => {
                let thread = state.thread(&self.root_id);
                let fallback = [self.root_id.clone()];
                let order: &[Id] = match thread {
                    Some(t) if !t.order.is_empty() => &t.order,
                    _ if state.post(&self.root_id).is_some() => &fallback,
                    _ => &[],
                };
                rows::build_rows(
                    state,
                    &RowsInput {
                        order,
                        loaded: thread.is_some_and(|t| t.loaded) || !order.is_empty(),
                        has_older: false,
                        has_newer: false,
                        new_from: thread.map(|t| t.last_viewed_at).filter(|at| *at > 0 && thread.is_some_and(|t| t.unread_replies > 0)),
                        thread_root: Some(&self.root_id),
                        hide_replies: false,
                    },
                )
            }
        };
        if self.scope == Scope::Channel {
            let state = &self.session.read(cx).state;
            let order = state.timeline(&self.channel_id).map(|t| t.order.as_slice()).unwrap_or(&[]);
            self.reply_index = super::post_view::reply_index(state, order);
        }
        let loaded = !matches!(new_rows.first(), Some(Row::Unloaded) | None);
        if let Some((start, old_len, new_len)) = rows::diff(&self.rows, &new_rows) {
            self.list.splice(start..start + old_len, new_len);
        }
        self.rows = new_rows;

        if loaded && !self.positioned {
            self.positioned = true;
            match self.rows.iter().position(|r| *r == Row::NewMessages) {
                // Open at the first unread, with a little context above it.
                // A pending jump positions the list itself once its post is loaded.
                _ if self.pending_jump.is_some() => {}
                Some(ix) => {
                    self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(2), offset_in_item: px(0.) });
                    self.list.set_follow_mode(FollowMode::Tail);
                    self.list.pause_following_tail();
                    self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(2), offset_in_item: px(0.) });
                }
                _ => {
                    self.list.set_follow_mode(FollowMode::Tail);
                    self.list.scroll_to_end();
                }
            }
        }
        // A short history never fires a scroll event: fetch more until the viewport is full.
        if loaded && self.scope == Scope::Channel && self.rows.len() < 40 {
            self.maybe_load(0..self.rows.len(), cx);
        }
    }

    fn maybe_load(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if self.scope != Scope::Channel {
            return;
        }
        let (older, newer) = {
            let state = &self.session.read(cx).state;
            match state.timeline(&self.channel_id) {
                Some(t) if t.loaded => (
                    t.has_older && !t.loading_older && visible.start <= LOAD_MORE_ROWS,
                    t.has_newer && !t.loading_newer && visible.end + LOAD_MORE_ROWS >= self.rows.len(),
                ),
                _ => (false, false),
            }
        };
        if older || newer {
            let channel_id = self.channel_id.clone();
            self.session.update(cx, |s, cx| {
                if older {
                    s.load_older(&channel_id, cx);
                }
                if newer {
                    s.load_newer(&channel_id, cx);
                }
            });
        }
    }

    fn compute_at_bottom(&self) -> bool {
        if self.list.is_following_tail() {
            return true;
        }
        if self.session_has_newer_placeholder() {
            return false;
        }
        match self.list.is_scrolled_to_end() {
            Some(end) => end,
            None => self.list.viewport_bounds().size.height > px(0.) && self.list.max_offset_for_scrollbar().y <= px(0.),
        }
    }

    fn session_has_newer_placeholder(&self) -> bool {
        matches!(self.rows.last(), Some(Row::LoadingNewer))
    }

    fn scrolled(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<Self>) {
        self.maybe_load(visible, cx);
        let at_bottom = self.compute_at_bottom();
        let divider_above = self.divider_above();
        if at_bottom != self.at_bottom || divider_above != self.divider_above {
            self.at_bottom = at_bottom;
            // While scrolled up, live posts stay unread (Session marks read when back at the bottom).
            self.sync_scrolled_up(cx);
            self.divider_above = divider_above;
            if at_bottom {
                self.new_while_away = 0;
                self.read_check_pending = true;
            }
            cx.notify();
        }
    }

    fn divider_above(&self) -> bool {
        // Everything fits: nothing can be above the viewport.
        if self.list.viewport_bounds().size.height > px(0.) && self.list.max_offset_for_scrollbar().y <= px(0.) {
            return false;
        }
        let Some(ix) = self.rows.iter().position(|r| *r == Row::NewMessages) else { return false };
        match self.divider_bounds.get() {
            // Painted in the last frame: it is on screen unless it sits entirely under the top edge.
            Some(b) => b.bottom() <= self.list.viewport_bounds().top(),
            // Not painted: off screen; above when we are past it.
            None => self.list.is_following_tail() || ix < self.list.logical_scroll_top().item_ix,
        }
    }

    /// Mark the channel/thread read when the bottom is visible in the key window.
    fn check_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.at_bottom = self.compute_at_bottom();
        self.divider_above = self.divider_above();
        self.sync_scrolled_up(cx);
        if !self.at_bottom || !crate::devdrive::window_active(window) {
            return;
        }
        self.new_while_away = 0;
        self.mark_read(cx);
    }

    fn mark_read(&mut self, cx: &mut Context<Self>) {
        let (scope, channel_id, root_id) = (self.scope, self.channel_id.clone(), self.root_id.clone());
        let unread = {
            let state = &self.session.read(cx).state;
            match scope {
                Scope::Channel => {
                    let u = state.unread(&channel_id);
                    u.is_unread || u.mentions > 0 || u.messages > 0
                }
                Scope::Thread => state.thread(&root_id).is_some_and(|t| t.unread_replies > 0 || t.unread_mentions > 0),
            }
        };
        if unread {
            self.session.update(cx, |s, cx| match scope {
                Scope::Channel => s.mark_read(&channel_id, cx),
                Scope::Thread => s.mark_thread_read(&root_id, cx),
            });
        }
    }

    fn typing_changed(&mut self, cx: &mut Context<Self>) {
        let names = self.session.read(cx).state.typing_in(&self.channel_id, &self.root_id, time::now_ms());
        if names != self.typing_names {
            self.typing_names = names;
            cx.notify();
        }
        if self.typing_names.is_empty() {
            self.typing_task = None;
        } else if self.typing_task.is_none() {
            // Runs only while somebody is typing; entries expire after 5 s.
            self.typing_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(1000)).await;
                    let done = this
                        .update(cx, |this, cx| {
                            let names =
                                this.session.read(cx).state.typing_in(&this.channel_id, &this.root_id, time::now_ms());
                            if names != this.typing_names {
                                this.typing_names = names;
                                cx.notify();
                            }
                            if this.typing_names.is_empty() {
                                this.typing_task = None;
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            }));
        }
    }

    // ------------------------------------------------------------------ navigation

    pub(super) fn row_of(&self, post_id: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.contains(post_id))
    }

    pub fn scroll_to_post(&mut self, post_id: &str, highlight: bool, cx: &mut Context<Self>) {
        let loaded = !matches!(self.rows.first(), Some(Row::Unloaded) | None);
        match self.row_of(post_id) {
            Some(ix) => {
                // The jump is the initial position: the first-load positioning must not override it.
                self.positioned = true;
                self.pending_jump = None;
                self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(1), offset_in_item: px(0.) });
                if highlight {
                    self.flash(post_id, cx);
                }
                self.set_scrolled_up(cx);
                cx.notify();
            }
            None if self.scope == Scope::Channel => {
                let first = self.pending_jump.as_ref().is_none_or(|(id, _)| id != post_id);
                self.pending_jump = Some((post_id.to_string(), highlight));
                // Before the first page arrives the post may still be in it: ask once it is loaded.
                if loaded || first {
                    let (channel_id, post_id) = (self.channel_id.clone(), post_id.to_string());
                    self.session.update(cx, |s, cx| s.load_around(&channel_id, &post_id, cx));
                }
            }
            None => {}
        }
    }

    /// The list moved away from the live end by code (a jump, an edit target): keep the read
    /// state and the bottom pin in step, like a user scroll would.
    fn set_scrolled_up(&mut self, cx: &mut Context<Self>) {
        self.at_bottom = false;
        self.sync_scrolled_up(cx);
        // The next frame's layout knows whether the target sits at the live end after all.
        self.read_check_pending = true;
    }

    /// Tells the session whether the list left the bottom (live posts then stay unread).
    fn sync_scrolled_up(&mut self, cx: &mut Context<Self>) {
        let up = !self.at_bottom;
        if self.scope == Scope::Channel && up != self.told_scrolled_up {
            self.told_scrolled_up = up;
            self.session.update(cx, |s, cx| s.set_viewing_scrolled_up(up, cx));
        }
    }

    /// Brings a row into view when it is not fully visible (stops following the live end).
    fn reveal_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let viewport = self.list.viewport_bounds();
        let visible = self.list.bounds_for_item(ix).is_some_and(|b| b.top() >= viewport.top() - px(1.) && b.bottom() <= viewport.bottom() + px(1.));
        if !visible {
            self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(1), offset_in_item: px(0.) });
            self.set_scrolled_up(cx);
        }
    }

    fn flash(&mut self, post_id: &str, cx: &mut Context<Self>) {
        self.flash = Some(post_id.to_string());
        self.flash_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(FLASH_MS)).await;
            this.update(cx, |this, cx| {
                this.flash = None;
                this.flash_task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn jump_to_bottom(&mut self, mark_read: bool, cx: &mut Context<Self>) {
        let has_newer = self.session_has_newer_placeholder();
        if has_newer && self.scope == Scope::Channel {
            let channel_id = self.channel_id.clone();
            self.positioned = false;
            self.session.update(cx, |s, cx| s.load_latest(&channel_id, cx));
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.at_bottom = true;
        self.sync_scrolled_up(cx);
        self.new_while_away = 0;
        if mark_read {
            self.pill_dismissed = true;
            self.mark_read(cx);
        }
        cx.notify();
    }

    fn jump_to_unread(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.rows.iter().position(|r| *r == Row::NewMessages) {
            self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(1), offset_in_item: px(0.) });
            self.set_scrolled_up(cx);
            cx.notify();
        }
    }

    fn scroll_by_page(&mut self, direction: f32, cx: &mut Context<Self>) {
        let height = self.list.viewport_bounds().size.height;
        self.list.scroll_by(height * 0.85 * direction);
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let posts: Vec<usize> = self.rows.iter().enumerate().filter(|(_, r)| r.post_id().is_some()).map(|(ix, _)| ix).collect();
        if posts.is_empty() {
            return;
        }
        let current = self.selected.as_deref().and_then(|id| self.row_of(id));
        let next = match current.and_then(|c| posts.iter().position(|p| *p == c)) {
            Some(pos) => posts[(pos as isize + delta).clamp(0, posts.len() as isize - 1) as usize],
            None => *posts.last().unwrap(),
        };
        self.selected = self.rows[next].post_id().map(str::to_string);
        self.list.scroll_to_reveal_item(next);
        cx.notify();
    }

    /// The post single-key shortcuts act on: keyboard selection first, then the hovered row.
    fn target(&self) -> Option<Id> {
        self.selected.clone().or_else(|| self.hovered.clone())
    }

    // ------------------------------------------------------------------ links & overlays

    pub(super) fn open_link(&mut self, target: &LinkTarget, at: Point<Pixels>, _window: &mut Window, cx: &mut Context<Self>) {
        match target {
            LinkTarget::Url(url) => self.open_url(url, cx),
            LinkTarget::Mention(username) => {
                let id = self.session.read(cx).state.usernames.get(username).cloned();
                if let Some(id) = id {
                    self.open_profile(id, at, cx);
                }
            }
            LinkTarget::Channel(name) => {
                let state = &self.session.read(cx).state;
                let team = state.channel_team(&self.channel_id).to_string();
                let found = state
                    .channels
                    .values()
                    .filter(|c| c.name == *name)
                    .max_by_key(|c| (c.team_id == team) as u8)
                    .map(|c| c.id.clone());
                if let Some(id) = found {
                    cx.emit(ConversationEvent::OpenChannel(id));
                }
            }
            LinkTarget::Hashtag(tag) => cx.emit(ConversationEvent::Search(format!("#{tag}"))),
            LinkTarget::Edited(post_id) => {
                super::dialogs::open_edit_history(self.session.clone(), post_id.clone(), _window, cx);
            }
        }
    }

    pub(super) fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let is_permalink = {
            let state = &self.session.read(cx).state;
            let base = state.server.url.trim_end_matches('/');
            !base.is_empty() && url.starts_with(base) && url.contains("/pl/")
        };
        if is_permalink {
            let task = self.session.update(cx, |s, cx| s.resolve_permalink(url, cx));
            let url = url.to_string();
            cx.spawn(async move |this, cx| match task.await {
                Ok((channel_id, post_id)) => {
                    this.update(cx, |_, cx| cx.emit(ConversationEvent::OpenPermalink { channel_id, post_id })).ok();
                }
                Err(_) => {
                    cx.update(|cx| ui::safety::open_external(&url, cx));
                }
            })
            .detach();
        } else {
            ui::safety::open_external(url, cx);
        }
    }

    /// A name or avatar was clicked: the shell shows the profile in the right panel.
    pub(super) fn open_profile(&mut self, user_id: Id, _at: Point<Pixels>, cx: &mut Context<Self>) {
        cx.emit(ConversationEvent::OpenProfile(user_id));
    }

    pub(super) fn open_emoji_picker(&mut self, target: EmojiTarget, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| EmojiPicker::new(self.session.clone(), window, cx));
        let sub = cx.subscribe_in(&picker, window, |this, _, event: &EmojiPicked, window, cx| {
            this.emoji_picked(event, window, cx);
        });
        let closed = cx.subscribe_in(&picker, window, |this, _, _: &EmojiPickerClosed, window, cx| {
            this.close_overlay(window, cx);
            this.focus_composer(window, cx);
        });
        picker.update(cx, |p, cx| p.focus(window, cx));
        self.overlay = Overlay::Emoji { target, at, picker, _subs: [sub, closed] };
        cx.notify();
    }

    pub(super) fn open_gif_picker(&mut self, at: Point<Pixels>, query: String, window: &mut Window, cx: &mut Context<Self>) {
        use super::gif_picker::{GifPicked, GifPicker, GifPickerClosed};
        let at = if at == Point::default() {
            let v = window.viewport_size();
            point(v.width - px(470.), v.height - px(540.))
        } else {
            at
        };
        let picker = cx.new(|cx| GifPicker::new(self.session.clone(), &query, window, cx));
        let picked = cx.subscribe_in(&picker, window, |this, _, event: &GifPicked, window, cx| {
            let url = event.url.clone();
            this.composer.update(cx, |c, cx| c.send_gif(url, window, cx));
            this.close_overlay(window, cx);
            this.focus_composer(window, cx);
        });
        let closed = cx.subscribe_in(&picker, window, |this, _, _: &GifPickerClosed, window, cx| {
            this.close_overlay(window, cx);
            this.focus_composer(window, cx);
        });
        picker.update(cx, |p, cx| p.focus(window, cx));
        self.overlay = Overlay::Gif { at, picker, _subs: [picked, closed] };
        cx.notify();
    }

    fn emoji_picked(&mut self, event: &EmojiPicked, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::Emoji { target, .. } = &self.overlay else { return };
        let target = target.clone();
        match &target {
            EmojiTarget::React(post_id) => {
                let post_id = post_id.clone();
                self.react(&post_id, &event.name, cx);
            }
            EmojiTarget::Composer => {
                super::recent_emoji::remember(&self.session, std::slice::from_ref(&event.name), cx);
                let text = format!(":{}: ", event.name);
                self.composer.update(cx, |c, cx| c.insert_text(&text, window, cx));
            }
            EmojiTarget::Editor => {
                super::recent_emoji::remember(&self.session, std::slice::from_ref(&event.name), cx);
                let text = format!(":{}: ", event.name);
                if let Some((_, editor, _)) = &self.editing {
                    editor.update(cx, |c, cx| c.insert_text(&text, window, cx));
                }
            }
        }
        if !event.keep_open {
            self.close_overlay(window, cx);
            match target {
                EmojiTarget::Composer => self.composer.update(cx, |c, cx| c.focus(window, cx)),
                EmojiTarget::Editor => {
                    if let Some((_, editor, _)) = &self.editing {
                        editor.update(cx, |c, cx| c.focus(window, cx));
                    }
                }
                EmojiTarget::React(_) => {}
            }
        }
    }

    pub(super) fn close_overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Overlay::None;
        cx.notify();
    }

    pub(super) fn open_lightbox(&mut self, images: Vec<LightboxImage>, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if images.is_empty() {
            return;
        }
        let view = cx.new(|cx| Lightbox::new(self.session.clone(), images, index, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, _: &LightboxEvent, window, cx| {
            this.close_overlay(window, cx);
            this.focus.focus(window, cx);
        });
        view.update(cx, |v, cx| v.focus(window, cx));
        self.overlay = Overlay::Lightbox { view, _sub: sub };
        cx.notify();
    }

    // ------------------------------------------------------------------ post actions

    pub(super) fn react(&mut self, post_id: &str, emoji: &str, cx: &mut Context<Self>) {
        let mine = self.session.read(cx).state.reactions(post_id).iter().any(|g| g.emoji == emoji && g.mine);
        self.session.update(cx, |s, cx| s.react(post_id, emoji, !mine, cx));
        if !mine {
            super::recent_emoji::remember(&self.session, &[emoji.to_string()], cx);
        }
    }

    pub(super) fn start_reply(&mut self, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.scope == Scope::Thread {
            self.focus_composer(window, cx);
            return;
        }
        let post_id = post_id.to_string();
        self.composer.update(cx, |c, cx| {
            c.set_reply_to(Some(post_id), window, cx);
            c.focus(window, cx);
        });
    }

    pub(super) fn open_thread_of(&mut self, post_id: &str, cx: &mut Context<Self>) {
        let root = {
            let state = &self.session.read(cx).state;
            state.post(post_id).map(|e| e.post.thread_id().to_string())
        };
        if let Some(root) = root {
            cx.emit(ConversationEvent::OpenThread(root));
        }
    }

    pub(super) fn start_edit(&mut self, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.read(cx).state.can_edit(post_id) {
            return;
        }
        // Encrypted posts are resealed on edit, but only once this Mac
        // could read them: the editor starts from the decrypted text.
        if self
            .session
            .read(cx)
            .state
            .post(post_id)
            .is_some_and(|e| e.post.is_encrypted() && !matches!(e.revealed, Some(crate::session::Revealed::Text { .. })))
        {
            ui::toast_info("This encrypted message can't be read on this Mac, so it can't be edited", cx);
            return;
        }
        let editor = cx.new(|cx| {
            Composer::new(
                self.session.clone(),
                self.channel_id.clone(),
                self.root_id.clone(),
                ComposerMode::Edit { post_id: post_id.to_string() },
                window,
                cx,
            )
        });
        let sub = cx.subscribe_in(&editor, window, Self::editor_event);
        editor.update(cx, |c, cx| c.focus(window, cx));
        self.editing = Some((post_id.to_string(), editor.clone(), sub));
        if let Some(ix) = self.row_of(post_id) {
            self.reveal_row(ix, cx);
        }
        self.settle_editor_focus(editor, EDITOR_FOCUS_FRAMES, window, cx);
        cx.notify();
    }

    /// Keeps focus on a just-opened inline editor until it is really in the rendered frame.
    /// Keystrokes are routed through the last rendered frame: while the editor's field is not
    /// part of it yet (the row is being scrolled into view, remeasured, or the window skipped
    /// a frame) the focus id points nowhere and typed keys are dropped (QA r1 #3 / r3 R3-2).
    /// Re-focus and re-reveal on each frame until the field is rendered and focused, unless
    /// the user moved focus somewhere else in the meantime.
    fn settle_editor_focus(&mut self, editor: Entity<Composer>, frames: u8, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = pane.update(cx, |this, cx| {
                let Some((post_id, current, _)) = this.editing.as_ref() else { return };
                if current != &editor {
                    return;
                }
                let post_id = post_id.clone();
                let handle = editor.read(cx).focus_handle(cx);
                if handle.is_rendered(window) && handle.is_focused(window) {
                    return;
                }
                // Focus on another target (a dialog, the switcher, a search field) is the user's
                // choice: leave it there. The pane's list and main composer are where stray focus
                // lands, so reclaim it from those.
                let ours = [this.focus.clone(), this.click_focus.clone(), this.composer_focus(cx), handle.clone()];
                if window.focused(cx).is_some_and(|f| !ours.contains(&f)) {
                    return;
                }
                editor.update(cx, |c, cx| c.focus(window, cx));
                if !handle.is_rendered(window) {
                    if let Some(ix) = this.row_of(&post_id) {
                        this.reveal_row(ix, cx);
                    }
                }
                cx.notify();
                if frames > 1 {
                    this.settle_editor_focus(editor.clone(), frames - 1, window, cx);
                }
            });
        });
    }

    fn editor_event(&mut self, _: &Entity<Composer>, event: &ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ComposerEvent::EditSaved | ComposerEvent::EditCancelled | ComposerEvent::Escape => {
                self.editing = None;
                self.focus_composer(window, cx);
                cx.notify();
            }
            ComposerEvent::DeleteRequested(post_id) => {
                self.editing = None;
                let post_id = post_id.clone();
                self.confirm_delete(&post_id, false, window, cx);
                cx.notify();
            }
            ComposerEvent::PickEmoji(at) => self.open_emoji_picker(EmojiTarget::Editor, *at, window, cx),
            ComposerEvent::Resized => cx.notify(),
            _ => {}
        }
    }

    fn composer_event(&mut self, _: &Entity<Composer>, event: &ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ComposerEvent::Sent => self.jump_to_bottom(true, cx),
            ComposerEvent::Escape if self.scope == Scope::Thread => cx.emit(ConversationEvent::CloseThread),
            ComposerEvent::Escape => cx.emit(ConversationEvent::Escape),
            ComposerEvent::ReplyTarget(id) => {
                let id = id.clone();
                self.scroll_to_post(&id, true, cx);
            }
            ComposerEvent::LockToggled => {
                // Visible rows re-layout on the next frame; no full remeasure, so the scroll
                // anchor (or bottom pin) stays where it is.
                cx.notify();
            }
            ComposerEvent::EditLast => {
                let last = {
                    let state = &self.session.read(cx).state;
                    self.order(state)
                        .iter()
                        .rev()
                        .find(|id| {
                            state.post(id).is_some_and(|e| e.post.user_id == state.me && !e.post.is_system() && e.post.delete_at == 0)
                                && state.can_edit(id)
                        })
                        .cloned()
                };
                if let Some(id) = last {
                    self.start_edit(&id, window, cx);
                }
            }
            ComposerEvent::ReplyLast => {
                let last = {
                    let state = &self.session.read(cx).state;
                    self.order(state)
                        .iter()
                        .rev()
                        .find(|id| state.post(id).is_some_and(|e| !rows::is_system_row(&e.post) && e.post.delete_at == 0))
                        .cloned()
                };
                if let Some(id) = last {
                    self.start_reply(&id, window, cx);
                }
            }
            ComposerEvent::FocusList => {
                self.focus.focus(window, cx);
                if self.selected.is_none() {
                    self.move_selection(0, cx);
                }
            }
            ComposerEvent::PickEmoji(at) => self.open_emoji_picker(EmojiTarget::Composer, *at, window, cx),
            ComposerEvent::PickGif(at, query) => self.open_gif_picker(*at, query.clone(), window, cx),
            ComposerEvent::CompareKeys(user_id) => cx.emit(ConversationEvent::CompareKeys(user_id.clone())),
            ComposerEvent::Resized => cx.notify(),
            ComposerEvent::PreviewImage(image) => self.open_lightbox(vec![image.clone()], 0, window, cx),
            _ => {}
        }
    }

    pub(super) fn copy_text(&mut self, post_id: &str, cx: &mut Context<Self>) {
        let text = self.session.read(cx).state.post_text(post_id).to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        ui::toast_info("Copied message text", cx);
    }

    pub(super) fn copy_link(&mut self, post_id: &str, cx: &mut Context<Self>) {
        let link = self.session.read(cx).permalink(post_id);
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        ui::toast_info("Copied link", cx);
    }

    pub(super) fn toggle_pin(&mut self, post_id: &str, cx: &mut Context<Self>) {
        let pinned = self.session.read(cx).state.post(post_id).is_some_and(|e| e.post.is_pinned);
        self.session.update(cx, |s, cx| s.pin(post_id, !pinned, cx));
    }

    pub(super) fn toggle_save(&mut self, post_id: &str, cx: &mut Context<Self>) {
        let saved = self.session.read(cx).state.is_saved(post_id);
        self.session.update(cx, |s, cx| s.save_post(post_id, !saved, cx));
        cx.notify();
    }

    pub(super) fn mark_unread_from(&mut self, post_id: &str, cx: &mut Context<Self>) {
        self.pill_dismissed = false;
        self.session.update(cx, |s, cx| s.mark_unread_from(post_id, cx));
        ui::toast_info("Marked as unread from here", cx);
    }

    pub(super) fn quote_post(&mut self, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let quoted = {
            let state = &self.session.read(cx).state;
            let Some(entry) = state.post(post_id) else { return };
            let author = state.user(&entry.post.user_id).map(|u| u.username.clone()).unwrap_or_default();
            let body: String = state.post_text(post_id).lines().map(|l| format!("> {l}\n")).collect();
            format!("> @{author}:\n{body}\n")
        };
        self.composer.update(cx, |c, cx| {
            c.insert_text(&quoted, window, cx);
            c.focus(window, cx);
        });
    }

    pub(super) fn confirm_delete(&mut self, post_id: &str, skip_confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.read(cx).state.can_delete(post_id) {
            return;
        }
        if skip_confirm {
            self.session.update(cx, |s, cx| s.delete_post(post_id, cx));
            return;
        }
        super::dialogs::confirm_delete(self.session.clone(), post_id.to_string(), window, cx);
    }

    pub(super) fn add_files(&mut self, sources: Vec<UploadSource>, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| {
            c.add_files(sources, cx);
            c.focus(window, cx);
        });
    }

    // ------------------------------------------------------------------ rows

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else { return Empty.into_any_element() };
        match row {
            Row::Unloaded => div().w_full().children((0..8).map(ui::skeleton_row)).into_any_element(),
            Row::LoadingOlder | Row::LoadingNewer => {
                // A placeholder that is on screen means that page is wanted, even if nothing scrolls.
                let rows = self.rows.len();
                cx.defer_in(window, move |this, _, cx| this.maybe_load(if ix == 0 { 0..1 } else { rows.saturating_sub(1)..rows }, cx));
                div().w_full().children((0..3).map(|i| ui::skeleton_row(i + ix))).into_any_element()
            }
            Row::Intro => self.render_intro(cx),
            Row::Date { at, .. } => div()
                .w_full()
                .pt(px(super::layout::DATE_MARGIN))
                .pb(px(super::layout::DATE_MARGIN - super::layout::GROUP_GAP))
                .child(separator_row(time::day_label(at).into(), color(palette::MUTED), color(palette::BORDER), false))
                .into_any_element(),
            Row::NewMessages => {
                let cell = self.divider_bounds.clone();
                div()
                    .relative()
                    .w_full()
                    .pt(px(super::layout::NEW_DIVIDER_MARGIN))
                    .child(separator_row("New messages".into(), color(palette::DANGER), color(palette::DANGER).opacity(0.6), true))
                    // Records the painted position (only visible rows are prepainted).
                    .child(canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).absolute().inset_0())
                    .into_any_element()
            }
            Row::RepliesHeader(n) => {
                let label = if n == 1 { "1 reply".to_string() } else { format!("{n} replies") };
                separator_row(label.into(), color(palette::MUTED), color(palette::BORDER), true)
            }
            Row::System { ids } => self.render_system_row(&ids, cx),
            Row::Post { id, grouped, reference } => self.render_post_row(ix, &id, grouped, reference, window, cx),
        }
    }

    fn render_intro(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (kind, name, purpose, creator, created, peer) = {
            let state = &self.session.read(cx).state;
            let channel = state.channels.get(&self.channel_id);
            (
                channel.map(|c| c.kind).unwrap_or_default(),
                state.channel_name(&self.channel_id),
                channel.map(|c| if c.purpose.is_empty() { c.header.clone() } else { c.purpose.clone() }).unwrap_or_default(),
                channel.filter(|c| !c.creator_id.is_empty()).map(|c| state.display_name(&c.creator_id)),
                channel.map(|c| c.create_at).unwrap_or(0),
                state.dm_peer(&self.channel_id).map(|u| u.id.clone()),
            )
        };
        let is_dm = kind.is_dm_or_gm();
        let title: SharedString = if is_dm { name.clone().into() } else { format!("Beginning of {name}").into() };
        let subtitle: SharedString = if is_dm {
            format!("This is the start of your conversation with {name}.").into()
        } else {
            let mut s = match creator {
                Some(who) if created > 0 => format!("Created by {who} {}.", time::day_phrase(created)),
                _ => "This is the very beginning of the channel.".to_string(),
            };
            if !purpose.is_empty() {
                s.push(' ');
                s.push_str(&markdown_view::plain_preview(&purpose, 240));
            }
            s.into()
        };
        let badge = match peer {
            Some(peer) => ui::avatar(&self.session, &peer, px(56.), false, cx),
            None => div()
                .size(px(56.))
                .rounded(px(12.))
                .bg(color(palette::HOVER))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::channel_icon(kind, px(28.)))
                .into_any_element(),
        };
        div()
            .w_full()
            .px(px(16.))
            .pt(px(32.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(badge)
            .child(div().text_size(px(24.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(title))
            .child(div().text_size(px(metrics::UI_FONT)).text_color(color(palette::MUTED)).child(subtitle))
            .into_any_element()
    }

    fn render_system_row(&mut self, ids: &[Id], cx: &mut Context<Self>) -> AnyElement {
        let (text, at, kind) = {
            let state = &self.session.read(cx).state;
            let first = ids.first().and_then(|id| state.post(id));
            (
                rows::system_text(state, ids),
                first.map(|e| e.post.create_at).unwrap_or(0),
                first.map(|e| e.post.kind.clone()).unwrap_or_default(),
            )
        };
        let ic = if kind.contains("join") || kind.contains("add_to") {
            Ic::LogIn
        } else if kind.contains("leave") || kind.contains("remove") {
            Ic::LogOut
        } else if kind.contains("archive") {
            Ic::Archive
        } else {
            Ic::Info
        };
        div()
            .w_full()
            .flex()
            .items_start()
            .gap(px(12.))
            .px(px(16.))
            .py(px(3.))
            .text_size(px(metrics::UI_FONT - 1.))
            .line_height(px(18.))
            .text_color(color(palette::MUTED))
            .child(div().w(px(AVATAR)).h(px(18.)).flex().items_center().justify_center().child(icon(ic).with_size(px(14.)).text_color(color(palette::PLACEHOLDER))))
            .child(div().flex_1().min_w_0().child(SharedString::from(text)))
            .child(div().flex_none().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::PLACEHOLDER)).child(SharedString::from(time::clock_as(at, self.display.clock24))))
            .into_any_element()
    }

    // ------------------------------------------------------------------ chrome

    /// Discord-style "N new messages since …" bar docked under the channel header.
    fn render_pill(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.pill_dismissed || !self.divider_above {
            return None;
        }
        let divider = self.rows.iter().position(|r| *r == Row::NewMessages)?;
        let count = self.rows[divider..].iter().filter(|r| r.post_id().is_some()).count();
        let since = {
            let state = &self.session.read(cx).state;
            match self.scope {
                Scope::Channel => state.timeline(&self.channel_id).and_then(|t| t.new_messages_from),
                Scope::Thread => state.thread(&self.root_id).map(|t| t.last_viewed_at),
            }
        }
        .unwrap_or(0);
        let label: SharedString = new_messages_label(count, since, self.display.clock24).into();
        Some(
            div()
                .id("new-bar")
                .flex_none()
                .w_full()
                .h(px(28.))
                .flex()
                .items_center()
                .bg(color(palette::ACCENT))
                .text_color(gpui::white())
                .text_size(px(metrics::SMALL_FONT + 0.5))
                .font_weight(FontWeight::MEDIUM)
                .child(
                    div()
                        .id("bar-jump")
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(super::layout::ROW_PAD_L))
                        .cursor_pointer()
                        .hover(|s| s.bg(gpui::white().opacity(0.08)))
                        .child(label)
                        .tooltip(ui::tooltip_with_keys("Jump to the first unread message", "cmd-up"))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_unread(cx))),
                )
                .child(
                    div()
                        .id("bar-read")
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(14.))
                        .cursor_pointer()
                        .hover(|s| s.bg(gpui::white().opacity(0.08)))
                        .child("Mark as read")
                        .child(icon(Ic::Check).with_size(px(14.)))
                        .tooltip(ui::tooltip_with_keys("Mark as read and jump to the latest message", "escape"))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(true, cx))),
                )
                .into_any_element(),
        )
    }

    /// One notice above the composer when this conversation has encrypted messages this device
    /// can't read because encryption isn't set up here (the rows themselves stay calm).
    fn render_e2ee_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.scope != Scope::Channel {
            return None;
        }
        let text = crate::e2ee::setup_notice(&self.session, cx)?;
        let state = &self.session.read(cx).state;
        if !state.channels.get(&self.channel_id).is_some_and(|c| c.kind.is_dm_or_gm()) {
            return None;
        }
        let unreadable = state.timeline(&self.channel_id).is_some_and(|t| {
            t.order.iter().any(|id| {
                state.post(id).is_some_and(|e| matches!(e.revealed, Some(crate::session::Revealed::Failed(crate::session::RevealError::NoIdentity))))
            })
        });
        if !unreadable {
            return None;
        }
        Some(
            div()
                .flex_none()
                .mx(px(16.))
                .mb(px(6.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(color(palette::HOVER))
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(px(metrics::UI_FONT))
                .text_color(color(palette::MUTED))
                .child(icon(Ic::Lock).with_size(px(14.)).text_color(color(palette::MUTED)))
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    gpui_component::button::Button::new("e2ee-setup")
                        .label("Set up encryption")
                        .small()
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenEncryptionSettings), cx)),
                )
                .into_any_element(),
        )
    }

    fn render_jump(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.at_bottom {
            return None;
        }
        let n = self.new_while_away;
        let label: Option<SharedString> =
            (n > 0).then(|| format!("{n} new message{}", if n == 1 { "" } else { "s" }).into());
        Some(
            div()
                .absolute()
                .bottom(px(10.))
                .right(px(20.))
                .child(
                    div()
                        .id("jump-bottom")
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .min_w(px(30.))
                        .rounded(px(15.))
                        .border_1()
                        .cursor_pointer()
                        .text_size(px(metrics::SMALL_FONT + 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .when_some(label.clone(), |this, label| {
                            this.px(px(12.)).bg(color(palette::ACCENT)).border_color(color(palette::ACCENT)).text_color(gpui::white()).child(label)
                        })
                        .when(label.is_none(), |this| {
                            this.bg(color(palette::POPOVER))
                                .border_color(color(palette::BORDER))
                                .text_color(color(palette::MUTED_2))
                                .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                        })
                        .child(icon(Ic::ArrowDown).with_size(px(14.)))
                        .tooltip(ui::tooltip_with_keys("Jump to latest", "escape"))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(true, cx))),
                )
                .into_any_element(),
        )
    }

    fn render_typing(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.session.read(cx).state;
        let names: Vec<String> = self.typing_names.iter().filter(|id| **id != state.me).map(|id| state.display_name(id)).collect();
        let text: Option<SharedString> = match names.as_slice() {
            [] => None,
            [a] => Some(format!("{a} is typing…").into()),
            [a, b] => Some(format!("{a} and {b} are typing…").into()),
            _ => Some("Several people are typing…".into()),
        };
        div()
            .h(px(20.))
            .flex_none()
            // Under the composer, aligned with the text in the field.
            .pl(px(super::layout::COMPOSER_PAD_X + 14.))
            .pr(px(20.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(metrics::SMALL_FONT))
            .text_color(color(palette::MUTED))
            .when_some(text, |this, text| {
                this.child(div().flex().gap(px(2.)).children((0..3).map(|_| div().size(px(4.)).rounded_full().bg(color(palette::MUTED))))).child(text)
            })
    }

    fn render_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match &self.overlay {
            Overlay::None => None,
            Overlay::Emoji { at, picker, .. } => Some(popup_at(
                *at,
                picker.clone().into_any_element(),
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_overlay(window, cx)),
            )),
            Overlay::Gif { at, picker, .. } => Some(popup_at(
                *at,
                picker.clone().into_any_element(),
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_overlay(window, cx)),
            )),
            Overlay::Lightbox { view, .. } => {
                let size = window.viewport_size();
                Some(
                    deferred(anchored().position(point(px(0.), px(0.))).child(div().w(size.width).h(size.height).occlude().child(view.clone())))
                        .with_priority(20)
                        .into_any_element(),
                )
            }
        }
    }
}

/// A floating card at `at`, closed by a click outside.
fn popup_at(at: Point<Pixels>, content: AnyElement, on_out: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    deferred(
        anchored()
            .position(at)
            .snap_to_window_with_margin(px(8.))
            .child(div().occlude().on_mouse_down_out(on_out).child(content)),
    )
    .with_priority(10)
    .into_any_element()
}

fn separator_row(label: SharedString, text: Hsla, line: Hsla, right: bool) -> AnyElement {
    let rule = || div().flex_1().h(px(1.)).bg(line);
    div()
        .w_full()
        .h(px(20.))
        .pl(px(super::layout::ROW_PAD_L))
        .pr(px(super::layout::ROW_PAD_R))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(metrics::SMALL_FONT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text)
        .child(rule())
        .child(label)
        .when(!right, |this| this.child(rule()))
        .into_any_element()
}

/// Same as [`custom_emoji_path`] (kept for call sites that only render).
pub(super) fn custom_emoji_path_cached(session: &Entity<Session>, name: &str, cx: &mut App) -> Option<std::sync::Arc<std::path::Path>> {
    custom_emoji_path(session, name, cx)
}

/// Local path of a custom emoji image, starting the download on first use.
pub(super) fn custom_emoji_path(session: &Entity<Session>, name: &str, cx: &mut App) -> Option<std::sync::Arc<std::path::Path>> {
    let id = session.read(cx).state.custom_emoji.get(name)?.id.clone();
    let key = ImageKey::CustomEmoji(id);
    let state = match session.read(cx).image_cached(&key) {
        ImageState::Loading => session.update(cx, |s, cx| s.image(key, cx)),
        other => other,
    };
    match state {
        ImageState::Ready(path) => Some(path),
        _ => None,
    }
}

macro_rules! list_actions {
    ($el:expr, $cx:expr, { $($action:ty => |$this:ident, $window:ident, $cx2:ident| $body:expr),* $(,)? }) => {
        $el$(.on_action($cx.listener(|$this: &mut MessagePane, _: &$action, $window: &mut Window, $cx2: &mut Context<MessagePane>| { $body; })))*
    };
}

impl Render for MessagePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::pane();
        self.gif_active = crate::devdrive::window_active(window);
        if self.read_check_pending {
            self.read_check_pending = false;
            // After this frame's layout the list knows whether its end is visible.
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                weak.update(cx, |this, cx| {
                    let (was_bottom, was_above) = (this.at_bottom, this.divider_above);
                    this.check_read(window, cx);
                    if (was_bottom, was_above) != (this.at_bottom, this.divider_above) {
                        cx.notify();
                    }
                })
                .ok();
            });
        }

        let drop_label: SharedString = {
            let state = &self.session.read(cx).state;
            match self.scope {
                Scope::Channel => format!("Upload to {}", state.channel_name(&self.channel_id)).into(),
                Scope::Thread => "Upload to thread".into(),
            }
        };
        let dragging_files = cx.has_active_drag();

        // At the bottom but no longer tail-following (after a `scroll_to`, a reveal, or a scroll
        // back down that the list has not re-engaged yet): re-engage now, before this frame's
        // layout. Otherwise a viewport that shrinks this frame (the attachment strip or reply bar
        // appearing in the composer) keeps the old top offset for one frame and the pin below
        // snaps it a frame later, a visible jump.
        if self.at_bottom && self.positioned && self.pending_jump.is_none() && !self.list.is_following_tail() {
            self.list.set_follow_mode(FollowMode::Tail);
        }

        // Filled again while the list paints this frame.
        self.divider_bounds.set(None);
        let list_el = list(self.list.clone(), cx.processor(|this, ix: usize, window, cx| crate::perf::row(|| this.render_row(ix, window, cx))))
            .size_full()
            // Room between the last message and the composer (Discord leaves a clear gap); the
            // list counts its padding when it scrolls to the bottom.
            .pb(px(18.));
        // The viewport shrinks when the composer grows (lines, reply bar, attachments): stay pinned.
        let viewport_h = self.list.viewport_bounds().size.height;
        if viewport_h != self.last_viewport_h {
            if self.at_bottom && self.positioned && self.last_viewport_h > px(0.) {
                self.list.scroll_to_end();
            }
            self.last_viewport_h = viewport_h;
        }

        // The list's keyboard focus lives on its own node, outside the rows: an inline editor in
        // a row must never see the list's single-key shortcuts (e, r, t, …).
        let list_keys = div()
            .id("message-list-keys")
            .key_context("ConversationList")
            .track_focus(&self.focus)
            .absolute()
            .size_0()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // Typing with the list itself focused goes to the composer (not keys bubbling up
                // from an inline editor inside a row).
                if this.focus.is_focused(window) {
                    this.type_into_composer(event, window, cx);
                }
            }));

        let list_keys = list_actions!(list_keys, cx, {
            SelectPrevious => |this, _w, cx| this.move_selection(-1, cx),
            SelectNext => |this, _w, cx| this.move_selection(1, cx),
            ScrollPageUp => |this, _w, cx| this.scroll_by_page(-1., cx),
            ScrollPageDown => |this, _w, cx| this.scroll_by_page(1., cx),
            ScrollToTop => |this, _w, cx| {
                this.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
                cx.notify()
            },
            ScrollToBottom => |this, _w, cx| this.jump_to_bottom(false, cx),
            JumpToUnread => |this, _w, cx| this.jump_to_unread(cx),
            Dismiss => |this, window, cx| {
                if !matches!(this.overlay, Overlay::None) {
                    this.close_overlay(window, cx);
                } else if this.selected.is_some() {
                    this.selected = None;
                    cx.notify();
                } else if this.scope == Scope::Thread {
                    cx.emit(ConversationEvent::CloseThread);
                } else {
                    cx.emit(ConversationEvent::Escape);
                }
            },
            FocusComposer => |this, window, cx| {
                this.selected = None;
                this.focus_composer(window, cx);
                cx.notify()
            },
            EditMessage => |this, window, cx| if let Some(id) = this.target() { this.start_edit(&id, window, cx) },
            ReplyToMessage => |this, window, cx| if let Some(id) = this.target() { this.start_reply(&id, window, cx) },
            OpenThread => |this, _w, cx| if let Some(id) = this.target() { this.open_thread_of(&id, cx) },
            CopyText => |this, _w, cx| if let Some(id) = this.target() { this.copy_text(&id, cx) },
            CopyLink => |this, _w, cx| if let Some(id) = this.target() { this.copy_link(&id, cx) },
            TogglePin => |this, _w, cx| if let Some(id) = this.target() { this.toggle_pin(&id, cx) },
            MarkUnread => |this, _w, cx| if let Some(id) = this.target() { this.mark_unread_from(&id, cx) },
            ToggleSave => |this, _w, cx| if let Some(id) = this.target() { this.toggle_save(&id, cx) },
            DeleteMessage => |this, window, cx| if let Some(id) = this.target() { this.confirm_delete(&id, false, window, cx) },
            DeleteMessageNow => |this, window, cx| if let Some(id) = this.target() { this.confirm_delete(&id, true, window, cx) },
            AddReaction => |this, window, cx| if let Some(id) = this.target() {
                let at = window.mouse_position();
                this.open_emoji_picker(EmojiTarget::React(id), at, window, cx)
            },
        });

        let list_area = div()
            .id("message-list")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(list_el)
            .vertical_scrollbar(&self.list)
            .children(self.render_jump(cx))
            .child(list_keys);

        div()
            .id(self.seed.clone())
            .key_context("Conversation")
            // A click on plain chat area (message text, gaps) focuses the pane instead of the
            // window root; typing then goes to the composer. Inner focusable elements (inline
            // editors, pickers, the composer) take the click first.
            .track_focus(&self.click_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.click_focus.is_focused(window) {
                    this.type_into_composer(event, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ScrollPageUp, _, cx| this.scroll_by_page(-1., cx)))
            .on_action(cx.listener(|this, _: &ScrollPageDown, _, cx| this.scroll_by_page(1., cx)))
            .on_action(cx.listener(|this, _: &JumpToUnread, _, cx| this.jump_to_unread(cx)))
            .on_action(cx.listener(|this, _: &PickEmoji, window, cx| {
                let v = window.viewport_size();
                this.open_emoji_picker(EmojiTarget::Composer, point(v.width - px(380.), v.height - px(460.)), window, cx)
            }))
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(color(palette::BG))
            .children(self.render_pill(cx))
            .child(list_area)
            .children(self.render_e2ee_notice(cx))
            .child(self.composer.clone())
            .child(self.render_typing(cx))
            .children(self.render_overlay(window, cx))
            .when(dragging_files, |this| {
                this.child(
                    div()
                        .id("drop-overlay")
                        .absolute()
                        .inset_0()
                        .p(px(12.))
                        .invisible()
                        .drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                            let sources = paths.paths().iter().map(|p| UploadSource::Path(p.clone())).collect();
                            this.add_files(sources, window, cx);
                        }))
                        .child(
                            div()
                                .size_full()
                                .rounded(px(8.))
                                .border_2()
                                .border_dashed()
                                .border_color(color(palette::ACCENT))
                                .bg(color_a(palette::BG << 8 | 0xe6))
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(8.))
                                .child(icon(Ic::Paperclip).with_size(px(28.)).text_color(color(palette::ACCENT)))
                                .child(div().text_size(px(metrics::MESSAGE_FONT)).font_weight(FontWeight::MEDIUM).text_color(color(palette::TEXT)).child(drop_label)),
                        ),
                )
            })
    }
}

/// Display names (and usernames) the cached message renders were built with, per user.
#[derive(Default)]
struct RenderedNames(HashMap<Id, (String, String)>);
impl Global for RenderedNames {}

/// Whether a `Users` event changed a name that rendered messages show (mention pills). An
/// empty id list is a preference change (name display setting): always a change.
fn names_changed(session: &Entity<Session>, ids: &[Id], cx: &mut App) -> bool {
    if ids.is_empty() {
        cx.default_global::<RenderedNames>().0.clear();
        return true;
    }
    let now: Vec<(Id, (String, String))> = {
        let state = &session.read(cx).state;
        ids.iter()
            .map(|id| (id.clone(), (state.display_name(id), state.user(id).map(|u| u.username.clone()).unwrap_or_default())))
            .collect()
    };
    let known = &mut cx.default_global::<RenderedNames>().0;
    let mut changed = false;
    for (id, names) in now {
        changed |= known.insert(id, names.clone()).is_none_or(|old| old != names);
    }
    changed
}

/// "4 new messages since 3 Dec 10:12" (no date when the channel was never read: the server
/// reports last-viewed 0, which would read as 1 Jan 1970).
fn new_messages_label(count: usize, since: i64, h24: bool) -> String {
    let noun = if count == 1 { "new message" } else { "new messages" };
    if since <= 0 {
        return format!("{count} {noun}");
    }
    let when = if time::same_day(since, time::now_ms()) {
        time::clock_as(since, h24)
    } else {
        format!("{} {}", time::short(since), time::clock_as(since, h24))
    };
    format!("{count} {noun} since {when}")
}

#[cfg(test)]
mod label_tests {
    use super::new_messages_label;

    #[test]
    fn never_read_channels_have_no_1970_date() {
        assert_eq!(new_messages_label(4, 0, false), "4 new messages");
        assert_eq!(new_messages_label(1, 0, true), "1 new message");
        let label = new_messages_label(2, 1_700_000_000_000, true);
        assert!(label.starts_with("2 new messages since ") && !label.contains("1970"), "{label}");
    }
}
