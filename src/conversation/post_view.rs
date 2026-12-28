//! One post row: header, reply reference, body, states, reactions, thread footer, hover toolbar,
//! context menu (DESIGN.md §5.6).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};

use super::markdown_view::{self, MdRender};
use super::pane::{EmojiTarget, MessagePane, Scope};
use super::*;
use super::layout as L;
use super::pane::AVATAR;
use crate::session::{FileInfo, Id, ReactionGroup, RevealError, Revealed, Trust};
use crate::theme::{color, color_a, metrics, palette};
use crate::ui::{self, Ic, icon, time};
use mm_api::models::Embed;

#[derive(Clone, PartialEq)]
enum LockMark {
    None,
    Verified,
    Ok,
    Unverified,
    Failed,
    /// Reveal is switched off for this conversation: the ciphertext is shown.
    Sealed,
    /// Sent as plain text in a DM/GM of an account that uses encryption: open lock, warning colour.
    Plain,
    /// Encrypted, and this device has no keys (encryption not set up here): a calm muted lock;
    /// the conversation shows one notice about setting up instead of a warning per row.
    NoKeys,
    /// Encrypted, but not for this device's keys (sent before it was set up, or keys reset).
    NotForDevice,
}

struct Reference {
    root_id: Id,
    user_id: Id,
    name: SharedString,
    preview: SharedString,
}

struct Footer {
    replies: i64,
    last_reply_at: i64,
    participants: Vec<Id>,
    following: bool,
    unread: bool,
}

/// Reply count, last reply time and the latest participants of a thread root. The thread
/// state, the root post's own counters and the loaded replies are combined: fetching the thread
/// replaces the root post with a copy whose `participants`/`last_reply_at` can be empty.
#[derive(Debug, PartialEq)]
struct ThreadSummary {
    replies: i64,
    last_reply_at: i64,
    participants: Vec<Id>,
}

#[cfg(test)]
fn thread_summary(state: &crate::session::ServerState, root_id: &str) -> ThreadSummary {
    let index = state
        .post(root_id)
        .and_then(|p| state.timeline(&p.post.channel_id))
        .map(|t| reply_index(state, &t.order))
        .unwrap_or_default();
    thread_summary_with(state, root_id, index.get(root_id).map(Vec::as_slice).unwrap_or(&[]))
}

/// Replies per root among a timeline's posts, built once per timeline change so the per-row
/// summary does not scan the whole timeline for every visible root on every frame.
pub(super) fn reply_index(state: &crate::session::ServerState, order: &[Id]) -> std::collections::HashMap<Id, Vec<Id>> {
    let mut index: std::collections::HashMap<Id, Vec<Id>> = std::collections::HashMap::new();
    for id in order {
        if let Some(e) = state.post(id).filter(|e| !e.post.root_id.is_empty()) {
            index.entry(e.post.root_id.clone()).or_default().push(id.clone());
        }
    }
    index
}

/// `timeline_replies`: the root's replies in the channel timeline (from [`reply_index`]).
fn thread_summary_with(state: &crate::session::ServerState, root_id: &str, timeline_replies: &[Id]) -> ThreadSummary {
    let post = state.post(root_id).map(|e| &e.post);
    let thread = state.thread(root_id);
    // Loaded replies (the thread, and the channel's timeline: with collapsed reply threads off the
    // server reports no reply count, so like Mattermost's web app the loaded replies are counted),
    // newest first.
    let mut loaded: Vec<&mm_api::models::Post> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let thread_ids = thread.map(|t| t.order.as_slice()).unwrap_or(&[]);
    for id in thread_ids.iter().chain(timeline_replies) {
        if let Some(reply) = state.post(id).map(|e| &e.post) {
            if reply.root_id == root_id && reply.delete_at == 0 && seen.insert(reply.id.as_str()) {
                loaded.push(reply);
            }
        }
    }
    loaded.sort_by_key(|p| std::cmp::Reverse(p.create_at));
    let replies = thread.map(|t| t.reply_count).unwrap_or(0).max(post.map(|p| p.reply_count).unwrap_or(0)).max(loaded.len() as i64);
    let last_reply_at = thread
        .map(|t| t.last_reply_at)
        .unwrap_or(0)
        .max(post.map(|p| p.last_reply_at).unwrap_or(0))
        .max(loaded.first().map(|p| p.create_at).unwrap_or(0));
    let mut participants: Vec<Id> = match (thread, post) {
        (Some(t), _) if !t.participants.is_empty() => t.participants.clone(),
        (_, Some(p)) if !p.participants.is_empty() => p.participants.iter().map(|u| u.id.clone()).collect(),
        _ => Vec::new(),
    };
    if participants.is_empty() {
        for p in &loaded {
            if !p.user_id.is_empty() && !participants.contains(&p.user_id) {
                participants.push(p.user_id.clone());
            }
        }
    }
    participants.truncate(4);
    ThreadSummary { replies, last_reply_at, participants }
}

/// Everything a row needs, copied out of the store so no borrow outlives the gather step.
struct PostVm {
    user_id: Id,
    name: SharedString,
    is_bot: bool,
    create_at: i64,
    edit_at: i64,
    pinned: bool,
    saved: bool,
    pending: bool,
    /// Sending (muted), sent or failed: how the body looks.
    look: SendLook,
    failed: Option<String>,
    ephemeral: bool,
    deleted: bool,
    lock: LockMark,
    body_note: Option<SharedString>,
    has_text: bool,
    status_emoji: Option<(String, SharedString)>,
    reference: Option<Reference>,
    footer: Option<Footer>,
    /// Without collapsed reply threads: the root's reply count, shown as a clickable comment icon
    /// next to the time (like Mattermost's web app).
    reply_chip: Option<i64>,
    reactions: Vec<ReactionGroup>,
    files: Vec<FileInfo>,
    /// Decrypted (lock badge), the server's encrypted blobs, or ordinary attachments.
    files_view: super::media::FilesView,
    embeds: Vec<Embed>,
    attachments: Option<serde_json::Value>,
    /// The message of a voice call: a card instead of its text.
    call: Option<crate::calls::CallCard>,
    can_edit: bool,
    can_delete: bool,
    icon_override: Option<String>,
    /// `/me` post: rendered as "* Name text" in italics.
    me_action: bool,
    /// The message is just the URL of an image/GIF the server embeds (GIF picker, pasted
    /// giphy link): like Discord, the embed replaces the link text.
    media_link_only: bool,
    /// "urgent" / "important" (message priority), "" for none.
    priority: String,
    requested_ack: bool,
    /// User ids that acknowledged the post.
    acks: Vec<Id>,
    /// Encrypted form shown instead of the text (reveal off).
    sealed: Option<SharedString>,
}

impl MessagePane {
    fn gather(&self, id: &str, want_reference: bool, cx: &App) -> Option<PostVm> {
        let state = &self.session.read(cx).state;
        let entry = state.post(id)?;
        let post = &entry.post;
        let call = post.kind == mm_api::calls::POST_TYPE;
        let user = state.user(&post.user_id);
        let webhook_name = post.prop_str("override_username").filter(|n| !n.is_empty() && post.from_webhook());
        let name: SharedString = match webhook_name {
            Some(n) => n.to_string().into(),
            None => state.display_name(&post.user_id).into(),
        };
        let reveal = super::encryption::reveal_enabled(&post.channel_id, cx);
        let (lock, body_note) = match (&entry.revealed, post.is_encrypted()) {
            (_, true) if !reveal => (LockMark::Sealed, None),
            (Some(Revealed::Text { verified, .. }), _) => (
                match verified {
                    Trust::Verified => LockMark::Verified,
                    Trust::Trusted => LockMark::Ok,
                    Trust::Unverified => LockMark::Unverified,
                },
                None,
            ),
            (Some(Revealed::Failed(RevealError::NoIdentity)), _) => (LockMark::NoKeys, Some("Encrypted message".into())),
            (Some(Revealed::Failed(RevealError::NotForThisDevice)), _) => {
                (LockMark::NotForDevice, Some(format!("Encrypted message · not readable on this {}", crate::ui::DEVICE).into()))
            }
            (Some(Revealed::Failed(err)), _) => {
                let reason = match err {
                    RevealError::Other(s) if s.is_empty() => "Couldn't decrypt this message".to_string(),
                    other => format!("Couldn't decrypt this message — {other}"),
                };
                (LockMark::Failed, Some(reason.into()))
            }
            (None, true) => (LockMark::Ok, Some("Decrypting…".into())),
            (None, false) if plain_in_private(state, post, cx) => (LockMark::Plain, None),
            (None, false) => (LockMark::None, None),
        };
        let deleted = post.delete_at > 0;
        let (files, files_view) = post_files(entry, &lock);
        let text = state.post_text(id);
        let reference = (want_reference && !post.root_id.is_empty()).then(|| {
            let root = state.post(&post.root_id);
            Reference {
                root_id: post.root_id.clone(),
                user_id: root.map(|r| r.post.user_id.clone()).unwrap_or_default(),
                name: root.map(|r| state.display_name(&r.post.user_id)).unwrap_or_else(|| "Original message".into()).into(),
                preview: match root {
                    Some(r) if r.post.delete_at > 0 => "(message deleted)".into(),
                    Some(r) => {
                        let plain = markdown_view::plain_preview(state.post_text(&r.post.id), 140);
                        if plain.is_empty() && !r.files().is_empty() { "Attachment".into() } else { plain.into() }
                    }
                    None => "Open the thread to see it".into(),
                },
            }
        });
        // The footer is the CRT presentation; without CRT the replies are inline and the root
        // gets a reply-count chip in its header instead.
        let root_in_channel = self.scope == Scope::Channel && post.root_id.is_empty();
        let summary = root_in_channel
            .then(|| thread_summary_with(state, id, self.reply_index.get(id).map(Vec::as_slice).unwrap_or(&[])))
            .filter(|t| t.replies > 0);
        let (footer, reply_chip) = match summary {
            Some(t) if state.crt_enabled() => (
                Some(Footer {
                    replies: t.replies,
                    last_reply_at: t.last_reply_at,
                    participants: t.participants,
                    following: state.thread(id).map(|t| t.following).or(post.is_following).unwrap_or(false),
                    unread: state.thread(id).is_some_and(|t| t.unread_replies > 0),
                }),
                None,
            ),
            Some(t) => (None, Some(t.replies)),
            None => (None, None),
        };
        // The server can't embed a link it can't read: a decrypted message that is just a GIF
        // link (GIF picker) gets its image embed here (fetched directly, see `ImageKey::Direct`).
        let sealed_gif = (reveal && post.is_encrypted() && matches!(entry.revealed, Some(crate::session::Revealed::Text { .. })))
            .then(|| text.trim())
            .filter(|t| t.starts_with("https://") && !t.chars().any(char::is_whitespace) && super::lightbox::is_gif_service(t))
            .map(str::to_string);
        Some(PostVm {
            user_id: post.user_id.clone(),
            name,
            is_bot: user.is_some_and(|u| u.is_bot) || post.from_webhook() || post.from_bot(),
            create_at: post.create_at,
            edit_at: if call { 0 } else { post.edit_at },
            pinned: post.is_pinned,
            saved: state.is_saved(id),
            pending: entry.is_pending(),
            look: send_look(entry),
            failed: match &entry.state {
                crate::session::SendState::Failed(reason) => Some(reason.clone()),
                _ => None,
            },
            ephemeral: post.is_ephemeral(),
            deleted,
            lock: lock.clone(),
            body_note,
            has_text: !text.trim().is_empty(),
            status_emoji: state.custom_status(&post.user_id).filter(|s| !s.emoji.is_empty()).map(|s| (s.emoji, s.text.into())),
            reference,
            footer,
            reply_chip,
            reactions: if deleted { Vec::new() } else { state.reactions(id) },
            files: if deleted { Vec::new() } else { files },
            files_view,
            embeds: if deleted { Vec::new() } else if let Some(url) = &sealed_gif { vec![image_embed(url)] } else { post.metadata.embeds.clone() },
            // The Calls plugin repeats its text in an attachment, for clients that don't know it.
            attachments: post.props.get("attachments").filter(|_| !call).filter(|v| v.as_array().is_some_and(|a| !a.is_empty())).cloned(),
            call: crate::calls::CallCard::new(post, &self.session, cx),
            // Encrypted posts are resealed on edit, so only posts this device can read are editable.
            can_edit: state.can_edit(id)
                && (!post.is_encrypted() || matches!(entry.revealed, Some(crate::session::Revealed::Text { .. }))),
            can_delete: state.can_delete(id),
            icon_override: post.prop_str("override_icon_url").filter(|u| !u.is_empty() && post.from_webhook()).map(str::to_string),
            me_action: post.kind == "me",
            media_link_only: !deleted && (sealed_gif.is_some() || is_media_link_only(text, &post.metadata.embeds)),
            priority: post.metadata.priority.as_ref().map(|p| p.priority.clone()).unwrap_or_default(),
            requested_ack: post.metadata.priority.as_ref().is_some_and(|p| p.requested_ack),
            acks: post.metadata.acknowledgements.iter().filter(|a| a.acknowledged_at > 0).map(|a| a.user_id.clone()).collect(),
            sealed: (lock == LockMark::Sealed).then(|| sealed_form(post)),
        })
    }

    pub(super) fn md_render(&self, id: &str, ix: usize) -> MdRender {
        MdRender {
            id: format!("{}-{}", self.seed, id).into(),
            order: ix as u64 * 1000,
            on_link: self.on_link.clone(),
            emoji_image: self.emoji_image.clone(),
            selectable: true,
            edited: None,
            animate_emoji: super::media::gif_animates(self.display.gifs, self.gif_active, self.hovered.as_deref() == Some(id)),
            emoji_image_size: markdown_view::EMOJI_IMAGE,
        }
    }

    pub(super) fn render_post_row(
        &mut self,
        ix: usize,
        id: &Id,
        grouped: bool,
        reference: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(vm) = self.gather(id, reference, cx) else { return Empty.into_any_element() };
        let editing = self.editing.as_ref().filter(|(e, ..)| e == id).map(|(_, editor, _)| editor.clone());
        let selected = self.selected.as_deref() == Some(id.as_str());
        let flashing = self.flash.as_deref() == Some(id.as_str());
        let menu_open = self.menu_row.as_deref() == Some(id.as_str());
        let d = self.display;

        // ---- body
        let mut body = div().w_full().min_w_0().flex().flex_col().gap(px(L::BODY_GAP));
        let mut mentions_me = false;
        if let Some(editor) = editing {
            body = body.child(editor);
        } else if vm.deleted {
            body = body.child(note_line("(message deleted)"));
        } else {
            if let Some(sealed) = vm.sealed.clone() {
                body = body.child(sealed_block(sealed));
            } else if let Some(note) = vm.body_note.clone().filter(|_| matches!(vm.lock, LockMark::NoKeys | LockMark::NotForDevice)) {
                // Unreadable here, nothing wrong: one short muted line, no warning styling.
                body = body.child(locked_line(note));
            } else if let Some(note) = vm.body_note.clone() {
                body = body.child(note_line(note));
            } else if vm.media_link_only && !self.collapsed_previews.contains(id) && settings(cx).show_link_previews {
                // Only the embed below shows (keeps the "(edited)" marker).
                if vm.edit_at > 0 {
                    body = body.child(self.edited_marker(id, vm.edit_at, cx));
                }
            } else if vm.me_action && vm.has_text {
                let plain = me_action_text(self.session.read(cx).state.post_text(id));
                let edited = (vm.edit_at > 0).then(|| self.edited_marker(id, vm.edit_at, cx));
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(d.font))
                                .line_height(px(d.line))
                                .italic()
                                .text_color(color(palette::MUTED_2))
                                .child(SharedString::from(format!("{} {plain}", vm.name))),
                        )
                        .children(edited),
                );
            } else if let Some(call) = &vm.call {
                body = body.child(call.render(id, &self.session));
            } else if vm.has_text {
                let doc = markdown_view::rendered_post(&self.session, id, cx);
                mentions_me = doc.mentions_me && vm.user_id != self.session.read(cx).state.me;
                // Large emoji (Discord's 48 px; 32 px in the compact layout).
                let jumbo = d.jumbo.then_some(if d.compact { L::JUMBO_EMOJI_COMPACT } else { L::JUMBO_EMOJI });
                let r = MdRender { edited: (vm.edit_at > 0).then(|| id.clone()), ..self.md_render(id, ix) };
                let md = markdown_view::render(&doc, &r, jumbo, cx);
                // Text size (Settings → Appearance); large emoji keep their own size.
                let md = if doc.jumbo && jumbo.is_some() { md } else { md.text_size(px(d.font)).line_height(px(d.line)) };
                // While sending, the text is muted; only the colour changes once it is sent.
                let md = md.when(vm.look == SendLook::Sending, |md| md.text_color(color(palette::MUTED)));
                body = body.child(md);
                if !doc.images.is_empty() && settings(cx).show_inline_images {
                    body = body.child(dimmed(vm.look, self.render_inline_images(id, &doc.images, window, cx)));
                }
            } else if vm.edit_at > 0 {
                body = body.child(self.edited_marker(id, vm.edit_at, cx));
            }
            if !vm.files.is_empty() {
                body = body.child(dimmed(vm.look, self.render_files(id, &vm.files, &vm.files_view, window, cx)));
            }
            if let Some(attachments) = &vm.attachments {
                body = body.children(self.render_slack_attachments(id, ix, attachments, cx).into_iter().map(|a| dimmed(vm.look, a)));
            }
            if !vm.embeds.is_empty() && !self.collapsed_previews.contains(id) && settings(cx).show_link_previews {
                let embeds = self.render_embeds(id, ix, &vm.embeds, vm.attachments.is_some(), window, cx);
                body = body.children(embeds.into_iter().map(|e| dimmed(vm.look, e)));
            }
        }
        if let Some(reason) = &vm.failed {
            body = body.child(self.failed_line(id, reason, cx));
        }
        if vm.ephemeral {
            body = body.child(self.ephemeral_line(id, cx));
        }
        if !vm.reactions.is_empty() {
            body = body.child(self.render_reactions(id, &vm.reactions, cx));
        }
        if vm.requested_ack && !vm.deleted {
            body = body.child(self.render_acks(id, &vm.acks, cx));
        }
        if let Some(footer) = &vm.footer {
            body = body.child(self.render_footer(id, footer, cx));
        }
        // A grouped row has no header: its reply chip goes under the body.
        if let Some(n) = vm.reply_chip.filter(|_| grouped) {
            body = body.child(div().flex().child(self.reply_chip(id, n, cx)));
        }

        // ---- gutter + header
        let gutter = if grouped || d.compact {
            // Compact mode has no avatars: the time sits in the gutter (always on the first line
            // of a group, on hover for the rest), like Discord's compact layout.
            let time_line = if d.compact && !grouped { px(L::NAME_LINE) } else { px(d.line) };
            div()
                .w(px(if d.compact { L::COMPACT_GUTTER } else { AVATAR }))
                .flex_none()
                .h(time_line)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(metrics::SMALL_FONT - 1.5))
                .text_color(color(palette::PLACEHOLDER))
                .when(grouped, |this| this.relative())
                // A continuation has no header line: its lock shows with its hover time, inside the
                // compact gutter, in the gap after the avatar column otherwise.
                .when_some(lock_mark(&vm.lock).filter(|_| grouped && d.compact), |this, lock| {
                    this.gap(px(3.)).child(div().invisible().group_hover("post", |s| s.visible()).child(lock))
                })
                .child(
                    div()
                        .when(grouped, |this| this.invisible().group_hover("post", |s| s.visible()))
                        .when(grouped && !d.compact && vm.lock != LockMark::None, |this| this.pr(px(2.)))
                        // Without AM/PM in the avatar column, where "12:01 PM" doesn't fit.
                        .child(SharedString::from(if grouped && !d.compact {
                            time::clock_short_as(vm.create_at, d.clock24)
                        } else {
                            time::clock_as(vm.create_at, d.clock24)
                        })),
                )
                .when_some(lock_mark_sized(&vm.lock, 11.).filter(|_| grouped && !d.compact), |this, lock| {
                    this.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(-13.))
                            .flex()
                            .items_center()
                            .invisible()
                            .group_hover("post", |s| s.visible())
                            .child(lock),
                    )
                })
                .into_any_element()
        } else {
            let user_id = vm.user_id.clone();
            let face = match vm.icon_override.as_ref().map(|url| self.external_image(url, cx)) {
                Some(Some(path)) => img(path).size(px(AVATAR)).rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
                _ => ui::avatar(&self.session, &vm.user_id, px(AVATAR), false, cx),
            };
            div()
                .id("avatar")
                .flex_none()
                .mt(px(1.))
                .cursor_pointer()
                .child(face)
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| this.open_profile(user_id.clone(), event.position(), cx)))
                .into_any_element()
        };

        let mut content = div().flex_1().min_w_0().flex().flex_col();
        if !grouped {
            content = content.child(self.render_header(id, &vm, cx));
        }
        content = content.child(body);

        // ---- row
        let highlight = mentions_me || flashing;
        let post_id = id.clone();
        let hover_id = id.clone();
        let weak = cx.weak_entity();
        let menu_id = id.clone();
        let (can_edit, can_delete, pinned, saved, channel_scope) =
            (vm.can_edit, vm.can_delete, vm.pinned, vm.saved, self.scope == Scope::Channel);

        let picking = matches!(&self.overlay, super::pane::Overlay::Emoji { target: EmojiTarget::React(t), .. } if t == id);
        let row_active = match &self.toolbar_hover {
            // The pointer is on a toolbar: only that row is active.
            Some(t) => t == id,
            None => self.hovered.as_deref() == Some(id.as_str()),
        } || menu_open
            || picking;
        let row = div()
            .id(ElementId::Name(format!("{}-{}", self.seed, id).into()))
            .group("post")
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .pl(px(L::ROW_PAD_L - 2.))
            .pr(px(L::ROW_PAD_R))
            .py(px(L::ROW_PAD_Y))
            .when(highlight, |this| this.py(px(L::ROW_PAD_Y + 2.)))
            .border_l_2()
            .border_color(if highlight { color(palette::WARNING) } else { gpui::transparent_black() })
            .when(mentions_me, |this| this.bg(color_a(palette::HIGHLIGHT_BG)))
            // A jump target (search result, permalink, reply quote) flashes in the accent colour
            // for a moment, so it can't be mistaken for a mention's permanent highlight.
            .when(flashing, |this| this.bg(color(palette::ACCENT).opacity(0.16)).border_color(color(palette::ACCENT)))
            // The hover highlight follows the active row (the one whose toolbar shows), not the
            // row physically under the pointer.
            .when(!highlight && row_active, |this| this.bg(color(palette::HOVER).opacity(0.45)))
            .when(selected, |this| this.bg(color(palette::HOVER).opacity(0.7)).border_color(color(palette::ACCENT)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.row_hover(&hover_id, *hovered, cx)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.modifiers().alt {
                    this.mark_unread_from(&post_id, cx);
                }
            }))
            .when_some(vm.reference.as_ref(), |this, reference| this.child(self.render_reference(reference, cx)))
            .child(div().flex().items_start().gap(px(if d.compact { L::COMPACT_GUTTER_GAP } else { L::AVATAR_GAP })).child(gutter).child(content))
            .when(!vm.deleted && !vm.pending && vm.failed.is_none(), |this| {
                this.child(self.render_toolbar(id, &vm, row_active || selected, cx))
            });

        // The group gap is padding on a wrapper: the list measures the row's own box, so a
        // margin on the row itself would not be counted and rows would overlap.
        let gap = if grouped {
            0.
        } else if d.compact {
            L::COMPACT_GROUP_GAP
        } else {
            L::GROUP_GAP
        };
        if vm.deleted {
            return div().w_full().pt(px(gap)).child(row).into_any_element();
        }
        let row = row.context_menu(move |menu, window, cx| {
            post_menu(menu, weak.clone(), menu_id.clone(), can_edit, can_delete, pinned, saved, channel_scope, window, cx)
        });
        // The menu renders inside this wrapper, so its focus path passes the shortcut handlers.
        self.menu_shortcuts(div().w_full().pt(px(gap)).child(row), id, can_edit, can_delete, cx).into_any_element()
    }

    /// The shortcut letters shown in the message menus, live while one of this row's menus is
    /// open (focus is in the menu, which sits inside the row): run the item, close the menu.
    fn menu_shortcuts(&self, row: Div, id: &Id, can_edit: bool, can_delete: bool, cx: &mut Context<Self>) -> Div {
        fn on<A: Action>(
            row: Div,
            id: &Id,
            cx: &mut Context<MessagePane>,
            f: impl Fn(&mut MessagePane, &Id, &mut Window, &mut Context<MessagePane>) + 'static,
        ) -> Div {
            let id = id.clone();
            row.on_action(cx.listener(move |this, _: &A, window, cx| {
                // Closes the menu (it holds the focus).
                window.dispatch_action(Box::new(gpui_base::actions::Cancel), cx);
                f(this, &id, window, cx);
            }))
        }
        let mut row = row;
        if can_edit {
            row = on::<EditMessage>(row, id, cx, |this, id, window, cx| this.start_edit(id, window, cx));
        }
        if can_delete {
            row = on::<DeleteMessage>(row, id, cx, |this, id, window, cx| this.confirm_delete(id, false, window, cx));
        }
        row = on::<ReplyToMessage>(row, id, cx, |this, id, window, cx| this.start_reply(id, window, cx));
        row = on::<OpenThread>(row, id, cx, |this, id, _, cx| this.open_thread_of(id, cx));
        row = on::<CopyText>(row, id, cx, |this, id, _, cx| this.copy_text(id, cx));
        row = on::<CopyLink>(row, id, cx, |this, id, _, cx| this.copy_link(id, cx));
        row = on::<TogglePin>(row, id, cx, |this, id, _, cx| this.toggle_pin(id, cx));
        row = on::<MarkUnread>(row, id, cx, |this, id, _, cx| this.mark_unread_from(id, cx));
        row = on::<ToggleSave>(row, id, cx, |this, id, _, cx| this.toggle_save(id, cx));
        on::<AddReaction>(row, id, cx, |this, id, window, cx| {
            let at = window.mouse_position();
            this.open_emoji_picker(EmojiTarget::React(id.clone()), at, window, cx)
        })
    }

    /// The pointer entered or left a message row. The hover toolbar sticks out over the row above
    /// its message, so a move up toward it crosses that row: switching to the row above (or
    /// clearing on leave) waits a moment, and reaching the toolbar cancels it.
    fn row_hover(&mut self, id: &Id, entered: bool, cx: &mut Context<Self>) {
        const GRACE: std::time::Duration = std::time::Duration::from_millis(180);
        let current = self.hovered.clone();
        if entered {
            // Rows under a hovered toolbar are occluded: entering one means the pointer left it.
            if self.toolbar_hover.as_ref().is_some_and(|t| t != id) {
                self.toolbar_hover = None;
            }
            if current.as_ref() == Some(id) {
                self.hover_grace = None;
                return;
            }
            let upward = current.as_ref().and_then(|c| self.row_of(c)).zip(self.row_of(id)).is_some_and(|(c, n)| n < c);
            if upward && self.toolbar_hover.is_none() {
                let target = id.clone();
                self.hover_grace = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(GRACE).await;
                    this.update(cx, |this, cx| {
                        this.hover_grace = None;
                        if this.toolbar_hover.is_none() {
                            this.hovered = Some(target);
                            cx.notify();
                        }
                    })
                    .ok();
                }));
                return;
            }
            self.hover_grace = None;
            self.hovered = Some(id.clone());
            cx.notify();
        } else if current.as_ref() == Some(id) && self.toolbar_hover.is_none() && self.hover_grace.is_none() {
            let target = id.clone();
            self.hover_grace = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(GRACE).await;
                this.update(cx, |this, cx| {
                    this.hover_grace = None;
                    if this.toolbar_hover.is_none() && this.hovered.as_ref() == Some(&target) {
                        this.hovered = None;
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
    }

    fn render_header(&mut self, id: &Id, vm: &PostVm, cx: &mut Context<Self>) -> Div {
        let user_id = vm.user_id.clone();
        let full_time: SharedString = time::full(vm.create_at).into();
        let org = self.session.read(cx).state.user(&vm.user_id).and_then(|u| ui::org_badge(u, cx));
        // One centre line for name, badges, time and marks (icons on a baseline sat low).
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(L::NAME_LINE))
            .mb(px(L::NAME_BODY_GAP))
            .min_w_0()
            // Compact rows have the time in the gutter: the lock goes right after it, before the
            // name, so it sits next to the time in both layouts.
            .when_some(lock_mark(&vm.lock).filter(|_| self.display.compact), |this, lock| this.child(lock))
            .child(
                div()
                    .id("author")
                    .flex_shrink_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(metrics::NAME_FONT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(palette::TEXT))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(vm.name.clone())
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| this.open_profile(user_id.clone(), event.position(), cx))),
            )
            .children(org)
            .when(vm.is_bot, |this| this.child(ui::bot_tag()))
            .when(!vm.priority.is_empty(), |this| this.child(priority_label(&vm.priority)));
        if let Some((emoji, text)) = &vm.status_emoji {
            let glyph: SharedString = super::md::emoji_unicode(emoji).unwrap_or_else(|| "💬".to_string()).into();
            header = header.child(
                div().id("status").flex_none().text_size(px(metrics::UI_FONT)).child(glyph).when(!text.is_empty(), |this| this.tooltip(ui::tooltip(text.clone()))),
            );
        }
        // Compact rows show the time in the gutter instead.
        if !self.display.compact {
            header = header.child(
                div()
                    .id("time")
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(color(palette::MUTED))
                    .child(SharedString::from(time::clock_as(vm.create_at, self.display.clock24)))
                    .tooltip(ui::tooltip(full_time)),
            );
        }
        if !self.display.compact {
            header = header.children(lock_mark(&vm.lock));
        }
        if vm.pinned {
            header = header.child(mark("pin", Ic::Pin, color(palette::MUTED), "Pinned"));
        }
        if vm.saved {
            header = header.child(mark("saved", Ic::BookmarkFill, color(palette::ACCENT), "Saved"));
        }
        if let Some(n) = vm.reply_chip {
            header = header.child(self.reply_chip(id, n, cx));
        }
        header
    }

    fn edited_marker(&mut self, id: &Id, edit_at: i64, cx: &mut Context<Self>) -> AnyElement {
        let post_id = id.clone();
        let tip: SharedString = format!("Edited {}", time::full(edit_at)).into();
        div()
            .id("edited")
            .text_size(px(metrics::SMALL_FONT))
            .line_height(px(14.))
            .text_color(color(palette::PLACEHOLDER))
            .cursor_pointer()
            .hover(|s| s.text_color(color(palette::MUTED)))
            .child("(edited)")
            .tooltip(ui::tooltip(tip))
            .on_click(cx.listener(move |this, _, window, cx| {
                super::dialogs::open_edit_history(this.session.clone(), post_id.clone(), window, cx);
            }))
            .into_any_element()
    }

    fn render_reference(&self, reference: &Reference, cx: &mut Context<Self>) -> AnyElement {
        let root_id = reference.root_id.clone();
        let avatar = if reference.user_id.is_empty() {
            Empty.into_any_element()
        } else {
            ui::avatar(&self.session, &reference.user_id, px(16.), false, cx)
        };
        div()
            .id("reference")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .mb(px(L::REPLY_LINE_GAP))
            .min_w_0()
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(color(palette::MUTED))
            .hover(|s| s.text_color(color(palette::TEXT)))
            // Elbow connector from the avatar column up to the reference line.
            .child(
                div().w(px(AVATAR + 10.)).h_full().flex_none().relative().child(
                    div()
                        .absolute()
                        .left(px(AVATAR / 2. - 1.))
                        .top(px(11.))
                        .w(px(AVATAR / 2. + 6.))
                        .h(px(12.))
                        .border_l_2()
                        .border_t_2()
                        .rounded_tl(px(6.))
                        .border_color(color(palette::SELECTED)),
                ),
            )
            .child(avatar)
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(color(palette::MUTED_2)).child(reference.name.clone()))
            .child(div().flex_1().min_w_0().truncate().child(reference.preview.clone()))
            .tooltip(ui::tooltip("Jump to the original message (⇧-click opens the thread)"))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.modifiers().shift || this.row_of(&root_id).is_none() {
                    cx.emit(ConversationEvent::OpenThread(root_id.clone()));
                } else {
                    this.scroll_to_post(&root_id, true, cx);
                }
            }))
            .into_any_element()
    }

    /// "Acknowledge" chip of a post that requested acknowledgements, with who acknowledged.
    fn render_acks(&self, id: &Id, acks: &[Id], cx: &mut Context<Self>) -> AnyElement {
        let (mine, names) = {
            let state = &self.session.read(cx).state;
            (acks.iter().any(|u| *u == state.me), acks.iter().map(|u| if *u == state.me { "You".to_string() } else { state.display_name(u) }).collect::<Vec<_>>())
        };
        let tip: SharedString = if names.is_empty() { "Nobody has acknowledged this yet".into() } else { format!("Acknowledged by {}", super::rows::join_names(&names)).into() };
        let post_id = id.clone();
        div()
            .id("ack")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(10.))
            .mt(px(4.))
            .rounded(px(8.))
            .border_1()
            .cursor_pointer()
            .text_size(px(metrics::UI_FONT - 1.))
            .when(mine, |d| d.border_color(color(palette::ACCENT).opacity(0.7)).bg(color_a(palette::MENTION_BG)).text_color(color(palette::TEXT)))
            .when(!mine, |d| d.border_color(color(palette::BORDER)).text_color(color(palette::MUTED_2)).hover(|s| s.bg(color(palette::HOVER))))
            .child(icon(Ic::CircleCheck).with_size(px(15.)))
            .child(if mine { "Acknowledged" } else { "Acknowledge" })
            .when(!acks.is_empty(), |d| d.child(div().font_weight(FontWeight::SEMIBOLD).child(SharedString::from(acks.len().to_string()))))
            .tooltip(ui::tooltip(tip))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.session.update(cx, |s, cx| s.acknowledge(&post_id, !mine, cx));
            }))
            .into_any_element()
    }

    /// Comment icon + reply count of a thread root (collapsed reply threads off); opens the thread.
    fn reply_chip(&self, id: &Id, replies: i64, cx: &mut Context<Self>) -> AnyElement {
        let open_id = id.clone();
        let tip: SharedString = if replies == 1 { "1 reply · open thread".into() } else { format!("{replies} replies · open thread").into() };
        div()
            .id("reply-count")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(5.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(color(palette::MUTED))
            .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::LINK)))
            .child(icon(Ic::Thread).with_size(px(13.)))
            .child(SharedString::from(replies.to_string()))
            .tooltip(ui::tooltip(tip))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(ConversationEvent::OpenThread(open_id.clone()));
            }))
            .into_any_element()
    }

    fn render_footer(&self, id: &Id, footer: &Footer, cx: &mut Context<Self>) -> AnyElement {
        let open_id = id.clone();
        let follow_id = id.clone();
        let following = footer.following;
        let replies: SharedString =
            if footer.replies == 1 { "1 reply".into() } else { format!("{} replies", footer.replies).into() };
        let mut row = div()
            .id("thread-footer")
            .flex()
            .flex_none()
            .self_start()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .mt(px(4.))
            .px(px(6.))
            .ml(px(-6.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(metrics::UI_FONT - 0.5))
            .hover(|s| s.bg(color(palette::HOVER)));
        if footer.unread {
            row = row.child(div().size(px(6.)).rounded_full().bg(color(palette::ACCENT)));
        }
        for user in &footer.participants {
            row = row.child(ui::avatar(&self.session, user, px(20.), false, cx));
        }
        row.child(div().ml(px(2.)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::LINK)).child(replies))
            .when(footer.last_reply_at > 0, |this| {
                this.child(
                    div()
                        .text_color(color(palette::MUTED))
                        .child(SharedString::from(format!("Last reply {}", time::relative(footer.last_reply_at)))),
                )
            })
            .child(
                div()
                    .id("follow")
                    .invisible()
                    .group_hover("post", |s| s.visible())
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(3.))
                    .text_size(px(metrics::SMALL_FONT))
                    .text_color(if following { color(palette::MUTED_2) } else { color(palette::MUTED) })
                    .hover(|s| s.bg(color(palette::SELECTED)).text_color(color(palette::TEXT)))
                    .child(if following { "Following" } else { "Follow" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.session.update(cx, |s, cx| s.follow_thread(&follow_id, !following, cx));
                    })),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConversationEvent::OpenThread(open_id.clone()))))
            .into_any_element()
    }

    fn failed_line(&self, id: &Id, reason: &str, cx: &mut Context<Self>) -> AnyElement {
        let (retry_id, discard_id) = (id.clone(), id.clone());
        let link = |label: &'static str| {
            div().id(label).cursor_pointer().text_color(color(palette::LINK)).hover(|s| s.underline()).child(label)
        };
        let reason: SharedString = if reason.is_empty() {
            "Failed to send".into()
        } else if reason == crate::session::store::NOT_SENT_YET || reason.starts_with("Couldn't") {
            reason.to_string().into()
        } else {
            format!("Failed to send — {reason}").into()
        };
        // The reason and the links wrap next to the icon, so a long reason never pushes Retry and
        // Delete out of view.
        let line = px(18.);
        div()
            .flex()
            .items_start()
            .gap(px(6.))
            .text_size(px(metrics::SMALL_FONT + 1.))
            .line_height(line)
            .text_color(color(palette::DANGER))
            .child(div().flex_none().h(line).flex().items_center().child(icon(Ic::Alert).with_size(px(13.))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(6.))
                    .child(div().min_w_0().child(reason))
                    .child("·")
                    .child(link("Retry").on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.retry_post(&retry_id, cx));
                    })))
                    .child("·")
                    .child(link("Delete").on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.discard_failed(&discard_id, cx));
                    }))),
            )
            .into_any_element()
    }

    fn ephemeral_line(&self, id: &Id, cx: &mut Context<Self>) -> AnyElement {
        let dismiss_id = id.clone();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(metrics::SMALL_FONT))
            .text_color(color(palette::MUTED))
            .child(icon(Ic::Eye).with_size(px(12.)))
            .child("Only visible to you")
            .child("·")
            .child(
                div()
                    .id("dismiss")
                    .cursor_pointer()
                    .text_color(color(palette::LINK))
                    .hover(|s| s.underline())
                    .child("Dismiss")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.discard_failed(&dismiss_id, cx));
                    })),
            )
            .into_any_element()
    }

    fn render_reactions(&self, id: &Id, groups: &[ReactionGroup], cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().flex().flex_wrap().items_center().gap(px(L::CHIP_GAP)).pb(px(4.));
        for (ix, group) in groups.iter().take(40).enumerate() {
            let (post_id, emoji) = (id.clone(), group.emoji.clone());
            let glyph = self.emoji_glyph(&group.emoji, px(L::CHIP_EMOJI), cx);
            let session = self.session.clone();
            let (tip_post, tip_emoji) = (id.clone(), group.emoji.clone());
            row = row.child(
                div()
                    .id(("reaction", ix))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(L::CHIP_H))
                    .px(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(group.mine, |this| {
                        this.border_color(color(palette::ACCENT)).bg(color(palette::ACCENT).opacity(0.15)).text_color(color(palette::ACCENT))
                    })
                    .when(!group.mine, |this| {
                        this.border_color(gpui::transparent_black())
                            .bg(color(palette::HOVER))
                            .text_color(color(palette::MUTED_2))
                            .hover(|s| s.bg(color(palette::SELECTED)))
                    })
                    .child(glyph)
                    .child(SharedString::from(group.users.len().to_string()))
                    .tooltip(move |window, cx| {
                        let text = reaction_tooltip(&session, &tip_post, &tip_emoji, cx);
                        gpui_component::tooltip::Tooltip::new(text).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.react(&post_id, &emoji, cx))),
            );
        }
        let post_id = id.clone();
        row.child(
            div()
                .id("add-reaction")
                .flex()
                .items_center()
                .justify_center()
                .h(px(28.))
                .w(px(34.))
                .rounded(px(8.))
                .bg(color(palette::HOVER))
                .text_color(color(palette::MUTED))
                .cursor_pointer()
                .invisible()
                .group_hover("post", |s| s.visible())
                .hover(|s| s.bg(color(palette::HOVER)).text_color(color(palette::TEXT)))
                .child(icon(Ic::SmilePlus).with_size(px(17.)))
                .tooltip(ui::tooltip("Add reaction"))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.open_emoji_picker(EmojiTarget::React(post_id.clone()), event.position(), window, cx)
                })),
        )
        .into_any_element()
    }

    /// An emoji by shortcode: unicode glyph, custom image, or `:name:` text.
    pub(super) fn emoji_glyph(&self, name: &str, size: Pixels, cx: &mut App) -> AnyElement {
        if let Some(unicode) = super::md::emoji_unicode(name) {
            return div().text_size(size).line_height(size + px(3.)).child(SharedString::from(unicode)).into_any_element();
        }
        match super::pane::custom_emoji_path(&self.session, name, cx) {
            Some(path) => img(path).id(SharedString::from(format!("emoji-{name}"))).size(size + px(2.)).object_fit(ObjectFit::Contain).into_any_element(),
            None => div().text_size(px(metrics::SMALL_FONT)).child(SharedString::from(format!(":{name}:"))).into_any_element(),
        }
    }

    fn render_toolbar(&self, id: &Id, vm: &PostVm, force_visible: bool, cx: &mut Context<Self>) -> AnyElement {
        // A hidden toolbar must not exist at all: an invisible element still registers its
        // (occluding) hitbox, which blocked the hover of the rows it sticks out over.
        if !force_visible {
            return Empty.into_any_element();
        }
        let quick: Vec<String> = {
            let recents = super::recent_emoji::recent(&self.session, cx);
            let defaults = settings(cx).quick_reactions;
            let popular = rustymatter_store::recent_emoji::POPULAR.iter().map(|e| e.to_string());
            recents.into_iter().chain(defaults).chain(popular).fold(Vec::new(), |mut acc, e| {
                if acc.len() < 3 && !acc.contains(&e) {
                    acc.push(e);
                }
                acc
            })
        };
        let mut bar = div()
            .id("toolbar")
            .absolute()
            .top(px(-L::TOOLBAR_RAISE))
            .right(px(L::TOOLBAR_RIGHT))
            .occlude()
            .flex()
            .items_center()
            .gap(px(1.))
            .h(px(L::TOOLBAR_H))
            .px(px(2.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(palette::BORDER))
            .bg(color(palette::POPOVER))
            .shadow_md()
            .on_hover({
                let id = id.clone();
                cx.listener(move |this, hovered: &bool, _, cx| {
                    let before = (this.hovered.clone(), this.toolbar_hover.clone());
                    if *hovered {
                        // On the toolbar: its message stays the hovered one, whatever row is under it.
                        this.hover_grace = None;
                        this.toolbar_hover = Some(id.clone());
                        this.hovered = Some(id.clone());
                    } else if this.toolbar_hover.as_deref() == Some(id.as_str()) {
                        this.toolbar_hover = None;
                    }
                    if before != (this.hovered.clone(), this.toolbar_hover.clone()) {
                        cx.notify();
                    }
                })
            });
        for (ix, emoji) in quick.into_iter().enumerate() {
            let (post_id, name) = (id.clone(), emoji.clone());
            let tip: SharedString = format!(":{emoji}:").into();
            bar = bar.child(
                div()
                    .id(("quick", ix))
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color(palette::HOVER)))
                    .child(self.emoji_glyph(&emoji, px(20.), cx))
                    .tooltip(ui::tooltip(tip))
                    .on_click(cx.listener(move |this, _, _, cx| this.react(&post_id, &name, cx))),
            );
        }
        let post_id = id.clone();
        bar = bar.child(ui::icon_button_keys("tb-react", Ic::SmilePlus, "Add reaction", "+").size(px(32.)).on_click(cx.listener(
            move |this, event: &ClickEvent, window, cx| {
                this.open_emoji_picker(EmojiTarget::React(post_id.clone()), event.position(), window, cx)
            },
        )));
        if self.scope == Scope::Channel {
            let post_id = id.clone();
            bar = bar.child(
                ui::icon_button_keys("tb-reply", Ic::Reply, "Reply", "r").size(px(32.))
                    .on_click(cx.listener(move |this, _, window, cx| this.start_reply(&post_id, window, cx))),
            );
            let post_id = id.clone();
            bar = bar.child(
                ui::icon_button_keys("tb-thread", Ic::Thread, "Open thread", "t").size(px(32.))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_thread_of(&post_id, cx))),
            );
        }
        let post_id = id.clone();
        bar = bar.child(
            ui::icon_button_keys(
                "tb-save",
                if vm.saved { Ic::BookmarkFill } else { Ic::Bookmark },
                if vm.saved { "Remove from saved" } else { "Save" },
                "s",
            ).size(px(32.))
            .when(vm.saved, |this| this.text_color(color(palette::ACCENT)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_save(&post_id, cx))),
        );
        let weak = cx.weak_entity();
        let menu_id = id.clone();
        let (can_edit, can_delete, pinned, saved, channel_scope) =
            (vm.can_edit, vm.can_delete, vm.pinned, vm.saved, self.scope == Scope::Channel);
        let open_weak = cx.weak_entity();
        let open_id = id.clone();
        bar.child(
            Button::new("tb-more")
                .ghost()
                .xsmall()
                .icon(icon(Ic::Ellipsis))
                .tooltip("More")
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                    post_menu(menu, weak.clone(), menu_id.clone(), can_edit, can_delete, pinned, saved, channel_scope, window, cx)
                })
                .on_open_change(move |open, _, cx| {
                    let open = *open;
                    let id = open_id.clone();
                    open_weak
                        .update(cx, |this, cx| {
                            if open {
                                this.menu_row = Some(id);
                            } else if this.menu_row.as_deref() == Some(id.as_str()) {
                                this.menu_row = None;
                            }
                            cx.notify();
                        })
                        .ok();
                }),
        )
        .into_any_element()
    }
}

/// "URGENT" / "IMPORTANT" label of a post with message priority.
fn priority_label(priority: &str) -> AnyElement {
    let (label, c) = match priority {
        "urgent" => ("URGENT", palette::DANGER),
        "important" => ("IMPORTANT", palette::ACCENT),
        other => (other, palette::MUTED),
    };
    div()
        .flex_none()
        .px(px(5.))
        .h(px(18.))
        .rounded(px(4.))
        .bg(color(c))
        .text_color(gpui::white())
        .text_size(px(metrics::SMALL_FONT - 2.))
        .line_height(px(18.))
        .font_weight(FontWeight::BOLD)
        .child(SharedString::from(label.to_uppercase()))
        .into_any_element()
}

/// How a post's body looks while it is sent: muted text and slightly dimmed media while
/// sending, normal once the server has it, normal with the red failure line when it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SendLook {
    Sending,
    Sent,
    Failed,
}

pub(super) fn send_look(entry: &crate::session::PostEntry) -> SendLook {
    match entry.state {
        crate::session::SendState::Sent => SendLook::Sent,
        crate::session::SendState::Pending => SendLook::Sending,
        crate::session::SendState::Failed(_) => SendLook::Failed,
    }
}

/// Media of a post (attachments, embeds): slightly dimmed while sending. Always wrapped, so the
/// switch to sent changes only the opacity, never the layout.
fn dimmed(look: SendLook, media: AnyElement) -> AnyElement {
    div().opacity(if look == SendLook::Sending { 0.7 } else { 1.0 }).child(media).into_any_element()
}

/// The attachments a row shows, and how. An encrypted post shows its decrypted attachments with
/// a lock badge; while it is shown in its encrypted form (or can't be read here) it shows what
/// the server stores instead: one "Encrypted file" blob per attachment, like Mattermost does.
fn post_files(entry: &crate::session::PostEntry, lock: &LockMark) -> (Vec<FileInfo>, super::media::FilesView) {
    use super::media::FilesView;
    let post = &entry.post;
    // A post still being encrypted shows its attachments as the sealed post will (lock badge).
    let to_be_sealed = entry.unsealed && matches!(entry.revealed, Some(Revealed::Text { .. }));
    if !post.is_encrypted() && !to_be_sealed {
        return (entry.files().to_vec(), FilesView::Plain);
    }
    match &entry.revealed {
        Some(Revealed::Text { files, .. }) if !files.is_empty() && *lock != LockMark::Sealed => (files.clone(), FilesView::Decrypted),
        _ => {
            let server: Vec<FileInfo> = if post.metadata.files.is_empty() {
                post.file_ids
                    .iter()
                    .map(|id| FileInfo { id: id.clone(), name: rustymatter_crypto::ENCRYPTED_FILE_NAME.into(), ..FileInfo::default() })
                    .collect()
            } else {
                post.metadata.files.clone()
            };
            let tip = if *lock == LockMark::Sealed { "Encrypted, toggle the lock to view" } else { "Encrypted file" };
            (server, FilesView::Sealed { tip: tip.into() })
        }
    }
}

/// Muted monospace ciphertext, clamped to three lines.
fn sealed_block(text: SharedString) -> Div {
    // Same 22px line rhythm as normal text, at most two lines, so toggling the lock rarely
    // changes the row height.
    div()
        .max_w(px(640.))
        .font_family(super::rich_text::MONO_FAMILY)
        .text_size(px(metrics::MONO_FONT - 0.5))
        .line_height(px(metrics::MESSAGE_LINE))
        .line_clamp(2)
        .text_ellipsis()
        .text_color(color(palette::PLACEHOLDER))
        .child(text)
}

/// The encrypted form of an E2EE post: the envelope's ciphertext (or the raw envelope).
fn sealed_form(post: &mm_api::models::Post) -> SharedString {
    if let Some(form) = crate::e2ee::encrypted_form(post) {
        return form.chars().take(360).collect::<String>().into();
    }
    let raw = post.prop_str(mm_api::models::E2EE_PROP).unwrap_or(&post.message);
    let parsed: Option<serde_json::Value> = serde_json::from_str(raw).ok();
    let cipher = parsed
        .as_ref()
        .and_then(|v| ["ciphertext", "ct", "body", "payload"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_str())))
        .unwrap_or(raw);
    let clipped: String = cipher.chars().take(360).collect();
    clipped.into()
}

/// "🔒 Encrypted message": a post this device can't read, in muted text with a small lock.
fn locked_line(text: SharedString) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(metrics::MESSAGE_LINE))
        .text_size(px(metrics::UI_FONT))
        .text_color(color(palette::PLACEHOLDER))
        .child(icon(Ic::Lock).with_size(px(12.)).text_color(color(palette::PLACEHOLDER)))
        .child(text)
}

fn note_line(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(metrics::UI_FONT))
        .line_height(px(metrics::MESSAGE_LINE))
        .italic()
        .text_color(color(palette::MUTED))
        .child(text.into())
}

fn mark(id: &'static str, ic: Ic, c: Hsla, tip: &'static str) -> Stateful<Div> {
    div().id(id).flex_none().flex().items_center().child(icon(ic).with_size(px(12.)).text_color(c)).tooltip(ui::tooltip(tip))
}

/// The encryption mark after the time: closed lock in the time's colour, open lock in warning
/// yellow for plain text in a private conversation, warnings for what couldn't be verified/read.
fn lock_mark(lock: &LockMark) -> Option<Stateful<Div>> {
    lock_mark_sized(lock, 12.)
}

fn lock_mark_sized(lock: &LockMark, size: f32) -> Option<Stateful<Div>> {
    let mark = |id: &'static str, ic: Ic, c: Hsla, tip: &'static str| {
        div().id(id).flex_none().flex().items_center().child(icon(ic).with_size(px(size)).text_color(c)).tooltip(ui::tooltip(tip))
    };
    Some(match lock {
        LockMark::None => return None,
        LockMark::Verified => mark("lock", Ic::Lock, color(palette::MUTED), "End-to-end encrypted · verified"),
        LockMark::Ok => mark("lock", Ic::Lock, color(palette::MUTED), "End-to-end encrypted · not verified"),
        LockMark::Unverified => mark("lock", Ic::ShieldAlert, color(palette::WARNING), "End-to-end encrypted · couldn't verify who sent this"),
        LockMark::Sealed => mark("lock", Ic::LockOpen, color(palette::PLACEHOLDER), "Encrypted message · decryption is switched off for this conversation"),
        LockMark::Failed => mark("lock", Ic::ShieldAlert, color(palette::WARNING), "Couldn't decrypt this message"),
        LockMark::Plain => mark("lock", Ic::LockOpen, color(palette::WARNING), "Not encrypted — sent as plain text"),
        LockMark::NoKeys => mark("lock", Ic::Lock, color(palette::PLACEHOLDER), NO_KEYS_TIP),
        LockMark::NotForDevice => mark("lock", Ic::Lock, color(palette::PLACEHOLDER), NOT_FOR_DEVICE_TIP),
    })
}

const NO_KEYS_TIP: &str = if cfg!(target_os = "macos") {
    "Encrypted message · encryption isn't set up on this Mac"
} else {
    "Encrypted message · encryption isn't set up on this computer"
};
const NOT_FOR_DEVICE_TIP: &str = if cfg!(target_os = "macos") {
    "Encrypted message · it wasn't encrypted for this Mac's keys, usually because it was sent before this Mac was set up or its keys were reset"
} else {
    "Encrypted message · it wasn't encrypted for this computer's keys, usually because it was sent before this computer was set up or its keys were reset"
};

/// A message sent as plain text in a DM or group DM, by a person, while this account uses
/// encryption there (with encryption off entirely every message would be flagged: noise).
fn plain_in_private(state: &crate::session::ServerState, post: &mm_api::models::Post, cx: &App) -> bool {
    let private = state.channels.get(&post.channel_id).is_some_and(|c| c.kind.is_dm_or_gm());
    let by_person = !post.is_system() && !post.from_bot() && !post.from_webhook() && !state.user(&post.user_id).is_some_and(|u| u.is_bot);
    let bot_dm = state.dm_peer(&post.channel_id).is_some_and(|u| u.is_bot);
    private && by_person && !bot_dm && super::encryption::lock_state(&post.channel_id, cx) != super::encryption::LockState::Hidden
}

/// ":tada: — You, Bruno and Dylan reacted"
fn reaction_tooltip(session: &Entity<crate::session::Session>, post_id: &str, emoji: &str, cx: &App) -> String {
    let state = &session.read(cx).state;
    let Some(group) = state.reactions(post_id).into_iter().find(|g| g.emoji == emoji) else {
        return format!(":{emoji}:");
    };
    let mut names: Vec<String> = Vec::new();
    if group.mine {
        names.push("You".into());
    }
    names.extend(group.users.iter().filter(|u| **u != state.me).map(|u| state.display_name(u)));
    format!("{} reacted with :{emoji}:", super::rows::join_names(&names))
}

#[allow(clippy::too_many_arguments)]
fn post_menu(
    menu: PopupMenu,
    pane: WeakEntity<MessagePane>,
    id: Id,
    can_edit: bool,
    can_delete: bool,
    pinned: bool,
    saved: bool,
    channel_scope: bool,
    _window: &mut Window,
    _cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    // Shortcuts show right-aligned through each item's action (R, T, E, …).
    let on = |entry: PopupMenuItem, f: fn(&mut MessagePane, &Id, &mut Window, &mut Context<MessagePane>)| {
        let (pane, id) = (pane.clone(), id.clone());
        entry.on_click(move |_, window, cx| {
            pane.update(cx, |this, cx| f(this, &id, window, cx)).ok();
        })
    };
    let item = |label: &'static str, ic: &'static str, f: fn(&mut MessagePane, &Id, &mut Window, &mut Context<MessagePane>)| on(ui::menu::item(label, ic), f);
    let mut menu = ui::menu::style(menu);
    if channel_scope {
        menu = menu
            .item(on(ui::menu::item_key("Reply", "reply", "R"), |this, id, window, cx| this.start_reply(id, window, cx)))
            .item(on(ui::menu::item_key("Reply in thread", "message-square", "T"), |this, id, _, cx| this.open_thread_of(id, cx)));
    }
    menu = menu.item(
        on(ui::menu::item_key("Add reaction…", "smile-plus", "+"), |this, id, window, cx| {
            let at = window.mouse_position();
            this.open_emoji_picker(EmojiTarget::React(id.clone()), at, window, cx)
        }),
    );
    menu = menu.separator();
    if can_edit {
        menu = menu.item(on(ui::menu::item_key("Edit", "pencil", "E"), |this, id, window, cx| this.start_edit(id, window, cx)));
    }
    menu = menu
        .item(on(ui::menu::item_key("Copy text", "copy", "C"), |this, id, _, cx| this.copy_text(id, cx)))
        .item(on(ui::menu::item_key("Copy link", "link", "L"), |this, id, _, cx| this.copy_link(id, cx)))
        .item(item("Quote in reply", "quote", |this, id, window, cx| this.quote_post(id, window, cx)))
        .separator()
        .item(
            on(ui::menu::item_key(if pinned { "Unpin from channel" } else { "Pin to channel" }, if pinned { "pin-off" } else { "pin" }, "P"), |this, id, _, cx| this.toggle_pin(id, cx)),
        )
        .item(
            on(ui::menu::item_key(if saved { "Remove from saved" } else { "Save" }, "bookmark", "S"), |this, id, _, cx| this.toggle_save(id, cx)),
        )
        .item(on(ui::menu::item_key("Mark as unread", "mail", "U"), |this, id, _, cx| this.mark_unread_from(id, cx)));
    if can_delete {
        menu = menu.separator().item(
            on(ui::menu::danger_key("Delete…", "trash-2", "⌫"), |this, id, window, cx| {
                let skip = window.modifiers().shift;
                this.confirm_delete(id, skip, window, cx)
            }),
        );
    }
    menu
}

/// An image embed for `url`, like the server's.
fn image_embed(url: &str) -> Embed {
    serde_json::from_value(serde_json::json!({ "type": "image", "url": url })).unwrap_or_default()
}

/// True when `text` is nothing but one http(s) URL that the server turned into an image embed.
pub(super) fn is_media_link_only(text: &str, embeds: &[Embed]) -> bool {
    let t = text.trim();
    let t = t.strip_prefix('<').and_then(|u| u.strip_suffix('>')).unwrap_or(t);
    !t.is_empty()
        && !t.chars().any(char::is_whitespace)
        && (t.starts_with("https://") || t.starts_with("http://"))
        && embeds.iter().any(|e| e.kind == "image" && e.url == t)
}

/// The action of a `/me` post as plain text. The server stores `/me waves` as `*waves*`
/// (type `me`) so other clients show it in italics; the row draws the italics itself, so the
/// markdown emphasis (and a stray `*` left by an edit) must not show up as text.
pub(super) fn me_action_text(message: &str) -> String {
    let plain = markdown_view::plain_preview(message, 4000);
    let t = plain.trim();
    let t = t.strip_prefix("* ").unwrap_or(t);
    t.trim_matches(|c: char| c == '*' || c == '_').trim().to_string()
}

#[cfg(test)]
mod media_and_me_tests {
    use super::{is_media_link_only, me_action_text};
    use mm_api::models::Embed;

    fn image(url: &str) -> Embed {
        serde_json::from_value(serde_json::json!({ "type": "image", "url": url })).unwrap()
    }

    #[test]
    fn media_link_only() {
        let url = "https://media4.giphy.com/media/x/giphy.gif?cid=1&ct=g";
        assert!(is_media_link_only(url, &[image(url)]));
        assert!(is_media_link_only(&format!("  {url}\n"), &[image(url)]));
        assert!(!is_media_link_only(&format!("look {url}"), &[image(url)]));
        assert!(!is_media_link_only(url, &[]));
        assert!(!is_media_link_only("https://example.com/a.png", &[image(url)]));
    }

    #[test]
    fn me_text() {
        assert_eq!(me_action_text("*waves at the dev channel*"), "waves at the dev channel");
        assert_eq!(me_action_text("*waves again*  "), "waves again");
        assert_eq!(me_action_text("waves (edited without stars)"), "waves (edited without stars)");
        assert_eq!(me_action_text("*waves *"), "waves");
    }
}

#[cfg(test)]
mod thread_summary_tests {
    use super::thread_summary;
    use crate::session::{PostEntry, ServerState};
    use mm_api::models::{Post, User};
    use rustymatter_store::ThreadState;

    fn post(id: &str, user: &str, root: &str, at: i64) -> PostEntry {
        PostEntry::sent(Post { id: id.into(), channel_id: "c".into(), user_id: user.into(), root_id: root.into(), create_at: at, ..Default::default() })
    }

    /// Collapsed reply threads off: the server sends `reply_count: 0`; replies in the channel's
    /// timeline are counted.
    #[test]
    fn replies_in_the_timeline_count_without_crt() {
        let mut state = ServerState::default();
        state.posts.insert("r".into(), post("r", "ann", "", 1));
        state.posts.insert("a".into(), post("a", "bob", "r", 10));
        state.posts.insert("x".into(), post("x", "bob", "", 15));
        state.posts.insert("b".into(), post("b", "ann", "r", 20));
        state.timelines.insert("c".into(), rustymatter_store::Timeline { order: vec!["r".into(), "a".into(), "x".into(), "b".into()], ..Default::default() });
        let s = thread_summary(&state, "r");
        assert_eq!((s.replies, s.last_reply_at), (2, 20));
        assert_eq!(s.participants, vec!["ann".to_string(), "bob".to_string()]);
    }

    #[test]
    fn root_counters_from_the_post_list() {
        let mut state = ServerState::default();
        let mut root = post("r", "ann", "", 1);
        root.post.reply_count = 3;
        root.post.last_reply_at = 50;
        root.post.participants = vec![User { id: "bob".into(), ..Default::default() }];
        state.posts.insert("r".into(), root);
        let s = thread_summary(&state, "r");
        assert_eq!((s.replies, s.last_reply_at, s.participants), (3, 50, vec!["bob".to_string()]));
    }

    /// Opening a thread replaces the root with the thread endpoint's copy, which has no
    /// participants and no last reply time: the loaded replies still give both.
    #[test]
    fn opened_thread_keeps_avatars_and_last_reply() {
        let mut state = ServerState::default();
        let mut root = post("r", "ann", "", 1);
        root.post.reply_count = 2;
        state.posts.insert("r".into(), root);
        state.posts.insert("a".into(), post("a", "bob", "r", 10));
        state.posts.insert("b".into(), post("b", "cy", "r", 20));
        state.threads.insert("r".into(), ThreadState { order: vec!["r".into(), "a".into(), "b".into()], loaded: true, ..Default::default() });
        let s = thread_summary(&state, "r");
        assert_eq!(s.replies, 2);
        assert_eq!(s.last_reply_at, 20);
        assert_eq!(s.participants, vec!["cy".to_string(), "bob".to_string()]);
    }

    /// Sending looks muted, the server's answer makes it look sent (same row), an error or the
    /// 30 s timeout makes it look failed, and a late success still makes it sent.
    #[test]
    fn send_look_follows_the_send() {
        use super::{SendLook, send_look};
        use crate::session::{Revealed, SendState, ServerInfo, Trust, store::{NOT_SENT_YET, SEND_TIMEOUT_MS}};
        let mut s = ServerState::new(ServerInfo { id: "s".into(), url: "http://x".into(), user_id: "me".into(), ..Default::default() });
        let pending = |id: &str| Post { id: id.into(), pending_post_id: id.into(), channel_id: "c".into(), user_id: "me".into(), create_at: 5, message: "hi".into(), ..Default::default() };

        // Plain send: sending until the server answers, then sent.
        s.add_pending(pending("me:1"));
        assert_eq!(send_look(s.post("me:1").unwrap()), SendLook::Sending);
        s.receive_post(Post { id: "real1".into(), ..pending("me:1") });
        assert_eq!(send_look(s.post("real1").unwrap()), SendLook::Sent);

        // Encrypted send: sending while unsealed and while its request runs.
        let revealed = Revealed::Text { text: "hi".into(), files: Vec::new(), verified: Trust::Verified };
        s.add_unsealed(pending("me:2"), Some(revealed));
        assert_eq!(send_look(s.post("me:2").unwrap()), SendLook::Sending);
        // `prepare` failed: red.
        s.set_send_state("me:2", SendState::Failed("Couldn't encrypt: no keys".into()));
        assert_eq!(send_look(s.post("me:2").unwrap()), SendLook::Failed);

        // Not confirmed after the timeout (30 s): red, and sent if it succeeds after all.
        assert_eq!(SEND_TIMEOUT_MS, 30_000);
        s.add_pending(pending("me:3"));
        s.expire_pending("me:3");
        assert_eq!(s.post("me:3").unwrap().state, SendState::Failed(NOT_SENT_YET.into()));
        assert_eq!(send_look(s.post("me:3").unwrap()), SendLook::Failed);
        s.receive_post(Post { id: "real3".into(), ..pending("me:3") });
        assert_eq!(send_look(s.post("real3").unwrap()), SendLook::Sent);
    }
}
