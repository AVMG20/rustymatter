//! Full-window image viewer: fit / 100 %, zoom (⌘+ ⌘− ⌘0, pinch, ⌘-scroll), drag to pan, ←/→
//! between the images of the post, Save, Copy, Open original, Esc (DESIGN.md §5.6).
//! Right-click on the image (here and on images in the message list) opens the image menu:
//! Copy Image, Save Image As…, Copy Link, Open in Browser, Open Original (and Close here).
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};

use super::*;
use crate::session::{Id, ImageKey, ImageState, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon};

#[derive(Clone, Debug, PartialEq)]
pub struct LightboxImage {
    /// Full-size image (`File`, or `External(url)`).
    pub key: ImageKey,
    /// Shown while the full image loads (`FilePreview` / thumbnail).
    pub preview: Option<ImageKey>,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Server file id (Save / Open via `download_file`).
    pub file_id: Option<Id>,
    /// External URL (Open original).
    pub url: Option<String>,
    /// The post the image belongs to (Copy Link of a server file → the post's permalink).
    pub post_id: Option<Id>,
}

impl LightboxImage {
    /// File name for saving: the name without a URL's query string or fragment.
    pub fn file_name(&self) -> String {
        let raw = self.name.split(['?', '#']).next().unwrap_or("").trim();
        let raw = raw.rsplit('/').next().unwrap_or(raw);
        if raw.is_empty() { "image".to_string() } else { raw.to_string() }
    }

    /// Title for the lightbox bar: GIF services' file names are meaningless ("giphy.gif"),
    /// so those read "GIF"; everything else is the clean file name.
    pub fn title(&self) -> String {
        if self.url.as_deref().is_some_and(is_gif_service) {
            return "GIF".to_string();
        }
        self.file_name()
    }
}

/// Giphy / Tenor media URLs.
pub(super) fn is_gif_service(url: &str) -> bool {
    let host = url.split("://").nth(1).and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or("").to_ascii_lowercase();
    let host = host.rsplit('@').next().unwrap_or(&host).to_string();
    ["giphy.com", "tenor.com", "gfycat.com"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Clipboard format from the file's magic bytes (names of external images carry query strings,
/// so the extension can't be trusted; GIFs must stay GIFs to keep animating when pasted).
fn sniff_format(bytes: &[u8]) -> ImageFormat {
    if bytes.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if bytes.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        ImageFormat::Tiff
    } else if bytes.trim_ascii_start().starts_with(b"<svg") || bytes.trim_ascii_start().starts_with(b"<?xml") {
        ImageFormat::Svg
    } else {
        ImageFormat::Png
    }
}

/// The image's bytes on disk: the image cache for external images, a download (decrypted for
/// E2EE posts) for server files.
fn image_file(session: &Entity<Session>, image: &LightboxImage, cx: &mut App) -> Task<anyhow::Result<PathBuf>> {
    if let Some(file_id) = image.file_id.clone() {
        if let ImageState::Ready(path) = session.read(cx).image_cached(&ImageKey::File(file_id.clone())) {
            return Task::ready(Ok(path.to_path_buf()));
        }
        // Named from the file id and an image extension only: the attachment's name comes from
        // its sender and must never become part of a path (nor pick the app that opens it).
        let dir = match ui::safety::private_temp_dir("opened") {
            Ok(dir) => dir,
            Err(e) => return Task::ready(Err(anyhow::anyhow!("no private temp folder: {e}"))),
        };
        let dest = dir.join(format!("{}.{}", ui::safety::safe_file_name(&file_id), image_extension(&image.file_name())));
        return session.update(cx, |s, cx| s.download_file(&file_id, Some(dest), cx));
    }
    match session.read(cx).image_cached(&image.key) {
        ImageState::Ready(path) => Task::ready(Ok(path.to_path_buf())),
        ImageState::Failed => Task::ready(Err(anyhow::anyhow!("the image couldn't be loaded"))),
        ImageState::Loading => {
            session.update(cx, |s, cx| s.image(image.key.clone(), cx));
            Task::ready(Err(anyhow::anyhow!("the image is still loading, try again in a moment")))
        }
    }
}

pub(super) fn copy_image(session: &Entity<Session>, image: &LightboxImage, cx: &mut App) {
    let task = image_file(session, image, cx);
    cx.spawn(async move |cx| {
        let result = task.await.and_then(|path| Ok(std::fs::read(path)?));
        cx.update(|cx| match result {
            Ok(bytes) => {
                let format = sniff_format(&bytes);
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(format, bytes)));
                ui::toast_info("Copied image", cx);
            }
            Err(err) => ui::toast_error(format!("Couldn't copy the image: {err:#}"), cx),
        });
    })
    .detach();
}

pub(super) fn save_image_as(session: &Entity<Session>, image: &LightboxImage, cx: &mut App) {
    let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"));
    let picked = cx.prompt_for_new_path(&dir, Some(&image.file_name()));
    let (session, image) = (session.clone(), image.clone());
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(target))) = picked.await else { return };
        let task = cx.update(|cx| match image.file_id.clone() {
            // Server files download straight to the chosen path (decrypted when encrypted).
            Some(id) => session.update(cx, |s, cx| s.download_file(&id, Some(target.clone()), cx)),
            None => {
                let source = image_file(&session, &image, cx);
                let target = target.clone();
                cx.background_spawn(async move {
                    let source = source.await?;
                    std::fs::copy(&source, &target)?;
                    Ok(target)
                })
            }
        });
        let result = task.await;
        cx.update(|cx| match result {
            Ok(path) => ui::toast_success(format!("Saved to {}", path.display()), cx),
            Err(err) => ui::toast_error(format!("Couldn't save the image: {err:#}"), cx),
        });
    })
    .detach();
}

/// Link for Copy Link: an external image's URL, else the post's permalink. Never a file URL
/// with credentials in it.
fn image_link(session: &Entity<Session>, image: &LightboxImage, cx: &App) -> Option<String> {
    image.url.clone().or_else(|| image.post_id.as_ref().map(|p| session.read(cx).permalink(p)))
}

/// Opens the image in the browser: external media directly, server files only through a
/// public link (when the server allows them).
fn open_in_browser(session: &Entity<Session>, image: &LightboxImage, cx: &mut App) {
    if let Some(url) = &image.url {
        ui::safety::open_external(url, cx);
        return;
    }
    let Some(file_id) = image.file_id.clone() else { return };
    let client = session.read(cx).client();
    let task = cx.background_spawn(async move { client.file_public_link(&file_id) });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok(link) if !link.is_empty() => ui::safety::open_external(&link, cx),
            Ok(_) => ui::toast_error("This server doesn't share public file links", cx),
            Err(err) => ui::toast_error(format!("Couldn't get a link for the image: {err}"), cx),
        });
    })
    .detach();
}

/// Opens the full-size image in the system's viewer (or the original URL for external media).
pub(super) fn open_original(session: &Entity<Session>, image: &LightboxImage, cx: &mut App) {
    if let Some(url) = &image.url {
        ui::safety::open_external(url, cx);
        return;
    }
    let task = image_file(session, image, cx);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok(path) => cx.open_with_system(&path),
            Err(err) => ui::toast_error(format!("Couldn't open the image: {err:#}"), cx),
        });
    })
    .detach();
}

/// The image context menu (lightbox and message list). `on_close` adds "Close" (lightbox).
pub(super) fn image_menu(
    menu: PopupMenu,
    session: &Entity<Session>,
    image: &LightboxImage,
    on_close: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    cx: &App,
) -> PopupMenu {
    let item = |label: &'static str, ic: &'static str, f: fn(&Entity<Session>, &LightboxImage, &mut App)| {
        let (session, image) = (session.clone(), image.clone());
        ui::menu::item(label, ic).on_click(move |_, _, cx| f(&session, &image, cx))
    };
    let mut menu = ui::menu::style(menu).item(item("Copy Image", "image", copy_image)).item(item("Save Image As…", "download", save_image_as));
    if let Some(link) = image_link(session, image, cx) {
        menu = menu.item(ui::menu::item("Copy Link", "link").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
            ui::toast_info("Copied link", cx);
        }));
    }
    menu = menu.separator();
    let public_links = image.file_id.is_some() && session.read(cx).state.config().enable_public_link();
    if image.url.is_some() || public_links {
        menu = menu.item(item("Open in Browser", "external-link", open_in_browser));
    }
    if image.url.is_none() {
        // External media: "Open in Browser" already opens the original.
        menu = menu.item(item("Open Original", "maximize-2", open_original));
    }
    if let Some(close) = on_close {
        menu = menu.separator().item(ui::menu::item("Close", "x").on_click(move |_, window, cx| close(window, cx)));
    }
    menu
}

thread_local! {
    /// An image menu of the message list is open: image tooltips stay hidden (they drew over it).
    static IMAGE_MENU_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tooltip for an image tile that has the image menu: empty while that menu is open.
pub(super) fn image_tooltip(tip: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let tooltip = ui::tooltip(tip);
    move |window, cx| {
        if IMAGE_MENU_OPEN.get() { cx.new(|_| EmptyView).into() } else { tooltip(window, cx) }
    }
}

/// Adds the image context menu to an image element of the message list.
pub(super) fn with_image_menu(el: Stateful<Div>, session: &Entity<Session>, image: LightboxImage) -> impl IntoElement {
    let session = session.clone();
    el.context_menu(move |menu, _, cx| {
        IMAGE_MENU_OPEN.set(true);
        cx.on_release(|_, _| IMAGE_MENU_OPEN.set(false)).detach();
        image_menu(menu, &session, &image, None, cx)
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum LightboxEvent {
    Close,
}

/// Left inset of the window title bar's content on macOS: room for the traffic lights
/// (gpui-component's `TitleBar` uses the same 80 px).
const TRAFFIC_LIGHTS_INSET: f32 = 80.;

pub struct Lightbox {
    session: Entity<Session>,
    images: Vec<LightboxImage>,
    index: usize,
    /// None = fit to window.
    zoom: Option<f32>,
    pan: Point<Pixels>,
    drag_from: Option<(Point<Pixels>, Point<Pixels>)>,
    focus: FocusHandle,
    _sub: Subscription,
}

impl EventEmitter<LightboxEvent> for Lightbox {}

impl Focusable for Lightbox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Lightbox {
    pub fn new(session: Entity<Session>, images: Vec<LightboxImage>, index: usize, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
            if let SessionEvent::Image(_) = event {
                cx.notify();
            }
        });
        Self { session, index: index.min(images.len().saturating_sub(1)), images, zoom: None, pan: Point::default(), drag_from: None, focus: cx.focus_handle(), _sub: sub }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn current(&self) -> Option<&LightboxImage> {
        self.images.get(self.index)
    }

    fn go(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.images.is_empty() {
            return;
        }
        self.index = (self.index as isize + delta).rem_euclid(self.images.len() as isize) as usize;
        self.zoom = None;
        self.pan = Point::default();
        cx.notify();
    }

    fn fit_scale(&self, image: &LightboxImage, area: Size<Pixels>) -> f32 {
        if image.width == 0 || image.height == 0 {
            return 1.;
        }
        let sx = f32::from(area.width) / image.width as f32;
        let sy = f32::from(area.height) / image.height as f32;
        sx.min(sy).min(1.)
    }

    fn set_zoom(&mut self, zoom: Option<f32>, cx: &mut Context<Self>) {
        self.zoom = zoom.map(|z| z.clamp(0.05, 8.));
        if self.zoom.is_none() {
            self.pan = Point::default();
        }
        cx.notify();
    }

    fn step_zoom(&mut self, factor: f32, window: &Window, cx: &mut Context<Self>) {
        let current = match (self.zoom, self.current()) {
            (Some(z), _) => z,
            (None, Some(img)) => self.fit_scale(img, Self::area(window)),
            _ => 1.,
        };
        self.set_zoom(Some(current * factor), cx);
    }

    fn area(window: &Window) -> Size<Pixels> {
        let v = window.viewport_size();
        size(v.width - px(80.), v.height - px(120.))
    }

    fn image_state(&self, key: &ImageKey, cx: &mut Context<Self>) -> ImageState {
        match self.session.read(cx).image_cached(key) {
            ImageState::Loading => self.session.update(cx, |s, cx| s.image(key.clone(), cx)),
            other => other,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.current().cloned() else { return };
        save_image_as(&self.session, &image, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.current().cloned() else { return };
        copy_image(&self.session, &image, cx);
    }

    fn open_original(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.current().cloned() else { return };
        open_original(&self.session, &image, cx);
    }
}

impl Render for Lightbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(image) = self.current().cloned() else { return div().into_any_element() };
        let area = Self::area(window);
        let scale = self.zoom.unwrap_or_else(|| self.fit_scale(&image, area));
        let (w, h) = if image.width > 0 && image.height > 0 {
            (px(image.width as f32 * scale), px(image.height as f32 * scale))
        } else {
            (area.width * 0.8, area.height * 0.8)
        };
        let full = self.image_state(&image.key, cx);
        let shown = match full {
            ImageState::Ready(path) => Some(path),
            _ => match image.preview.as_ref().map(|k| self.image_state(k, cx)) {
                Some(ImageState::Ready(path)) => Some(path),
                _ => None,
            },
        };
        let loading = !matches!(self.image_state(&image.key, cx), ImageState::Ready(_) | ImageState::Failed);
        let failed = matches!(self.image_state(&image.key, cx), ImageState::Failed) && shown.is_none();
        let pan = self.pan;
        let percent: SharedString = format!("{} %", (scale * 100.).round() as i32).into();
        let multiple = self.images.len() > 1;
        let counter: SharedString = format!("{} / {}", self.index + 1, self.images.len()).into();

        let picture = match shown {
            // An element id lets GPUI animate a GIF (its frame index is element state).
            Some(path) => img(path).object_fit(ObjectFit::Contain).id(("lightbox-image", self.index)).w(w).h(h).rounded(px(4.)).into_any_element(),
            None => div()
                .w(w.min(px(480.)))
                .h(h.min(px(320.)))
                .rounded(px(6.))
                .bg(color(palette::SIDEBAR))
                .flex()
                .items_center()
                .justify_center()
                .text_color(color(palette::MUTED))
                .child(if failed { "Couldn't load the image" } else { "Loading…" })
                .into_any_element(),
        };

        let tool = |id: &'static str, ic: Ic, tip: SharedString| {
            ui::icon_button(id, ic, tip).size(px(30.)).text_color(color(palette::MUTED_2))
        };

        div()
            .id("lightbox")
            .key_context("Lightbox")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(gpui::black().opacity(0.88))
            .on_action(cx.listener(|this, _: &LightboxPrev, _, cx| this.go(-1, cx)))
            .on_action(cx.listener(|this, _: &LightboxNext, _, cx| this.go(1, cx)))
            .on_action(cx.listener(|this, _: &LightboxZoomIn, window, cx| this.step_zoom(1.25, window, cx)))
            .on_action(cx.listener(|this, _: &LightboxZoomOut, window, cx| this.step_zoom(0.8, window, cx)))
            .on_action(cx.listener(|this, _: &LightboxZoomReset, _, cx| this.set_zoom(None, cx)))
            .on_action(cx.listener(|_, _: &LightboxClose, _, cx| cx.emit(LightboxEvent::Close)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(px(20.));
                if if cfg!(target_os = "macos") { event.modifiers.platform } else { event.modifiers.control } {
                    let factor = if delta.y > px(0.) { 1.08 } else { 0.92 };
                    this.step_zoom(factor, window, cx);
                } else if this.zoom.is_some() {
                    this.pan = this.pan + delta;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if this.zoom.is_some() {
                    this.drag_from = Some((event.position, this.pan));
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let (Some((start, pan)), true) = (this.drag_from, event.dragging()) {
                    this.pan = pan + (event.position - start);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.drag_from = None))
            // Click on the backdrop closes.
            .child(
                div()
                    .id("backdrop")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.zoom.is_none() {
                            cx.emit(LightboxEvent::Close)
                        }
                    })),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pt(px(metrics::TITLEBAR_H + 12.))
                    .pb(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("picture")
                            .relative()
                            .left(pan.x)
                            .top(pan.y)
                            .when(self.zoom.is_some(), |this| this.cursor(if self.drag_from.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand }))
                            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                if event.click_count() >= 2 {
                                    let next = if this.zoom.is_some() { None } else { Some(1.0) };
                                    this.set_zoom(next, cx);
                                }
                            }))
                            .child(picture)
                            .context_menu({
                                let (session, image, weak) = (self.session.clone(), image.clone(), cx.entity().downgrade());
                                move |menu, _, cx| {
                                    let weak = weak.clone();
                                    let close: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
                                        weak.update(cx, |_, cx| cx.emit(LightboxEvent::Close)).ok();
                                    });
                                    image_menu(menu, &session, &image, Some(close), cx)
                                }
                            }),
                    ),
            )
            // Top bar: covers the window's title bar while the lightbox is open. Opaque and as tall
            // as the title bar, so nothing of it shows through or takes clicks; the title starts
            // after the traffic lights (same inset as the title bar) and drags the window.
            .child(
                div()
                    .id("lb-bar")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(metrics::TITLEBAR_H))
                    .pl(px(if window.is_fullscreen() { 12. } else { TRAFFIC_LIGHTS_INSET }))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .bg(color(palette::TITLEBAR))
                    .border_b_1()
                    .border_color(color(palette::BORDER))
                    .occlude()
                    .child(
                        div()
                            .id("lb-title")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(metrics::UI_FONT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(palette::TEXT))
                                    .child(SharedString::from(image.title())),
                            ),
                    )
                    .when(loading, |this| this.child(div().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::MUTED)).mr(px(8.)).child("Loading full size…")))
                    .when(multiple, |this| this.child(div().text_size(px(metrics::SMALL_FONT + 1.)).text_color(color(palette::MUTED)).mr(px(8.)).child(counter)))
                    .child(tool("lb-out", Ic::ZoomOut, crate::actions::label("Zoom out (⌘−)").into()).on_click(cx.listener(|this, _, window, cx| this.step_zoom(0.8, window, cx))))
                    .child(
                        div()
                            .id("lb-zoom")
                            .w(px(56.))
                            .text_center()
                            .text_size(px(metrics::SMALL_FONT + 1.))
                            .text_color(color(palette::MUTED_2))
                            .cursor_pointer()
                            .child(percent)
                            .tooltip(ui::tooltip(crate::actions::label("Fit / 100 % (⌘0, double-click)")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = if this.zoom.is_some() { None } else { Some(1.0) };
                                this.set_zoom(next, cx)
                            })),
                    )
                    .child(tool("lb-in", Ic::ZoomIn, crate::actions::label("Zoom in (⌘+)").into()).on_click(cx.listener(|this, _, window, cx| this.step_zoom(1.25, window, cx))))
                    .child(div().w(px(10.)))
                    .child(tool("lb-save", Ic::Download, "Save image as…".into()).on_click(cx.listener(|this, _, _, cx| this.save(cx))))
                    .child(tool("lb-copy", Ic::Copy, "Copy image".into()).on_click(cx.listener(|this, _, _, cx| this.copy(cx))))
                    .child(tool("lb-open", Ic::External, "Open original".into()).on_click(cx.listener(|this, _, _, cx| this.open_original(cx))))
                    .child(tool("lb-close", Ic::Close, "Close (esc)".into()).on_click(cx.listener(|_, _, _, cx| cx.emit(LightboxEvent::Close)))),
            )
            .when(multiple, |this| {
                let arrow = |id: &'static str, ic: Ic, left: bool| {
                    div()
                        .id(id)
                        .absolute()
                        .top(relative(0.5))
                        .when(left, |d| d.left(px(16.)))
                        .when(!left, |d| d.right(px(16.)))
                        .size(px(40.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::black().opacity(0.5))
                        .text_color(color(palette::TEXT))
                        .cursor_pointer()
                        .hover(|s| s.bg(gpui::black().opacity(0.7)))
                        .child(icon(ic).with_size(px(20.)))
                };
                this.child(arrow("lb-prev", Ic::ChevronLeft, true).on_click(cx.listener(|this, _, _, cx| this.go(-1, cx))))
                    .child(arrow("lb-next", Ic::ChevronRight, false).on_click(cx.listener(|this, _, _, cx| this.go(1, cx))))
            })
            .into_any_element()
    }
}

/// The extension for a temp copy of an image: the name's own when it is an image type, else
/// `img` (opened as an image, never as a script or app).
fn image_extension(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "gif" => "gif",
        "webp" => "webp",
        "heic" => "heic",
        "bmp" => "bmp",
        "tif" | "tiff" => "tiff",
        _ => "img",
    }
}

#[cfg(test)]
mod temp_name_tests {
    use super::image_extension;

    #[test]
    fn temp_copies_keep_only_image_extensions() {
        assert_eq!(image_extension("photo.JPEG"), "jpg");
        assert_eq!(image_extension("x.png"), "png");
        assert_eq!(image_extension("..\\..\\Startup\\x.bat"), "img");
        assert_eq!(image_extension("evil.command"), "img");
        assert_eq!(image_extension("noext"), "img");
    }
}
