//! Windows taskbar: the unread badge over the app's button and a flash on mentions; also the
//! app identity Windows shows on notifications ("Rustymatter", not "Windows PowerShell").

#[cfg(any(windows, test))]
pub mod badge;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use self::windows::register_app_id;

#[cfg(windows)]
static REGISTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Registers the app id (see [`windows::register_app_id`]); call first thing in `main`.
#[cfg(windows)]
pub fn init() {
    REGISTERED.store(register_app_id(), std::sync::atomic::Ordering::Relaxed);
}

/// The id notifications are sent under, once it is registered.
#[cfg(windows)]
pub fn notification_app_id() -> Option<&'static str> {
    REGISTERED.load(std::sync::atomic::Ordering::Relaxed).then_some(self::windows::APP_ID)
}

/// The native handles of the app's windows (windows being updated right now are skipped).
#[cfg(windows)]
fn hwnds(cx: &mut gpui::App) -> Vec<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    cx.windows()
        .into_iter()
        .filter_map(|w| {
            w.update(cx, |_, window, _| match HasWindowHandle::window_handle(window).ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            })
            .ok()
            .flatten()
        })
        .collect()
}

/// Shows the badge ([`crate::notify::badge_text`]) on every window's taskbar button, on the next
/// effect cycle: a window being updated right now (a dialog's OK handler removing a server) is
/// unavailable until then.
#[cfg(windows)]
pub fn set_badge(text: Option<&str>, cx: &mut gpui::App) {
    let text = text.map(str::to_owned);
    cx.defer(move |cx| {
        let hwnds = hwnds(cx);
        self::windows::set_badge(&hwnds, text.as_deref());
    });
}

/// Flashes the taskbar button until the app is brought forward (on the next effect cycle, so it
/// is safe while a session is being updated).
#[cfg(windows)]
pub fn flash(cx: &mut gpui::App) {
    cx.defer(|cx| {
        let hwnds = hwnds(cx);
        self::windows::flash(&hwnds);
    });
}
