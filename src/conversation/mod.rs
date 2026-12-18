//! Conversation UI: message list, post rendering, composer, thread panel (DESIGN.md §5.6–5.8).
//! See `README.md` in this directory for actions, key bindings and wiring.
mod autocomplete;
mod compact;
mod compose_md;
mod composer;
mod dialogs;
mod emoji_picker;
mod encryption;
mod gif_picker;
mod layout;
mod lightbox;
mod markdown_view;
mod md;
mod media;
mod pane;
mod post_view;
mod recent_emoji;
mod rich_text;
mod rows;
mod views;

use gpui::{App, Global, KeyBinding, actions};

pub use compact::{CompactOptions, affects_lists, compact_post, query_words};
#[allow(unused_imports)]
pub use emoji_picker::{EmojiPicked, EmojiPicker, EmojiPickerClosed};
#[allow(unused_imports)]
pub use encryption::{EncryptionControl, LockState, SealedEdit, encryption_control, lock_state, reveal_enabled, set_encryption_control};
pub use markdown_view::plain_preview;
pub use views::{ConversationView, ThreadPanel};


use crate::session::Id;

/// Events of `ConversationView` and `ThreadPanel` (DESIGN.md §3.4).
#[derive(Clone, Debug, PartialEq)]
pub enum ConversationEvent {
    OpenThread(Id),
    OpenChannel(Id),
    /// Open (creating if needed) the DM with this user.
    OpenUser(Id),
    /// A name or avatar was clicked: show this user's profile (right panel).
    OpenProfile(Id),
    OpenPermalink { channel_id: Id, post_id: Id },
    CloseThread,
    CompareKeys(Id),
    /// Addition to the contract: a hashtag was clicked; open search with these terms.
    Search(String),
    /// Esc in a channel with nothing of its own to dismiss: the shell closes its right panel
    /// first, else calls [`ConversationView::mark_read_and_jump`].
    Escape,
}

actions!(
    conversation,
    [
        // message list
        SelectPrevious,
        SelectNext,
        ScrollPageUp,
        ScrollPageDown,
        ScrollToTop,
        ScrollToBottom,
        JumpToUnread,
        Dismiss,
        FocusComposer,
        EditMessage,
        ReplyToMessage,
        OpenThread,
        CopyText,
        CopyLink,
        TogglePin,
        MarkUnread,
        ToggleSave,
        DeleteMessage,
        DeleteMessageNow,
        AddReaction,
        // composer
        ComposerEnter,
        ComposerSend,
        ComposerUp,
        ComposerDown,
        ComposerShiftUp,
        ComposerTab,
        ComposerShiftTab,
        ComposerNewline,
        ComposerEscape,
        FormatBold,
        FormatItalic,
        FormatStrike,
        FormatCode,
        FormatCodeBlock,
        FormatLink,
        FormatQuote,
        FormatBulletList,
        FormatNumberList,
        PickEmoji,
        UploadFiles,
        // lightbox
        LightboxPrev,
        LightboxNext,
        LightboxZoomIn,
        LightboxZoomOut,
        LightboxZoomReset,
        LightboxClose,
        // emoji picker
        PickerUp,
        PickerDown,
        PickerLeft,
        PickerRight,
        PickerConfirm,
        PickerClose,
    ]
);

/// Display preferences the conversation reads (DESIGN.md §5.12 Appearance/Messages). The settings
/// view may replace them with `set_settings`.
#[derive(Clone, Debug)]
pub struct ConversationSettings {
    pub replies_inline: bool,
    pub jumbo_emoji: bool,
    pub show_inline_images: bool,
    pub show_link_previews: bool,
    /// ⌘↵ sends and ↵ inserts a newline.
    pub send_on_cmd_enter: bool,
    /// Defaults after the recently used emoji in the hover toolbar.
    pub quick_reactions: Vec<String>,
}

impl Default for ConversationSettings {
    fn default() -> Self {
        Self {
            replies_inline: true,
            jumbo_emoji: true,
            show_inline_images: true,
            show_link_previews: true,
            send_on_cmd_enter: false,
            quick_reactions: vec!["+1".into(), "white_check_mark".into(), "joy".into()],
        }
    }
}

impl Global for ConversationSettings {}

/// Display options that change how rows look and measure: the server's display preferences
/// (compact messages, 24-hour clock) and the app settings (text size, large emoji). The panes
/// keep a copy and remeasure their rows when it changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Display {
    pub compact: bool,
    pub clock24: bool,
    /// Message text size and line height.
    pub font: f32,
    pub line: f32,
    pub jumbo: bool,
    /// Settings ▸ Appearance ▸ Animate GIFs.
    pub gifs: crate::settings::GifMode,
}

pub(crate) fn display(session: &gpui::Entity<crate::session::Session>, cx: &App) -> Display {
    let app = crate::settings::settings(cx);
    let prefs = &session.read(cx).state.prefs;
    // Text size 14 (the default) is the 15 px message font of the design.
    let font = app.font_size as f32 + 1.;
    // Every other time in the app (search, panels, tooltips, edit history) follows the same clock.
    crate::ui::time::set_clock24(prefs.use_military_time());
    Display {
        compact: prefs.get("display_settings", "message_display") == Some("compact"),
        clock24: prefs.use_military_time(),
        font,
        line: (font * 22. / 15.).round(),
        jumbo: app.jumbo_emoji && settings(cx).jumbo_emoji,
        gifs: app.animate_gifs,
    }
}

pub fn settings(cx: &App) -> ConversationSettings {
    let mut s = cx.try_global::<ConversationSettings>().cloned().unwrap_or_default();
    // Settings ▸ Appearance / Messages (these toggles used to be saved but never read here).
    let app = crate::settings::settings(cx);
    s.jumbo_emoji = app.jumbo_emoji;
    s.show_inline_images = app.inline_images;
    s.show_link_previews = app.link_previews;
    s.send_on_cmd_enter = app.send_with_cmd_enter;
    s
}

pub fn set_settings(settings: ConversationSettings, cx: &mut App) {
    cx.set_global(settings);
    cx.refresh_windows();
}

/// Registers key bindings and globals. Call once at startup, after `gpui_component::init` and
/// before opening windows.
pub fn init(cx: &mut App) {
    const LIST: Option<&str> = Some("ConversationList");
    const CONV: Option<&str> = Some("Conversation");
    const INPUT: Option<&str> = Some("Composer > Input");
    // A message's context or "…" menu (rendered inside its row, so inside "Conversation").
    const MENU: Option<&str> = Some("Conversation > PopupMenu");
    const LIGHTBOX: Option<&str> = Some("Lightbox");
    const PICKER: Option<&str> = Some("EmojiPicker > Input");
    const GIF: Option<&str> = Some("GifPicker > Input");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, LIST),
        KeyBinding::new("k", SelectPrevious, LIST),
        KeyBinding::new("down", SelectNext, LIST),
        KeyBinding::new("j", SelectNext, LIST),
        KeyBinding::new("pageup", ScrollPageUp, CONV),
        KeyBinding::new("pagedown", ScrollPageDown, CONV),
        KeyBinding::new("home", ScrollToTop, LIST),
        KeyBinding::new("end", ScrollToBottom, LIST),
        KeyBinding::new(crate::actions::key("cmd-up"), JumpToUnread, CONV),
        KeyBinding::new("escape", Dismiss, LIST),
        KeyBinding::new("tab", FocusComposer, LIST),
        KeyBinding::new("enter", FocusComposer, LIST),
        KeyBinding::new("e", EditMessage, LIST),
        KeyBinding::new("r", ReplyToMessage, LIST),
        KeyBinding::new("t", OpenThread, LIST),
        KeyBinding::new("c", CopyText, LIST),
        KeyBinding::new("l", CopyLink, LIST),
        KeyBinding::new("p", TogglePin, LIST),
        KeyBinding::new("u", MarkUnread, LIST),
        KeyBinding::new("s", ToggleSave, LIST),
        KeyBinding::new("backspace", DeleteMessage, LIST),
        KeyBinding::new("delete", DeleteMessage, LIST),
        KeyBinding::new("shift-backspace", DeleteMessageNow, LIST),
        KeyBinding::new("+", AddReaction, LIST),
        KeyBinding::new("shift-=", AddReaction, LIST),
        // The same letters while a message's menu is open (the hints the menu shows).
        KeyBinding::new("e", EditMessage, MENU),
        KeyBinding::new("r", ReplyToMessage, MENU),
        KeyBinding::new("t", OpenThread, MENU),
        KeyBinding::new("c", CopyText, MENU),
        KeyBinding::new("l", CopyLink, MENU),
        KeyBinding::new("p", TogglePin, MENU),
        KeyBinding::new("u", MarkUnread, MENU),
        KeyBinding::new("s", ToggleSave, MENU),
        KeyBinding::new("backspace", DeleteMessage, MENU),
        KeyBinding::new("delete", DeleteMessage, MENU),
        KeyBinding::new("+", AddReaction, MENU),
        KeyBinding::new("shift-=", AddReaction, MENU),
        // composer (wins over the Input defaults: deeper context, bound later)
        KeyBinding::new("enter", ComposerEnter, INPUT),
        KeyBinding::new(crate::actions::key("cmd-enter"), ComposerSend, INPUT),
        KeyBinding::new("shift-enter", ComposerNewline, INPUT),
        KeyBinding::new("alt-enter", ComposerNewline, INPUT),
        KeyBinding::new("up", ComposerUp, INPUT),
        KeyBinding::new("down", ComposerDown, INPUT),
        KeyBinding::new("shift-up", ComposerShiftUp, INPUT),
        KeyBinding::new("tab", ComposerTab, INPUT),
        KeyBinding::new("shift-tab", ComposerShiftTab, INPUT),
        KeyBinding::new("escape", ComposerEscape, INPUT),
        KeyBinding::new(crate::actions::key("cmd-b"), FormatBold, INPUT),
        KeyBinding::new(crate::actions::key("cmd-i"), FormatItalic, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-x"), FormatStrike, INPUT),
        KeyBinding::new(crate::actions::key("cmd-e"), FormatCode, INPUT),
        KeyBinding::new(crate::actions::key("cmd-alt-c"), FormatCodeBlock, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-k"), FormatLink, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-9"), FormatQuote, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-8"), FormatBulletList, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-7"), FormatNumberList, INPUT),
        KeyBinding::new(crate::actions::key("cmd-shift-e"), PickEmoji, CONV),
        KeyBinding::new(crate::actions::key("cmd-shift-u"), UploadFiles, CONV),
        // lightbox
        KeyBinding::new("left", LightboxPrev, LIGHTBOX),
        KeyBinding::new("right", LightboxNext, LIGHTBOX),
        KeyBinding::new(crate::actions::key("cmd-="), LightboxZoomIn, LIGHTBOX),
        KeyBinding::new(crate::actions::key("cmd-+"), LightboxZoomIn, LIGHTBOX),
        KeyBinding::new(crate::actions::key("cmd--"), LightboxZoomOut, LIGHTBOX),
        KeyBinding::new(crate::actions::key("cmd-0"), LightboxZoomReset, LIGHTBOX),
        KeyBinding::new("escape", LightboxClose, LIGHTBOX),
        KeyBinding::new("space", LightboxClose, LIGHTBOX),
        // emoji picker (search field focused)
        KeyBinding::new("up", PickerUp, PICKER),
        KeyBinding::new("down", PickerDown, PICKER),
        KeyBinding::new("left", PickerLeft, PICKER),
        KeyBinding::new("right", PickerRight, PICKER),
        KeyBinding::new("enter", PickerConfirm, PICKER),
        KeyBinding::new("escape", PickerClose, PICKER),
        KeyBinding::new("up", PickerUp, GIF),
        KeyBinding::new("down", PickerDown, GIF),
        KeyBinding::new("enter", PickerConfirm, GIF),
        KeyBinding::new("escape", PickerClose, GIF),
    ]);
    cx.default_global::<ConversationSettings>();
}
