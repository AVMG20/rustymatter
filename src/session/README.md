# `crate::session` — API cheat-sheet

Status: **live**. Connect + sync + WebSocket + timelines + posting + threads + search + images +
uploads + drafts + SQLite cache + notifications work end to end against the local dev server
(see "Testing" below).

```rust
use crate::session::*;   // Session, SessionEvent, Sessions, active_session, NewPost, DraftKey, Draft, ImageKey, ImageState,
                         // UploadSource, Notice, PostsChange, PostCipher, NotifyLevel + store types (ServerState, PostEntry,
                         // Timeline, ThreadState, Unread, Presence, Connection, SidebarSection, Revealed, Trust, …)
                         // + models (User, Channel, Post, FileInfo, …); `session::store` / `session::models` for the rest.
```

## Conventions
- Ids are `Id = String`; every id **parameter** is `&str`, id lists are `Vec<Id>`.
- Methods take `cx: &mut Context<Session>` → call as `session.update(cx, |s, cx| s.open_channel(&id, cx))`.
- Read state with `session.read(cx).state` (`ServerState`, pub fields + helpers, see `crates/store/src/state.rs`).
- Subscribe: `cx.subscribe(&session, |this, _session, ev: &SessionEvent, cx| …)`. `Session` calls `cx.notify()` only for
  `Connection` / `Sidebar` changes — react to the event you care about.
- Actions are optimistic; failures roll back and emit `SessionEvent::Notify(Notice::error(..))`.
- `Task<Result<..>>` results are merged into `state` before the task resolves. Errors are `anyhow::Error` wrapping
  `mm_api::ApiError` (`e.downcast_ref::<mm_api::ApiError>()`).

## Events
`Connection`, `Sidebar`, `Posts{channel_id, change}`, `Thread{root_id, change}`, `Threads{team_id}`,
`Typing{channel_id, root_id}`, `Users(ids)` (ids may be empty = "display names may have changed", e.g. name-format pref),
`Image(key)`, `Upload{draft, client_id}`, `Drafts`, `Notify(Notice{kind, text})`, `AuthExpired`.
`PostsChange::{Reset, Prepended(n), Appended(n), Updated(post_id), Removed(post_id)}` — indexes refer to
`state.timelines[channel].order` / `state.threads[root].order` *after* the change. A pending post that gets its real id is
re-keyed in place and reported as `Reset`.

## Lifecycle, login, dev mode
- `session::init(cx)`: opens the DB, restores every saved server (token from the Keychain, service
  `Rustymatter.mattermost-token`, account = server URL), prunes the image cache in the background. Also calls `notify::init`.
- `Session::probe(input, cx) -> Task<Result<(url, ClientConfig)>>`: normalize + ping + client config (login methods, site name).
- `Session::login(url, login_id, password, mfa, cx) -> Task<Result<Entity<Session>>>` (`ApiError::needs_mfa()` → ask for the
  code and call again with `mfa`), `Session::with_token(url, SecretToken, cx)` (PAT / SSO token, verified first). Both store
  the token in the Keychain, save the server and return a connected session **already registered in `Sessions`**.
- `Session::connect(ServerInfo, SecretToken, cx)`: paints from the SQLite snapshot synchronously (~1 ms for the dev server),
  then syncs; registers in `Sessions` (replacing a session for the same server id). `Session::offline(state, cx)` = demo
  session without network (not registered; call `Sessions::add`).
- `logout()` revokes the session, closes the socket, deletes the token. `Sessions::remove(server_id)` = logout + token + DB
  rows + cache dir.
- Dev override: `RUSTYMATTER_DEV_SERVER` (connected by `session::init`) or `RUSTYMATTER_DEV_URL` (connected by `main.rs`) +
  `RUSTYMATTER_DEV_TOKEN` → no Keychain, DB `~/Library/Application Support/dev.rustymatter.app-dev/rustymatter-dev.db`,
  cache `~/Library/Caches/dev.rustymatter.app-dev`.
- Dev mode keys the server id (and so snapshot, timelines, drafts, image cache) by user: `connect` asks `/users/me`
  first, so QA instances of different users never paint each other's cache.
- `Sessions::db(cx) -> Option<Arc<store::Db>>` (settings, kv, e2ee tables).

## Sync engine (DESIGN.md §5.11)
- Initial sync (`store::sync::fetch`, parallel): me, client config, teams, team unreads, all channels + memberships, prefs,
  categories per team, DM peer profiles + statuses, GM members, custom emoji, CRT thread totals. ~150–250 ms on the dev server.
- WebSocket thread (`mm_api::ws`): blocks in `mio::Poll` (0 % idle CPU), 75 s liveness ping, backoff 1–30 s ±20 %, reliable
  resume (`connection_id` + `sequence_number`). `Connected{resumed:false}` after the first connect → catch-up: full resync,
  `posts?since=` for every loaded timeline (timelines of channels not on screen are dropped after a >1 h gap or >1 000
  changes), reload of the open thread and loaded thread lists, then the outbox is flushed.
- Wake from sleep / session switch (`NSWorkspaceDidWakeNotification`, `NSWorkspaceSessionDidBecomeActiveNotification`) and
  network changes (SCDynamicStore: global IPv4/IPv6/DNS + interface addresses/link) → `check_connection` on every session
  ~400 ms later (ping with a short grace, or skip the backoff; reconnect → catch-up). Event-driven (`session/wake.rs`).
  Window activation also pings the socket.
- Every `WsEvent` is reduced in `store::reduce` (`ServerState::apply_ws`) into `Change`s → `SessionEvent`s + follow-up fetches.
- Users/statuses: `ensure_users` (also called by `image(Avatar)`) batches ids per frame into one `/users/ids` +
  `/users/status/ids`.
- Timers exist only while something is pending: typing expiry, 300 ms view batching, 400 ms draft writes, 5 s snapshot
  writes, thread-total refresh. Measured: 0.0 % CPU idle.

## Concrete signatures chosen where DESIGN.md had `..`
See `mod.rs` / `actions.rs` / `media.rs`; highlights:
- `join_channel(&str) -> Task<Result<()>>`, `leave_channel(&str)` (DM → `close_dm`),
  `create_channel(team_id, display_name, purpose, private) -> Task<Result<Id>>`
- `close_dm(channel_id)`, `set_favorite(channel_id, bool)` (moves into/out of the Favorites category),
  `set_muted(channel_id, bool)`, `set_notify_level(channel_id, NotifyLevel)`, `notify_level(channel_id) -> NotifyLevel`
- categories: `set_category_collapsed(team_id, category_id, bool)`, `set_category_muted`,
  `set_category_sorting(.., "manual"|"alpha"|"recent")`, `move_channel(channel_id, to_category_id, index)`,
  `reorder_categories(team_id, Vec<Id>)`, `create_category(team_id, name)`, `rename_category(team_id, category_id, name)`,
  `delete_category(team_id, category_id)`
- `update_channel_header/purpose(channel_id, String)`, `rename_channel(channel_id, String)`, `add_members(channel_id, Vec<Id>)`
- `search_users_remote(term, team_id: Option<Id>, channel_id: Option<Id>)`, `search_channels_remote(team_id, term)`,
  `browse_channels(team_id, page)` → `Vec<Id>` (non-member channels are put in `state.channels`; check `state.is_member(id)`)
- `pinned_posts(channel_id)`, `saved()`, `recent_mentions()` → `Vec<Id>` (posts are in `state.posts`);
  `channel_files(channel_id)` (file search with `in:<channel>`), `search_files(team_id, terms)` → `Vec<FileInfo>`
- `execute_command(channel_id, root_id, text)` (`send_post` routes `/cmd` here; ephemeral answers arrive as ephemeral
  posts), `autocomplete_commands(channel_id, root_id, text) -> Vec<CommandSuggestion>`
- team/profile (round 4): `leave_team(team_id)`, `archive_channel(channel_id)` (`state.is_archived(id)` → read-only
  composer; archived channels leave the sidebar unless open), `invite_to_team(team_id, user_ids, emails) -> usize`,
  `set_profile(json patch)`, `set_profile_image(path)`; `set_dnd_until(secs)` keeps `state.my_dnd_end_time` current
- extras: `load_latest`, `load_more_threads(team_id, unread_only)`, `mark_team_read`, `mark_all_threads_read`,
  `reveal_again`, `reconnect`, `flush_drafts`, `set_dnd_until`, `reorder_teams`, `set_preferences`, `do_post_action`,
  `image_cached`, `select_team`, `permalink`, `is_offline_session`

## Timelines, posting
- `open_channel`: newest 60 posts, or 30+30 around the first unread when more than 60 are unread (`has_newer` then true →
  `load_newer` until live). Cached timelines are merged with `posts?since=` when recent. Sets `Timeline::new_messages_from`
  (= `last_viewed_at`) when entering a channel with unreads; cleared when the channel is left (`set_viewing` to another
  one). Leaving also trims the timeline to 400 posts.
- Read state: `open_channel` views the channel at once when the window is key (badges clear immediately, the "New
  messages" divider stays; like Mattermost's web app). `set_viewing(channel, thread, window_active)`: posts arriving in
  the viewed channel while the window is key and the list is at the bottom count as read and the server is told
  (debounced view call). Server counts that say otherwise (sync, stale cache) are corrected the same way. After "Mark as
  unread" the channel stays unread until it is left. `set_viewing_scrolled_up(bool)`: the list left the bottom (new posts
  stay unread) / came back (marks read). Notifications are suppressed for the viewed conversation.
- `send_post`: pending post (`{me}:{now}` id) appended at once, sent through an ordered outbox; a network error shows it
  as failed ("You're offline") but keeps it queued, sent on reconnect (3 tries); other errors → `SendState::Failed(reason)`; `retry_post` / `discard_failed`. If the timeline
  is a window into the past, sending jumps to the live end. A send the server hasn't confirmed 30 s after Enter (`store::SEND_TIMEOUT_MS`) shows as failed
  ("Not sent yet", `store::NOT_SENT_YET`) with Retry/Delete; a request still under way turns it into a normal post. Retry
  never sends twice: it waits for a request under way, and the server dedupes on `pending_post_id`.
- `send_post_prepared(new, previews, encrypted, prepare)`: encrypted conversations. The post shows at once with what was
  typed (held attachments as cards, the lock when `encrypted`) and is `PostEntry::unsealed`: it keeps its outbox place
  (later posts of the conversation wait) but `ServerState::sendable` refuses it, so the outbox, retry and reconnect can
  never send the plaintext. When `prepare` succeeds, `seal_pending` swaps in the sealed message/props/file ids under the
  same pending id and it is queued; when it fails the post shows "Couldn't encrypt: …" and Retry runs `prepare` again.
  Pending posts are never written to the cache.
- `upload(draft, source)` → client id; the file appears in `state.drafts[draft].files`
  (`Queued → Uploading{sent,total} → Done(FileInfo) | Failed`), ~50 progress events per file; `cancel_upload(client_id)`
  removes it. Files over `MaxFileSize` fail immediately. Find your file by client id, not by index.
- `set_draft(key, Some|None)`: SQLite after 400 ms; server drafts when `AllowSyncedDrafts` — **never for DMs/GMs unless
  `draft.encrypted == Some(false)`** (plaintext of an encrypted conversation must not reach the server).

## Mattermost semantics (CRT, acks, actions)
- Collapsed reply threads (`state.crt_enabled()` = server `CollapsedThreads` + user pref `display_settings/collapsed_reply_threads`):
  when on, channel timelines hold **root posts only** (`collapsedThreads=true` on every posts request, and replies are
  filtered out of pages and live `posted` events); replies go to `state.threads[root]`, and the root's `reply_count`,
  `last_reply_at` and `participants` follow live replies. Unread/mention counts use the `*_root` fields. Followed threads:
  `load_threads` / `load_more_threads`, `follow_thread`, `mark_thread_read`, `mark_all_threads_read`, WS
  `thread_updated` / `thread_follow_changed` / `thread_read_changed`. When the mode flips (pref or config), every timeline is
  reset (`Posts{Reset}`) and the one on screen reloads.
- Sending a post marks its channel read and removes the "New messages" divider.
- Ephemeral posts (`ephemeral_message`, slash-command answers) are inserted into the timeline locally.
- `member_count(channel_id, cx) -> Option<i64>` for the `@channel`/`@all`/`@here` confirmation (fetched on first ask;
  `Sidebar` fires when it arrives; also `state.member_counts`).
- Message attachment actions: `do_post_action(post_id, action_id)` and `do_post_action_select(post_id, action_id, Some(value))`
  (select menus) → `POST /posts/{id}/actions/{action_id}`.
- Acknowledgements: `acknowledge(post_id, ack: bool, cx)` (optimistic, `metadata.acknowledgements`), live via the
  `post_acknowledgement_added/removed` events.

## Images
`image(ImageKey)` → `Ready(path)` / `Loading` / `Failed`; files live in
`~/Library/Caches/dev.rustymatter.app/{server}/{kind}/…` (avatars/team icons keyed by their update time, so changed
pictures refetch: verified live, a new profile picture appears within ~2 s of `user_updated`). Mattermost's default avatars are
generated PNGs showing initials, so most test users *look* like initials; teams without an uploaded icon return `Failed`
(render letters). Thumbnails/previews fall back to the original for small images (the server has none). External images
go through the server's image proxy when it has one, else a direct GET (25 MB cap). `download_file(file_id, None)` →
`~/Downloads/name (n).ext`.

## E2EE hook (`src/e2ee`)
`trait PostCipher { fn reveal(&self, post: &Post) -> Option<Revealed>; fn open_file(&self, file_id, bytes) -> Option<anyhow::Result<Vec<u8>>> /* default None */ }`
— attachments of encrypted posts: thumbnails/previews come from the full file, decrypted with `open_file` once the post
is revealed (`Loading` before), cached under `e2ee/` (cleared at start when `e2ee.keep_history` is off);
`download_file` saves the plaintext. — called in batches on a background thread for
every post with the `PROP_ENCRYPTED` prop (on arrival, on edit, after `set_cipher` for posts already loaded, and for
`reveal_again`). Results land in `PostEntry::revealed` (`Posts`/`Thread` `Updated` events) and in the SQLite post cache
when "keep decrypted history" (`e2ee.keep_history`) is on. Notifications for encrypted posts wait for the reveal.

## Notifications (`src/notify.rs`)
`notify::init` (idempotent), `notify::decide` (pure rules), `notify::refresh_badge` (dock badge = mentions across all
servers, "•" for unreads with `badge_dot`), `notify::set_open_handler(f)` / `notify::open(req)`. Settings come from
`crate::settings::settings(cx)`. Delivery: NSUserNotification via `mac-notification-sys`, fire-and-forget (waiting for
Banners: `NSUserNotificationCenter` with our own delegate (event-driven, no timer): a click activates the app and calls
the `set_open_handler` handler with `OpenRequest{server_id, channel_id, post_id}`. Sound via NSSound, optional dock bounce.
Unbundled dev builds borrow Terminal's bundle id to get a notification center at all, so clicks only reach the app reliably
in the bundled `.app`.

## Logging
`session::init` installs a stderr logger (the app had none): `RUST_LOG=error|warn|info|debug` (default `warn`); below warn
only our crates log. `debug` shows view calls, timeline fetches and `set_viewing`.

## Testing
- `cargo test -p rustymatter-store` (reducers, sidebar, search, DB), `cargo test -p mm-api`.
- Live (local Docker server only): `cargo test -p rustymatter-store --test live -- --ignored` (sync → reducers → sidebar →
  paging → WebSocket events posted by bruno), `cargo test -p mm-api --test live -- --ignored --test-threads=1`.
- End to end through the GPUI entity (debug builds):
  `RUSTYMATTER_DEV_SERVER=http://127.0.0.1:8065 RUSTYMATTER_DEV_TOKEN=$(scripts/dev-server.sh token alex) RUSTYMATTER_SELFTEST=1 cargo run`
  → ~65 checks (incl. live read + server view call, scrolled-up stays unread, wake → reconnect + catch-up, notification
  click → open handler) (incl. CRT on/off switch, catch-up after a dropped socket), prints `SELFTEST PASS` and quits (`src/session/selftest.rs`; refuses non-local servers).
