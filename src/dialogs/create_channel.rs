//! "Create channel": name, purpose, public or private.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Disableable as _, WindowExt as _, h_flex, v_flex};

use super::{OpenChannel, describe, error_line, field, footer, input, label};
use crate::session::Session;
use crate::theme::{color, metrics, palette};
use crate::ui::{Ic, icon};

pub fn open_create_channel(session: &Entity<Session>, team_id: &str, on_created: OpenChannel, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| CreateChannel::new(session.clone(), team_id.to_owned(), on_created, window, cx));
    let team = session.read(cx).state.team(team_id).map(|t| t.display_name.clone()).unwrap_or_default();
    let title: SharedString = if team.is_empty() { "Create a channel".into() } else { format!("Create a channel in {team}").into() };
    let name = view.read(cx).name.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog.title(title.clone()).w(px(460.)).on_ok(move |_, window, cx| {
            v2.update(cx, |this, cx| {
                if !super::typing_in(&[&this.name, &this.purpose], window, cx) {
                    this.submit(window, cx);
                }
            });
            false
        })
        .child(v.clone())
    });
    // After open_dialog, which focuses the dialog itself.
    name.update(cx, |i, cx| i.focus(window, cx));
}

struct CreateChannel {
    session: Entity<Session>,
    team_id: String,
    on_created: OpenChannel,
    name: Entity<InputState>,
    purpose: Entity<InputState>,
    private: bool,
    busy: bool,
    error: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl CreateChannel {
    fn new(session: Entity<Session>, team_id: String, on_created: OpenChannel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = input(window, cx, "e.g. plans", "");
        let purpose = input(window, cx, "What is this channel about? (optional)", "");
        let mut subs = Vec::new();
        for field in [&name, &purpose] {
            subs.push(cx.subscribe_in(field, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            }));
        }
        CreateChannel { session, team_id, on_created, name, purpose, private: false, busy: false, error: None, _subs: subs }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        let purpose = self.purpose.read(cx).value().trim().to_string();
        if name.chars().count() < 2 {
            self.error = Some("The name needs at least 2 characters.".into());
            cx.notify();
            return;
        }
        if name.chars().count() > 64 {
            self.error = Some("The name can be at most 64 characters.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        cx.notify();
        let task = self.session.update(cx, |s, cx| s.create_channel(&self.team_id, name, purpose, self.private, cx));
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(id) => {
                        let open = this.on_created.clone();
                        handle
                            .update(cx, |_, window, cx| {
                                window.close_dialog(cx);
                                open(&id, window, cx);
                            })
                            .ok();
                    }
                    Err(e) => this.error = Some(describe(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn kind_option(id: &'static str, ic: Ic, title: &'static str, hint: &'static str, selected: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_1()
        .gap_2()
        .p_2()
        .rounded(px(6.))
        .border_1()
        .cursor_pointer()
        .border_color(color(if selected { palette::ACCENT } else { palette::BORDER }))
        .when(selected, |el| el.bg(color(palette::SELECTED)))
        .when(!selected, |el| el.hover(|s| s.bg(color(palette::HOVER))))
        .child(icon(ic).size_4().text_color(color(if selected { palette::TEXT } else { palette::MUTED })))
        .child(
            v_flex()
                .child(div().text_color(color(palette::TEXT)).child(title))
                .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(hint)),
        )
}

impl Render for CreateChannel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let private = self.private;
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .child(field("Name", &self.name, None))
            .child(field("Purpose", &self.purpose, Some("Shown in the channel header and when people browse channels.")))
            .child(
                v_flex().gap_1().child(label("Who can join")).child(
                    h_flex()
                        .gap_2()
                        .child(kind_option("kind-public", Ic::Hash, "Public", "Anyone in the team", !private).on_click(cx.listener(|this, _, _, cx| {
                            this.private = false;
                            cx.notify();
                        })))
                        .child(kind_option("kind-private", Ic::Lock, "Private", "Only people you add", private).on_click(cx.listener(|this, _, _, cx| {
                            this.private = true;
                            cx.notify();
                        }))),
                ),
            )
            .children(error_line(&self.error))
            .child(
                footer()
                    .child(Button::new("create-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        Button::new("create-ok")
                            .label(if self.busy { "Creating…" } else { "Create channel" })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
