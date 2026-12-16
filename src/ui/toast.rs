//! Toast helper wrapping gpui-component notifications.
use gpui::{App, SharedString, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;

use crate::session::{Notice, NoticeKind};

/// In-app toasts. `Toast::show` needs the window; the `toast_*` functions work from any `App`
/// context (they defer to the active window, so they are safe inside event handlers).
pub struct Toast;

impl Toast {
    /// Show a `Session` notice (`SessionEvent::Notify`) in `window`.
    pub fn show(notice: &Notice, window: &mut Window, cx: &mut App) {
        window.push_notification(Self::notification(notice.kind, notice.text.clone().into()), cx);
    }

    fn notification(kind: NoticeKind, text: SharedString) -> Notification {
        match kind {
            NoticeKind::Info => Notification::info(text),
            NoticeKind::Success => Notification::success(text),
            NoticeKind::Error => Notification::error(text),
        }
    }

    fn deferred(kind: NoticeKind, text: SharedString, cx: &mut App) {
        cx.defer(move |cx| {
            let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
            window
                .update(cx, |_, window, cx| window.push_notification(Self::notification(kind, text), cx))
                .ok();
        });
    }
}

pub fn toast_info(text: impl Into<SharedString>, cx: &mut App) {
    Toast::deferred(NoticeKind::Info, text.into(), cx);
}

pub fn toast_success(text: impl Into<SharedString>, cx: &mut App) {
    Toast::deferred(NoticeKind::Success, text.into(), cx);
}

pub fn toast_error(text: impl Into<SharedString>, cx: &mut App) {
    Toast::deferred(NoticeKind::Error, text.into(), cx);
}
