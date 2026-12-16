//! Small dialogs of the conversation: delete confirmation, edit history.
use gpui::*;
use gpui_component::WindowExt as _;
use gpui_component::dialog::AlertDialog;
use std::cell::RefCell;
use std::rc::Rc;

use super::markdown_view::plain_preview;
use crate::session::{Id, Post, Session};
use crate::theme::{color, palette, metrics};
use crate::ui::time;

/// "Delete message?" with a preview; ⇧ on the menu item skips this. Same confirmation as every
/// other destructive action: Cancel focused, red Delete, ↵ cancels.
pub fn confirm_delete<T: 'static>(session: Entity<Session>, post_id: Id, window: &mut Window, cx: &mut Context<T>) {
    let preview = plain_preview(session.read(cx).state.post_text(&post_id), 200);
    let message = if preview.is_empty() {
        "Delete this message? This can't be undone.".to_string()
    } else {
        format!("Delete this message? This can't be undone.\n\n“{preview}”")
    };
    crate::dialogs::confirm(
        "Delete message",
        message,
        "Delete",
        true,
        move |_, cx| session.update(cx, |s, cx| s.delete_post(&post_id, cx)),
        window,
        cx,
    );
}

/// Shows the earlier versions of a post (newest first).
pub fn open_edit_history<T: 'static>(session: Entity<Session>, post_id: Id, window: &mut Window, cx: &mut Context<T>) {
    let current = session.read(cx).state.post_text(&post_id).to_string();
    let versions: Rc<RefCell<Option<Result<Vec<Post>, String>>>> = Rc::new(RefCell::new(None));
    let task = session.update(cx, |s, cx| s.edit_history(&post_id, cx));
    {
        let versions = versions.clone();
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await.map_err(|e| format!("{e:#}"));
            *versions.borrow_mut() = Some(result);
            cx.update(|window, _| window.refresh()).ok();
        })
        .detach();
    }
    window.open_alert_dialog(cx, move |alert: AlertDialog, _, _| {
        let entry = |label: String, text: String| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .py(px(6.))
                .border_b_1()
                .border_color(color(palette::BORDER))
                .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(label))
                .child(div().text_size(px(metrics::UI_FONT)).text_color(color(palette::TEXT)).child(text))
        };
        let mut list = div().flex().flex_col().max_h(px(360.)).child(entry("Current version".into(), current.clone()));
        match &*versions.borrow() {
            None => list = list.child(div().py(px(8.)).text_color(color(palette::MUTED)).child("Loading…")),
            Some(Err(err)) => list = list.child(div().py(px(8.)).text_color(color(palette::DANGER)).child(format!("Couldn't load the history: {err}"))),
            Some(Ok(posts)) if posts.is_empty() => {
                list = list.child(div().py(px(8.)).text_color(color(palette::MUTED)).child("No earlier versions"))
            }
            Some(Ok(posts)) => {
                for p in posts {
                    let at = if p.edit_at > 0 { p.edit_at } else { p.update_at.max(p.create_at) };
                    list = list.child(entry(time::full(at), p.message.clone()));
                }
            }
        }
        alert.width(px(480.)).title("Edit history").child(list).ok_text("Done")
    });
}
