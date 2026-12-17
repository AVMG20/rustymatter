//! GIF picker (`/gif <query>` and the GIF button): Giphy search/trending with the server's
//! `GiphySdkKey`, masonry grid of animated previews, keyboard navigation. Picking sends the GIF
//! URL as a normal post (the server turns it into an image embed).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use serde::Deserialize;
use std::time::Duration;

use super::*;
use crate::session::{ImageKey, ImageState, Session, SessionEvent};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon};

const WIDTH: f32 = 440.;
const HEIGHT: f32 = 460.;
const COL_W: f32 = 204.;
const DEBOUNCE: Duration = Duration::from_millis(350);
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct GifPicked {
    /// URL to post (Giphy page-independent original GIF).
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GifPickerClosed;

#[derive(Clone, Debug)]
struct Gif {
    title: String,
    preview: String,
    url: String,
    width: f32,
    height: f32,
}

#[derive(Deserialize)]
struct GiphyResponse {
    #[serde(default)]
    data: Vec<GiphyItem>,
}

#[derive(Deserialize)]
struct GiphyItem {
    #[serde(default)]
    title: String,
    images: GiphyImages,
}

#[derive(Deserialize)]
struct GiphyImages {
    fixed_width_downsampled: Option<GiphyImage>,
    fixed_width: Option<GiphyImage>,
    original: Option<GiphyImage>,
}

#[derive(Deserialize, Clone)]
struct GiphyImage {
    #[serde(default)]
    url: String,
    #[serde(default)]
    width: String,
    #[serde(default)]
    height: String,
}

fn parse(body: GiphyResponse) -> Vec<Gif> {
    body.data
        .into_iter()
        .filter_map(|item| {
            let preview = item.images.fixed_width_downsampled.clone().or(item.images.fixed_width.clone())?;
            let original = item.images.original.or(item.images.fixed_width)?;
            let (w, h) = (preview.width.parse::<f32>().unwrap_or(200.), preview.height.parse::<f32>().unwrap_or(150.));
            Some(Gif { title: item.title, preview: preview.url, url: original.url, width: w.max(1.), height: h.max(1.) })
        })
        .filter(|g| g.url.starts_with("https://"))
        .collect()
}

enum Status {
    Disabled,
    Loading,
    Ready,
    Failed(String),
}

pub struct GifPicker {
    session: Entity<Session>,
    query: Entity<InputState>,
    key: Option<String>,
    gifs: Vec<Gif>,
    status: Status,
    selected: usize,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<GifPicked> for GifPicker {}
impl EventEmitter<GifPickerClosed> for GifPicker {}

impl Focusable for GifPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl GifPicker {
    pub fn new(session: Entity<Session>, initial: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search GIFs").default_value(initial.to_string()));
        let config = session.read(cx).state.config().clone();
        let enabled = config.get("EnableGifPicker").eq_ignore_ascii_case("true");
        let key = Some(config.get("GiphySdkKey").to_string()).filter(|k| enabled && !k.is_empty());
        let subs = vec![
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.search(true, cx);
                }
            }),
            cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
                if let SessionEvent::Image(ImageKey::External(_)) = event {
                    cx.notify();
                }
            }),
        ];
        let mut this = Self {
            session,
            query,
            status: if key.is_some() { Status::Loading } else { Status::Disabled },
            key,
            gifs: Vec::new(),
            selected: 0,
            task: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        this.search(false, cx);
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.query.update(cx, |q, cx| q.focus(window, cx));
    }

    fn search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let Some(key) = self.key.clone() else { return };
        let q = self.query.read(cx).value().trim().to_string();
        self.status = Status::Loading;
        self.task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(DEBOUNCE).await;
            }
            let result = cx
                .background_spawn(async move {
                    let mut req = if q.is_empty() {
                        ureq::get("https://api.giphy.com/v1/gifs/trending").query("api_key", &key).query("limit", "30").query("rating", "g")
                    } else {
                        ureq::get("https://api.giphy.com/v1/gifs/search")
                            .query("api_key", &key)
                            .query("q", &q)
                            .query("limit", "30")
                            .query("rating", "g")
                    }
                    .config()
                    .timeout_global(Some(TIMEOUT))
                    .build()
                    .call()
                    .map_err(|e| match e {
                        ureq::Error::Timeout(_) => "Giphy didn't answer in time.".to_string(),
                        ureq::Error::StatusCode(401 | 403) => "Giphy rejected this server's GIF key.".to_string(),
                        e => e.to_string(),
                    })?;
                    req.body_mut().read_json::<GiphyResponse>().map(parse).map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(gifs) => {
                        this.gifs = gifs;
                        this.status = Status::Ready;
                    }
                    Err(err) => this.status = Status::Failed(err),
                }
                this.selected = 0;
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(g) = self.gifs.get(ix) {
            cx.emit(GifPicked { url: g.url.clone() });
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.gifs.is_empty() {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, self.gifs.len() as isize - 1) as usize;
        cx.notify();
    }

    fn tile(&self, ix: usize, g: &Gif, cx: &mut Context<Self>) -> AnyElement {
        let h = COL_W * g.height / g.width;
        let key = ImageKey::External(g.preview.clone());
        let state = match self.session.read(cx).image_cached(&key) {
            ImageState::Loading => self.session.update(cx, |s, cx| s.image(key, cx)),
            other => other,
        };
        let selected = ix == self.selected;
        div()
            .id(("gif", ix))
            .w(px(COL_W))
            .h(px(h))
            .rounded(px(6.))
            .overflow_hidden()
            .cursor_pointer()
            .bg(color(palette::HOVER))
            .border_2()
            .border_color(if selected { color(palette::ACCENT) } else { gpui::transparent_black() })
            .when_some(match state {
                ImageState::Ready(path) => Some(path),
                _ => None,
            }, |d, path| d.child(img(path).object_fit(ObjectFit::Cover).id("gif").w(px(COL_W)).h(px(h))))
            .tooltip(ui::tooltip(if g.title.is_empty() { "GIF".to_string() } else { g.title.clone() }))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
            .into_any_element()
    }
}

impl Render for GifPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match &self.status {
            Status::Disabled => ui::empty_state(Ic::Image, "GIF search is disabled on this server", "An admin can enable the GIF picker (Giphy) in the System Console.").into_any_element(),
            Status::Failed(err) => ui::empty_state(Ic::Warning, "Couldn't load GIFs", err.clone()).into_any_element(),
            Status::Loading if self.gifs.is_empty() => div().size_full().flex().items_center().justify_center().text_color(color(palette::MUTED)).child("Loading…").into_any_element(),
            _ if self.gifs.is_empty() => ui::empty_state(Ic::Search, "No GIFs found", "Try another word.").into_any_element(),
            _ => {
                // Masonry: each GIF goes to the shorter column.
                let gifs = self.gifs.clone();
                let mut cols: [(f32, Vec<AnyElement>); 2] = [(0., Vec::new()), (0., Vec::new())];
                for (ix, g) in gifs.iter().enumerate() {
                    let c = if cols[0].0 <= cols[1].0 { 0 } else { 1 };
                    cols[c].0 += COL_W * g.height / g.width + 8.;
                    let tile = self.tile(ix, g, cx);
                    cols[c].1.push(tile);
                }
                let [(_, a), (_, b)] = cols;
                div()
                    .flex()
                    .gap(px(8.))
                    .p(px(8.))
                    .child(div().flex().flex_col().gap(px(8.)).children(a))
                    .child(div().flex().flex_col().gap(px(8.)).children(b))
                    .into_any_element()
            }
        };
        div()
            .key_context("GifPicker")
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
            .on_action(cx.listener(|this, _: &PickerLeft, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &PickerRight, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PickerUp, _, cx| this.step(-2, cx)))
            .on_action(cx.listener(|this, _: &PickerDown, _, cx| this.step(2, cx)))
            .on_action(cx.listener(|this, _: &PickerConfirm, _, cx| {
                let ix = this.selected;
                this.pick(ix, cx)
            }))
            .on_action(cx.listener(|_, _: &PickerClose, _, cx| cx.emit(GifPickerClosed)))
            .child(
                div().p(px(8.)).flex().items_center().gap(px(8.)).child(
                    div().flex_1().child(Input::new(&self.query).small().prefix(icon(Ic::Search).with_size(px(14.)).text_color(color(palette::MUTED)))),
                ),
            )
            .child(div().id("gif-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).child(body))
            .child(
                div()
                    .h(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .px(px(10.))
                    .border_t_1()
                    .border_color(color(palette::BORDER))
                    .text_size(px(metrics::SMALL_FONT - 1.))
                    .text_color(color(palette::PLACEHOLDER))
                    .child("Powered by GIPHY"),
            )
    }
}
