//! Attachments and embeds of a post: inline images/GIFs, file cards with download, link previews
//! (OpenGraph), image embeds, permalink previews, Slack-style attachments (DESIGN.md §5.6).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

use super::lightbox::LightboxImage;
use super::markdown_view::{self, MdRender};
use super::pane::{Download, MessagePane};
use crate::session::{FileInfo, Id, ImageKey, ImageState, Session};
use crate::theme::{color, color_a, metrics, palette};
use crate::settings::GifMode;
use crate::ui::{self, Ic, icon, time};
use mm_api::models::Embed;

const MAX_W: f32 = 400.;
/// Tall images (portrait GIFs) may be this high, so they show whole instead of cropped.
const MAX_H: f32 = 480.;
const GRID_W: f32 = 240.;
const GRID_H: f32 = 180.;

/// How a post's attachments are shown.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum FilesView {
    /// Ordinary attachments.
    Plain,
    /// Attachments of an encrypted post, decrypted here: a small lock badge on each.
    Decrypted,
    /// What the server stores for an encrypted post ("Encrypted file" blobs): file cards that
    /// don't download anything, with `tip` as their tooltip.
    Sealed { tip: SharedString },
}

/// Corner badge on decrypted attachments: a small dark chip with a lock, scaled down on small
/// thumbnails (`side` is the shorter side of what it sits on).
fn lock_badge(id: impl Into<ElementId>, side: f32) -> Stateful<Div> {
    let size = (side * 0.25).clamp(14., 20.);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px((size * 0.28).round()))
        .bg(color_a(0x0000_008c))
        .child(icon(Ic::Lock).with_size(px((size * 0.6).round())).text_color(color_a(0xffff_ffe6)))
        .tooltip(ui::tooltip("End-to-end encrypted"))
}

/// Inset of a corner badge on a thumbnail whose shorter side is `side`.
fn badge_inset(side: f32) -> f32 {
    if side < 60. { 3. } else { 6. }
}

/// Display size of an image of `w`×`h` inside `max_w`×`max_h`, aspect kept (never upscaled).
pub fn fit(w: u32, h: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    if w == 0 || h == 0 {
        return (max_w.min(240.), max_h.min(160.));
    }
    let scale = (max_w / w as f32).min(max_h / h as f32).min(1.);
    ((w as f32 * scale).max(24.), (h as f32 * scale).max(24.))
}

/// Pixel size of downloaded images whose size the server didn't send (links in encrypted
/// messages: the server can't read them, so `metadata.images` has nothing). Read from the file
/// header once per image and kept, so the tile has the image's real shape instead of a cropped box.
#[derive(Default)]
struct ImageDims(std::collections::HashMap<Arc<Path>, Option<(u32, u32)>>);
impl Global for ImageDims {}

/// The size of a downloaded image (`None` until it is downloaded, or when it can't be read).
pub(super) fn downloaded_dims(session: &Entity<Session>, key: &ImageKey, cx: &mut App) -> Option<(u32, u32)> {
    let ImageState::Ready(path) = session.read(cx).image_cached(key) else { return None };
    let cache = &mut cx.default_global::<ImageDims>().0;
    *cache.entry(path.clone()).or_insert_with(|| {
        // Cached files have no extension: tell the format from the content.
        image::ImageReader::open(&*path)
            .and_then(|r| r.with_guessed_format())
            .ok()
            .and_then(|r| r.into_dimensions().ok())
            .filter(|(w, h)| *w > 0 && *h > 0)
    })
}

/// Decoded `FileInfo.mini_preview` (tiny base64 JPEG) per file id, shown blurred-up while the
/// real preview downloads. Bounded: previews are a few hundred bytes each.
#[derive(Default)]
struct MiniPreviews(std::collections::HashMap<String, Option<Arc<Image>>>);
impl Global for MiniPreviews {}

fn mini_preview(f: &FileInfo, cx: &mut App) -> Option<Arc<Image>> {
    use base64::Engine as _;
    let b64 = f.mini_preview.as_ref().filter(|s| !s.is_empty())?;
    let cache = &mut cx.default_global::<MiniPreviews>().0;
    if cache.len() > 2000 {
        cache.clear();
    }
    cache
        .entry(f.id.clone())
        .or_insert_with(|| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
            Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)))
        })
        .clone()
}

/// Whether a GIF animates under `mode`, in an (in)active window, with the pointer on it or not.
pub(super) fn gif_animates(mode: GifMode, window_active: bool, hovered: bool) -> bool {
    window_active
        && match mode {
            GifMode::Always => true,
            GifMode::Hover => hovered,
            GifMode::Never => false,
        }
}

/// An animated image: by the server's metadata (frame count), else by the URL's extension.
fn is_gif(meta: Option<&mm_api::models::PostImage>, url: &str) -> bool {
    match meta {
        Some(m) if m.frame_count > 0 => m.frame_count > 1,
        _ => url.split(['?', '#']).next().is_some_and(|p| p.to_ascii_lowercase().ends_with(".gif")),
    }
}

/// First frames of animated images, by file path (bounded; a still is one frame of a GIF that
/// GPUI has decoded anyway).
#[derive(Default)]
struct Stills(std::collections::HashMap<Arc<Path>, Arc<RenderImage>>);
impl Global for Stills {}

/// The image at `path` without animation: its first frame. The same `RenderImage` is returned
/// every frame, so the GPU atlas keeps one texture per still.
pub(super) fn still_source(path: Arc<Path>) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        if let Some(still) = cx.try_global::<Stills>().and_then(|s| s.0.get(&path)) {
            return Some(Ok(still.clone()));
        }
        let full = match window.get_asset::<ImgResourceLoader>(&Resource::Path(path.clone()), cx)? {
            Ok(full) => full,
            Err(e) => return Some(Err(e)),
        };
        let still = match first_frame(&full) {
            Some(still) => {
                // The whole animation stays decoded otherwise (every frame, for a still).
                evict_decoded(vec![path.clone()], cx);
                still
            }
            None => full,
        };
        let stills = &mut cx.default_global::<Stills>().0;
        if stills.len() > 200 {
            stills.clear();
        }
        stills.insert(path.clone(), still.clone());
        Some(Ok(still))
    }))
}

/// Decoded message images GPUI holds (its asset cache and the GPU atlas), least recently drawn
/// first. GPUI keeps every decoded image until it is removed; without this a long session that
/// scrolls through many images or GIFs only ever grows.
#[derive(Default)]
struct DecodedImages(std::collections::VecDeque<Arc<Path>>);
impl Global for DecodedImages {}

/// How many full-size decoded images stay cached (well above what one screen shows).
const MAX_DECODED_IMAGES: usize = 64;

/// `img(path)` for a message image, counted in the decoded-image LRU.
pub(super) fn cached_img(path: Arc<Path>, cx: &mut App) -> Img {
    let lru = &mut cx.default_global::<DecodedImages>().0;
    if lru.back() != Some(&path) {
        if let Some(ix) = lru.iter().position(|p| *p == path) {
            lru.remove(ix);
        }
        lru.push_back(path.clone());
    }
    let mut evict = Vec::new();
    while lru.len() > MAX_DECODED_IMAGES {
        if let Some(old) = lru.pop_front() {
            evict.push(old);
        }
    }
    if !evict.is_empty() {
        evict_decoded(evict, cx);
    }
    img(path)
}

/// Drops decoded images from GPUI's asset cache and the sprite atlas (after this frame; one
/// that is still on screen is simply decoded again).
fn evict_decoded(paths: Vec<Arc<Path>>, cx: &mut App) {
    cx.defer(move |cx| {
        for path in paths {
            // Every path here was drawn (or fetched) before, so it is in the cache: fetching
            // it again does not start a new decode.
            let source = Resource::Path(path);
            if let Some(Ok(image)) = cx.fetch_asset::<ImgResourceLoader>(&source) {
                cx.drop_image(image, None);
            }
            cx.remove_asset::<ImgResourceLoader>(&source);
        }
    });
}

/// A one-frame copy of a multi-frame image (None if it has one frame or none).
fn first_frame(image: &RenderImage) -> Option<Arc<RenderImage>> {
    if image.frame_count() <= 1 {
        return None;
    }
    let size = image.size(0);
    let bytes = image.as_bytes(0)?.to_vec();
    let buffer = ::image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, bytes)?;
    Some(Arc::new(RenderImage::new(vec![::image::Frame::new(buffer)])))
}

/// The frame of a file card: type icon, name and subtitle (the caller adds actions/tooltip).
fn file_card_shell(id: SharedString, f: &FileInfo, name: SharedString, subtitle: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex()
        .items_center()
        .gap(px(10.))
        .w(px(360.))
        .max_w_full()
        .h(px(52.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(color(palette::BORDER))
        .bg(color(palette::SIDEBAR))
        .child(icon(Ic::for_file(&f.extension, &f.mime_type)).with_size(px(24.)).text_color(color(palette::MUTED_2)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().text_size(px(metrics::UI_FONT)).text_color(color(palette::LINK)).child(name))
                .when(!subtitle.is_empty(), |this| this.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(subtitle))),
        )
}

fn json_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

impl MessagePane {
    pub(super) fn image_path(&self, key: ImageKey, cx: &mut App) -> ImageState {
        match self.session.read(cx).image_cached(&key) {
            ImageState::Loading => self.session.update(cx, |s, cx| s.image(key, cx)),
            other => other,
        }
    }

    pub(super) fn external_image(&self, url: &str, cx: &mut App) -> Option<Arc<Path>> {
        match self.image_path(ImageKey::External(url.to_string()), cx) {
            ImageState::Ready(path) => Some(path),
            _ => None,
        }
    }

    fn image_tile(
        &self,
        id: SharedString,
        key: ImageKey,
        (w, h): (f32, f32),
        gif: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        tip: SharedString,
        menu: Option<LightboxImage>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.image_tile_with(id, key, None, (w, h), gif, false, on_click, tip, menu, cx)
    }

    /// Whether the GIF tile `tile` animates now: the window is active and Settings ▸ Appearance ▸
    /// Animate GIFs allows it (Always, or On hover while the pointer is over this tile).
    pub(super) fn gif_animates(&self, tile: &SharedString) -> bool {
        gif_animates(self.display.gifs, self.gif_active, self.hovered_gif.as_ref() == Some(tile))
    }

    #[allow(clippy::too_many_arguments)]
    fn image_tile_with(
        &self,
        id: SharedString,
        key: ImageKey,
        mini: Option<Arc<Image>>,
        (w, h): (f32, f32),
        gif: bool,
        encrypted: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        tip: SharedString,
        menu: Option<LightboxImage>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let animate = gif && self.gif_animates(&id);
        // A still GIF attachment shows the server's static preview; whatever is shown, a GIF
        // that must not animate is drawn from its first frame only.
        let key = match key {
            ImageKey::File(file) if gif && !animate => ImageKey::FilePreview(file),
            other => other,
        };
        let state = self.image_path(key, cx);
        let content = match (state, mini) {
            (ImageState::Ready(path), _) if gif && !animate => img(still_source(path)).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            // GPUI only animates an image with an element id (the frame index is element state).
            (ImageState::Ready(path), _) => cached_img(path, cx).object_fit(ObjectFit::Cover).id("image").size_full().into_any_element(),
            // Blur-up: the tiny preview scaled up is soft enough to read as a blur.
            (_, Some(mini)) => img(mini).size_full().object_fit(ObjectFit::Cover).opacity(0.85).into_any_element(),
            (ImageState::Loading, None) => div().size_full().bg(color(palette::HOVER)).into_any_element(),
            (ImageState::Failed, None) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(color(palette::SIDEBAR))
                .child(icon(Ic::Image).with_size(px(22.)).text_color(color(palette::PLACEHOLDER)))
                .into_any_element(),
        };
        let tile = div()
            .id(id.clone())
            .relative()
            .flex_none()
            // Shrinks with a narrow column (thread panel), aspect kept, so the right edge and
            // its badge stay visible.
            .w(px(w))
            .max_w_full()
            .aspect_ratio(w / h)
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(color(palette::BORDER))
            .cursor_pointer()
            .child(content)
            .when(gif && !animate, |this| this.child(div().absolute().left(px(6.)).bottom(px(6.)).child(ui::tag("GIF"))))
            .when(encrypted, |this| {
                let side = w.min(h);
                let inset = px(badge_inset(side));
                this.child(div().absolute().top(inset).right(inset).child(lock_badge(SharedString::from(format!("{id}-lock")), side)))
            })
            .when(gif && self.display.gifs == GifMode::Hover, |this| {
                let tile = id.clone();
                this.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    let next = if *hovered { Some(tile.clone()) } else { this.hovered_gif.clone().filter(|t| *t != tile) };
                    if next != this.hovered_gif {
                        this.hovered_gif = next;
                        cx.notify();
                    }
                }))
            })
            .tooltip(super::lightbox::image_tooltip(tip))
            .on_click(on_click);
        // Right-click on the image: the image menu (Copy Image, Save Image As…, …), not the post's.
        match menu {
            Some(image) => super::lightbox::with_image_menu(tile, &self.session, image).into_any_element(),
            None => tile.into_any_element(),
        }
    }

    /// Images (grid) and file cards of a post.
    pub(super) fn render_files(&mut self, post_id: &Id, files: &[FileInfo], view: &FilesView, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let FilesView::Sealed { tip } = view {
            // The server's view: one card per encrypted blob, never an image.
            let mut col = div().flex().flex_col().gap(px(6.)).mt(px(2.));
            for f in files {
                col = col.child(self.sealed_file_card(f, tip.clone()));
            }
            return col.into_any_element();
        }
        let encrypted = *view == FilesView::Decrypted;
        // Images that are tiny (1×1 pixels, icons) or failed to load read better as a file card.
        let mut shown_as_image = |f: &FileInfo| -> bool {
            f.is_image()
                && !f.id.is_empty()
                && !(f.width > 0 && f.height > 0 && f.width < 48 && f.height < 48)
                && !matches!(self.image_path(ImageKey::FilePreview(f.id.clone()), cx), ImageState::Failed)
        };
        let flags: Vec<bool> = files.iter().map(&mut shown_as_image).collect();
        let images: Vec<&FileInfo> = files.iter().zip(&flags).filter(|(_, img)| **img).map(|(f, _)| f).collect();
        let others: Vec<&FileInfo> = files.iter().zip(&flags).filter(|(_, img)| !**img).map(|(f, _)| f).collect();
        let lightbox: Vec<LightboxImage> = images
            .iter()
            .map(|f| LightboxImage {
                key: ImageKey::File(f.id.clone()),
                preview: Some(ImageKey::FilePreview(f.id.clone())),
                name: f.name.clone(),
                width: f.width,
                height: f.height,
                file_id: Some(f.id.clone()),
                url: None,
                post_id: Some(post_id.clone()),
            })
            .collect();
        let mut col = div().flex().flex_col().gap(px(6.)).mt(px(2.));
        if !images.is_empty() {
            let single = images.len() == 1;
            let mut grid = div().flex().flex_wrap().gap(px(6.));
            for (ix, f) in images.iter().enumerate() {
                let dims = if single { fit(f.width, f.height, MAX_W, MAX_H) } else { fit(f.width, f.height, GRID_W, GRID_H) };
                let gif = f.extension.eq_ignore_ascii_case("gif") || f.mime_type == "image/gif";
                // A GIF shows the original (animated) unless it must stay still (see `gif_animates`).
                let key = if gif { ImageKey::File(f.id.clone()) } else { ImageKey::FilePreview(f.id.clone()) };
                let weak = cx.weak_entity();
                let images = lightbox.clone();
                let tip: SharedString = format!("{} · {}", f.name, time::file_size(f.size)).into();
                let mini = mini_preview(f, cx);
                grid = grid.child(self.image_tile_with(
                    format!("img-{post_id}-{ix}").into(),
                    key,
                    mini,
                    dims,
                    gif,
                    encrypted,
                    move |_, window, cx| {
                        let images = images.clone();
                        weak.update(cx, |this, cx| this.open_lightbox(images, ix, window, cx)).ok();
                    },
                    tip,
                    lightbox.get(ix).cloned(),
                    cx,
                ));
            }
            col = col.child(grid);
        }
        for f in others {
            col = col.child(self.file_card(f, encrypted, cx));
        }
        col.into_any_element()
    }

    fn file_card(&mut self, f: &FileInfo, encrypted: bool, cx: &mut Context<Self>) -> AnyElement {
        let file_id = f.id.clone();
        let status = self.downloads.get(&f.id);
        let subtitle: SharedString = match status {
            Some(Download::Running) => "Downloading…".into(),
            Some(Download::Failed(err)) => format!("Download failed · {err}").into(),
            _ => {
                let ext = if f.extension.is_empty() { String::new() } else { format!("{} · ", f.extension.to_uppercase()) };
                format!("{ext}{}", time::file_size(f.size)).into()
            }
        };
        let done = match status {
            Some(Download::Done(path)) => Some(path.clone()),
            _ => None,
        };
        let running = matches!(status, Some(Download::Running));
        let mut actions = div().flex().items_center().gap(px(2.));
        match done {
            Some(path) => {
                let (open, reveal) = (path.clone(), path.clone());
                actions = actions
                    .child(ui::icon_button(SharedString::from(format!("open-{file_id}")), Ic::External, "Open").on_click(move |_, window, cx| ui::safety::open_download(&open, window, cx)))
                    .child(ui::icon_button(SharedString::from(format!("reveal-{file_id}")), Ic::Folder, "Show in Finder").on_click(move |_, _, cx| cx.reveal_path(&reveal)));
            }
            None if !f.id.is_empty() => {
                let id = file_id.clone();
                actions = actions.child(
                    ui::icon_button(SharedString::from(format!("dl-{file_id}")), if running { Ic::Spinner } else { Ic::Download }, "Download to Downloads")
                        .on_click(cx.listener(move |this, _, _, cx| this.download(&id, cx))),
                );
            }
            None => {}
        }
        let name: SharedString = f.name.clone().into();
        file_card_shell(SharedString::from(format!("file-{}-{}", f.id, f.name)), f, name.clone(), subtitle)
            // The badge sits in the top-right corner, the actions stay centred beside it.
            .child(actions.when(encrypted, |this| this.mr(px(14.))))
            .when(encrypted, |this| this.child(div().absolute().top(px(4.)).right(px(4.)).child(lock_badge(SharedString::from(format!("file-{}-lock", f.id)), 64.))))
            .tooltip(ui::tooltip(name))
            .into_any_element()
    }

    /// An encrypted attachment as the server shows it: "Encrypted file" and the blob's size. No
    /// download (the blob is useless on its own); the tooltip says how to see it decrypted.
    fn sealed_file_card(&self, f: &FileInfo, tip: SharedString) -> AnyElement {
        let name: SharedString = if f.name.is_empty() { rustymatter_crypto::ENCRYPTED_FILE_NAME.into() } else { f.name.clone().into() };
        let subtitle: SharedString = match (f.extension.is_empty(), f.size > 0) {
            (_, false) => "".into(),
            (true, true) => time::file_size(f.size).into(),
            (false, true) => format!("{} · {}", f.extension.to_uppercase(), time::file_size(f.size)).into(),
        };
        file_card_shell(SharedString::from(format!("sealed-file-{}", f.id)), f, name, subtitle).cursor_default().tooltip(ui::tooltip(tip)).into_any_element()
    }

    pub(super) fn download(&mut self, file_id: &str, cx: &mut Context<Self>) {
        if matches!(self.downloads.get(file_id), Some(Download::Running)) {
            return;
        }
        self.downloads.insert(file_id.to_string(), Download::Running);
        let task = self.session.update(cx, |s, cx| s.download_file(file_id, None, cx));
        let id = file_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let state = match result {
                    Ok(path) => Download::Done(path),
                    Err(err) => Download::Failed(format!("{err:#}")),
                };
                this.downloads.insert(id, state);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// `![alt](url)` images of the text, shown below it.
    pub(super) fn render_inline_images(&mut self, post_id: &Id, images: &[(String, String)], _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let meta = {
            let state = &self.session.read(cx).state;
            state.post(post_id).map(|e| e.post.metadata.images.clone()).unwrap_or_default()
        };
        let lightbox: Vec<LightboxImage> = images
            .iter()
            .map(|(url, alt)| {
                let m = meta.get(url);
                LightboxImage {
                    key: ImageKey::External(url.clone()),
                    preview: None,
                    name: if alt.is_empty() { url.rsplit('/').next().unwrap_or("image").to_string() } else { alt.clone() },
                    width: m.map(|m| m.width).unwrap_or(0),
                    height: m.map(|m| m.height).unwrap_or(0),
                    file_id: None,
                    url: Some(url.clone()),
                    post_id: Some(post_id.clone()),
                }
            })
            .collect();
        let mut row = div().flex().flex_wrap().gap(px(6.));
        for (ix, (url, _)) in images.iter().enumerate() {
            let m = meta.get(url);
            let dims = fit(m.map(|m| m.width).unwrap_or(0), m.map(|m| m.height).unwrap_or(0), MAX_W, MAX_H);
            let weak = cx.weak_entity();
            let all = lightbox.clone();
            row = row.child(self.image_tile(
                format!("mdimg-{post_id}-{ix}").into(),
                ImageKey::External(url.clone()),
                dims,
                is_gif(m, url),
                move |_, window, cx| {
                    let all = all.clone();
                    weak.update(cx, |this, cx| this.open_lightbox(all, ix, window, cx)).ok();
                },
                url.clone().into(),
                lightbox.get(ix).cloned(),
                cx,
            ));
        }
        row.into_any_element()
    }

    /// Link previews, image embeds and permalink previews.
    pub(super) fn render_embeds(
        &mut self,
        post_id: &Id,
        _ix: usize,
        embeds: &[Embed],
        has_attachments: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (meta, encrypted) = {
            let state = &self.session.read(cx).state;
            let entry = state.post(post_id);
            (entry.map(|e| e.post.metadata.images.clone()).unwrap_or_default(), entry.is_some_and(|e| e.post.is_encrypted()))
        };
        // Embeds of encrypted posts are built locally from the decrypted text: never ask the
        // server (its image proxy) for them.
        let image_key = |url: &str| if encrypted { ImageKey::Direct(url.to_string()) } else { ImageKey::External(url.to_string()) };
        let mut out = Vec::new();
        for (n, embed) in embeds.iter().enumerate() {
            match embed.kind.as_str() {
                "opengraph" => out.push(self.opengraph_card(post_id, n, embed, &meta, cx)),
                "image" => {
                    let m = meta.get(&embed.url);
                    let (mut w, mut h) = (m.map(|m| m.width).unwrap_or(0), m.map(|m| m.height).unwrap_or(0));
                    if w == 0 || h == 0 {
                        // No size from the server (encrypted message): the downloaded file's.
                        if let Some((dw, dh)) = downloaded_dims(&self.session, &image_key(&embed.url), cx) {
                            (w, h) = (dw, dh);
                        }
                    }
                    let dims = fit(w, h, MAX_W, MAX_H);
                    let image = LightboxImage {
                        key: image_key(&embed.url),
                        preview: None,
                        name: embed.url.rsplit('/').next().unwrap_or("image").to_string(),
                        width: w,
                        height: h,
                        file_id: None,
                        url: Some(embed.url.clone()),
                        post_id: Some(post_id.clone()),
                    };
                    let weak = cx.weak_entity();
                    let gif = is_gif(m, &embed.url);
                    let menu = Some(image.clone());
                    let tip: SharedString = image.title().into();
                    out.push(self.image_tile(
                        format!("embimg-{post_id}-{n}").into(),
                        image_key(&embed.url),
                        dims,
                        gif,
                        move |_, window, cx| {
                            let image = image.clone();
                            weak.update(cx, |this, cx| this.open_lightbox(vec![image], 0, window, cx)).ok();
                        },
                        tip,
                        menu,
                        cx,
                    ));
                }
                "permalink" => out.push(self.permalink_card(post_id, n, embed, cx)),
                "message_attachment" if has_attachments => {}
                _ => {}
            }
        }
        out
    }

    fn opengraph_card(
        &mut self,
        post_id: &Id,
        n: usize,
        embed: &Embed,
        meta: &std::collections::HashMap<String, mm_api::models::PostImage>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let data = &embed.data;
        let title = json_str(data, "title").to_string();
        let description = markdown_view::truncate_chars(json_str(data, "description"), 280);
        let site = {
            let s = json_str(data, "site_name");
            if s.is_empty() { embed.url.split("://").nth(1).and_then(|h| h.split('/').next()).unwrap_or("").to_string() } else { s.to_string() }
        };
        let image_url = data
            .get("images")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .map(|i| {
                let s = json_str(i, "secure_url");
                if s.is_empty() { json_str(i, "url").to_string() } else { s.to_string() }
            })
            .filter(|u| !u.is_empty());
        let url = embed.url.clone();
        let collapse_id = post_id.clone();
        let thumb = image_url.as_ref().map(|u| {
            let m = meta.get(u);
            let large = m.is_some_and(|m| m.width >= 400 && m.width > m.height);
            (u.clone(), large, m.map(|m| (m.width, m.height)).unwrap_or((0, 0)), is_gif(m, u))
        });
        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(SharedString::from(site)))
            .when(!title.is_empty(), |this| {
                let open = url.clone();
                this.child(
                    div()
                        .id(SharedString::from(format!("og-title-{post_id}-{n}")))
                        .text_size(px(metrics::MESSAGE_FONT - 1.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(palette::LINK))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child(SharedString::from(title.clone()))
                        .tooltip(ui::tooltip(url.clone()))
                        .on_click(move |_, _, cx| ui::safety::open_external(&open, cx)),
                )
            })
            .when(!description.is_empty(), |this| this.child(div().text_size(px(metrics::UI_FONT)).line_height(px(18.)).text_color(color(palette::MUTED_2)).child(SharedString::from(description))));
        let mut card = div()
            .id(SharedString::from(format!("og-{post_id}-{n}")))
            .group("og")
            .relative()
            .flex()
            .gap(px(12.))
            .max_w(px(520.))
            .p(px(10.))
            .pl(px(12.))
            .rounded(px(4.))
            .border_l_2()
            .border_color(color(palette::SELECTED))
            .bg(color(palette::SIDEBAR));
        match thumb {
            Some((u, true, (w, h), gif)) => {
                let dims = fit(w, h, 480., 260.);
                let open = u.clone();
                text = text.child(div().mt(px(6.)).child(self.image_tile(
                    format!("og-img-{post_id}-{n}").into(),
                    ImageKey::External(u.clone()),
                    dims,
                    gif,
                    move |_, _, cx| ui::safety::open_external(&open, cx),
                    u.into(),
                    None,
                    cx,
                )));
                card = card.flex_col().child(text);
            }
            Some((u, false, _, gif)) => {
                card = card.child(text);
                let path = self.external_image(&u, cx);
                // A small thumbnail has no hover state of its own: it animates only with "Always".
                let still = gif && !(self.gif_active && self.display.gifs == GifMode::Always);
                card = card.child(
                    div()
                        .flex_none()
                        .size(px(72.))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .bg(color(palette::HOVER))
                        .when_some(path, |this, p| {
                            let source = if still { still_source(p) } else { ImageSource::from(p) };
                            this.child(img(source).size(px(72.)).object_fit(ObjectFit::Cover))
                        }),
                );
            }
            None => card = card.child(text),
        }
        card.child(
            div()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .invisible()
                .group_hover("og", |s| s.visible())
                .child(ui::icon_button(SharedString::from(format!("og-x-{post_id}-{n}")), Ic::Close, "Hide preview").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.collapsed_previews.insert(collapse_id.clone());
                        cx.notify();
                    },
                ))),
        )
        .into_any_element()
    }

    fn permalink_card(&mut self, post_id: &Id, n: usize, embed: &Embed, cx: &mut Context<Self>) -> AnyElement {
        let data = &embed.data;
        let target_id = json_str(data, "post_id").to_string();
        let channel_id = json_str(data, "channel_id").to_string();
        let (author_id, author, text, at, channel) = {
            let state = &self.session.read(cx).state;
            let embedded = data.get("post");
            let author_id = embedded.map(|p| json_str(p, "user_id").to_string()).unwrap_or_default();
            let text = embedded.map(|p| json_str(p, "message").to_string()).or_else(|| state.post(&target_id).map(|e| e.text().to_string())).unwrap_or_default();
            let at = embedded.and_then(|p| p.get("create_at")).and_then(Value::as_i64).unwrap_or(0);
            let channel = {
                let n = json_str(data, "channel_display_name");
                if n.is_empty() { state.channel_name(&channel_id) } else { n.to_string() }
            };
            (author_id.clone(), state.display_name(&author_id), text, at, channel)
        };
        let avatar = ui::avatar(&self.session, &author_id, px(20.), false, cx);
        let (cid, pid) = (channel_id.clone(), target_id.clone());
        div()
            .id(SharedString::from(format!("pl-{post_id}-{n}")))
            .flex()
            .flex_col()
            .gap(px(4.))
            .max_w(px(520.))
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::SIDEBAR))
            .cursor_pointer()
            .hover(|s| s.border_color(color(palette::SELECTED)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(metrics::UI_FONT - 1.))
                    .child(avatar)
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(SharedString::from(author)))
                    .when(at > 0, |this| this.child(div().text_color(color(palette::MUTED)).child(SharedString::from(time::short(at)))))
                    .child(div().flex_1())
                    .child(div().text_color(color(palette::MUTED)).child(SharedString::from(format!("in {channel}")))),
            )
            .child(div().text_size(px(metrics::UI_FONT)).text_color(color(palette::MUTED_2)).child(SharedString::from(markdown_view::plain_preview(&text, 300))))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(super::ConversationEvent::OpenPermalink { channel_id: cid.clone(), post_id: pid.clone() });
            }))
            .into_any_element()
    }

    /// `props.attachments` (bots, integrations).
    pub(super) fn render_slack_attachments(&mut self, post_id: &Id, ix: usize, attachments: &Value, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(list) = attachments.as_array() else { return Vec::new() };
        let mut out = Vec::new();
        for (n, a) in list.iter().enumerate().take(20) {
            let bar = parse_color(json_str(a, "color")).unwrap_or(color(palette::SELECTED));
            let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(4.));
            let pretext = json_str(a, "pretext");
            let author = json_str(a, "author_name");
            let title = json_str(a, "title");
            let title_link = json_str(a, "title_link").to_string();
            let text = json_str(a, "text");
            let footer = json_str(a, "footer");
            let image_url = json_str(a, "image_url").to_string();
            let thumb_url = json_str(a, "thumb_url").to_string();
            if !author.is_empty() {
                let icon_url = json_str(a, "author_icon").to_string();
                let path = (!icon_url.is_empty()).then(|| self.external_image(&icon_url, cx)).flatten();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(metrics::UI_FONT - 1.))
                        .text_color(color(palette::MUTED_2))
                        .when_some(path, |this, p| this.child(img(p).size(px(16.)).rounded_full()))
                        .child(SharedString::from(author.to_string())),
                );
            }
            if !title.is_empty() {
                let link = title_link.clone();
                body = body.child(
                    div()
                        .id(SharedString::from(format!("att-title-{post_id}-{n}")))
                        .text_size(px(metrics::MESSAGE_FONT - 1.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if link.is_empty() { color(palette::TEXT) } else { color(palette::LINK) })
                        .when(!link.is_empty(), |this| {
                            let open = link.clone();
                            this.cursor_pointer().hover(|s| s.underline()).tooltip(ui::tooltip(link.clone())).on_click(move |_, _, cx| ui::safety::open_external(&open, cx))
                        })
                        .child(SharedString::from(title.to_string())),
                );
            }
            if !text.is_empty() {
                body = body.child(self.attachment_markdown(post_id, &format!("att{n}"), text, ix, cx));
            }
            if let Some(fields) = a.get("fields").and_then(Value::as_array).filter(|f| !f.is_empty()) {
                let mut grid = div().flex().flex_wrap().gap_y(px(6.));
                for (fi, field) in fields.iter().enumerate() {
                    let short = field.get("short").and_then(Value::as_bool).unwrap_or(false);
                    let value = match field.get("value") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) if !other.is_null() => other.to_string(),
                        _ => String::new(),
                    };
                    grid = grid.child(
                        div()
                            .when(short, |this| this.w(relative(0.5)))
                            .when(!short, |this| this.w_full())
                            .pr(px(12.))
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(metrics::UI_FONT - 1.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child(SharedString::from(json_str(field, "title").to_string())))
                            .child(self.attachment_markdown(post_id, &format!("att{n}f{fi}"), &value, ix, cx)),
                    );
                }
                body = body.child(grid);
            }
            if !image_url.is_empty() {
                let open = image_url.clone();
                body = body.child(self.image_tile(
                    format!("att-img-{post_id}-{n}").into(),
                    ImageKey::External(image_url.clone()),
                    (MAX_W, 220.),
                    is_gif(None, &image_url),
                    move |_, _, cx| ui::safety::open_external(&open, cx),
                    image_url.clone().into(),
                    None,
                    cx,
                ));
            }
            if let Some(actions) = a.get("actions").and_then(Value::as_array).filter(|x| !x.is_empty()) {
                let mut row = div().flex().flex_wrap().gap(px(6.));
                for (ai, action) in actions.iter().enumerate() {
                    let action_id = json_str(action, "id").to_string();
                    let label = json_str(action, "name").to_string();
                    let is_button = json_str(action, "type") != "select";
                    let pid = post_id.clone();
                    let enabled = is_button && !action_id.is_empty();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("att-act-{post_id}-{n}-{ai}")))
                            .px(px(10.))
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(color(palette::BORDER))
                            .text_size(px(metrics::UI_FONT - 1.))
                            .when(enabled, |this| {
                                this.cursor_pointer()
                                    .text_color(color(palette::TEXT))
                                    .hover(|s| s.bg(color(palette::HOVER)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.session.update(cx, |s, cx| s.do_post_action(&pid, &action_id, cx));
                                    }))
                            })
                            .when(!enabled, |this| this.text_color(color(palette::PLACEHOLDER)).tooltip(ui::tooltip("Not supported in Rustymatter")))
                            .child(SharedString::from(label)),
                    );
                }
                body = body.child(row);
            }
            if !footer.is_empty() {
                body = body.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(SharedString::from(footer.to_string())));
            }
            let thumb = (!thumb_url.is_empty()).then(|| self.external_image(&thumb_url, cx)).flatten();
            let card = div()
                .flex()
                .gap(px(10.))
                .max_w(px(560.))
                .p(px(10.))
                .pl(px(12.))
                .rounded(px(4.))
                .border_l(px(3.))
                .border_color(bar)
                .bg(color(palette::SIDEBAR))
                .child(body)
                .when_some(thumb, |this, p| this.child(img(p).size(px(64.)).rounded(px(4.)).object_fit(ObjectFit::Cover)));
            if !pretext.is_empty() {
                out.push(self.attachment_markdown(post_id, &format!("pre{n}"), pretext, ix, cx));
            }
            out.push(card.into_any_element());
        }
        out
    }

    fn attachment_markdown(&mut self, post_id: &Id, part: &str, text: &str, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("{post_id}#{part}");
        let doc = markdown_view::rendered_text(&self.session, &key, text, cx);
        let r = MdRender { id: format!("{}-{}", self.seed, key).into(), ..self.md_render(post_id, ix) };
        markdown_view::render(&doc, &r, None, cx).text_size(px(metrics::UI_FONT)).line_height(px(18.)).into_any_element()
    }
}

/// `#rrggbb`, `#rgb`, or Slack's named colors.
fn parse_color(s: &str) -> Option<Hsla> {
    let s = s.trim();
    let named = match s {
        "good" => Some(palette::SUCCESS),
        "warning" => Some(palette::WARNING),
        "danger" => Some(palette::DANGER),
        _ => None,
    };
    if let Some(c) = named {
        return Some(color(c));
    }
    let hex = s.strip_prefix('#')?;
    let value = match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok()?,
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            (r * 17) << 16 | (g * 17) << 8 | (b * 17)
        }
        _ => return None,
    };
    Some(color(value))
}

#[cfg(test)]
mod tests {
    use super::{GifMode, fit, first_frame, gif_animates, is_gif};
    use gpui::RenderImage;

    #[test]
    fn gif_setting_decides_animation() {
        for hovered in [false, true] {
            assert_eq!(gif_animates(GifMode::Always, true, hovered), true);
            assert_eq!(gif_animates(GifMode::Never, true, hovered), false);
            assert_eq!(gif_animates(GifMode::Hover, true, hovered), hovered);
            for mode in [GifMode::Always, GifMode::Hover, GifMode::Never] {
                assert!(!gif_animates(mode, false, hovered), "inactive window never animates");
            }
        }
    }

    #[test]
    fn gifs_are_recognised() {
        let meta = |frames| mm_api::models::PostImage { frame_count: frames, ..Default::default() };
        assert!(is_gif(Some(&meta(12)), "https://x/a.png"));
        assert!(!is_gif(Some(&meta(1)), "https://x/a.gif"));
        assert!(is_gif(None, "https://media.giphy.com/media/x/giphy.GIF?cid=1#f"));
        assert!(!is_gif(None, "https://x/gif.png"));
    }

    #[test]
    fn still_is_the_first_frame_only() {
        let frame = |v: u8| image::Frame::new(image::RgbaImage::from_pixel(3, 2, image::Rgba([v, v, v, 255])));
        let gif = RenderImage::new(vec![frame(10), frame(200), frame(90)]);
        let still = first_frame(&gif).expect("a multi-frame image has a still");
        assert_eq!(still.frame_count(), 1);
        assert_eq!(still.size(0), gif.size(0));
        assert_eq!(still.as_bytes(0), gif.as_bytes(0));
        assert!(first_frame(&RenderImage::new(vec![frame(1)])).is_none(), "a still image is used as is");
    }

    #[test]
    fn fits_images() {
        assert_eq!(fit(800, 600, 400., 300.), (400., 300.));
        assert_eq!(fit(100, 50, 400., 300.), (100., 50.));
        assert_eq!(fit(1000, 100, 400., 300.), (400., 40.));
        assert_eq!(fit(0, 0, 400., 300.), (240., 160.));
    }
}
