//! "Compare keys" dialog (DESIGN.md §5.9): the safety number of me and one other user
//! (`docs/e2ee-format.md`, "Safety number"), and the verified mark.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Disableable as _, WindowExt as _, h_flex, v_flex};

use super::{engine_for, registry};
use crate::session::Session;
use crate::theme::{color, metrics, palette};
use crate::ui::{Ic, icon};

/// Opens the dialog for `user_id` on the account of `session`.
pub fn open_compare_keys(session: &Entity<Session>, user_id: &str, window: &mut Window, cx: &mut App) {
    let name = session.read(cx).state.display_name(user_id);
    let view = cx.new(|cx| CompareKeys::new(session.clone(), user_id.to_owned(), name.clone(), cx));
    let title: SharedString = format!("Compare keys with {name}").into();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(icon(Ic::ShieldCheck).size_4().text_color(color(palette::ACCENT)))
                    .child(title.clone()),
            )
            .w(px(460.))
            .child(view.clone())
    });
}

enum Number {
    Loading,
    Ready(Vec<String>),
    /// One side publishes no keys.
    Unavailable,
    Failed(String),
}

struct CompareKeys {
    session: Entity<Session>,
    user_id: String,
    name: String,
    number: Number,
    verified: bool,
    saving: bool,
    _observe: Option<Subscription>,
}

impl CompareKeys {
    fn new(session: Entity<Session>, user_id: String, name: String, cx: &mut Context<Self>) -> Self {
        let _observe = registry(cx).map(|r| {
            cx.observe(&r, |this: &mut Self, _, cx| {
                if let Some(engine) = engine_for(&this.session, cx) {
                    this.verified = engine.is_verified(&this.user_id);
                }
                this.saving = false;
                cx.notify();
            })
        });
        let mut this = CompareKeys { session, user_id, name, number: Number::Loading, verified: false, saving: false, _observe };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = engine_for(&self.session, cx) else {
            self.number = Number::Failed(format!("Encryption is not set up for this account on this {}.", crate::ui::DEVICE).into());
            return;
        };
        let user_id = self.user_id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let number = engine.safety_number(&user_id);
                    (number, engine.is_verified(&user_id))
                })
                .await;
            this.update(cx, |this, cx| {
                let (number, verified) = result;
                this.number = match number {
                    Ok(Some(groups)) => Number::Ready(groups),
                    Ok(None) => Number::Unavailable,
                    Err(e) => Number::Failed(format!("{e:#}")),
                };
                this.verified = verified;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_verified(&mut self, verified: bool, cx: &mut Context<Self>) {
        let server_id = self.session.read(cx).state.server.id.clone();
        self.saving = true;
        super::set_verified(&server_id, &self.user_id, verified, cx);
        cx.notify();
    }
}

fn digits(groups: &[String]) -> impl IntoElement {
    v_flex()
        .gap_2()
        .p_4()
        .rounded(px(6.))
        .bg(color(palette::RECESSED))
        .border_1()
        .border_color(color(palette::BORDER))
        .children(groups.chunks(4).map(|row| {
            h_flex().justify_between().children(row.iter().map(|group| {
                div()
                    .font_family(crate::theme::MONO_FAMILY)
                    .text_size(px(17.))
                    .line_height(px(24.))
                    .text_color(color(palette::TEXT))
                    .child(SharedString::from(group.clone()))
            }))
        }))
}

impl Render for CompareKeys {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.name.clone();
        let body: AnyElement = match &self.number {
            Number::Loading => div()
                .h(px(124.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(color(palette::MUTED))
                .child("Loading keys…")
                .into_any_element(),
            Number::Ready(groups) => digits(groups).into_any_element(),
            Number::Unavailable => div()
                .p_4()
                .rounded(px(6.))
                .bg(color(palette::RECESSED))
                .text_color(color(palette::MUTED_2))
                .child(format!("{name} doesn't use end-to-end encryption yet, so there are no keys to compare."))
                .into_any_element(),
            Number::Failed(error) => div()
                .p_4()
                .rounded(px(6.))
                .bg(color(palette::RECESSED))
                .text_color(color(palette::DANGER))
                .child(SharedString::from(error.clone()))
                .into_any_element(),
        };
        let ready = matches!(self.number, Number::Ready(_));
        let status = if self.verified {
            h_flex()
                .gap_1p5()
                .items_center()
                .text_color(color(palette::SUCCESS))
                .child(icon(Ic::ShieldCheck).size_3p5())
                .child(format!("You verified {name}'s keys."))
        } else {
            h_flex()
                .gap_1p5()
                .items_center()
                .text_color(color(palette::MUTED))
                .child(icon(Ic::ShieldAlert).size_3p5())
                .child("Not verified")
        };
        let verified = self.verified;
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .child(body)
            .child(
                div()
                    .text_color(color(palette::MUTED_2))
                    .line_height(px(18.))
                    .child(format!(
                        "Compare these numbers with the ones {name} sees, in person or on a call. If they match, nobody else can read your encrypted messages. They change when either of you gets new keys."
                    )),
            )
            .when(ready, |this| this.child(status))
            .child(
                h_flex()
                    .pt_1()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("compare-done").label("Done").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .when(ready, |this| {
                        this.child(if verified {
                            Button::new("compare-unverify")
                                .label("Mark as not verified")
                                .disabled(self.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.set_verified(false, cx)))
                        } else {
                            Button::new("compare-verify")
                                .label("Mark as verified")
                                .primary()
                                .disabled(self.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.set_verified(true, cx)))
                        })
                    }),
            )
    }
}
