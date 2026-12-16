//! Existing Mac side of the key transfer (`docs/e2ee-format.md`, "Key transfer"): another
//! Mac signed in as this user asks for the keys; the user compares the code and approves.

use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{WindowExt as _, h_flex, v_flex};
use rustymatter_crypto::transfer::KeyRequest;

use crate::theme::{color, palette};

/// Shows "Send encryption keys to <Mac>?" in the frontmost window.
pub(super) fn ask_to_send_keys(server_id: String, request: KeyRequest, code: String, cx: &mut App) {
    let Some(window) = cx.active_window().or_else(|| cx.windows().into_iter().next()) else { return };
    let device: SharedString = request.name.clone().into();
    let code: SharedString = code.into();
    let request = std::rc::Rc::new(request);
    window
        .update(cx, move |_, window, cx| {
            window.open_dialog(cx, move |dialog, _, _| {
                let (approve_server, approve_request) = (server_id.clone(), request.clone());
                let decline_server = server_id.clone();
                dialog.title(format!("Send encryption keys to {device}?")).w(px(440.)).child(
                    v_flex()
                        .gap_3()
                        .child(
                            div().text_color(color(palette::MUTED_2)).line_height(px(18.)).child(
                                "A Mac signed in to your account asks for this Mac's encryption keys. Only send them if you started this yourself and the other Mac shows this code:",
                            ),
                        )
                        .child(
                            div()
                                .p_3()
                                .rounded(px(6.))
                                .bg(color(palette::RECESSED))
                                .border_1()
                                .border_color(color(palette::BORDER))
                                .font_family(crate::theme::MONO_FAMILY)
                                .text_size(px(17.))
                                .text_color(color(palette::TEXT))
                                .flex()
                                .justify_center()
                                .child(code.clone()),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(Button::new("transfer-decline").label("Decline").ghost().on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    super::run_action(&decline_server, cx, |engine| engine.decline_request());
                                }))
                                .child(Button::new("transfer-send").label("Send keys").primary().on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let request = (*approve_request).clone();
                                    super::run_action(&approve_server, cx, move |engine| engine.approve_request(&request));
                                    crate::ui::toast_success("Encryption keys sent", cx);
                                })),
                        ),
                )
            });
        })
        .ok();
}
