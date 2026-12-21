//! Sign in / add a server (DESIGN.md §5.1).
//!
//! `LoginView::new(window, cx)` (or `LoginView::for_server(url, ..)` to sign in again) emits
//! [`LoginEvent::Connected`] with the new `Session`, or [`LoginEvent::Cancelled`].
//!
//! Steps: server address → ping + client config (site name, sign-in methods) → password (+ MFA
//! code when the server asks), personal access token, SSO in the browser (`mmauth://callback`,
//! with a paste-token fallback).
//! SSO callbacks arrive through [`handle_open_url`], which the app's `on_open_urls` calls.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};
use mm_api::ApiError;

use crate::session::{ClientConfig, SecretToken, Session, Sessions};
use crate::theme::{color, metrics, palette};
use crate::ui::{Ic, icon};

pub enum LoginEvent {
    Connected(Entity<Session>),
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sso {
    Gitlab,
    Google,
    Office365,
    OpenId,
    Saml,
}

impl Sso {
    fn label(self) -> &'static str {
        match self {
            Sso::Gitlab => "GitLab",
            Sso::Google => "Google",
            Sso::Office365 => "Microsoft",
            Sso::OpenId => "OpenID",
            Sso::Saml => "SAML",
        }
    }
    fn url(self, server: &str) -> String {
        let redirect = "mmauth%3A%2F%2Fcallback";
        match self {
            Sso::Saml => format!("{server}/login/sso/saml?action=mobile&redirect_to={redirect}"),
            Sso::Gitlab => format!("{server}/oauth/gitlab/mobile_login?redirect_to={redirect}"),
            Sso::Google => format!("{server}/oauth/google/mobile_login?redirect_to={redirect}"),
            Sso::Office365 => format!("{server}/oauth/office365/mobile_login?redirect_to={redirect}"),
            Sso::OpenId => format!("{server}/oauth/openid/mobile_login?redirect_to={redirect}"),
        }
    }
    fn enabled(config: &ClientConfig) -> Vec<Sso> {
        let mut out = Vec::new();
        if config.enable_gitlab() {
            out.push(Sso::Gitlab);
        }
        if config.enable_google() {
            out.push(Sso::Google);
        }
        if config.enable_office365() {
            out.push(Sso::Office365);
        }
        if config.enable_openid() {
            out.push(Sso::OpenId);
        }
        if config.enable_saml() {
            out.push(Sso::Saml);
        }
        out
    }
}

#[derive(Clone, PartialEq)]
enum Step {
    /// Typing the server address.
    Server,
    /// Server found: choose how to sign in.
    Methods,
    /// Password accepted, the server wants the MFA code.
    Mfa,
    /// Personal access token.
    Token,
    /// Waiting for the browser to come back with `mmauth://callback`.
    Sso(&'static str),
    /// Signing in on the server's web login page (webview window, or the browser + pasted token
    /// where there is no webview).
    Web,
}

pub struct LoginView {
    step: Step,
    server_input: Entity<InputState>,
    login_input: Entity<InputState>,
    password_input: Entity<InputState>,
    mfa_input: Entity<InputState>,
    token_input: Entity<InputState>,
    /// Normalized URL and config of the probed server.
    server: Option<(String, ClientConfig)>,
    /// The open web login window.
    web_window: Option<AnyWindowHandle>,
    busy: bool,
    error: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<LoginEvent> for LoginView {}

/// The login view waiting for an SSO callback (at most one at a time).
struct PendingSso(WeakEntity<LoginView>);
impl Global for PendingSso {}

/// Feeds a URL the app was opened with (`cx.on_open_urls`). Returns `true` when it was an SSO
/// callback for a waiting login view.
pub fn handle_open_url(url: &str, cx: &mut App) -> bool {
    if !url.starts_with("mmauth://") {
        return false;
    }
    let Some(view) = cx.try_global::<PendingSso>().and_then(|p| p.0.upgrade()) else { return false };
    let token = query_param(url, "MMAUTHTOKEN").or_else(|| query_param(url, "token"));
    view.update(cx, |this, cx| match token {
        Some(token) if !token.is_empty() => this.finish_with_token(SecretToken::new(token), cx),
        _ => {
            this.error = Some("The browser came back without a sign-in token. Paste the token instead.".into());
            cx.notify();
        }
    });
    true
}

fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A session for this server exists and is not signed out (adding it again would duplicate it).
fn signed_in_to(url: &str, cx: &App) -> bool {
    let url = url.trim_end_matches('/');
    cx.try_global::<Sessions>().is_some_and(|s| {
        s.list.iter().any(|e| {
            let st = &e.read(cx).state;
            st.server.url.trim_end_matches('/') == url && !matches!(st.connection, crate::session::Connection::AuthExpired)
        })
    })
}

fn error_text(e: &anyhow::Error) -> String {
    match e.downcast_ref::<ApiError>() {
        Some(ApiError::Auth { .. }) => "Wrong login or password.".into(),
        Some(api) => api.to_string(),
        None => format!("{e:#}"),
    }
}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(None, window, cx)
    }

    /// Sign in again to a known server (session expired): starts at the sign-in methods.
    pub fn for_server(url: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::build(Some(url), window, cx);
        this.probe(window, cx);
        this
    }

    fn build(url: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &str, masked: bool, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_owned();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(masked))
        };
        let server_input = input("chat.example.com", false, window, cx);
        if let Some(url) = url {
            server_input.update(cx, |i, cx| i.set_value(url.to_owned(), window, cx));
        }
        let login_input = input("Email or username", false, window, cx);
        let password_input = input("Password", true, window, cx);
        let mfa_input = input("6-digit code", false, window, cx);
        let token_input = input("Token", true, window, cx);

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&server_input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => this.probe(window, cx),
            InputEvent::Change => {
                if this.step != Step::Server {
                    this.step = Step::Server;
                    this.server = None;
                }
                this.error = None;
                cx.notify();
            }
            _ => {}
        }));
        for field in [&login_input, &password_input] {
            subs.push(cx.subscribe_in(field, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.sign_in(window, cx);
                }
            }));
        }
        subs.push(cx.subscribe_in(&mfa_input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.sign_in(window, cx);
            }
        }));
        subs.push(cx.subscribe_in(&token_input, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.use_token(cx);
            }
        }));
        server_input.update(cx, |i, cx| i.focus(window, cx));
        LoginView {
            step: Step::Server,
            server_input,
            login_input,
            password_input,
            mfa_input,
            token_input,
            server: None,
            web_window: None,
            busy: false,
            error: None,
            _subs: subs,
        }
    }

    fn url(&self) -> Option<&str> {
        self.server.as_ref().map(|(url, _)| url.as_str())
    }

    fn probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.server_input.read(cx).value().to_string();
        if typed.trim().is_empty() || self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let task = Session::probe(&typed, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok((url, _)) if signed_in_to(&url, cx) => {
                        let host = url.split("://").nth(1).unwrap_or(&url).to_owned();
                        this.error = Some(format!("You're already signed in to {host}. To use another account there, sign out of it in Settings ▸ Accounts first.").into());
                    }
                    Ok((url, config)) => {
                        this.server = Some((url, config));
                        this.step = Step::Methods;
                        this.login_input.update(cx, |i, cx| i.focus(window, cx));
                    }
                    Err(e) => this.error = Some(format!("Couldn't reach that server: {}", error_text(&e)).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.url().map(str::to_owned) else { return };
        if self.busy {
            return;
        }
        let login = self.login_input.read(cx).value().trim().to_string();
        let password = self.password_input.read(cx).value().to_string();
        let mfa = if self.step == Step::Mfa { self.mfa_input.read(cx).value().trim().to_string() } else { String::new() };
        if login.is_empty() || password.is_empty() {
            self.error = Some("Enter your login and password.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        let task = Session::login(&url, &login, &password, &mfa, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(session) => this.connected(session, cx),
                    Err(e) if e.downcast_ref::<ApiError>().is_some_and(|a| a.needs_mfa()) && this.step != Step::Mfa => {
                        this.step = Step::Mfa;
                        this.mfa_input.update(cx, |i, cx| i.focus(window, cx));
                    }
                    Err(e) => {
                        this.error = Some(if this.step == Step::Mfa && e.downcast_ref::<ApiError>().is_some_and(|a| a.needs_mfa()) {
                            "That code didn't work. Enter the current code from your authenticator app.".into()
                        } else {
                            error_text(&e).into()
                        })
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn use_token(&mut self, cx: &mut Context<Self>) {
        let token = self.token_input.read(cx).value().trim().to_string();
        if token.is_empty() {
            self.error = Some("Paste a token first.".into());
            cx.notify();
            return;
        }
        self.finish_with_token(SecretToken::new(token), cx);
    }

    fn finish_with_token(&mut self, token: SecretToken, cx: &mut Context<Self>) {
        let Some(url) = self.url().map(str::to_owned) else { return };
        self.busy = true;
        self.error = None;
        let task = Session::with_token(&url, token, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(session) => this.connected(session, cx),
                    Err(e) => this.error = Some(format!("That token didn't work: {}", error_text(&e)).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn start_sso(&mut self, sso: Sso, cx: &mut Context<Self>) {
        let Some(url) = self.url() else { return };
        cx.open_url(&sso.url(url));
        self.step = Step::Sso(sso.label());
        self.error = None;
        cx.set_global(PendingSso(cx.entity().downgrade()));
        cx.notify();
    }

    /// Signs in on a page of the server's web login (`start_url`): in a webview window, or in the
    /// browser with a pasted token where there is no webview.
    fn start_web(&mut self, start_url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.url().map(str::to_owned) else { return };
        self.close_web_window(cx);
        self.error = None;
        self.step = Step::Web;
        if !crate::web_login::SUPPORTED {
            cx.open_url(&start_url);
            self.token_input.update(cx, |i, cx| i.focus(window, cx));
            cx.notify();
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let (done, closed) = (cx.entity().downgrade(), cx.entity().downgrade());
            let host = url.split("://").nth(1).unwrap_or(&url).to_owned();
            let opening = crate::web_login::open(
                &url,
                &start_url,
                &format!("Sign in to {host}"),
                move |token, cx| {
                    done.update(cx, |this, cx| {
                        this.web_window = None;
                        this.finish_with_token(token, cx);
                    })
                    .ok();
                },
                move |cx| {
                    closed
                        .update(cx, |this, cx| {
                            this.web_window = None;
                            if this.step == Step::Web && !this.busy {
                                this.step = Step::Methods;
                                cx.notify();
                            }
                        })
                        .ok();
                },
                cx,
            );
            cx.spawn(async move |this, cx| {
                let result = opening.await;
                this.update(cx, |this, cx| {
                    match result {
                        Ok(handle) if this.step == Step::Web => this.web_window = Some(handle),
                        // Left the step while the window was opening.
                        Ok(handle) => {
                            handle.update(cx, |_, window, _| window.remove_window()).ok();
                        }
                        Err(e) => {
                            this.step = Step::Methods;
                            this.error = Some(format!("Couldn't open the login window: {e:#}").into());
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let _ = url;
        cx.notify();
    }

    fn close_web_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.web_window.take() {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }

    fn connected(&mut self, session: Entity<Session>, cx: &mut Context<Self>) {
        if cx.try_global::<PendingSso>().is_some() {
            cx.remove_global::<PendingSso>();
        }
        self.close_web_window(cx);
        cx.emit(LoginEvent::Connected(session));
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_web_window(cx);
        self.step = if self.step == Step::Methods { Step::Server } else { Step::Methods };
        self.error = None;
        if self.step == Step::Server {
            self.server = None;
            self.server_input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }
}

fn label(text: &'static str) -> Div {
    div().text_size(px(12.)).text_color(color(palette::MUTED_2)).child(text)
}

fn field(text: &'static str, input: &Entity<InputState>) -> Div {
    v_flex().gap_1().child(label(text)).child(Input::new(input))
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_color(color(palette::MUTED)).line_height(px(18.)).child(text.into())
}

fn link_button(id: &'static str, text: &'static str) -> Button {
    Button::new(id).label(text).ghost()
}

impl Render for LoginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let can_cancel = cx.try_global::<Sessions>().is_some_and(|s| !s.list.is_empty());
        let (title, subtitle): (SharedString, SharedString) = match &self.server {
            None => ("Sign in to Mattermost".into(), "Enter the address of your Mattermost server.".into()),
            Some((url, config)) => {
                let name = config.site_name();
                let host = url.split("://").nth(1).unwrap_or(url).to_owned();
                (if name.is_empty() { host.clone().into() } else { name.to_owned().into() }, host.into())
            }
        };

        let mut form = v_flex().gap_3();
        match &self.step {
            Step::Server => {
                form = form.child(field("Server", &self.server_input)).child(
                    Button::new("login-continue")
                        .label("Continue")
                        .primary()
                        .w_full()
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.probe(window, cx))),
                );
            }
            Step::Methods | Step::Mfa => {
                if self.url().is_some_and(insecure_url) {
                    form = form.child(
                        div()
                            .text_size(px(metrics::SMALL_FONT + 1.))
                            .text_color(color(palette::WARNING))
                            .child("This server isn't using a secure connection (http://). Your password and messages travel unencrypted, so only continue on a network you trust."),
                    );
                }
                let config = self.server.as_ref().map(|(_, c)| c.clone()).unwrap_or_default();
                let password_login = config.enable_signin_with_email() || config.enable_signin_with_username() || config.enable_ldap();
                if password_login {
                    form = form.child(field("Email or username", &self.login_input)).child(field("Password", &self.password_input));
                    if self.step == Step::Mfa {
                        form = form
                            .child(muted("This account uses two-factor authentication."))
                            .child(field("Authentication code", &self.mfa_input));
                    }
                    form = form.child(
                        Button::new("login-sign-in")
                            .label("Sign in")
                            .primary()
                            .w_full()
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.sign_in(window, cx))),
                    );
                }
                let sso = Sso::enabled(&config);
                if password_login {
                    form = form.child(h_flex().gap_2().items_center().child(div().h(px(1.)).flex_1().bg(color(palette::BORDER))).child(muted("or")).child(div().h(px(1.)).flex_1().bg(color(palette::BORDER))));
                }
                // The server's own login page in a login window: covers every sign-in method the
                // web app offers (SSO, plugins such as mattermost-oidc, …).
                if let Some(url) = self.url() {
                    let start = format!("{url}/login");
                    let host = url.split("://").nth(1).unwrap_or(url).trim_end_matches('/').to_owned();
                    form = form.child(
                        Button::new("login-web")
                            .label(format!("Log in with {host}"))
                            .primary()
                            .w_full()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| this.start_web(start.clone(), window, cx))),
                    );
                }
                for provider in sso {
                    form = form.child(
                        Button::new(SharedString::from(format!("login-sso-{}", provider.label())))
                            .label(format!("Continue with {}", provider.label()))
                            .w_full()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.start_sso(provider, cx))),
                    );
                }
                form = form.child(
                    h_flex()
                        .justify_between()
                        .child(link_button("login-back", "Other server").small().on_click(cx.listener(|this, _, window, cx| this.back(window, cx))))
                        .child(link_button("login-token", "Use an access token").small().on_click(cx.listener(|this, _, window, cx| {
                            this.step = Step::Token;
                            this.error = None;
                            this.token_input.update(cx, |i, cx| i.focus(window, cx));
                            cx.notify();
                        }))),
                );
            }
            Step::Web if crate::web_login::SUPPORTED => {
                form = form
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(icon(Ic::Globe).size_4().text_color(color(palette::MUTED)))
                            .child(div().text_color(color(palette::TEXT)).child(if busy { "Signing in…" } else { "Finish signing in in the login window." })),
                    )
                    .child(h_flex().child(link_button("login-web-back", "Back").small().disabled(busy).on_click(cx.listener(|this, _, window, cx| {
                        this.close_web_window(cx);
                        this.step = Step::Methods;
                        this.error = None;
                        this.back_to_methods(window, cx);
                    }))));
            }
            Step::Token | Step::Sso(_) | Step::Web => {
                if self.step == Step::Web {
                    form = form.child(muted("Sign in on the page that opened in your browser. Then copy the value of its MMAUTHTOKEN cookie (developer tools ▸ Storage or Application ▸ Cookies) and paste it here."));
                } else if let Step::Sso(provider) = &self.step {
                    form = form.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(icon(Ic::Globe).size_4().text_color(color(palette::MUTED)))
                            .child(div().text_color(color(palette::TEXT)).child(format!("Finish signing in with {provider} in your browser."))),
                    );
                    form = form.child(muted("If the browser can't open Rustymatter, copy the MMAUTHTOKEN value from the address it ends on and paste it here."));
                } else {
                    form = form.child(muted("Paste a personal access token (Profile ▸ Security ▸ Personal access tokens)."));
                }
                form = form.child(field("Token", &self.token_input)).child(
                    Button::new("login-use-token")
                        .label("Sign in with token")
                        .primary()
                        .w_full()
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.use_token(cx))),
                );
                form = form.child(h_flex().child(link_button("login-back2", "Back").small().on_click(cx.listener(|this, _, window, cx| {
                    this.step = Step::Methods;
                    this.error = None;
                    if cx.try_global::<PendingSso>().is_some() {
                        cx.remove_global::<PendingSso>();
                    }
                    this.back_to_methods(window, cx);
                }))));
            }
        }
        if let Some(error) = &self.error {
            form = form.child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .text_color(color(palette::DANGER))
                    .child(icon(Ic::Alert).size_4().flex_none())
                    .child(div().line_height(px(18.)).child(error.clone())),
            );
        }

        let _ = window;
        div()
            .size_full()
            .bg(color(palette::BG))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(metrics::UI_FONT))
            .text_color(color(palette::TEXT))
            .child(
                v_flex()
                    .w(px(360.))
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(muted(subtitle)),
                    )
                    .child(form)
                    .when(can_cancel, |this| {
                        this.child(
                            h_flex().justify_center().child(
                                link_button("login-cancel", "Cancel")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_web_window(cx);
                                        cx.emit(LoginEvent::Cancelled)
                                    })),
                            ),
                        )
                    }),
            )
    }
}

impl LoginView {
    fn back_to_methods(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Sso, query_param};

    #[test]
    fn sso_callback_token_is_extracted() {
        let url = "mmauth://callback?MMAUTHTOKEN=abc%2Bdef&MMCSRF=x";
        assert_eq!(query_param(url, "MMAUTHTOKEN").as_deref(), Some("abc+def"));
        assert_eq!(query_param(url, "MMCSRF").as_deref(), Some("x"));
        assert_eq!(query_param(url, "missing"), None);
        assert_eq!(query_param("mmauth://callback", "MMAUTHTOKEN"), None);
    }

    #[test]
    fn sso_urls_redirect_to_the_app() {
        assert_eq!(
            Sso::Gitlab.url("https://chat.example.com"),
            "https://chat.example.com/oauth/gitlab/mobile_login?redirect_to=mmauth%3A%2F%2Fcallback"
        );
        assert!(Sso::Saml.url("https://x").starts_with("https://x/login/sso/saml?action=mobile&redirect_to="));
    }
}

/// A plain `http://` address of another machine (loopback test servers are fine).
fn insecure_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = if rest.starts_with('[') { rest.split(']').next().unwrap_or("").trim_start_matches('[') } else { rest.split(['/', ':']).next().unwrap_or("") };
    !matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod insecure_tests {
    #[test]
    fn plain_http_to_other_machines_is_flagged() {
        assert!(super::insecure_url("http://chat.example.test"));
        assert!(!super::insecure_url("https://chat.example.test"));
        assert!(!super::insecure_url("http://127.0.0.1:8065"));
        assert!(!super::insecure_url("http://localhost:8065"));
    }
}
