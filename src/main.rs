//! Rustymatter — native Mattermost client. See DESIGN.md.
#![allow(dead_code)]
// Windows release builds are GUI apps (no console window); debug builds keep the console for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod actions;
mod app;
mod app_views;
mod assets;
mod calls;
mod conversation;
mod demo;
mod devdrive;
mod dialogs;
mod drafts_view;
mod e2ee;
mod header;
mod login;
mod members;
mod notify;
mod perf;
mod profile_card;
mod rail;
mod search;
mod session;
mod settings;
mod settings_index;
mod sidebar;
mod switcher;
mod taskbar;
mod theme;
mod threads_view;
mod ui;
mod web_login;

use gpui::*;
use gpui_component::{Root, TitleBar};

fn main() {
    // Before any window: the taskbar groups windows and names notifications by this id.
    #[cfg(windows)]
    taskbar::init();
    // mmauth:// (SSO callback) and mattermost:// links arrive before or after launch; queue them for the app.
    let (url_tx, url_rx) = async_channel::unbounded::<String>();
    let application = gpui_platform::application().with_assets(assets::Assets);
    application.on_open_urls(move |urls| {
        for url in urls {
            url_tx.send_blocking(url).ok();
        }
    });
    application.run(move |cx: &mut App| {
        gpui_component::init(cx);
        theme::init(cx);
        actions::init(cx);
        conversation::init(cx);
        session::init(cx);
        settings::init(cx);
        calls::init(cx);
        notify::init(cx);
        e2ee::init(cx);
        app::init(cx);
        dev_connect(cx);
        devdrive::init(cx);
        let bounds = Bounds::centered(None, size(px(1440.), px(920.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(480.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Rustymatter".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(11.))),
            }),
            app_id: Some("rustymatter".into()),
            // Linux: draw our own title bar with window buttons (gpui-component's TitleBar and
            // Root handle the controls, border and resize edges). Windows keeps its caption
            // buttons through TitleBar; macOS its traffic lights.
            window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
            ..TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            // Theme "System": follow the OS switching between light and dark.
            window.observe_window_appearance(|_, cx| theme::apply(settings::settings(cx).theme, cx)).detach();
            let view = cx.new(|cx| app::Shell::new(window, cx));
            // The red button hides the app like ⌘W: a closed window has nothing to come back to from
            // the dock icon or a notification, and would lose what was open.
            #[cfg(target_os = "macos")]
            window.on_window_should_close(cx, |_, cx| {
                cx.hide();
                false
            });
            // Clicking a notification banner opens that post in this window.
            let (shell, handle) = (view.downgrade(), window.window_handle());
            notify::set_open_handler(
                move |req, cx| {
                    let req = req.clone();
                    let shell = shell.clone();
                    handle
                        .update(cx, |_, window, cx| {
                            window.activate_window();
                            shell.update(cx, |s, cx| s.open_notification(&req, window, cx)).ok();
                        })
                        .ok();
                },
                cx,
            );
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Ok(url) = url_rx.recv().await {
                cx.update(|cx| login::handle_open_url(&url, cx));
            }
        })
        .detach();
        if std::env::var_os("RUSTYMATTER_DEMO").is_some() {
            demo::open_demo_window(cx);
        }
        // macOS apps live on with the window hidden (dock icon); elsewhere closing the last window quits.
        if !cfg!(target_os = "macos") {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        }
        cx.activate(true);
    });
}

/// Dev/test hook: `RUSTYMATTER_DEV_URL=http://127.0.0.1:8065 RUSTYMATTER_DEV_TOKEN=$(scripts/dev-server.sh token alex)`
/// connects to that server without the login view or Keychain. The token is never persisted or logged.
fn dev_connect(cx: &mut App) {
    let (Ok(url), Ok(token)) = (std::env::var("RUSTYMATTER_DEV_URL"), std::env::var("RUSTYMATTER_DEV_TOKEN")) else { return };
    let url = url.trim_end_matches('/').to_string();
    let server = session::ServerInfo { id: session::server_id_for(&url), name: url.clone(), url, ..Default::default() };
    let entity = session::Session::connect(server, session::SecretToken::new(token), cx);
    let known = cx.try_global::<session::Sessions>().is_some_and(|s| s.list.iter().any(|e| e == &entity));
    if !known {
        session::Sessions::add(entity, cx);
    }
}
