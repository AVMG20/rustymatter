//! Message composer: auto-growing field, reply bar, attachments, autocomplete, lock toggle,
//! markdown shortcuts, drafts, typing (DESIGN.md §5.8). Also the inline post editor.
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, TextDecoration, Textarea, TextareaState};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::Sizable as _;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::autocomplete::{self, Suggestion, Token, Trigger};
use super::compose_md::{self, Kind};
use super::encryption::{LockState, encryption_control, lock_state};
use super::markdown_view::plain_preview;
use super::md::{Wrap, format_shortcut};
use super::*;
use super::layout as L;
use super::lightbox::LightboxImage;
use crate::session::{
    ChannelType, Draft, DraftKey, FileInfo, Id, ImageKey, NewPost, PendingFile, PrepareFn, Presence, Session, SessionEvent, UploadSource,
    UploadState,
};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon, time};

const DRAFT_DEBOUNCE: Duration = Duration::from_millis(400);
const AC_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerMode {
    New,
    Edit { post_id: Id },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerEvent {
    /// A message was sent (or queued).
    Sent,
    /// Escape with nothing to cancel: the pane jumps to the bottom and marks read.
    Escape,
    /// ↑ in an empty composer.
    EditLast,
    /// ⇧↑ in an empty composer.
    ReplyLast,
    /// Tab in an empty composer.
    FocusList,
    PickEmoji(Point<Pixels>),
    CompareKeys(Id),
    Resized,
    EditSaved,
    EditCancelled,
    /// Saved an empty edit.
    DeleteRequested(Id),
    /// The reply bar was clicked: show the target message.
    ReplyTarget(Id),
    /// The encryption toggle changed (posts may render differently now).
    LockToggled,
    /// Open the GIF picker (at the pointer) prefilled with a query.
    PickGif(Point<Pixels>, String),
    /// Show a pending image attachment in the lightbox.
    PreviewImage(LightboxImage),
}

/// A file held back from upload because the conversation is encrypted (sealed by `prepare`).
struct HeldFile {
    client_id: String,
    name: String,
    size: i64,
    source: UploadSource,
}

/// Pending-attachment cards (Discord-like): a square card, its padding and the caption height.
const CARD: f32 = 200.;
const CARD_PAD: f32 = 8.;
const CARD_CAPTION: f32 = 22.;
/// Between the media area and the caption.
const CARD_INNER_GAP: f32 = 6.;
/// Between cards.
const CARD_GAP: f32 = 10.;
/// Thumbnails are decoded to at most this many pixels per side (the media area at 2x).
const THUMB_PX: u32 = 384;
/// Bigger files get no thumbnail (they keep the file-type icon).
const THUMB_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The decoded thumbnail of a pending image attachment.
enum Thumb {
    Loading,
    Ready { image: Arc<RenderImage>, width: u32, height: u32 },
    /// Not an image, or it couldn't be decoded: the card shows the file-type icon.
    None,
}

/// Sources of running/finished uploads by client id, so a failed upload can be retried and its
/// thumbnail rebuilt after the conversation view was recreated (pasted images exist nowhere else).
#[derive(Default)]
struct PendingSources(HashMap<String, (DraftKey, UploadSource)>);
impl Global for PendingSources {}

struct AcState {
    token: Token,
    items: Vec<Suggestion>,
    selected: usize,
    _task: Option<Task<()>>,
}

pub struct Composer {
    session: Entity<Session>,
    channel_id: Id,
    /// Thread root ("" for the channel composer).
    root_id: Id,
    mode: ComposerMode,
    input: Entity<TextareaState>,
    reply_to: Option<Id>,
    held: Vec<HeldFile>,
    /// Thumbnails of the pending attachments by client id (freed when they leave the draft).
    thumbs: HashMap<String, Thumb>,
    /// Temp copies of in-memory images opened in the lightbox, by client id.
    preview_files: HashMap<String, PathBuf>,
    files_scroll: ScrollHandle,
    ac: Option<AcState>,
    ac_dismissed_at: Option<usize>,
    /// Last seen selection of the field; the formatting popup shows while it isn't empty.
    selection: std::ops::Range<usize>,
    /// A mouse press in the field is still held: the popup waits until the selection is done.
    selecting: bool,
    /// Escape closed the formatting popup for the current selection.
    format_dismissed: bool,
    draft_task: Option<Task<()>>,
    queued_send: bool,
    sending: bool,
    placeholder: SharedString,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Composer {
    pub fn new(
        session: Entity<Session>,
        channel_id: Id,
        root_id: Id,
        mode: ComposerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let max_rows = if matches!(mode, ComposerMode::Edit { .. }) { 16 } else { 12 };
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, max_rows));
        let mut reply_to = None;
        let initial: Option<String> = match &mode {
            ComposerMode::Edit { post_id } => Some(session.read(cx).state.post_text(post_id).to_string()),
            ComposerMode::New => {
                let key = DraftKey { channel_id: channel_id.clone(), root_id: root_id.clone() };
                session.read(cx).state.draft(&key).map(|d| {
                    reply_to = d.reply_to.clone();
                    d.text.clone()
                })
            }
        };
        if let Some(text) = initial.filter(|t| !t.is_empty()) {
            input.update(cx, |s, cx| {
                s.set_value(text.clone(), window, cx);
                s.set_selected_range(text.len()..text.len(), cx);
            });
        }
        let subs = vec![
            cx.subscribe_in(&input, window, Self::input_event),
            // Selection changes have no event of their own.
            cx.observe(&input, |this: &mut Self, input, cx| {
                let selection = input.read(cx).selected_range();
                if selection != this.selection {
                    this.selection = selection;
                    this.format_dismissed = false;
                    cx.notify();
                }
            }),
            cx.subscribe(&session, Self::session_event),
        ];
        let mut this = Self {
            session,
            channel_id,
            root_id,
            mode,
            input,
            reply_to,
            held: Vec::new(),
            thumbs: HashMap::new(),
            preview_files: HashMap::new(),
            files_scroll: ScrollHandle::new(),
            ac: None,
            ac_dismissed_at: None,
            selection: 0..0,
            selecting: false,
            format_dismissed: false,
            draft_task: None,
            queued_send: false,
            sending: false,
            placeholder: SharedString::default(),
            _subs: subs,
        };
        this.sync_placeholder(window, cx);
        this.sync_markdown(cx);
        // Thumbnails live in the GPU atlas: free them with the composer.
        cx.on_release(|this: &mut Self, cx| {
            for (_, thumb) in this.thumbs.drain() {
                if let Thumb::Ready { image, .. } = thumb {
                    cx.drop_image(image, None);
                }
            }
            for (id, path) in this.preview_files.drain() {
                this.session.update(cx, |s, _| s.set_local_image(preview_key(&id), None));
                cx.background_spawn(async move { std::fs::remove_file(path).ok() }).detach();
            }
        })
        .detach();
        // Channel members for `@` autocomplete ("Not in channel" needs real membership).
        if !this.is_edit() && !this.session.read(cx).state.channel_users.contains_key(&this.channel_id) {
            let channel = this.channel_id.clone();
            let task = this.session.update(cx, |s, cx| s.channel_members(&channel, cx));
            cx.spawn(async move |this, cx| {
                if task.await.is_ok() {
                    this.update(cx, |this, cx| {
                        this.update_autocomplete_silently(cx);
                    })
                    .ok();
                }
            })
            .detach();
        }
        this
    }

    /// Styles the markdown in the field (inline code, fences, emphasis) as decorations.
    fn sync_markdown(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let decorations = markdown_decorations(&text, cx);
        self.input.update(cx, |s, cx| s.set_decorations(decorations, cx));
    }

    /// Re-runs the autocomplete after member data arrived (no window needed).
    fn update_autocomplete_silently(&mut self, cx: &mut Context<Self>) {
        if self.ac.is_some() {
            let text = self.text(cx);
            let cursor = self.cursor(cx);
            if let Some(token) = autocomplete::token_at(&text, cursor).filter(|t| t.trigger == Trigger::User) {
                let items = autocomplete::users(&self.session.read(cx).state, &self.channel_id, &token.query, AC_LIMIT);
                if let Some(ac) = self.ac.as_mut() {
                    ac.items = items;
                    ac.selected = ac.selected.min(ac.items.len().saturating_sub(1));
                }
            }
        }
        cx.notify();
    }

    fn key(&self) -> DraftKey {
        DraftKey { channel_id: self.channel_id.clone(), root_id: self.root_id.clone() }
    }

    fn is_edit(&self) -> bool {
        matches!(self.mode, ComposerMode::Edit { .. })
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |s, cx| s.insert(text, window, cx));
    }

    pub fn set_reply_to(&mut self, post_id: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        self.reply_to = post_id;
        self.schedule_draft(window, cx);
        cx.notify();
    }

    fn uploads(&self, cx: &App) -> Vec<PendingFile> {
        self.session.read(cx).state.draft(&self.key()).map(|d| d.files.clone()).unwrap_or_default()
    }

    /// Whether sends here go through encryption (`prepare`): attachments are held back until
    /// the send and a send that can't be encrypted is refused, whatever the lock shows.
    fn encrypted(&self, cx: &App) -> bool {
        super::encryption::must_prepare(&self.channel_id, cx)
    }

    pub fn add_files(&mut self, sources: Vec<UploadSource>, cx: &mut Context<Self>) {
        if self.is_edit() {
            return;
        }
        let encrypted = self.encrypted(cx);
        let key = self.key();
        for source in sources {
            if encrypted {
                let (name, size) = match &source {
                    UploadSource::Path(p) => (
                        p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into()),
                        std::fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0),
                    ),
                    UploadSource::Bytes { name, data, .. } => (name.clone(), data.len() as i64),
                };
                let client_id = format!("held-{}-{}", time::now_ms(), self.held.len());
                self.held.push(HeldFile { client_id, name, size, source });
            } else {
                let id = self.session.update(cx, |s, cx| s.upload(key.clone(), source.clone(), cx));
                cx.default_global::<PendingSources>().0.insert(id, (key.clone(), source));
            }
        }
        // Show the newest card.
        let count = self.uploads(cx).len() + self.held.len();
        self.files_scroll.scroll_to_item(count.saturating_sub(1));
        cx.notify();
    }

    /// Where a pending attachment's bytes are: a held file's source, the source an upload was
    /// started from, or the path a restored draft remembers.
    fn source_of(&self, client_id: &str, cx: &App) -> Option<UploadSource> {
        if let Some(h) = self.held.iter().find(|h| h.client_id == client_id) {
            return Some(h.source.clone());
        }
        if let Some((_, source)) = cx.try_global::<PendingSources>().and_then(|g| g.0.get(client_id)) {
            return Some(source.clone());
        }
        self.uploads(cx).into_iter().find(|f| f.client_id == client_id).and_then(|f| f.path).map(UploadSource::Path)
    }

    fn retry_upload(&mut self, client_id: &str, cx: &mut Context<Self>) {
        let Some(source) = self.source_of(client_id, cx) else { return };
        let key = self.key();
        let id = client_id.to_string();
        self.session.update(cx, |s, cx| s.retry_upload(&key, &id, source, cx));
        cx.notify();
    }

    /// Opens a pending image in the lightbox (in-memory images are written to a temp file first).
    fn preview_image(&mut self, client_id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.source_of(client_id, cx) else { return };
        let (width, height) = match self.thumbs.get(client_id) {
            Some(Thumb::Ready { width, height, .. }) => (*width, *height),
            _ => (0, 0),
        };
        let key = preview_key(client_id);
        let image = LightboxImage { key: key.clone(), preview: None, name: name.to_string(), width, height, file_id: None, url: None, post_id: None };
        let path = match (&source, self.preview_files.get(client_id)) {
            (UploadSource::Path(p), _) => Some(p.clone()),
            (_, Some(p)) => Some(p.clone()),
            _ => None,
        };
        if let Some(path) = path {
            self.session.update(cx, |s, _| s.set_local_image(key, Some(&path)));
            cx.emit(ComposerEvent::PreviewImage(image));
            return;
        }
        let UploadSource::Bytes { data, .. } = source else { return };
        let ext = ui::safety::safe_file_name(name.rsplit_once('.').map(|(_, e)| e).unwrap_or("png"));
        // Plaintext copy of a pasted image: a private 0700 folder, a 0600 file, deleted when the
        // attachment leaves the draft and at startup and quit.
        let dir = match ui::safety::private_temp_dir("pending") {
            Ok(dir) => dir,
            Err(_) => {
                ui::toast_error("Couldn't open the image", cx);
                return;
            }
        };
        let dest = dir.join(format!("{}.{ext}", sanitize_id(client_id)));
        let write = cx.background_spawn({
            let dest = dest.clone();
            async move { ui::safety::write_private(&dest, data.as_slice()) }
        });
        let id = client_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let ok = write.await.is_ok();
            this.update(cx, |this, cx| {
                if !ok {
                    ui::toast_error("Couldn't open the image", cx);
                    return;
                }
                this.preview_files.insert(id, dest.clone());
                this.session.update(cx, |s, _| s.set_local_image(key, Some(&dest)));
                cx.emit(ComposerEvent::PreviewImage(image));
            })
            .ok();
        })
        .detach();
    }

    /// Starts decoding thumbnails of new image attachments (off the main thread) and frees those
    /// of attachments that left the draft (removed or sent).
    fn sync_thumbs(&mut self, uploads: &[PendingFile], window: &mut Window, cx: &mut Context<Self>) {
        let live: Vec<(String, String, String)> = uploads
            .iter()
            .map(|f| (f.client_id.clone(), f.name.clone(), f.mime_type.clone()))
            .chain(self.held.iter().map(|h| (h.client_id.clone(), h.name.clone(), held_mime(h))))
            .collect();
        let ids: HashSet<&str> = live.iter().map(|(id, ..)| id.as_str()).collect();
        let dead: Vec<String> = self.thumbs.keys().chain(self.preview_files.keys()).filter(|id| !ids.contains(id.as_str())).cloned().collect();
        for id in dead {
            if let Some(Thumb::Ready { image, .. }) = self.thumbs.remove(&id) {
                cx.drop_image(image, Some(window));
            }
            if let Some(path) = self.preview_files.remove(&id) {
                cx.background_spawn(async move { std::fs::remove_file(path).ok() }).detach();
            }
            self.session.update(cx, |s, _| s.set_local_image(preview_key(&id), None));
        }
        let key = self.key();
        let stale = cx
            .try_global::<PendingSources>()
            .is_some_and(|sources| sources.0.iter().any(|(id, (k, _))| *k == key && !ids.contains(id.as_str())));
        if stale {
            cx.global_mut::<PendingSources>().0.retain(|id, (k, _)| *k != key || ids.contains(id.as_str()));
        }
        for (id, name, mime) in live {
            if self.thumbs.contains_key(&id) {
                continue;
            }
            let source = if is_image(&name, &mime) { self.source_of(&id, cx) } else { None };
            let Some(source) = source else {
                self.thumbs.insert(id, Thumb::None);
                continue;
            };
            self.thumbs.insert(id.clone(), Thumb::Loading);
            let task = cx.background_spawn(async move { decode_thumb(&source) });
            cx.spawn(async move |this, cx| {
                let decoded = task.await;
                this.update(cx, |this, cx| {
                    // Removed while decoding: the image was never painted, dropping it is enough.
                    let Some(slot) = this.thumbs.get_mut(&id).filter(|t| matches!(t, Thumb::Loading)) else { return };
                    *slot = match decoded {
                        Some((image, width, height)) => Thumb::Ready { image, width, height },
                        None => Thumb::None,
                    };
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn remove_file(&mut self, client_id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.held.iter().position(|h| h.client_id == client_id) {
            self.held.remove(ix);
        } else {
            let id = client_id.to_string();
            self.session.update(cx, |s, cx| s.cancel_upload(&id, cx));
        }
        cx.notify();
    }

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update(cx, |this, cx| this.add_files(paths.into_iter().map(UploadSource::Path).collect(), cx)).ok();
        })
        .detach();
    }

    /// Paste hook: images and files become attachments; oversize text becomes a text file.
    fn handle_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut sources = Vec::new();
        // Screenshots from some apps arrive as TIFF (tens of MB for a Retina screen): servers and
        // peers expect PNG, and re-encoding happens off the main thread.
        let mut convert: Vec<(String, Vec<u8>, ImageFormat)> = Vec::new();
        let pasted = |stamp: &str, bytes: Vec<u8>, format: ImageFormat| UploadSource::Bytes {
            name: format!("Pasted image {stamp}.{}", format.extension()),
            mime: format.mime_type().to_string(),
            data: Arc::new(bytes),
        };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let stamp = time::pasted_stamp(time::now_ms());
                    match image.format {
                        ImageFormat::Tiff | ImageFormat::Bmp => convert.push((stamp, image.bytes.clone(), image.format)),
                        other => sources.push(pasted(&stamp, image.bytes.clone(), other)),
                    }
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    sources.extend(paths.paths().iter().cloned().map(UploadSource::Path));
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if sources.is_empty() && convert.is_empty() {
            let max = self.session.read(cx).state.config().max_post_size();
            if let Some(text) = item.text().filter(|t| t.chars().count() > max && !self.is_edit()) {
                sources.push(UploadSource::Bytes { name: "message.txt".into(), mime: "text/plain".into(), data: Arc::new(text.into_bytes()) });
                ui::toast_info("The pasted text is too long for a message, so it was attached as a file", cx);
            }
        }
        if (sources.is_empty() && convert.is_empty()) || self.is_edit() {
            return false;
        }
        if !convert.is_empty() {
            let task = cx.background_spawn(async move {
                convert
                    .into_iter()
                    .map(|(stamp, bytes, format)| match to_png(&bytes) {
                        Some(png) => pasted(&stamp, png, ImageFormat::Png),
                        None => pasted(&stamp, bytes, format),
                    })
                    .collect::<Vec<_>>()
            });
            cx.spawn(async move |this, cx| {
                let converted = task.await;
                this.update(cx, |this, cx| this.add_files(converted, cx)).ok();
            })
            .detach();
        }
        if !sources.is_empty() {
            self.add_files(sources, cx);
        }
        true
    }

    // ------------------------------------------------------------------ events

    fn input_event(&mut self, _: &Entity<TextareaState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.sync_markdown(cx);
                self.update_autocomplete(window, cx);
                if !self.is_edit() {
                    let text = self.text(cx);
                    if !text.trim().is_empty() && !text.starts_with('/') {
                        let (channel, root) = (self.channel_id.clone(), self.root_id.clone());
                        self.session.update(cx, |s, cx| s.typing(&channel, &root, cx));
                    }
                    self.schedule_draft(window, cx);
                }
                cx.notify();
            }
            // ↵ / ⌘↵ / ⇧↵ are handled by the Composer actions; the Input only inserts newlines.
            InputEvent::PressEnter { .. } => {}
            InputEvent::Blur => {
                self.flush_draft(cx);
                self.ac = None;
                cx.notify();
            }
            InputEvent::Focus => cx.notify(),
        }
    }

    fn session_event(&mut self, _: Entity<Session>, event: &SessionEvent, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Upload { draft, .. } if *draft == self.key() => {
                if self.queued_send && !self.uploads(cx).iter().any(PendingFile::is_uploading) {
                    self.queued_send = false;
                    let weak = cx.weak_entity();
                    cx.defer(move |cx| {
                        let Some(window) = cx.active_window() else { return };
                        window
                            .update(cx, |_, window, cx| {
                                weak.update(cx, |this, cx| this.submit(window, cx)).ok();
                            })
                            .ok();
                    });
                }
                cx.notify();
            }
            SessionEvent::Users(_) | SessionEvent::Sidebar => {
                // Placeholder names / lock state may have changed.
                cx.notify();
            }
            SessionEvent::Posts { change: crate::session::PostsChange::Removed(id), .. }
                if self.reply_to.as_deref() == Some(id.as_str()) =>
            {
                self.reply_to = None;
                cx.notify();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ drafts

    fn current_draft(&self, cx: &App) -> Option<Draft> {
        let text = self.text(cx);
        let state = &self.session.read(cx).state;
        let existing = state.draft(&self.key());
        let files = existing.map(|d| d.files.clone()).unwrap_or_default();
        let draft = Draft {
            text,
            files,
            reply_to: self.reply_to.clone(),
            encrypted: existing.and_then(|d| d.encrypted),
            updated_at: time::now_ms(),
        };
        (!draft.is_empty() || draft.reply_to.is_some()).then_some(draft)
    }

    fn schedule_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_edit() {
            return;
        }
        self.draft_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DRAFT_DEBOUNCE).await;
            this.update(cx, |this, cx| this.flush_draft(cx)).ok();
        }));
    }

    /// Writes the draft now (blur, release, channel switch).
    pub fn flush_draft(&mut self, cx: &mut App) {
        if self.is_edit() {
            return;
        }
        self.draft_task = None;
        let draft = self.current_draft(cx);
        let key = self.key();
        let unchanged = {
            let existing = self.session.read(cx).state.draft(&key);
            match (&draft, existing) {
                (None, None) => true,
                (Some(d), Some(e)) => d.text == e.text && d.reply_to == e.reply_to && d.files == e.files,
                _ => false,
            }
        };
        if !unchanged {
            self.session.update(cx, |s, cx| s.set_draft(key, draft, cx));
        }
    }

    // ------------------------------------------------------------------ sending

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode.clone() {
            ComposerMode::Edit { post_id } => self.save_edit(&post_id, window, cx),
            ComposerMode::New => self.send(window, cx),
        }
    }

    fn save_edit(&mut self, post_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let text = self.text(cx);
        if text.trim().is_empty() {
            cx.emit(ComposerEvent::DeleteRequested(post_id.to_string()));
            return;
        }
        let unchanged = self.session.read(cx).state.post_text(post_id) == text;
        if !unchanged {
            let id = post_id.to_string();
            let encrypted = self.session.read(cx).state.post(post_id).filter(|e| e.post.is_encrypted()).map(|e| e.post.clone());
            if let Some(post) = encrypted {
                // An encrypted post stays encrypted: it is resealed to the members' current
                // devices. The editor stays open until that worked.
                let Some(control) = encryption_control(cx) else {
                    ui::toast_error("Couldn't encrypt the edit: encryption is not available", cx);
                    return;
                };
                self.sending = true;
                let task = control.seal_edit(&post, text.clone(), cx);
                let session = self.session.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| {
                        this.sending = false;
                        match result {
                            Ok(sealed) => {
                                session.update(cx, |s, cx| s.edit_post_sealed(&id, text, sealed.message, sealed.props, cx));
                                cx.emit(ComposerEvent::EditSaved);
                            }
                            Err(err) => ui::toast_error(format!("Couldn't encrypt the edit: {err:#}"), cx),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                return;
            }
            self.session.update(cx, |s, cx| s.edit_post(&id, text, cx));
        }
        cx.emit(ComposerEvent::EditSaved);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let raw = self.text(cx);
        let text = raw.trim_end().to_string();
        let uploads = self.uploads(cx);
        if text.trim().is_empty() && uploads.is_empty() && self.held.is_empty() {
            return;
        }
        let max = self.session.read(cx).state.config().max_post_size();
        if text.chars().count() > max {
            ui::toast_error(format!("Messages can be at most {max} characters long"), cx);
            return;
        }
        if uploads.iter().any(PendingFile::is_uploading) {
            self.queued_send = true;
            cx.notify();
            return;
        }
        if uploads.iter().any(|f| matches!(f.state, UploadState::Failed(_))) {
            ui::toast_error("Remove or retry the failed attachments first", cx);
            return;
        }
        if self.encrypted(cx) && !uploads.is_empty() {
            // Attached while the lock was off: those files are already on the server in plain
            // form, so they must not ride along with a message that may be encrypted.
            ui::toast_error("These attachments were added while encryption was off and aren't encrypted. Remove them and attach them again, or turn the lock off to send them as they are.", cx);
            return;
        }

        let root_id = if !self.root_id.is_empty() {
            self.root_id.clone()
        } else {
            self.reply_to
                .as_ref()
                .and_then(|id| self.session.read(cx).state.post(id).map(|e| e.post.thread_id().to_string()))
                .unwrap_or_default()
        };

        // Slash commands (but "//text" sends "/text").
        if let Some(command) = text.strip_prefix('/').filter(|c| !c.starts_with('/') && !c.is_empty()) {
            let word = command.split_whitespace().next().unwrap_or("");
            let rest = command[word.len()..].trim().to_string();
            if word == "gif" {
                // Handled locally: open the GIF picker, never sent to the server.
                self.input.update(cx, |s, cx| s.set_value("", window, cx));
                self.ac = None;
                cx.emit(ComposerEvent::PickGif(Point::default(), rest));
                return;
            }
            if word == "shrug" {
                let message = if rest.is_empty() { "¯\\\\\\_(ツ)\\_/¯".to_string() } else { format!("{rest} ¯\\\\\\_(ツ)\\_/¯") };
                self.dispatch(NewPost { channel_id: self.channel_id.clone(), root_id, message, ..Default::default() }, cx);
            } else if self.local_command(word, &rest, cx) {
                // handled
            } else if !rest.is_empty() && !command_args_are_safe(word) && super::encryption::likely_encrypted(&self.channel_id, cx) {
                // Server commands can't be encrypted: their text would reach the server (and any
                // integration) as plain text in a conversation that is meant to be encrypted.
                ui::toast_error(
                    format!(
                        "/{word} can't be encrypted: its text would go to the server unencrypted. Turn the lock off to use it in this conversation."
                    ),
                    cx,
                );
                return;
            } else {
                let (channel, root) = (self.channel_id.clone(), root_id.clone());
                self.session.update(cx, |s, cx| s.execute_command(&channel, &root, text.clone(), cx));
            }
            self.clear(window, cx);
            cx.emit(ComposerEvent::Sent);
            return;
        }
        let message = text.strip_prefix('/').filter(|t| t.starts_with('/')).map(str::to_string).unwrap_or(text);
        let file_ids: Vec<Id> = uploads.iter().filter_map(|f| f.file_id().map(str::to_string)).collect();
        super::recent_emoji::remember_sent(&self.session, &message, cx);
        let new = NewPost { channel_id: self.channel_id.clone(), root_id, message, file_ids, props: Default::default() };
        self.dispatch(new, cx);
        self.clear(window, cx);
        cx.emit(ComposerEvent::Sent);
    }

    /// Sends a GIF URL as its own post (the draft text stays in the field).
    pub fn send_gif(&mut self, url: String, _window: &mut Window, cx: &mut Context<Self>) {
        let root_id = if !self.root_id.is_empty() {
            self.root_id.clone()
        } else {
            self.reply_to
                .as_ref()
                .and_then(|id| self.session.read(cx).state.post(id).map(|e| e.post.thread_id().to_string()))
                .unwrap_or_default()
        };
        let new = NewPost { channel_id: self.channel_id.clone(), root_id, message: url, ..Default::default() };
        self.dispatch_with(new, Vec::new(), cx);
        cx.emit(ComposerEvent::Sent);
    }

    /// Commands that only change local/session state.
    fn local_command(&mut self, word: &str, _rest: &str, cx: &mut Context<Self>) -> bool {
        let presence = match word {
            "away" => Some(Presence::Away),
            "online" => Some(Presence::Online),
            "offline" => Some(Presence::Offline),
            "dnd" => Some(Presence::Dnd),
            _ => None,
        };
        if let Some(p) = presence {
            self.session.update(cx, |s, cx| s.set_status(p, cx));
            ui::toast_info(format!("Status set to {}", p.label()), cx);
            return true;
        }
        if word == "mute" {
            let channel = self.channel_id.clone();
            let muted = self.session.read(cx).state.is_muted(&channel);
            self.session.update(cx, |s, cx| s.set_muted(&channel, !muted, cx));
            return true;
        }
        false
    }

    /// Sends `new` with the held-back attachments (see [`Self::dispatch_with`]).
    fn dispatch(&mut self, new: NewPost, cx: &mut Context<Self>) {
        let held: Vec<HeldFile> = std::mem::take(&mut self.held);
        self.dispatch_with(new, held, cx);
    }

    /// Sends `new` through encryption (`prepare`) when the conversation may be encrypted, or
    /// when attachments were held back for it. `prepare` encrypts, sends plain only where plain
    /// is the conversation's setting, or fails. Either way the post shows at once with what was
    /// typed; it is sent only after `prepare` succeeded, and a failure turns it red with Retry
    /// (which runs `prepare` again), so the text is never lost.
    fn dispatch_with(&mut self, new: NewPost, held: Vec<HeldFile>, cx: &mut Context<Self>) {
        let control = encryption_control(cx).filter(|c| !held.is_empty() || c.must_prepare(&new.channel_id, cx));
        let Some(control) = control else {
            self.session.update(cx, |s, cx| s.send_post(new, cx));
            return;
        };
        let encrypted = control.likely_encrypted(&new.channel_id, cx);
        let previews: Vec<FileInfo> = held
            .iter()
            .map(|h| FileInfo {
                name: h.name.clone(),
                extension: h.name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default(),
                size: h.size,
                mime_type: held_mime(h),
                ..FileInfo::default()
            })
            .collect();
        let sources: Vec<UploadSource> = held.into_iter().map(|h| h.source).collect();
        let typed = new.clone();
        let prepare: PrepareFn = std::rc::Rc::new(move |cx: &mut App| control.prepare(typed.clone(), sources.clone(), cx));
        self.session.update(cx, |s, cx| s.send_post_prepared(new, previews, encrypted, prepare, cx));
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.reply_to = None;
        self.ac = None;
        self.queued_send = false;
        self.draft_task = None;
        let key = self.key();
        self.session.update(cx, |s, cx| s.set_draft(key, None, cx));
        cx.notify();
    }

    // ------------------------------------------------------------------ autocomplete

    fn cursor(&self, cx: &App) -> usize {
        self.input.read(cx).cursor()
    }

    fn update_autocomplete(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let cursor = self.cursor(cx);
        let Some(token) = autocomplete::token_at(&text, cursor) else {
            self.ac = None;
            self.ac_dismissed_at = None;
            return;
        };
        if self.ac_dismissed_at == Some(token.range.start) {
            return;
        }
        let state = &self.session.read(cx).state;
        let mut task = None;
        let items = match token.trigger {
            Trigger::User => autocomplete::users(state, &self.channel_id, &token.query, AC_LIMIT),
            Trigger::Channel => autocomplete::channels(state, &self.channel_id, &token.query, AC_LIMIT),
            Trigger::Emoji => {
                let recents = super::recent_emoji::recent(&self.session, cx);
                autocomplete::emoji(state, &recents, &token.query, AC_LIMIT)
            }
            Trigger::Command => {
                let (channel, root, text) = (self.channel_id.clone(), self.root_id.clone(), text.clone());
                let remote = self.session.update(cx, |s, cx| s.autocomplete_commands(&channel, &root, text, cx));
                task = Some(cx.spawn(async move |this, cx| {
                    let Ok(list) = remote.await else { return };
                    this.update(cx, |this, cx| {
                        let Some(ac) = this.ac.as_mut().filter(|ac| ac.token.trigger == Trigger::Command) else { return };
                        for s in list {
                            let complete = if s.complete.starts_with('/') { s.complete.clone() } else { format!("/{}", s.complete) };
                            if !ac.items.iter().any(|i| matches!(i, Suggestion::Command { complete: c, .. } if *c == complete)) {
                                ac.items.push(Suggestion::Command { complete, hint: s.hint, description: s.description });
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                }));
                autocomplete::builtin_commands(&token.query)
            }
        };
        if items.is_empty() && task.is_none() {
            self.ac = None;
            return;
        }
        // Profiles of users we only know by id get fetched for the next keystroke.
        let selected = self.ac.as_ref().filter(|ac| ac.token.trigger == token.trigger).map(|ac| ac.selected).unwrap_or(0);
        let selected = selected.min(items.len().saturating_sub(1));
        self.ac = Some(AcState { token, items, selected, _task: task });
    }

    fn accept(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ac) = self.ac.take() else { return };
        let Some(item) = ac.items.get(ix) else { return };
        let replacement = format!("{} ", item.replacement(&self.session.read(cx).state));
        let text = self.text(cx);
        let range = ac.token.range.clone();
        if range.end > text.len() {
            return;
        }
        let mut new = String::with_capacity(text.len() + replacement.len());
        new.push_str(&text[..range.start]);
        new.push_str(&replacement);
        new.push_str(&text[range.end..]);
        let caret = range.start + replacement.len();
        if let Suggestion::Emoji { name, .. } = item {
            super::recent_emoji::remember(&self.session, std::slice::from_ref(name), cx);
        }
        self.input.update(cx, |s, cx| {
            s.replace_all(new, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        self.ac = None;
        cx.notify();
    }

    fn move_ac(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(ac) = self.ac.as_mut().filter(|ac| !ac.items.is_empty()) else { return false };
        let n = ac.items.len() as isize;
        ac.selected = ((ac.selected as isize + delta).rem_euclid(n)) as usize;
        cx.notify();
        true
    }

    // ------------------------------------------------------------------ key actions

    fn on_enter(&mut self, _: &ComposerEnter, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            cx.propagate();
            return;
        }
        if let Some(ix) = self.ac.as_ref().filter(|ac| !ac.items.is_empty()).map(|ac| ac.selected) {
            self.accept(ix, window, cx);
            return;
        }
        let text = self.text(cx);
        let cursor = self.cursor(cx).min(text.len());
        // Inside an open ``` fence Enter is a newline (no auto-closing fence: people type the
        // closing one themselves, and a second one would open an empty block).
        let in_fence = compose_md::in_open_fence(&text[..cursor]);
        if in_fence || settings(cx).send_on_cmd_enter {
            self.input.update(cx, |s, cx| s.insert("\n", window, cx));
            return;
        }
        self.submit(window, cx);
    }

    fn on_newline(&mut self, _: &ComposerNewline, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            cx.propagate();
            return;
        }
        // List continuation: "- item" ⇧↵ → "- ".
        let text = self.text(cx);
        let cursor = self.cursor(cx).min(text.len());
        let line = &text[text[..cursor].rfind('\n').map_or(0, |i| i + 1)..cursor];
        let indent: String = line.chars().take_while(|c| *c == ' ').collect();
        let rest = line.trim_start();
        let cont = if rest.starts_with("- ") && rest.len() > 2 {
            format!("{indent}- ")
        } else if rest.starts_with("* ") && rest.len() > 2 {
            format!("{indent}* ")
        } else if let Some((n, item)) = rest.split_once(". ").filter(|(n, item)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && !item.is_empty()) {
            let _ = item;
            format!("{indent}{}. ", n.parse::<u64>().unwrap_or(0) + 1)
        } else {
            String::new()
        };
        let insert = format!("\n{cont}");
        self.input.update(cx, |s, cx| s.insert(insert, window, cx));
    }

    fn on_send(&mut self, _: &ComposerSend, window: &mut Window, cx: &mut Context<Self>) {
        self.ac = None;
        self.submit(window, cx);
    }

    fn on_up(&mut self, _: &ComposerUp, _window: &mut Window, cx: &mut Context<Self>) {
        if self.move_ac(-1, cx) {
            return;
        }
        if !self.is_edit() && self.text(cx).is_empty() && self.uploads(cx).is_empty() {
            cx.emit(ComposerEvent::EditLast);
            return;
        }
        cx.propagate();
    }

    fn on_down(&mut self, _: &ComposerDown, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.move_ac(1, cx) {
            cx.propagate();
        }
    }

    fn on_shift_up(&mut self, _: &ComposerShiftUp, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_edit() && self.text(cx).is_empty() {
            cx.emit(ComposerEvent::ReplyLast);
            return;
        }
        cx.propagate();
    }

    fn on_tab(&mut self, _: &ComposerTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.ac.as_ref().filter(|ac| !ac.items.is_empty()).map(|ac| ac.selected) {
            self.accept(ix, window, cx);
            return;
        }
        if !self.is_edit() && self.text(cx).is_empty() {
            cx.emit(ComposerEvent::FocusList);
            return;
        }
        if self.indent_list(false, window, cx) {
            return;
        }
        cx.propagate();
    }

    fn on_shift_tab(&mut self, _: &ComposerShiftTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.move_ac(-1, cx) || self.indent_list(true, window, cx) {
            return;
        }
        cx.propagate();
    }

    fn on_escape(&mut self, _: &ComposerEscape, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ac) = self.ac.take() {
            self.ac_dismissed_at = Some(ac.token.range.start);
            cx.notify();
            return;
        }
        if self.format_popup_open(window, cx) {
            self.format_dismissed = true;
            cx.notify();
            return;
        }
        if self.is_edit() {
            cx.emit(ComposerEvent::EditCancelled);
            return;
        }
        if self.reply_to.is_some() {
            self.reply_to = None;
            self.flush_draft(cx);
            cx.notify();
            return;
        }
        cx.emit(ComposerEvent::Escape);
    }

    /// Tab / ⇧Tab inside a list line indents / outdents it.
    fn indent_list(&mut self, outdent: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.text(cx);
        let cursor = self.cursor(cx).min(text.len());
        let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let line = &text[line_start..];
        let trimmed = line.trim_start();
        let is_item = trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if !is_item {
            return false;
        }
        let (new, caret) = if outdent {
            let remove = line.len() - line.trim_start_matches(' ').len();
            let remove = remove.min(2);
            if remove == 0 {
                return true;
            }
            (format!("{}{}", &text[..line_start], &text[line_start + remove..]), cursor - remove)
        } else {
            (format!("{}  {}", &text[..line_start], &text[line_start..]), cursor + 2)
        };
        self.input.update(cx, |s, cx| {
            s.replace_all(new, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        true
    }

    fn format(&mut self, wrap: Wrap, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let sel = self.input.read(cx).selected_range();
        let (new, sel) = format_shortcut(&text, sel, wrap);
        self.input.update(cx, |s, cx| {
            s.replace_all(new, window, cx);
            s.set_selected_range(sel, cx);
        });
        // The popup is placed from the last text layout: place it again once the new text has one.
        cx.on_next_frame(window, |_, _, cx| cx.notify());
    }

    fn format_popup_open(&self, window: &Window, cx: &App) -> bool {
        let input = self.input.read(cx);
        !self.selecting
            && !self.format_dismissed
            && self.ac.is_none()
            && !input.selected_text().to_string().trim().is_empty()
            && input.focus_handle(cx).is_focused(window)
    }

    fn end_selecting(&mut self, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            cx.notify();
        }
    }

    fn format_list(&mut self, ordered: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let sel = self.input.read(cx).selected_range();
        let start = text[..sel.start.min(text.len())].rfind('\n').map_or(0, |i| i + 1);
        let end = text[sel.end.min(text.len())..].find('\n').map_or(text.len(), |i| sel.end + i);
        let block: Vec<String> = text[start..end]
            .lines()
            .enumerate()
            .map(|(i, l)| if ordered { format!("{}. {l}", i + 1) } else { format!("- {l}") })
            .collect();
        let block = if block.is_empty() { if ordered { "1. ".to_string() } else { "- ".to_string() } } else { block.join("\n") };
        let caret = start + block.len();
        let new = format!("{}{}{}", &text[..start], block, &text[end..]);
        self.input.update(cx, |s, cx| {
            s.replace_all(new, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
    }

    // ------------------------------------------------------------------ render helpers

    fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder: SharedString = self.compute_placeholder(cx).into();
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        }
    }

    fn compute_placeholder(&self, cx: &App) -> String {
        if self.is_edit() {
            return "Edit message".into();
        }
        if !self.root_id.is_empty() {
            return if super::encryption::likely_encrypted(&self.channel_id, cx) { "Encrypted reply…".into() } else { "Reply to thread…".into() };
        }
        let state = &self.session.read(cx).state;
        let kind = state.channels.get(&self.channel_id).map(|c| c.kind).unwrap_or_default();
        let name = state.channel_name(&self.channel_id);
        match (kind, super::encryption::likely_encrypted(&self.channel_id, cx)) {
            (ChannelType::Direct, true) => format!("Encrypted message to {}", first_name(&name)),
            (ChannelType::Group, true) => "Encrypted message to the group".into(),
            (ChannelType::Direct, false) => format!("Message {name}"),
            (ChannelType::Group, false) => format!("Message {name}"),
            (_, _) => format!("Message #{}", name.trim_start_matches('#')),
        }
    }

    fn render_reply_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reply_to = self.reply_to.as_ref()?;
        let (name, preview) = {
            let state = &self.session.read(cx).state;
            let entry = state.post(reply_to)?;
            let name = if entry.post.user_id == state.me { "yourself".to_string() } else { state.display_name(&entry.post.user_id) };
            let mut preview = plain_preview(state.post_text(reply_to), 160);
            if preview.is_empty() && !entry.files().is_empty() {
                preview = "Attachment".into();
            }
            (name, preview)
        };
        let target = reply_to.clone();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(14.))
                .pr(px(8.))
                .py(px(7.))
                .child(icon(Ic::Reply).with_size(px(15.)).text_color(color(palette::MUTED)))
                .child(
                    div()
                        .id("reply-target")
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .cursor_pointer()
                        .child(
                            div()
                                .text_size(px(metrics::UI_FONT - 1.))
                                .line_height(px(17.))
                                .text_color(color(palette::MUTED_2))
                                .child("Replying to ")
                                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(SharedString::from(name)))
                                .flex(),
                        )
                        .child(div().truncate().text_size(px(metrics::UI_FONT - 1.)).line_height(px(17.)).text_color(color(palette::MUTED)).child(SharedString::from(preview)))
                        .tooltip(ui::tooltip("Jump to the message"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ComposerEvent::ReplyTarget(target.clone())))),
                )
                .child(
                    ui::icon_button_keys("cancel-reply", Ic::CircleX, "Cancel reply", "escape").on_click(cx.listener(|this, _, _, cx| {
                        this.reply_to = None;
                        this.flush_draft(cx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
        )
    }

    fn render_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let uploads = self.uploads(cx);
        self.sync_thumbs(&uploads, window, cx);
        if uploads.is_empty() && self.held.is_empty() {
            return None;
        }
        let lock_on = self.encrypted(cx);
        let mut cards = Vec::with_capacity(uploads.len() + self.held.len());
        for file in &uploads {
            let failed = match &file.state {
                UploadState::Failed(reason) => Some(reason.clone()),
                _ => None,
            };
            let retry = failed.is_some() && self.source_of(&file.client_id, cx).is_some() && !too_big(&self.session, file.size, cx);
            cards.push(self.file_card(
                Card {
                    id: &file.client_id,
                    name: &file.name,
                    size: file.size,
                    mime: &file.mime_type,
                    progress: file.progress(),
                    uploading: file.is_uploading(),
                    failed,
                    retry,
                    badge: if lock_on { Badge::NotEncrypted } else { Badge::None },
                },
                cx,
            ));
        }
        for held in &self.held {
            let mime = held_mime(held);
            cards.push(self.file_card(
                Card {
                    id: &held.client_id,
                    name: &held.name,
                    size: held.size,
                    mime: &mime,
                    progress: 1.0,
                    uploading: false,
                    failed: None,
                    retry: false,
                    badge: Badge::Encrypted,
                },
                cx,
            ));
        }
        Some(
            div()
                .id("composer-files")
                .w_full()
                .flex()
                .gap(px(CARD_GAP))
                .px(px(12.))
                .py(px(12.))
                .overflow_x_scroll()
                .track_scroll(&self.files_scroll)
                .children(cards)
                // The scroll area ignores the end padding: keep the last card off the edge.
                .child(div().flex_none().w(px(2.)).h(px(1.)))
                .into_any_element(),
        )
    }

    /// One pending attachment: an image thumbnail (letterboxed) or a file-type icon, its name on
    /// one line, hover actions, upload progress / failure and the encryption badge.
    fn file_card(&self, card: Card, cx: &mut Context<Self>) -> AnyElement {
        let Card { id, name, size, mime, progress, uploading, failed, retry, badge } = card;
        let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        let thumb = self.thumbs.get(id);
        let (image, natural) = match thumb {
            Some(Thumb::Ready { image, width, height }) => (Some(image.clone()), Some((*width as f32, *height as f32))),
            _ => (None, None),
        };
        let loading = matches!(thumb, Some(Thumb::Loading));
        let pictured = image.is_some() || loading;
        let is_failed = failed.is_some();
        // Images: one caption line; other files: name and size.
        let caption_h = if pictured { CARD_CAPTION } else { CARD_CAPTION * 2. - 4. };
        let media_h = CARD - 2. * CARD_PAD - 2. - CARD_INNER_GAP - caption_h;

        let mut media = div()
            .relative()
            .w_full()
            .h(px(media_h))
            .flex_none()
            .rounded(px(5.))
            .overflow_hidden()
            .bg(color(palette::RECESSED))
            .flex()
            .items_center()
            .justify_center();
        media = match (&image, loading) {
            (Some(image), _) => {
                let picture = img(ImageSource::Render(image.clone())).object_fit(ObjectFit::Contain);
                // Small images keep their size instead of being blown up.
                let media_w = CARD - 2. * CARD_PAD - 2.;
                match natural {
                    Some((w, h)) if w <= media_w && h <= media_h => media.child(picture.w(px(w)).h(px(h))),
                    _ => media.child(picture.size_full()),
                }
            }
            (None, true) => media.child(icon(Ic::FileImage).with_size(px(28.)).text_color(color(palette::PLACEHOLDER))),
            (None, false) => media.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(Ic::for_file(ext, mime)).with_size(px(40.)).text_color(color(palette::MUTED_2)))
                    .when(!ext.is_empty() && ext.len() <= 5, |this| {
                        this.child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(palette::MUTED))
                                .child(SharedString::from(ext.to_ascii_uppercase())),
                        )
                    }),
            ),
        };
        if uploading {
            let percent: SharedString = format!("{} %", (progress * 100.) as u32).into();
            media = media
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(gpui::black().opacity(0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(metrics::SMALL_FONT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .child(percent),
                )
                .child(div().absolute().left_0().right_0().bottom_0().h(px(4.)).bg(gpui::white().opacity(0.18)))
                .child(div().absolute().left_0().bottom_0().h(px(4.)).w(relative(progress.clamp(0.03, 1.))).bg(color(palette::ACCENT)));
        }
        if let Some(reason) = &failed {
            let rid = id.to_string();
            media = media.child(
                div()
                    .id(SharedString::from(format!("card-failed-{id}")))
                    .absolute()
                    .inset_0()
                    // Images stay faintly visible; a file card's icon would collide with the text.
                    .bg(color(palette::RECESSED).opacity(if pictured { 0.85 } else { 1. }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(icon(Ic::Alert).with_size(px(22.)).text_color(color(palette::DANGER)))
                    .child(if retry {
                        div()
                            .id(SharedString::from(format!("card-retry-{id}")))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .h(px(26.))
                            .px(px(10.))
                            .rounded(px(13.))
                            .bg(color(palette::SELECTED))
                            .text_size(px(metrics::SMALL_FONT))
                            .text_color(color(palette::TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(color(palette::ACCENT)))
                            .child(icon(Ic::Refresh).with_size(px(13.)))
                            .child("Retry")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.retry_upload(&rid, cx);
                            }))
                            .into_any_element()
                    } else {
                        let short = if too_big(&self.session, size, cx) { "Too large" } else { "Upload failed" };
                        div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::DANGER)).child(short).into_any_element()
                    })
                    .tooltip(ui::tooltip(format!("Upload failed: {reason}"))),
            );
        }

        let name_line = div()
            .w_full()
            .truncate()
            .text_size(px(metrics::UI_FONT - 1.))
            .text_color(color(palette::TEXT))
            .child(SharedString::from(name.to_string()));
        let caption = div().w_full().h(px(caption_h)).flex_none().flex().flex_col().justify_center().child(name_line).when(!pictured, |this| {
            this.child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(px(metrics::SMALL_FONT))
                    .text_color(if is_failed { color(palette::DANGER) } else { color(palette::MUTED) })
                    .child(SharedString::from(time::file_size(size))),
            )
        });

        let badge = match badge {
            Badge::None => None,
            Badge::Encrypted => Some((Ic::Lock, color(palette::TEXT), "Encrypted when sent".to_string())),
            Badge::NotEncrypted => Some((
                Ic::LockOpen,
                color(palette::WARNING),
                "Not encrypted: attached while encryption was off. Remove it and attach it again to encrypt it, or turn the lock off to send it as it is.".to_string(),
            )),
        }
        .map(|(ic, fg, tip)| {
            div()
                .id(SharedString::from(format!("card-lock-{id}")))
                .absolute()
                .top(px(CARD_PAD + 5.))
                .left(px(CARD_PAD + 5.))
                .size(px(22.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(color(palette::BG).opacity(0.88))
                .text_color(fg)
                .child(icon(ic).with_size(px(12.)))
                .tooltip(ui::tooltip(tip))
        });

        let (pid, rid, pname) = (id.to_string(), id.to_string(), name.to_string());
        let card_button = |bid: String, ic: Ic, tip: &'static str, danger: bool| {
            div()
                .id(SharedString::from(bid))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(color(palette::MUTED_2))
                .hover(move |s| s.bg(color(palette::HOVER)).text_color(if danger { color(palette::DANGER) } else { color(palette::TEXT) }))
                .active(|s| s.bg(color(palette::SELECTED)))
                .child(icon(ic).with_size(px(15.)))
                .tooltip(ui::tooltip(tip))
        };
        let actions = div()
            .absolute()
            .top(px(CARD_PAD - 2.))
            .right(px(CARD_PAD - 2.))
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .bg(color(palette::POPOVER))
            .border_1()
            .border_color(color(palette::BORDER))
            .shadow_md()
            .when(!is_failed, |this| this.invisible().group_hover("att-card", |s| s.visible()))
            .when(image.is_some(), |this| {
                this.child(card_button(format!("card-view-{id}"), Ic::Eye, "View", false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.preview_image(&pid, &pname, window, cx);
                    },
                )))
            })
            .child(
                card_button(format!("card-remove-{id}"), Ic::Close, if uploading { "Cancel upload" } else { "Remove" }, true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove_file(&rid, cx);
                    })),
            );

        let tooltip = name.to_string();
        div()
            .id(SharedString::from(format!("card-{id}")))
            .group("att-card")
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(CARD_INNER_GAP))
            .w(px(CARD))
            .h(px(CARD))
            .p(px(CARD_PAD))
            .rounded(px(8.))
            .bg(color(palette::SIDEBAR))
            .border_1()
            .border_color(if is_failed { color(palette::DANGER) } else { color(palette::BORDER) })
            .child(media)
            .child(caption)
            .children(badge)
            .child(actions)
            .tooltip(ui::tooltip(tooltip))
            .into_any_element()
    }

    fn render_autocomplete(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ac = self.ac.as_ref().filter(|ac| !ac.items.is_empty())?;
        let session = self.session.clone();
        let title = match ac.token.trigger {
            Trigger::User => "People",
            Trigger::Channel => "Channels",
            Trigger::Emoji => "Emoji",
            Trigger::Command => "Commands",
        };
        let mut list = div()
            .id("ac-list")
            .occlude()
            .flex()
            .flex_col()
            .max_h(px(320.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::POPOVER))
            .shadow_md()
            .child(ui::section_header(title).h(px(22.)));
        let mut others_shown = false;
        for (ix, item) in ac.items.iter().enumerate() {
            let selected = ix == ac.selected;
            let content: AnyElement = {
                let state = &session.read(cx).state;
                match item {
                    Suggestion::User { id, in_channel } => {
                        let (name, username) = (state.display_name(id), state.user(id).map(|u| u.username.clone()).unwrap_or_default());
                        let avatar = ui::avatar_on(&session, id, px(22.), true, color(palette::POPOVER), cx);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(avatar)
                            .child(div().text_color(color(palette::TEXT)).child(SharedString::from(name)))
                            .child(div().text_color(color(palette::MUTED)).child(SharedString::from(format!("@{username}"))))
                            .when(!in_channel, |this| {
                                this.child(div().flex_1()).child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::PLACEHOLDER)).child("Not in channel"))
                            })
                            .into_any_element()
                    }
                    Suggestion::Special(name) => div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().size(px(20.)).flex().items_center().justify_center().child(icon(Ic::Megaphone).with_size(px(14.)).text_color(color(palette::MUTED))))
                        .child(div().text_color(color(palette::TEXT)).child(SharedString::from(format!("@{name}"))))
                        .child(div().text_color(color(palette::MUTED)).child(autocomplete::special_description(name)))
                        .into_any_element(),
                    Suggestion::Channel { id } => {
                        let ch = state.channels.get(id);
                        let kind = ch.map(|c| c.kind).unwrap_or_default();
                        let team = ch.and_then(|c| state.team(&c.team_id)).map(|t| t.display_name.clone()).unwrap_or_default();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().size(px(20.)).flex().items_center().justify_center().child(ui::channel_icon(kind, px(14.))))
                            .child(div().text_color(color(palette::TEXT)).child(SharedString::from(ch.map(|c| c.display_name.clone()).unwrap_or_default())))
                            .child(div().text_color(color(palette::MUTED)).child(SharedString::from(format!("~{}", ch.map(|c| c.name.as_str()).unwrap_or("")))))
                            .child(div().flex_1())
                            .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::PLACEHOLDER)).child(SharedString::from(team)))
                            .into_any_element()
                    }
                    Suggestion::Emoji { name, glyph } => {
                        let glyph_el = match glyph {
                            Some(g) => div().w(px(20.)).text_size(px(16.)).child(SharedString::from(g.clone())).into_any_element(),
                            None => match super::pane::custom_emoji_path_cached(&session, name, cx) {
                                Some(path) => img(path).id(SharedString::from(format!("emoji-{name}"))).size(px(18.)).object_fit(ObjectFit::Contain).into_any_element(),
                                None => div().w(px(20.)).into_any_element(),
                            },
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(glyph_el)
                            .child(div().text_color(color(palette::TEXT)).child(SharedString::from(format!(":{name}:"))))
                            .into_any_element()
                    }
                    Suggestion::Command { complete, hint, description } => div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().text_color(color(palette::TEXT)).font_weight(FontWeight::MEDIUM).child(SharedString::from(complete.clone())))
                        .child(div().text_color(color(palette::MUTED_2)).child(SharedString::from(hint.clone())))
                        .child(div().flex_1().min_w_0().truncate().text_color(color(palette::MUTED)).child(SharedString::from(description.clone())))
                        .into_any_element(),
                }
            };
            if matches!(item, Suggestion::User { in_channel: false, .. }) && !others_shown {
                others_shown = true;
                if ix > 0 {
                    list = list.child(ui::section_header("Other people").h(px(24.)));
                }
            }
            list = list.child(
                div()
                    .id(("ac", ix))
                    .flex()
                    .items_center()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(metrics::MESSAGE_FONT))
                    .cursor_pointer()
                    .when(selected, |this| this.bg(color(palette::SELECTED)))
                    .when(!selected, |this| this.hover(|s| s.bg(color(palette::HOVER))))
                    .child(content)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.accept(ix, window, cx);
                    })),
            );
        }
        Some(div().absolute().left(px(16.)).right(px(16.)).bottom(relative(1.)).pb(px(4.)).child(list).into_any_element())
    }

    /// Formatting buttons above the selected text.
    fn render_format_popup(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.format_popup_open(window, cx) {
            return None;
        }
        let input = self.input.read(cx);
        let start = input.selected_range().start;
        let field = input.input_bounds();
        // The start of a long selection can be scrolled out of the field: use the field's top then.
        let at = input
            .range_to_bounds(&(start..start))
            .map(|b| b.origin)
            .filter(|p| p.y >= field.top())
            .unwrap_or(field.origin);
        // Keep the opening fence, with the language of the block, readable.
        let text = input.value();
        let below_fence = text[..start].strip_suffix('\n').is_some_and(|t| t.rsplit('\n').next().is_some_and(|l| l.starts_with("```")));
        let at = if below_fence { point(at.x, (at.y - px(metrics::MESSAGE_LINE)).max(field.top())) } else { at };
        // Inline code can't span lines, so "Code" makes a block of a multi-line selection.
        let multiline = input.selected_text().to_string().trim().contains('\n');
        let code = if multiline { (Wrap::CodeBlock, "cmd-alt-c") } else { (Wrap::Code, "cmd-e") };
        let button = |id: &'static str, ic: Ic, tip: &'static str, keys: &str, wrap: Wrap| {
            ui::icon_button_keys(id, ic, tip, keys)
                .size(px(28.))
                // On press, and without passing it on, so the field keeps its focus and selection.
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.format(wrap, window, cx);
                }))
        };
        let divider = || div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(color(palette::BORDER));
        let bar = div()
            .id("format-popup")
            .occlude()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::POPOVER))
            .shadow_md()
            .child(button("format-bold", Ic::Bold, "Bold", "cmd-b", Wrap::Bold))
            .child(button("format-italic", Ic::Italic, "Italic", "cmd-i", Wrap::Italic))
            .child(button("format-strike", Ic::Strike, "Strikethrough", "cmd-shift-x", Wrap::Strike))
            .child(divider())
            .child(button("format-code", Ic::Code, "Code", code.1, code.0))
            .child(button("format-code-block", Ic::Braces, "Code block", "cmd-alt-c", Wrap::CodeBlock))
            .child(divider())
            .child(button("format-link", Ic::Link, "Link", "cmd-shift-k", Wrap::Link))
            .child(button("format-quote", Ic::Quote, "Quote", "cmd-shift-9", Wrap::Quote));
        Some(
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .position(at - point(px(4.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(bar),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn round_button(id: &'static str, ic: Ic) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(44.))
            .rounded_full()
            .bg(color(palette::HOVER))
            .text_color(color(palette::MUTED_2))
            .cursor_pointer()
            .hover(|s| s.bg(color(palette::SELECTED)).text_color(color(palette::TEXT)))
            .child(icon(ic).with_size(px(16.)))
    }

    /// Whether every other person in this DM / group DM is verified (compared keys).
    fn peers_verified(&self, cx: &App) -> bool {
        let peers: Vec<String> = {
            let st = &self.session.read(cx).state;
            match st.dm_peer_id(&self.channel_id) {
                Some(p) if p == st.me => return true,
                Some(p) => vec![p.to_string()],
                None => st.gm_members(&self.channel_id).iter().map(|u| u.id.clone()).collect(),
            }
        };
        !peers.is_empty() && peers.iter().all(|p| crate::e2ee::is_verified(&self.session, p, cx))
    }

    fn render_lock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.is_edit() || !self.root_id.is_empty() && lock_state(&self.channel_id, cx) == LockState::Hidden {
            return None;
        }
        let state = lock_state(&self.channel_id, cx);
        let (ic, fg) = match &state {
            LockState::Hidden => return None,
            LockState::Off { .. } => (Ic::LockOpen, color(palette::MUTED)),
            // Green once everyone in the conversation is verified, yellow while the keys are
            // only trusted on first use (the server could have swapped them).
            LockState::On { .. } if self.peers_verified(cx) => (Ic::Lock, color(palette::SUCCESS)),
            LockState::On { .. } => (Ic::Lock, soft_orange()),
            LockState::Warning { .. } => (Ic::ShieldAlert, color(palette::DANGER)),
        };
        // The text is read when the tooltip opens, not when this frame was built: a hover that
        // starts right after a toggle (before the next frame) must not show the old state.
        let tip_channel = self.channel_id.clone();
        let tip = move |window: &mut Window, cx: &mut App| ui::tooltip(lock_tooltip(&lock_state(&tip_channel, cx)))(window, cx);
        let channel = self.channel_id.clone();
        let warning = matches!(state, LockState::Warning { .. });
        Some(
            div()
                .id("lock")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(24.))
                .ml(px(-3.))
                .rounded(px(6.))
                .hover(|s| s.bg(color(palette::HOVER)))
                .text_color(fg)
                .cursor_pointer()
                .child(icon(ic).with_size(px(12.)))
                .tooltip(tip)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if warning && event.modifiers().alt {
                        let peer = this.session.read(cx).state.dm_peer_id(&channel).map(str::to_string);
                        if let Some(peer) = peer {
                            cx.emit(ComposerEvent::CompareKeys(peer));
                        }
                        return;
                    }
                    if let Some(control) = encryption_control(cx) {
                        control.toggle(&channel, cx);
                    }
                    this.sync_placeholder(window, cx);
                    cx.emit(ComposerEvent::LockToggled);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

/// Re-encodes a pasted TIFF/BMP as PNG (small screenshots; done inline, it is a one-off).
fn to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Decorations for the composer's live markdown: dimmed markers, inline code on the code
/// background, fenced blocks on it too (syntax coloured when they name a language), emphasis.
fn markdown_decorations(text: &str, cx: &App) -> Vec<TextDecoration> {
    let spans = compose_md::scan(text);
    let code_bg = color(palette::HOVER);
    let mut out: Vec<TextDecoration> = spans
        .runs
        .into_iter()
        .map(|(range, kind)| {
            let mut style = HighlightStyle::default();
            match kind {
                Kind::Marker => style.color = Some(color(palette::PLACEHOLDER)),
                Kind::Lang => style.color = Some(color(palette::MUTED)),
                Kind::InlineCode => {
                    style.color = Some(color(palette::MUTED_2));
                    style.background_color = Some(code_bg);
                }
                Kind::Bold => style.font_weight = Some(FontWeight::SEMIBOLD),
                Kind::Italic => style.font_style = Some(FontStyle::Italic),
                Kind::Strike => style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None }),
            }
            TextDecoration::new(range, style)
        })
        .collect();
    let base = HighlightStyle { color: Some(color(palette::MUTED_2)), background_color: Some(code_bg), ..Default::default() };
    for (range, lang) in spans.blocks {
        let code = &text[range.clone()];
        let syntax = if lang.is_empty() { Vec::new() } else { super::markdown_view::highlight_code(&lang, code, cx) };
        let mut pos = 0;
        for (r, mut style) in syntax {
            if r.start > pos {
                out.push(TextDecoration::new(range.start + pos..range.start + r.start, base));
            }
            style.background_color = Some(code_bg);
            style.color = style.color.or(base.color);
            out.push(TextDecoration::new(range.start + r.start..range.start + r.end, style));
            pos = r.end;
        }
        if pos < code.len() {
            out.push(TextDecoration::new(range.start + pos..range.end, base));
        }
    }
    out.sort_by_key(|d| d.range.start);
    out
}

/// What a pending-attachment card shows.
struct Card<'a> {
    id: &'a str,
    name: &'a str,
    size: i64,
    mime: &'a str,
    progress: f32,
    uploading: bool,
    failed: Option<String>,
    /// A failed upload can be started again (its source is known and it isn't too big).
    retry: bool,
    badge: Badge,
}

/// The encryption badge of an attachment card.
enum Badge {
    None,
    /// Held back and sealed on send.
    Encrypted,
    /// Uploaded in plain form although the lock is on now (`send` refuses it).
    NotEncrypted,
}

fn held_mime(held: &HeldFile) -> String {
    match &held.source {
        UploadSource::Bytes { mime, .. } => mime.clone(),
        UploadSource::Path(_) => String::new(),
    }
}

fn too_big(session: &Entity<Session>, size: i64, cx: &App) -> bool {
    let max = session.read(cx).state.server.config.max_file_size();
    max > 0 && size > max
}

/// Images we decode a thumbnail for.
fn is_image(name: &str, mime: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff")
        || matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/tiff")
}

/// Lightbox key of a pending attachment's local file.
fn preview_key(client_id: &str) -> ImageKey {
    ImageKey::External(format!("rustymatter-pending:{client_id}"))
}

fn sanitize_id(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

/// Decodes an image and scales it down to thumbnail size (runs off the main thread). Returns the
/// thumbnail (BGRA, as GPUI expects) and the original size.
fn decode_thumb(source: &UploadSource) -> Option<(Arc<RenderImage>, u32, u32)> {
    let owned;
    let bytes: &[u8] = match source {
        UploadSource::Path(p) => {
            if std::fs::metadata(p).ok()?.len() > THUMB_MAX_BYTES {
                return None;
            }
            owned = std::fs::read(p).ok()?;
            &owned
        }
        UploadSource::Bytes { data, .. } => {
            if data.len() as u64 > THUMB_MAX_BYTES {
                return None;
            }
            data.as_slice()
        }
    };
    let decoded = ::image::load_from_memory(bytes).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    let scaled = if width > THUMB_PX || height > THUMB_PX { decoded.thumbnail(THUMB_PX, THUMB_PX) } else { decoded };
    let mut rgba = scaled.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((Arc::new(RenderImage::new(vec![::image::Frame::new(rgba)])), width, height))
}

/// Tooltip of the lock button for `state`.
fn lock_tooltip(state: &LockState) -> String {
    match state {
        LockState::Hidden => String::new(),
        LockState::Off { tooltip } => format!("Encryption off — {tooltip}"),
        LockState::On { tooltip } => format!("Encryption on — {tooltip}"),
        LockState::Warning { tooltip } => format!("Encryption needs attention — {tooltip}"),
    }
}

/// The lock's "on" tint: the warning orange, desaturated so it never out-shouts the text.
fn soft_orange() -> Hsla {
    let c = color(palette::WARNING);
    gpui::hsla(c.h, c.s * 0.6, (c.l + 0.06).min(1.), 1.)
}

fn first_name(name: &str) -> String {
    name.split_whitespace().next().unwrap_or(name).to_string()
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_placeholder(window, cx);
        let edit = self.is_edit();
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let text_len = self.input.read(cx).value().chars().count();
        let max = self.session.read(cx).state.config().max_post_size();
        let has_content = text_len > 0 || !self.uploads(cx).is_empty() || !self.held.is_empty();
        let over = text_len > max;
        let weak = cx.weak_entity();
        let textarea = Textarea::new(&self.input)
            .appearance(false)
            .bordered(false)
            .text_size(px(metrics::MESSAGE_FONT))
            .line_height(px(metrics::MESSAGE_LINE))
            .on_paste(move |item, _, cx| weak.update(cx, |this, cx| this.handle_paste(item, cx)).unwrap_or(false));

        // A muted 20px icon in a 30px target, TEXT on hover.
        let field_icon = |id: &'static str, ic: Ic| {
            div()
                .id(id)
                .size(px(L::FIELD_ICON_HIT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(color(palette::MUTED))
                .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                .child(icon(ic).with_size(px(L::FIELD_ICON)))
        };
        // Icons sit in slots as tall as one text line row: with one line they are centred on it,
        // with more lines they stay on the first row (Discord).
        let slot = |el: AnyElement| div().h(px(L::FIELD_H - 2.)).flex_none().flex().items_center().child(el);

        let attach = Button::new("attach")
            .ghost()
            .icon(icon(Ic::Plus).with_size(px(L::FIELD_ICON)))
            .w(px(L::FIELD_ICON_HIT))
            .h(px(L::FIELD_ICON_HIT))
            .text_color(color(palette::MUTED))
            .tooltip(crate::actions::label("Attach files (⇧⌘U)"))
            .dropdown_menu({
                let weak = cx.weak_entity();
                move |menu, _, _| {
                    let (w1, w2) = (weak.clone(), weak.clone());
                    ui::menu::style(menu).item(ui::menu::item("Upload files…", "paperclip").on_click(move |_, window, cx| {
                        w1.update(cx, |this, cx| this.pick_files(window, cx)).ok();
                    }))
                    .item(ui::menu::item("Paste from clipboard", "clipboard-copy").on_click(move |_, _, cx| {
                        if let Some(item) = cx.read_from_clipboard() {
                            w2.update(cx, |this, cx| {
                                if !this.handle_paste(&item, cx) {
                                    if let Some(text) = item.text() {
                                        let weak = cx.weak_entity();
                                        cx.defer(move |cx| {
                                            let Some(window) = cx.active_window() else { return };
                                            window
                                                .update(cx, |_, window, cx| {
                                                    weak.update(cx, |this, cx| this.insert_text(&text, window, cx)).ok();
                                                })
                                                .ok();
                                        });
                                    }
                                }
                            })
                            .ok();
                        }
                    }))
                }
            });

        let lock = self.render_lock(cx);
        let row = div()
            .w_full()
            .flex()
            .items_start()
            .min_h(px(L::FIELD_H - 2.))
            .px(px(L::FIELD_PAD_X))
            .when(!edit, |this| {
                this.child(slot(attach.into_any_element()))
                    .when_some(lock, |this, lock| this.child(slot(lock)))
                    .child(slot(div().ml(px(4.)).w(px(1.)).h(px(20.)).bg(color(palette::BORDER)).into_any_element()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(L::FIELD_H - 2.))
                    .max_h(window.viewport_size().height * 0.5)
                    .flex()
                    .items_center()
                    .pl(px(if edit { 4. } else { L::TEXT_INSET }))
                    .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        if event.button == MouseButton::Left {
                            this.selecting = true;
                            cx.notify();
                        }
                    }))
                    .capture_any_mouse_up(cx.listener(|this, _, _, cx| this.end_selecting(cx)))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_selecting(cx)))
                    .child(div().w_full().child(textarea)),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(L::FIELD_ICON_GAP))
                    .when(!edit, |this| {
                        this.child(slot(
                            div()
                                .id("gif")
                                .size(px(L::FIELD_ICON_HIT))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_color(color(palette::MUTED))
                                .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                                .child(
                                    div()
                                        .h(px(16.))
                                        .px(px(3.))
                                        .flex()
                                        .items_center()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(gpui::transparent_black())
                                        .bg(color(palette::MUTED).opacity(0.0))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::BOLD)
                                        .child(div().px(px(2.)).rounded(px(3.)).border_1().border_color(color(palette::MUTED)).child("GIF")),
                                )
                                .tooltip(ui::tooltip("GIFs  /gif"))
                                .on_click(cx.listener(|_, event: &ClickEvent, _, cx| cx.emit(ComposerEvent::PickGif(event.position(), String::new()))))
                                .into_any_element(),
                        ))
                    })
                    .child(slot(
                        field_icon("emoji", Ic::Smile)
                            .tooltip(ui::tooltip_with_keys("Emoji", "cmd-shift-e"))
                            .on_click(cx.listener(|_, event: &ClickEvent, _, cx| cx.emit(ComposerEvent::PickEmoji(event.position()))))
                            .into_any_element(),
                    ))
                    .when(has_content && !edit, |this| {
                        let queued = self.queued_send;
                        this.child(slot(
                            div()
                                .id("send")
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(L::FIELD_ICON_HIT))
                                .rounded(px(8.))
                                .bg(if over { color(palette::SELECTED) } else { color(palette::ACCENT) })
                                .text_color(gpui::white())
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .child(icon(if queued { Ic::Clock } else { Ic::Send }).with_size(px(16.)))
                                .tooltip(ui::tooltip_with_keys(if queued { "Sends when the uploads finish" } else { "Send" }, "enter"))
                                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                                .into_any_element(),
                        ))
                    }),
            );

        let counter = (text_len * 10 >= max * 9).then(|| {
            div()
                .text_size(px(11.))
                .text_color(if over { color(palette::DANGER) } else { color(palette::MUTED) })
                .child(SharedString::from(format!("{text_len} / {max}")))
        });

        let hairline = || div().h(px(1.)).w_full().bg(color(palette::BORDER));
        let reply = self.render_reply_bar(cx);
        let files = self.render_files(window, cx);
        let container = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(L::COMPOSER_RADIUS))
            .bg(color(palette::POPOVER))
            .border_1()
            .border_color(if focused { color(palette::SELECTED) } else { color(palette::BORDER) })
            .when_some(reply, |this, r| this.child(r).child(hairline()))
            .when_some(files, |this, f| this.child(f).child(hairline()))
            .child(row);

        let root = div()
            .key_context("Composer")
            .relative()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_send))
            .on_action(cx.listener(Self::on_newline))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_shift_up))
            .on_action(cx.listener(Self::on_tab))
            .on_action(cx.listener(Self::on_shift_tab))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(|this, _: &FormatBold, w, cx| this.format(Wrap::Bold, w, cx)))
            .on_action(cx.listener(|this, _: &FormatItalic, w, cx| this.format(Wrap::Italic, w, cx)))
            .on_action(cx.listener(|this, _: &FormatStrike, w, cx| this.format(Wrap::Strike, w, cx)))
            .on_action(cx.listener(|this, _: &FormatCode, w, cx| this.format(Wrap::Code, w, cx)))
            .on_action(cx.listener(|this, _: &FormatCodeBlock, w, cx| this.format(Wrap::CodeBlock, w, cx)))
            .on_action(cx.listener(|this, _: &FormatLink, w, cx| this.format(Wrap::Link, w, cx)))
            .on_action(cx.listener(|this, _: &FormatQuote, w, cx| this.format(Wrap::Quote, w, cx)))
            .on_action(cx.listener(|this, _: &FormatBulletList, w, cx| this.format_list(false, w, cx)))
            .on_action(cx.listener(|this, _: &FormatNumberList, w, cx| this.format_list(true, w, cx)))
            .on_action(cx.listener(|this, _: &UploadFiles, w, cx| this.pick_files(w, cx)));

        if edit {
            return root
                .child(container)
                .child(
                    div()
                        .flex()
                        .gap(px(4.))
                        .pt(px(4.))
                        .text_size(px(metrics::SMALL_FONT - 0.5))
                        .text_color(color(palette::MUTED))
                        .child("escape to")
                        .child(div().id("edit-cancel").text_color(color(palette::LINK)).cursor_pointer().child("cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::EditCancelled))))
                        .child("· enter to")
                        .child(div().id("edit-save").text_color(color(palette::LINK)).cursor_pointer().child("save").on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
                        .children(counter),
                )
                .children(self.render_autocomplete(cx))
                .children(self.render_format_popup(window, cx));
        }

        root.px(px(L::COMPOSER_PAD_X))
            .child(container)
            .when_some(counter, |this, counter| this.child(div().absolute().right(px(L::COMPOSER_PAD_X + 10.)).top(px(-16.)).child(counter)))
            .children(self.render_autocomplete(cx))
            .children(self.render_format_popup(window, cx))
    }
}

/// Built-in commands whose arguments name people, channels or settings rather than carrying
/// message text, so running them in an encrypted conversation reveals nothing new to the server.
fn command_args_are_safe(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "join" | "open" | "leave" | "invite" | "kick" | "remove" | "collapse" | "expand" | "help" | "settings" | "logout" | "mute" | "search"
    )
}

#[cfg(test)]
mod command_tests {
    use super::command_args_are_safe;

    #[test]
    fn commands_carrying_text_are_not_safe_in_encrypted_conversations() {
        for word in ["join", "leave", "invite", "Kick", "collapse"] {
            assert!(command_args_are_safe(word), "{word}");
        }
        for word in ["me", "giphy", "echo", "msg", "groupmsg", "code", "header", "purpose", "poll", "custom-integration"] {
            assert!(!command_args_are_safe(word), "{word}");
        }
    }
}
