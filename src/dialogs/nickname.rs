//! Local nicknames: a name for someone that only this device shows. Stored in the local
//! database (`Session::set_local_nickname`), never sent to the server.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::PopupMenu;
use gpui_component::{WindowExt as _, v_flex};

use super::{field, footer, input, muted};
use crate::session::Session;
use crate::theme::metrics;
use crate::ui::menu;

/// "Set Nickname…", or "Change Nickname…" + "Remove Nickname" when one is set. Nothing for
/// myself or unknown users.
pub fn nickname_menu_items(menu: PopupMenu, session: &Entity<Session>, user_id: &str, cx: &App) -> PopupMenu {
    let state = &session.read(cx).state;
    if user_id == state.me || user_id.is_empty() {
        return menu;
    }
    let has = state.local_nickname(user_id).is_some();
    let (s, uid) = (session.clone(), user_id.to_owned());
    let menu = menu.item(
        menu::item(if has { "Change Nickname…" } else { "Set Nickname…" }, "pencil").on_click(move |_, window, cx| open_set_nickname(&s, &uid, window, cx)),
    );
    if !has {
        return menu;
    }
    let (s, uid) = (session.clone(), user_id.to_owned());
    menu.item(
        menu::item("Remove Nickname", "x").on_click(move |_, _, cx| s.update(cx, |s, cx| s.set_local_nickname(&uid, "", cx))),
    )
}

/// The "Set nickname" dialog: a field prefilled with the current nickname. An empty value
/// removes it. ↵ saves, ⎋ cancels.
pub fn open_set_nickname(session: &Entity<Session>, user_id: &str, window: &mut Window, cx: &mut App) {
    let (current, real) = {
        let state = &session.read(cx).state;
        let real = state.user(user_id).map(|u| format!("{} (@{})", state.real_name(u), u.username)).unwrap_or_default();
        (state.local_nickname(user_id).unwrap_or("").to_owned(), real)
    };
    let view = cx.new(|cx| NicknameDialog::new(session.clone(), user_id.to_owned(), &current, real.into(), window, cx));
    let title: SharedString = if current.is_empty() { "Set nickname".into() } else { "Change nickname".into() };
    let field_input = view.read(cx).input.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title(title.clone())
            .w(px(420.))
            .on_ok(move |_, window, cx| {
                // ↵ in the field is handled by the field itself.
                v2.update(cx, |this, cx| {
                    if !super::typing_in(&[&this.input], window, cx) {
                        this.save(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    field_input.update(cx, |i, cx| i.focus(window, cx));
}

struct NicknameDialog {
    session: Entity<Session>,
    user_id: String,
    /// "Real Name (@username)": who the nickname is for.
    real: SharedString,
    input: Entity<InputState>,
    _sub: Subscription,
}

impl NicknameDialog {
    fn new(session: Entity<Session>, user_id: String, current: &str, real: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = input(window, cx, "Nickname", current);
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.save(window, cx);
            }
        });
        Self { session, user_id, real, input, _sub: sub }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().trim().to_string();
        let uid = self.user_id.clone();
        self.session.update(cx, |s, cx| s.set_local_nickname(&uid, &value, cx));
        window.close_dialog(cx);
    }
}

impl Render for NicknameDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .when(!self.real.is_empty(), |el| el.child(muted(format!("For {}", self.real))))
            .child(field("Nickname", &self.input, Some("Only you can see this nickname. Leave it empty to remove it.")))
            .child(
                footer()
                    .child(Button::new("nickname-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("nickname-save").label("Save").primary().on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))),
            )
    }
}
