//! "Channel settings": rename, header, purpose, notification level, mute, leave, archive.
//! DMs and group messages only get notifications, mute and "Close conversation".

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use super::{confirm, error_line, field, input, label};
use crate::session::{ChannelType, NotifyLevel, Session};
use crate::theme::{color, metrics, palette};

pub fn open_channel_settings(session: &Entity<Session>, channel_id: &str, window: &mut Window, cx: &mut App) {
    let Some(channel) = session.read(cx).state.channels.get(channel_id).cloned() else { return };
    let name = session.read(cx).state.channel_name(channel_id);
    let view = cx.new(|cx| ChannelSettings::new(session.clone(), channel_id.to_owned(), window, cx));
    let prefix = match channel.kind {
        ChannelType::Open => "#",
        _ => "",
    };
    let title: SharedString = format!("{prefix}{name} settings").into();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let v2 = v.clone();
        dialog
            .title(title.clone())
            .w(px(500.))
            .on_ok(move |_, window, cx| {
                v2.update(cx, |this, cx| {
                    let fields: Vec<&Entity<InputState>> = [&this.name, &this.header, &this.purpose].into_iter().flatten().collect();
                    if !super::typing_in(&fields, window, cx) {
                        this.save(window, cx);
                    }
                });
                false
            })
            .child(v.clone())
    });
    // After open_dialog, which focuses the dialog itself.
    if let Some(first) = view.read(cx).name.clone() {
        first.update(cx, |i, cx| i.focus(window, cx));
    }
}

struct ChannelSettings {
    session: Entity<Session>,
    channel_id: String,
    kind: ChannelType,
    name: Option<Entity<InputState>>,
    header: Option<Entity<InputState>>,
    purpose: Option<Entity<InputState>>,
    original: (String, String, String),
    level: NotifyLevel,
    muted: bool,
    can_archive: bool,
    /// Saved and closing (↵ can arrive twice: from the field and from the dialog).
    done: bool,
    error: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl ChannelSettings {
    fn new(session: Entity<Session>, channel_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (kind, original, level, muted, can_archive) = {
            let s = session.read(cx);
            let st = &s.state;
            let ch = st.channels.get(&channel_id).cloned().unwrap_or_default();
            let me_admin = st.me().is_some_and(|u| u.roles.contains("system_admin"))
                || st.members.get(&channel_id).is_some_and(|m| m.roles.contains("channel_admin"))
                || ch.creator_id == st.me;
            let town_square = ch.name == "town-square";
            (
                ch.kind,
                (ch.display_name.clone(), ch.header.clone(), ch.purpose.clone()),
                s.notify_level(&channel_id),
                st.unread(&channel_id).muted,
                me_admin && !town_square && matches!(ch.kind, ChannelType::Open | ChannelType::Private),
            )
        };
        let editable = matches!(kind, ChannelType::Open | ChannelType::Private);
        let mut subs = Vec::new();
        let (mut name, mut header, mut purpose) = (None, None, None);
        if editable {
            let n = input(window, cx, "Channel name", &original.0);
            let h = input(window, cx, "Links, topic or status shown in the header", &original.1);
            let p = input(window, cx, "What is this channel about?", &original.2);
            for f in [&n, &h, &p] {
                subs.push(cx.subscribe_in(f, window, |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => {
                        this.save(window, cx);
                    }
                    InputEvent::Change => {
                        this.error = None;
                        cx.notify();
                    }
                    _ => {}
                }));
            }
            (name, header, purpose) = (Some(n), Some(h), Some(p));
        }
        ChannelSettings { session, channel_id, kind, name, header, purpose, original, level, muted, can_archive, done: false, error: None, _subs: subs }
    }

    /// Saves the text fields that changed and closes. Returns whether the dialog may close.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.done {
            return true;
        }
        let read = |i: &Option<Entity<InputState>>, cx: &App| i.as_ref().map(|i| i.read(cx).value().trim().to_string());
        let (name, header, purpose) = (read(&self.name, cx), read(&self.header, cx), read(&self.purpose, cx));
        if let Some(name) = &name {
            if name.chars().count() < 2 {
                self.error = Some("The name needs at least 2 characters.".into());
                cx.notify();
                return false;
            }
        }
        let id = self.channel_id.clone();
        let original = self.original.clone();
        // One combined patch: separate requests race on the server and the last
        // one written can blank the others (QA r3: private channel header lost).
        let mut fields = Vec::new();
        if let Some(n) = name.filter(|n| *n != original.0) {
            fields.push(("display_name", n));
        }
        if let Some(h) = header.filter(|h| *h != original.1) {
            fields.push(("header", h));
        }
        if let Some(p) = purpose.filter(|p| *p != original.2) {
            fields.push(("purpose", p));
        }
        self.session.update(cx, |s, cx| s.patch_channel_fields(&id, fields, cx));
        self.done = true;
        window.close_dialog(cx);
        true
    }

    fn set_level(&mut self, level: NotifyLevel, cx: &mut Context<Self>) {
        self.level = level;
        let id = self.channel_id.clone();
        self.session.update(cx, |s, cx| s.set_notify_level(&id, level, cx));
        cx.notify();
    }

    fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.muted = muted;
        let id = self.channel_id.clone();
        self.session.update(cx, |s, cx| s.set_muted(&id, muted, cx));
        cx.notify();
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (session, id) = (self.session.clone(), self.channel_id.clone());
        let dm = self.kind.is_dm_or_gm();
        let name = session.read(cx).state.channel_name(&id);
        window.close_dialog(cx);
        if dm && self.kind == ChannelType::Direct {
            session.update(cx, |s, cx| s.close_dm(&id, cx));
            return;
        }
        let private = self.kind == ChannelType::Private || self.kind == ChannelType::Group;
        confirm(
            format!("Leave {name}?"),
            if private {
                "This is a private conversation: you can only come back if someone adds you again."
            } else {
                "You can join again from Browse channels."
            },
            "Leave",
            true,
            move |_, cx| session.update(cx, |s, cx| s.leave_channel(&id, cx)),
            window,
            cx,
        );
    }

    fn archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (session, id) = (self.session.clone(), self.channel_id.clone());
        let name = session.read(cx).state.channel_name(&id);
        window.close_dialog(cx);
        confirm(
            format!("Archive {name}?"),
            "Archiving removes the channel from everyone's sidebar and makes it read-only. Its messages stay searchable.",
            "Archive channel",
            true,
            move |_, cx| {
                let task = session.update(cx, |s, cx| s.archive_channel(&id, cx));
                cx.spawn(async move |cx| {
                    let result = task.await;
                    cx.update(|cx| match result {
                        Ok(()) => crate::ui::toast_success("Channel archived", cx),
                        Err(e) => crate::ui::toast_error(format!("Couldn't archive the channel: {e}"), cx),
                    });
                })
                .detach();
            },
            window,
            cx,
        );
    }
}

impl Render for ChannelSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let levels = [
            (NotifyLevel::Default, "Default"),
            (NotifyLevel::All, "All"),
            (NotifyLevel::Mention, "Mentions"),
            (NotifyLevel::None, "Nothing"),
        ];
        let current = self.level;
        let editable = self.name.is_some();
        let dm = self.kind == ChannelType::Direct;
        let muted = self.muted;
        v_flex()
            .gap_3()
            .text_size(px(metrics::UI_FONT))
            .when_some(self.name.clone(), |el, n| el.child(field("Name", &n, None)))
            .when_some(self.header.clone(), |el, h| el.child(field("Header", &h, Some("Markdown; links and emoji work."))))
            .when_some(self.purpose.clone(), |el, p| el.child(field("Purpose", &p, None)))
            .child(
                h_flex()
                    .justify_between()
                    .child(label("Desktop notifications"))
                    .child(h_flex().gap_1().children(levels.into_iter().enumerate().map(|(i, (level, text))| {
                        Button::new(("notify-level", i))
                            .label(text)
                            .small()
                            .ghost()
                            .selected(level == current)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_level(level, cx)))
                    }))),
            )
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(div().text_color(color(palette::TEXT)).child("Mute"))
                            .child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child("No badges or notifications except mentions")),
                    )
                    .child(Switch::new("mute-switch").checked(muted).small().on_click(cx.listener(|this, on: &bool, _, cx| this.set_muted(*on, cx)))),
            )
            .children(error_line(&self.error))
            .child(div().h(px(1.)).bg(color(palette::BORDER)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("channel-leave")
                            .label(if dm { "Close conversation" } else if self.kind == ChannelType::Group { "Leave group" } else { "Leave channel" })
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))),
                    )
                    .when(self.can_archive, |el| {
                        el.child(
                            Button::new("channel-archive")
                                .label("Archive channel…")
                                .small()
                                .danger()
                                .on_click(cx.listener(|this, _, window, cx| this.archive(window, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(Button::new("settings-cancel").label(if editable { "Cancel" } else { "Done" }).ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                    .when(editable, |el| {
                        el.child(
                            Button::new("settings-save")
                                .label("Save")
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        )
                    }),
            )
    }
}
