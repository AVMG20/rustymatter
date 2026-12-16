# `crate::conversation`

Public API (DESIGN.md §3.4):
- `conversation::init(cx)` registers key bindings (list, composer, lightbox, emoji/GIF pickers). Call it once, after `gpui_component::init`.
- `ConversationView::new(session, channel_id, window, cx)`: the message list, composer and typing strip. Methods: `scroll_to_post(id, highlight, cx)`, `focus_composer(window, cx)`, `composer_focus(cx)`.
- `ThreadPanel::new(session, root_id, window, cx)`: the right-hand panel, with its own header (Follow, Open in channel, close).
- `ConversationEvent::{OpenThread, OpenChannel, OpenUser, OpenPermalink{channel_id, post_id}, CloseThread, CompareKeys, Search(terms)}`. `Search` is an addition to §3.4: a hashtag was clicked.
- E2EE seam: `EncryptionControl` (`state`, `toggle`, `prepare`, `reveal_enabled`), `set_encryption_control`, `lock_state`, `reveal_enabled` (also ANDed with `e2ee::reveal_enabled`).
- `ConversationSettings` + `settings(cx)` / `set_settings(..)`: display options for the settings view.
- Display options apply live: each pane keeps a `Display` (compact messages and 24-hour clock from the server display prefs; text size and large emoji from `crate::settings::AppSettings`), observes `AppSettings` and re-reads the prefs on `SessionEvent::Sidebar`, then re-renders and remeasures its rows. Text size 14 = the 15 px message font.
- `scroll_to_post` jumps to a post that isn't loaded yet through `Session::load_around`; the jump resolves on whichever timeline change brings the post in, and it beats the first-load positioning. The target flashes in the accent colour for 2.5 s.
- Compact rows for other lists: `compact_post`, `CompactOptions`, `query_words`, `affects_lists`.

Files:
- `pane.rs`: `MessagePane`, shared by channels and threads. Contains the gpui `list`, paging, bottom pin, the new-messages bar and divider, the jump button, overlays (profile, emoji/GIF picker, lightbox) and the list keyboard handling.
- `rows.rs`: timeline → rows. Handles date separators, grouping, the divider, combined system posts and CRT hiding. Pure logic with tests.
- `post_view.rs`: one post. Header with badges, priority and lock, plus the reply line, body, reactions, acknowledgements, thread footer, hover toolbar and menu.
- `media.rs`: images (blur-up from `mini_preview`), file cards, OpenGraph, permalink embeds, message attachments.
- `markdown_view.rs`, `rich_text.rs`, `md.rs`: cached markdown render model and selectable text. Uses `rustymatter-markdown`.
- `composer.rs`, `autocomplete.rs`: the composer container, `@ ~ : /` autocomplete, drafts, uploads, slash commands (`/gif`, `/shrug`, status), formatting shortcuts.
- `emoji_picker.rs`, `gif_picker.rs`, `lightbox.rs`, `profile.rs`, `dialogs.rs`, `views.rs`.
- `layout.rs`: every spacing and size constant for the list and the composer, kept in one place for tuning.

Notes:
- Group gaps are padding on a wrapper, never a margin on the row: the list measures the row's own box, so a margin would make rows overlap.
- The list's single-key shortcuts live on a separate focus node (`ConversationList`) outside the rows, so an inline editor never receives them.
- Composer: ↵ sends, ⇧↵/⌥↵ insert a newline (with list continuation), ⌘↵ always sends, ↵ inside an open ``` fence inserts a newline. The Input itself never submits.
