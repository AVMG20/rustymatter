//! "Edit profile" (name, nickname, position, picture) and the profile card of any user
//! (avatar, name, position, local time, status, custom status, Message, Compare keys).

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use serde_json::json;

use super::{OpenChannel, describe, error_line, field, footer, input, muted};
use crate::session::{Presence, Session};
use crate::theme::{color, metrics, palette};
use crate::ui::{self, Ic, icon};

// ---- edit my profile -----------------------------------------------------------------------

pub fn open_edit_profile(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| EditProfile::new(session.clone(), window, cx));
    let first = view.read(cx).first.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title("Edit profile")
            .w(px(480.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| {
                    if !super::typing_in(&[&this.first, &this.last, &this.nickname, &this.position], window, cx) {
                        this.save(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    first.update(cx, |i, cx| i.focus(window, cx));
}

struct EditProfile {
    session: Entity<Session>,
    first: Entity<InputState>,
    last: Entity<InputState>,
    nickname: Entity<InputState>,
    position: Entity<InputState>,
    original: [String; 4],
    picture: Option<PathBuf>,
    busy: bool,
    error: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl EditProfile {
    fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let me = session.read(cx).state.me().cloned().unwrap_or_default();
        let original = [me.first_name.clone(), me.last_name.clone(), me.nickname.clone(), me.position.clone()];
        let first = input(window, cx, "First name", &original[0]);
        let last = input(window, cx, "Last name", &original[1]);
        let nickname = input(window, cx, "Nickname", &original[2]);
        let position = input(window, cx, "e.g. Developer", &original[3]);
        let mut subs = Vec::new();
        for f in [&first, &last, &nickname, &position] {
            subs.push(cx.subscribe_in(f, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.save(window, cx);
                }
            }));
        }
        EditProfile { session, first, last, nickname, position, original, picture: None, busy: false, error: None, _subs: subs }
    }

    fn pick_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
        let _ = window;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| {
                let ok = matches!(
                    path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                    Some("png" | "jpg" | "jpeg" | "gif" | "bmp")
                );
                if ok {
                    this.picture = Some(path);
                    this.error = None;
                } else {
                    this.error = Some("Choose a PNG, JPEG, GIF or BMP image.".into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let values: [String; 4] =
            [&self.first, &self.last, &self.nickname, &self.position].map(|i| i.read(cx).value().trim().to_string());
        let changed = values != self.original;
        let picture = self.picture.clone();
        if !changed && picture.is_none() {
            self.busy = true;
            window.close_dialog(cx);
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let handle = window.window_handle();
        let profile = changed.then(|| {
            let [first, last, nickname, position] = values;
            let patch = json!({ "first_name": first, "last_name": last, "nickname": nickname, "position": position });
            self.session.update(cx, |s, cx| s.set_profile(patch, cx))
        });
        let picture = picture.map(|path| self.session.update(cx, |s, cx| s.set_profile_image(path, cx)));
        let task = async move {
            if let Some(t) = profile {
                t.await?;
            }
            if let Some(t) = picture {
                t.await?;
            }
            anyhow::Ok(())
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        handle.update(cx, |_, window, cx| window.close_dialog(cx)).ok();
                        ui::toast_success("Profile updated", cx);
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

impl Render for EditProfile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = self.session.read(cx).state.me.clone();
        let picture: AnyElement = match &self.picture {
            Some(path) => img(path.clone()).size(px(64.)).rounded_full().into_any_element(),
            None => ui::avatar(&self.session, &me, px(64.), false, cx),
        };
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .on_action(|_: &Escape, window, cx| window.close_dialog(cx))
            .child(
                h_flex().gap_3().child(picture).child(
                    v_flex()
                        .gap_1()
                        .child(Button::new("profile-picture").label("Change picture…").small().ghost().on_click(cx.listener(|this, _, window, cx| this.pick_picture(window, cx))))
                        .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(match &self.picture {
                            Some(p) => SharedString::from(p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                            None => SharedString::from("PNG, JPEG or GIF; shown round."),
                        })),
                ),
            )
            .child(h_flex().gap_2().child(div().flex_1().child(field("First name", &self.first, None))).child(div().flex_1().child(field("Last name", &self.last, None))))
            .child(field("Nickname", &self.nickname, Some("Used instead of your name when people show nicknames.")))
            .child(field("Position", &self.position, Some("Your role or job title.")))
            .children(error_line(&self.error))
            .child(
                footer()
                    .child(Button::new("profile-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        Button::new("profile-save")
                            .label(if self.busy { "Saving…" } else { "Save" })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

// ---- profile card ------------------------------------------------------------------------

/// Profile of anyone (also me: then with Edit profile / Set status). `on_open` opens the DM.
pub fn open_user_profile(session: &Entity<Session>, user_id: &str, on_open: OpenChannel, window: &mut Window, cx: &mut App) {
    session.update(cx, |s, cx| s.ensure_users(&[user_id.to_owned()], cx));
    let view = cx.new(|cx| ProfileCard::new(session.clone(), user_id.to_owned(), on_open, cx));
    let focus = view.read(cx).focus.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .w(px(400.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| this.primary(window, cx));
                false
            })
            .child(v.clone())
    });
    window.focus(&focus, cx);
}

struct ProfileCard {
    session: Entity<Session>,
    user_id: String,
    on_open: OpenChannel,
    focus: FocusHandle,
    done: bool,
    _sub: Subscription,
}

impl ProfileCard {
    fn new(session: Entity<Session>, user_id: String, on_open: OpenChannel, cx: &mut Context<Self>) -> Self {
        let _sub = cx.subscribe(&session, |_, _, ev: &crate::session::SessionEvent, cx| {
            if matches!(ev, crate::session::SessionEvent::Users(_) | crate::session::SessionEvent::Image(_)) {
                cx.notify();
            }
        });
        ProfileCard { session, user_id, on_open, focus: cx.focus_handle(), done: false, _sub }
    }

    fn is_me(&self, cx: &App) -> bool {
        self.session.read(cx).state.me == self.user_id
    }

    /// ↵: Message (or Edit profile on my own card).
    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        window.close_dialog(cx);
        if self.is_me(cx) {
            open_edit_profile(&self.session, window, cx);
            return;
        }
        let task = self.session.update(cx, |s, cx| s.open_dm(&self.user_id, cx));
        let on_open = self.on_open.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            match task.await {
                Ok(id) => {
                    handle.update(cx, |_, window, cx| on_open(&id, window, cx)).ok();
                }
                Err(e) => {
                    cx.update(|cx| ui::toast_error(format!("Couldn't open the conversation: {e}"), cx));
                }
            }
        })
        .detach();
    }
}

fn local_zone(user: &mm_api::models::User) -> Option<String> {
    let tz = &user.timezone;
    let auto = tz.get("useAutomaticTimezone").map(|v| v == "true").unwrap_or(true);
    let zone = if auto { tz.get("automaticTimezone") } else { tz.get("manualTimezone") };
    zone.filter(|z| !z.is_empty()).cloned()
}

fn info_row(ic: Ic, text: impl Into<SharedString>) -> Div {
    h_flex()
        .gap_2()
        .text_color(color(palette::MUTED_2))
        .child(icon(ic).size_3p5().text_color(color(palette::MUTED)))
        .child(div().truncate().child(text.into()))
}

impl Focusable for ProfileCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProfileCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = &self.session.read(cx).state;
        let Some(user) = st.user(&self.user_id).cloned() else {
            return v_flex().track_focus(&self.focus).p_4().child(muted("Loading profile…"));
        };
        let me = self.is_me(cx);
        let name: SharedString = st.display_name(&self.user_id).into();
        let full = user.full_name();
        let presence = st.presence(&self.user_id);
        let custom = st.custom_status(&self.user_id);
        let presence_text = match presence {
            Presence::Online => "Online",
            Presence::Away => "Away",
            Presence::Dnd => "Do not disturb",
            Presence::Offline => "Offline",
        };
        let local = local_zone(&user).and_then(|zone| {
            ui::time::clock_in_zone(&zone, ui::time::now_ms()).map(|t| format!("{t} local time · {}", zone.rsplit('/').next().unwrap_or(&zone).replace('_', " ")))
        });
        let e2ee = !me && crate::e2ee::uses_encryption(&self.session, &self.user_id, cx);
        let verified = e2ee && crate::e2ee::is_verified(&self.session, &self.user_id, cx);
        let (session, uid) = (self.session.clone(), self.user_id.clone());
        let username = user.username.clone();
        v_flex()
            .track_focus(&self.focus)
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .on_action(|_: &Escape, window, cx| window.close_dialog(cx))
            .child(
                h_flex()
                    .gap_3()
                    .child(ui::avatar(&self.session, &self.user_id, px(72.), true, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).truncate().child(name.clone()))
                                    .when(user.is_bot, |el| el.child(ui::bot_tag()))
                                    .when(verified, |el| el.child(icon(Ic::ShieldCheck).size_4().text_color(color(palette::SUCCESS)))),
                            )
                            .child(div().text_color(color(palette::MUTED)).child(format!("@{}", user.username)))
                            .when(!user.position.is_empty(), |el| el.child(div().text_color(color(palette::MUTED_2)).child(user.position.clone()))),
                    ),
            )
            .when_some(custom, |el, cs| {
                let e = rustymatter_markdown::emoji::by_name(&cs.emoji).map(|e| e.unicode).unwrap_or("💬");
                el.child(
                    h_flex()
                        .gap_2()
                        .px_2()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(color(palette::RECESSED))
                        .child(div().text_size(px(16.)).child(e))
                        .child(div().text_color(color(palette::TEXT)).child(cs.text.clone())),
                )
            })
            .child(
                v_flex()
                    .gap_1p5()
                    .child(h_flex().gap_2().child(ui::status_dot(presence, px(9.), color(palette::BG))).child(div().text_color(color(palette::MUTED_2)).child(presence_text)))
                    .when(!full.trim().is_empty() && full.trim() != name.as_ref(), |el| el.child(info_row(Ic::User, full.clone())))
                    .when(!user.nickname.is_empty() && user.nickname != name.as_ref(), |el| el.child(info_row(Ic::User, format!("Nickname: {}", user.nickname))))
                    .when_some(local, |el, t| el.child(info_row(Ic::Clock, t)))
                    .when(!user.email.is_empty(), |el| el.child(info_row(Ic::At, user.email.clone())))
                    .when(user.is_bot && !user.bot_description.is_empty(), |el| el.child(info_row(Ic::Bot, user.bot_description.clone()))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .flex_wrap()
                    .when(!me, |el| {
                        el.child(Button::new("card-message").label("Message").primary().on_click(cx.listener(|this, _, window, cx| this.primary(window, cx))))
                    })
                    .when(me, |el| {
                        let (s1, s2) = (session.clone(), session.clone());
                        el.child(Button::new("card-edit").label("Edit profile").primary().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            open_edit_profile(&s1, window, cx);
                        }))
                        .child(Button::new("card-status").label("Set status").ghost().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            super::open_set_status(&s2, window, cx);
                        }))
                    })
                    .when(e2ee, |el| {
                        let (s, u) = (session.clone(), uid.clone());
                        el.child(Button::new("card-keys").label("Compare keys").ghost().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            crate::e2ee::open_compare_keys(&s, &u, window, cx);
                        }))
                    })
                    .child(Button::new("card-copy").label("Copy @username").small().ghost().on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(format!("@{username}")));
                        ui::toast_success("Copied", cx);
                    })),
            )
    }
}

