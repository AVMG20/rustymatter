//! Sign in through the server's own login page, so every method the web app offers works,
//! including ones that never redirect back to an app URL (e.g. the `mattermost-oidc` plugin's
//! "Log in with …" button). The page opens in a webview window and the session token is read
//! from its `MMAUTHTOKEN` cookie.
//!
//! The webview exists only while that window is open: it is created when the window opens and
//! dropped (with its web content process) when it closes. Its cookie store is private
//! (incognito) and never written to disk. macOS and Windows only; elsewhere the login page opens
//! in the browser and the token is pasted (see `login.rs`).

/// Host part of `https://host[:port][/…]`.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.starts_with('[') { authority.split(']').next().map_or(authority, |h| h.trim_start_matches('[')) } else { authority.split(':').next().unwrap_or(authority) }
}

/// Does a cookie set for `domain` (leading dot allowed) belong to `host`?
fn cookie_matches_host(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('.');
    !domain.is_empty() && (host.eq_ignore_ascii_case(domain) || host.to_ascii_lowercase().ends_with(&format!(".{}", domain.to_ascii_lowercase())))
}

/// Whether this platform can show the login page in a webview window.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use imp::open;

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod imp {
    use std::rc::{Rc, Weak};
    use std::time::Duration;

    use gpui::*;
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{NewWindowResponse, Rect, WebView, WebViewBuilder};

    use super::{cookie_matches_host, host_of};
    use crate::session::SecretToken;
    use crate::theme::{color, palette};

    type OnToken = Box<dyn FnOnce(SecretToken, &mut App)>;
    type OnClosed = Box<dyn FnOnce(&mut App)>;

    /// Opens `start_url` (a page on `server`) in a webview window. `on_token` runs once the
    /// server has set the session cookie (the window then closes); `on_closed` runs instead when
    /// the window is closed first. Resolves to the window.
    pub fn open(
        server: &str,
        start_url: &str,
        title: &str,
        on_token: impl FnOnce(SecretToken, &mut App) + 'static,
        on_closed: impl FnOnce(&mut App) + 'static,
        cx: &mut App,
    ) -> Task<anyhow::Result<AnyWindowHandle>> {
        let bounds = Bounds::centered(None, size(px(520.), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(360.), px(420.))),
            titlebar: Some(TitlebarOptions { title: Some(SharedString::from(title.to_owned())), appears_transparent: false, traffic_light_position: None }),
            app_id: Some("rustymatter".into()),
            ..Default::default()
        };
        let (server, start_url) = (server.to_owned(), start_url.to_owned());
        let task = cx.open_window(options, move |window, cx| {
            cx.new(|cx| WebLoginWindow::new(&server, &start_url, Box::new(on_token), Box::new(on_closed), window, cx))
        });
        cx.spawn(async move |_| Ok(task.await?.into()))
    }

    struct WebLoginWindow {
        webview: Option<Rc<WebView>>,
        /// Windows: keeps the WebView2 environment (data folder) alive with the webview.
        #[cfg(target_os = "windows")]
        _context: wry::WebContext,
        on_token: Option<OnToken>,
        on_closed: Option<OnClosed>,
        error: Option<SharedString>,
        last_size: Option<Size<Pixels>>,
        _poll: Option<Task<()>>,
        _release: Option<Subscription>,
    }

    impl WebLoginWindow {
        fn new(server: &str, start_url: &str, on_token: OnToken, on_closed: OnClosed, window: &mut Window, cx: &mut Context<Self>) -> Self {
            #[cfg(target_os = "windows")]
            let mut context = wry::WebContext::new(dirs::data_local_dir().map(|d| d.join("Rustymatter").join("WebView2")));
            let (links_tx, links_rx) = async_channel::unbounded::<String>();
            let viewport = window.viewport_size();
            #[cfg(target_os = "windows")]
            let builder = WebViewBuilder::new_with_web_context(&mut context);
            #[cfg(not(target_os = "windows"))]
            let builder = WebViewBuilder::new();
            let builder = builder
                .with_url(start_url)
                .with_incognito(true)
                .with_focused(true)
                .with_bounds(rect(viewport))
                // Pages opened in a new window (help links, …) go to the browser instead.
                .with_new_window_req_handler(move |url, _| {
                    links_tx.send_blocking(url).ok();
                    NewWindowResponse::Deny
                });
            // The Mattermost web app checks the browser; a bare WKWebView agent lacks the Safari part.
            #[cfg(target_os = "macos")]
            let builder = builder.with_user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15");

            let built = builder.build_as_child(window);
            let mut this = WebLoginWindow {
                webview: None,
                #[cfg(target_os = "windows")]
                _context: context,
                on_token: Some(on_token),
                on_closed: Some(on_closed),
                error: None,
                last_size: Some(viewport),
                _poll: None,
                _release: None,
            };
            match built {
                Ok(webview) => {
                    let webview = Rc::new(webview);
                    this._poll = Some(Self::poll(Rc::downgrade(&webview), host_of(server).to_owned(), links_rx, window, cx));
                    this.webview = Some(webview);
                }
                Err(e) => {
                    log::warn!("web login: couldn't create the webview: {e}");
                    this.error = Some(
                        if cfg!(target_os = "windows") {
                            "Couldn't open the login page. Signing in this way needs the Microsoft Edge WebView2 Runtime."
                        } else {
                            "Couldn't open the login page."
                        }
                        .into(),
                    );
                }
            }
            this._release = Some(cx.on_release(|this: &mut Self, cx| {
                // Drop the webview with the window, then tell the login view it was closed.
                this.webview = None;
                if let Some(on_closed) = this.on_closed.take() {
                    cx.defer(on_closed);
                }
            }));
            this
        }

        /// Checks the cookie store until the server has signed the page in. The webview is only
        /// borrowed between ticks (wry's cookie read runs the platform event loop briefly, so no
        /// GPUI state may be borrowed while it does).
        fn poll(webview: Weak<WebView>, host: String, links: async_channel::Receiver<String>, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(600)).await;
                    while let Ok(url) = links.try_recv() {
                        cx.update(|_, cx| cx.open_url(&url)).ok();
                    }
                    let Some(wv) = webview.upgrade() else { return };
                    let token = wv.cookies().ok().and_then(|cookies| {
                        cookies.into_iter().find_map(|c| {
                            (c.name() == "MMAUTHTOKEN" && !c.value().is_empty() && c.domain().is_none_or(|d| cookie_matches_host(d, &host))).then(|| c.value().to_owned())
                        })
                    });
                    drop(wv);
                    if let Some(token) = token {
                        this.update_in(cx, |this, window, cx| {
                            this.on_closed = None;
                            this.webview = None;
                            if let Some(on_token) = this.on_token.take() {
                                on_token(SecretToken::new(token), cx);
                            }
                            window.remove_window();
                        })
                        .ok();
                        return;
                    }
                }
            })
        }
    }

    fn rect(size: Size<Pixels>) -> Rect {
        Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(f32::from(size.width) as f64, f32::from(size.height) as f64).into(),
        }
    }

    impl Render for WebLoginWindow {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let viewport = window.viewport_size();
            if self.last_size != Some(viewport) {
                self.last_size = Some(viewport);
                if let Some(wv) = &self.webview {
                    wv.set_bounds(rect(viewport)).ok();
                }
            }
            div()
                .size_full()
                .bg(color(palette::BG))
                .text_color(color(palette::TEXT))
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .children(self.error.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_cookie_domains() {
        assert_eq!(host_of("https://chat.example.com"), "chat.example.com");
        assert_eq!(host_of("http://127.0.0.1:8065/x"), "127.0.0.1");
        assert_eq!(host_of("http://[::1]:8065"), "::1");
        assert!(cookie_matches_host("chat.example.com", "chat.example.com"));
        assert!(cookie_matches_host(".example.com", "chat.example.com"));
        assert!(!cookie_matches_host("other.com", "chat.example.com"));
        assert!(!cookie_matches_host("ample.com", "chat.example.com"));
    }
}
