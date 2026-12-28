# Rustymatter — design spec

A native Mattermost client for macOS. Rust + GPUI 0.3 + gpui-component 1.0. Looks like Zed's Delta
app (flat, dense, quiet, hairlines), behaves like Discord (server rail, channel sidebar, inline
replies, hover toolbar). End-to-end encryption for DMs/group DMs in an existing Mattermost E2EE format
used by other clients (`docs/e2ee-format.md`).

Non-goals for v1: video and screen sharing in calls, playbooks/boards, plugins' custom post types (render their fallback text),
guest/admin consoles, channel/team administration beyond create/join/leave/rename/header/purpose.

## 1. Goals that shape everything
- **Idle CPU 0.** No polling timers, no animation loops. Everything is event driven: the WebSocket
  thread blocks on the socket; UI re-renders only on `cx.notify()`. Timers exist only while something
  is pending (typing indicator expiry, debounce, reconnect backoff) and are dropped afterwards.
  Animated GIFs/emoji only animate while the window is active and the item is on screen.
- **Low memory.** One window. Virtualized lists everywhere. Posts kept per channel are capped
  (keep the newest ~400 of non-visible channels; evict more on memory pressure). Images are decoded
  at display size, disk-cached, and dropped from RAM when off-screen (GPUI asset cache + explicit
  `cx.drop_image` on eviction). The vendored Apple renderer keeps GPUI's 3 swapchain buffers: with
  2, a live window resize waits a refresh for each drawable and sometimes stalls 1 s in
  `nextDrawable`.
- **Fast startup.** Window paints from the SQLite snapshot (servers, teams, channels, members, last
  ~60 posts of the last-open channel, users, drafts) in <150 ms; network sync then reconciles.
- **Never lose text.** Drafts persist on every change (debounced 400 ms) and on quit.
- **Never block the main thread.** REST, disk, image decode, crypto on `cx.background_spawn`.

## 2. Workspace layout

| Path | What |
|---|---|
| `crates/crypto` (`rustymatter-crypto`) | E2EE format, key storage. Spec in `docs/e2ee-format.md` |
| `crates/markdown` (`rustymatter-markdown`) | Mattermost markdown → AST, emoji table, plain-text |
| `src/e2ee/**` | E2EE glue on `Session` (`PostCipher` impl, device publishing, pins), encryption toggle state, Compare-keys dialog, key transfer flow |
| `crates/mm-api` (`mm-api`) | REST v4 client (blocking, `ureq`), WebSocket thread (`tungstenite`), serde models |
| `crates/calls` (`rustymatter-calls`) | Voice calls: signaling, WebRTC (`str0m`), Opus, echo cancellation, audio devices. See its `README.md` |
| `src/calls/**` | `Calls` entity (ongoing calls per server, the call I'm in, ringing), call panel, incoming-call card |
| `crates/store` (`rustymatter-store`) | `ServerState` (normalized in-memory state + reducers), SQLite cache, drafts, settings, Keychain tokens, image/file disk cache, sidebar/unread computation |
| `src/session/**`, `src/notify.rs` | `Session` entity (one per server), `Sessions` global, sync engine, optimistic actions, notifications, dock badge, sounds |
| `src/login.rs`, `src/settings.rs` | Login/add-server view, settings view |
| `src/search.rs`, `src/threads_view.rs`, `src/drafts_view.rs` | Search panel, Threads and Drafts main views |
| `src/conversation/**` | Message list, post rendering, markdown rendering, composer, autocomplete, thread panel, reactions, emoji picker, lightbox, files, profile popover |
| `src/ui/**`, `src/demo.rs` | Shared widgets (avatar + status dot, icon button, badge, tooltips, user name), demo data (`RUSTYMATTER_DEMO=1`) |
| `src/main.rs`, `src/app.rs`, `src/theme.rs`, `src/assets.rs`, `src/actions.rs`, `src/rail.rs`, `src/sidebar.rs`, `src/switcher.rs`, `src/header.rs`, `src/members.rs`, `assets/**`, `bundle.sh`, `Cargo.toml` (root) | Window, title bar, routing, theme, keymap, server rail, channel sidebar, quick switcher, channel header, members panel, bundling |

gpui 0.3 and gpui-component 1.0 are young; their source (in the cargo registry) is the best
reference for the APIs used here.

## 3. Architecture

```
            ┌───────────── GPUI main thread ──────────────┐
 views ───▶ │ Entity<Session> (one per server)            │
 (read      │   state: ServerState   (rustymatter-store)  │──background_spawn──▶ mm_api::Client (ureq, blocking)
  state,    │   actions: send_post, react, mark_read …    │◀── results ─────────
  call      │   emits SessionEvent + cx.notify()          │
  actions,  │                                             │◀── async channel ─── mm_api::ws thread (tungstenite,
  subscribe)│ Sessions (Global): Vec<Entity<Session>>     │                       reconnect + backoff inside)
            └─────────────────────────────────────────────┘
                     │ SQLite (rustymatter-store::Db, main thread handle + background writer)
                     │ Keychain (tokens, E2EE identity)   │ disk cache ~/Library/Caches/dev.rustymatter.app
```

- **`mm-api`** knows HTTP and JSON only. `Client` is `Clone + Send + Sync`, blocking, one method per
  endpoint, typed errors (`ApiError { status, id, message }`, network vs auth vs server).
- **`store`** is pure data + logic, no GPUI, fully unit-testable: reducers take REST results / WS
  events and mutate `ServerState`, returning a list of `Change`s.
- **`Session`** (app crate) owns a `ServerState`, runs the sync engine, turns `Change`s into
  `SessionEvent`s, and exposes every user action as a method that updates state optimistically,
  performs the request in the background and reconciles/rolls back on the result.
- **Views** never talk to `Client` directly. They read `session.read(cx).state`, call methods on
  `Session`, and `cx.subscribe(&session, ..)` to the events they care about (never re-render the
  whole app for a typing event).

### 3.1 Contract: `mm_api::models` (serde, all fields `#[serde(default)]`, unknown fields ignored)
`Id = String`. Timestamps are `i64` ms since epoch.
```rust
User { id, username, first_name, last_name, nickname, email, position, roles, locale, delete_at, last_picture_update,
       is_bot, bot_description, props: Map<String,String>, notify_props: Map<String,String>, timezone: Map<String,String> }
Team { id, name, display_name, description, last_team_icon_update, delete_at }
Channel { id, team_id, kind: ChannelType /* "O" Open, "P" Private, "D" Direct, "G" Group */, name, display_name, header, purpose,
          creator_id, last_post_at, last_root_post_at, total_msg_count, total_msg_count_root, delete_at }
ChannelMember { channel_id, user_id, roles, last_viewed_at, msg_count, mention_count, mention_count_root, msg_count_root,
                urgent_mention_count, notify_props: Map<String,String> /* mark_unread: all|mention, desktop, … */, last_update_at }
Post { id, create_at, update_at, edit_at, delete_at, is_pinned, user_id, channel_id, root_id, original_id, message, kind /* json "type" */,
       props: serde_json::Map, hashtags, file_ids: Vec<Id>, pending_post_id, reply_count, last_reply_at, participants, is_following: Option<bool>,
       metadata: PostMetadata { embeds: Vec<Embed>, emojis: Vec<CustomEmoji>, files: Vec<FileInfo>, images: Map<url, {width,height,format,frame_count}>,
                                reactions: Vec<Reaction>, priority, acknowledgements } }
PostList { order: Vec<Id>, posts: Map<Id, Post>, next_post_id, prev_post_id, has_next }
Embed { kind /* "type": opengraph|image|message_attachment|permalink|link */, url, data: serde_json::Value }
FileInfo { id, user_id, post_id, channel_id, create_at, name, extension, size, mime_type, width, height, has_preview_image, mini_preview: Option<String /*b64 jpeg*/> }
Reaction { user_id, post_id, emoji_name, create_at }
Status { user_id, status /* online|away|dnd|offline */, manual, last_activity_at, dnd_end_time }
CustomStatus { emoji, text, duration, expires_at }          // parsed from User.props["customStatus"] (JSON string)
Preference { user_id, category, name, value }
SidebarCategory { id, user_id, team_id, sort_order, sorting /* ""|manual|recent|alpha */, kind /* "type": favorites|channels|direct_messages|custom */,
                  display_name, muted, collapsed, channel_ids: Vec<Id> }
CustomEmoji { id, name, creator_id }
UserThread { id /* root post id */, reply_count, last_reply_at, last_viewed_at, participants: Vec<User>, post: Post, unread_replies, unread_mentions, is_urgent }
TeamUnread { team_id, msg_count, mention_count, mention_count_root, msg_count_root, thread_count, thread_mention_count }
Command { id, trigger, auto_complete, auto_complete_desc, auto_complete_hint, display_name, description }
CommandResponse { response_type, text, goto_location, trigger_id, … }
ClientConfig (Map<String,String> newtype with typed getters: site_name(), version(), max_file_size(), collapsed_threads(), enable_custom_emoji(),
              teammate_name_display(), enable_gitlab()/saml()/openid()/google()/office365(), enable_signin_with_email/username, enable_mfa …)
WsEvent — enum parsed from {event, data, broadcast, seq}: Hello, Posted{post, channel_type, sender_name, mentions, set_online}, PostEdited{post}, PostDeleted{post},
  PostUnread{…}, EphemeralMessage{post}, ReactionAdded{reaction}, ReactionRemoved{reaction}, Typing{channel_id, parent_id, user_id}, ChannelViewed{channel_id},
  MultipleChannelsViewed{channel_times}, StatusChange{user_id, status}, UserUpdated{user}, NewUser{user_id}, UserAdded{channel_id,user_id,team_id},
  UserRemoved{channel_id,user_id,remover_id}, ChannelCreated{channel_id,team_id}, ChannelUpdated{channel}, ChannelDeleted{channel_id, delete_at},
  ChannelConverted, ChannelMemberUpdated{member}, DirectAdded{channel_id, teammate_id}, GroupAdded{channel_id}, PreferencesChanged{prefs}, PreferencesDeleted{prefs},
  SidebarCategoryCreated/Updated/Deleted/OrderUpdated{team_id,…}, ThreadUpdated{thread, …}, ThreadFollowChanged{thread_id, following}, ThreadReadChanged{…},
  EmojiAdded{emoji}, LeaveTeam{team_id,user_id}, UpdateTeam{team}, AddedToTeam{team_id,user_id}, ConfigChanged, LicenseChanged, RoleUpdated, Unknown{event, data}
```

### 3.2 Contract: `rustymatter_store::ServerState` (pub fields; views read them directly)
```rust
pub struct ServerState {
    pub server: ServerInfo,                 // { id (local uuid), url, name, config: ClientConfig, last_team_id … }
    pub me: Id,
    pub connection: Connection,             // Connecting | Online | Reconnecting{attempt, retry_at_ms} | Offline | AuthExpired
    pub users: HashMap<Id, User>,           // every user we have seen (profiles are fetched lazily in batches)
    pub statuses: HashMap<Id, Presence>,    // Online | Away | Dnd | Offline
    pub teams: Vec<Team>,                   // joined teams, in the user's order (preference `teams_order`)
    pub team_unreads: HashMap<Id, TeamUnread>,
    pub channels: HashMap<Id, Channel>,     // channels I am a member of (plus ones opened via permalink/search)
    pub members: HashMap<Id, ChannelMember>,// my membership, by channel id
    pub categories: HashMap<Id /*team*/, Vec<SidebarCategory>>,
    pub prefs: Prefs,                       // raw Vec<Preference> + typed getters (favorites, DM/GM visibility, display settings, CRT on/off, saved posts …)
    pub posts: HashMap<Id, PostEntry>,      // PostEntry { post: Post, state: SendState (Sent|Pending|Failed(String)), revealed: Option<Revealed> }
    pub timelines: HashMap<Id /*channel*/, Timeline>, // Timeline { order: Vec<Id> ascending by create_at (roots AND replies), has_older, has_newer, loading_older, loading_newer, loaded: bool, new_messages_from: Option<i64> /* divider */ }
    pub threads: HashMap<Id /*root*/, ThreadState>,   // ThreadState { order: Vec<Id> (root first), loaded, following, reply_count, unread_replies, unread_mentions, last_viewed_at, last_reply_at }
    pub followed_threads: HashMap<Id /*team*/, ThreadList>, // ThreadList { order: Vec<Id>, total, total_unread_threads, total_unread_mentions, loaded }
    pub typing: HashMap<(Id /*channel*/, Id /*root or ""*/), Vec<(Id /*user*/, i64 /*expires_ms*/)>>,
    pub drafts: HashMap<DraftKey, Draft>,   // DraftKey { channel_id, root_id }  Draft { text, files: Vec<PendingFile>, reply_to: Option<Id>, encrypted: Option<bool>, updated_at }
    pub custom_emoji: HashMap<String /*name*/, CustomEmoji>,
    pub commands: HashMap<Id /*team*/, Vec<Command>>,
    pub saved_posts: HashSet<Id>,
}
pub enum Revealed { Text { text: String, files: Vec<FileInfo /* decrypted placeholders */>, verified: Trust }, Failed(RevealError) } // set by the PostCipher hook for E2EE posts
impl ServerState {
    pub fn user(&self, id) -> Option<&User>;           pub fn me(&self) -> Option<&User>;
    pub fn display_name(&self, user_id) -> String;      // honours teammate_name_display + nickname; "Someone" if unknown
    pub fn presence(&self, user_id) -> Presence;        pub fn custom_status(&self, user_id) -> Option<CustomStatus>; // None if expired
    pub fn channel_name(&self, channel_id) -> String;   // DM: peer display name ("You" notes-to-self), GM: comma list without me, else display_name
    pub fn dm_peer(&self, channel_id) -> Option<&User>; pub fn gm_members(&self, channel_id) -> Vec<&User>;
    pub fn unread(&self, channel_id) -> Unread;         // Unread { messages: u32, mentions: u32, muted: bool, is_unread: bool /* bold */ }
    pub fn team_badge(&self, team_id) -> Unread;        pub fn dm_badge(&self) -> Unread;   pub fn total_mentions(&self) -> u32; // dock badge
    pub fn sidebar(&self, team_id: Option<&str> /* None = Home: DMs+GMs only */, filter: SidebarFilter) -> Vec<SidebarSection>;
        // SidebarSection { category: SidebarCategory, rows: Vec<Id /*channel*/> } honouring category order, sorting mode, DM visibility prefs, unreads-first option, muted
    pub fn post(&self, id) -> Option<&PostEntry>;       pub fn post_text(&self, id) -> &str; // revealed text if E2EE, else message
    pub fn timeline(&self, channel_id) -> Option<&Timeline>;   pub fn thread(&self, root_id) -> Option<&ThreadState>;
    pub fn reactions(&self, post_id) -> Vec<ReactionGroup>;    // ReactionGroup { emoji, users: Vec<Id>, mine: bool, first_at }
    pub fn typing_in(&self, channel_id, root_id, now_ms) -> Vec<Id>;
    pub fn can_edit(&self, post_id) -> bool;  pub fn can_delete(&self, post_id) -> bool;
    pub fn mention_keys(&self) -> Vec<MentionKey>;      // for highlighting mentions of me
    pub fn search_users(&self, q, channel_id: Option<&str>, limit) -> Vec<Id>;  pub fn search_channels(&self, q, team_id, limit) -> Vec<Id>; // local, for autocomplete/switcher
}
```

### 3.3 Contract: `crate::session::Session` (GPUI entity; `impl EventEmitter<SessionEvent>`)
```rust
pub struct Session { pub state: ServerState, /* private: client, socket, db, tasks … */ }
pub enum SessionEvent {
    Connection,                                  // state.connection changed
    Sidebar,                                     // channels/categories/members/unreads/prefs changed (rail badges + sidebar re-render)
    Posts { channel_id: Id, change: PostsChange },  // PostsChange::{Reset, Prepended(n), Appended(n), Updated(post_id), Removed(post_id)} — indexes refer to state.timelines[channel].order
    Thread { root_id: Id, change: PostsChange },
    Threads { team_id: Id },                     // followed thread list changed
    Typing { channel_id: Id, root_id: Id },
    Users(Vec<Id>),                              // profiles/presence/custom status changed
    Image(ImageKey),                             // a requested image finished downloading (or failed)
    Upload { draft: DraftKey, client_id: String },// upload progress/finished
    Drafts,                                      // a draft was created/removed (Drafts view, sidebar counter)
    Notify(Notice),                              // toast for the UI: errors, "copied link", ephemeral slash-command output
    AuthExpired,
}
impl Session {
    // lifecycle (called by login / app start)
    pub fn connect(server: ServerInfo, token: SecretToken, cx: &mut App) -> Entity<Session>;   // paints from cache, then syncs
    pub fn logout(&mut self, cx);            pub fn client(&self) -> mm_api::Client;        pub fn set_cipher(&mut self, c: Arc<dyn PostCipher>, cx);
    // navigation / reading
    pub fn open_channel(&mut self, channel_id, cx);             // ensure timeline loaded (around unread position if far behind), start "viewing"
    pub fn load_older(&mut self, channel_id, cx);  pub fn load_newer(&mut self, channel_id, cx);  pub fn load_around(&mut self, channel_id, post_id, cx);
    pub fn mark_read(&mut self, channel_id, cx);   pub fn mark_unread_from(&mut self, post_id, cx);
    pub fn set_viewing(&mut self, channel_id: Option<Id>, thread: Option<Id>, window_active: bool, cx); // drives auto mark-read + notification suppression
    pub fn open_thread(&mut self, root_id, cx);    pub fn follow_thread(&mut self, root_id, follow: bool, cx);  pub fn mark_thread_read(&mut self, root_id, cx);
    pub fn load_threads(&mut self, team_id, unread_only: bool, cx);
    // posting
    pub fn send_post(&mut self, new: NewPost, cx);                 // NewPost { channel_id, root_id, message, file_ids, props: Map, } optimistic pending post; slash commands are routed to execute_command
    pub fn send_post_prepared(&mut self, new: NewPost, previews: Vec<FileInfo>, encrypted: bool, prepare: PrepareFn, cx); // shown at once, unsealed (never sent) until `prepare` succeeds
    pub fn retry_post(&mut self, pending_id, cx);   pub fn discard_failed(&mut self, pending_id, cx);
    pub fn edit_post(&mut self, post_id, message: String, cx);     pub fn delete_post(&mut self, post_id, cx);
    pub fn react(&mut self, post_id, emoji: &str, add: bool, cx);  pub fn pin(&mut self, post_id, pinned: bool, cx);  pub fn save_post(&mut self, post_id, saved: bool, cx);
    pub fn typing(&mut self, channel_id, root_id, cx);             // throttled to 1 per 4 s
    pub fn upload(&mut self, draft: DraftKey, source: UploadSource /* Path | Bytes{name,mime,data} */, cx) -> String /*client_id*/;  pub fn cancel_upload(&mut self, client_id, cx);
    pub fn set_draft(&mut self, key: DraftKey, draft: Option<Draft>, cx);   // persists (debounced); None deletes
    // channels & people
    pub fn open_dm(&mut self, user_id, cx) -> Task<Result<Id>>;    pub fn open_gm(&mut self, user_ids: Vec<Id>, cx) -> Task<Result<Id>>;
    pub fn join_channel(..), leave_channel(..), create_channel(..), close_dm(..), set_favorite(channel_id, bool), set_muted(channel_id, bool),
           set_category_collapsed(..), move_channel(channel_id, to_category, index), reorder_categories(..), create_category(..), rename/delete_category(..),
           update_channel_header(..), set_notify_level(channel_id, ..);
    pub fn set_status(&mut self, p: Presence, cx);  pub fn set_custom_status(&mut self, s: Option<CustomStatus>, cx);
    pub fn ensure_users(&mut self, ids: &[Id], cx);                // batched lazy profile + status fetch; emits Users
    pub fn channel_members(&mut self, channel_id, cx) -> Task<Result<Vec<Id>>>;
    // search & lookups (results are also merged into state)
    pub fn search_posts(&mut self, team_id: Option<Id>, terms: String, cx) -> Task<Result<Vec<Id>>>;   // from:, in:, before:, after:, on:, -term, "phrase"
    pub fn search_users_remote(..) -> Task<Result<Vec<Id>>>;  pub fn search_channels_remote(..) -> Task<Result<Vec<Id>>>;  pub fn browse_channels(team_id, ..) -> Task<..>;
    pub fn pinned_posts(channel_id) -> Task<Result<Vec<Id>>>; pub fn saved(..) -> Task<..>; pub fn channel_files(channel_id) -> Task<Result<Vec<FileInfo>>>;
    pub fn permalink(&self, post_id) -> String;     pub fn resolve_permalink(&mut self, url: &str, cx) -> Task<Result<(Id /*channel*/, Id /*post*/)>>;
    pub fn edit_history(post_id) -> Task<Result<Vec<Post>>>;  pub fn execute_command(channel_id, root_id, text) ; pub fn autocomplete_commands(team_id, text) -> Task<..>;
    // images & files (disk cached, authenticated)
    pub fn image(&mut self, key: ImageKey, cx) -> ImageState;       // ImageKey::{Avatar(user_id), TeamIcon(team_id), FileThumb(file_id), FilePreview(file_id), File(file_id), CustomEmoji(id), External(url /* via image proxy */)}
                                                                    // ImageState::{Ready(Arc<Path>), Loading, Failed}; first call starts the download; emits Image(key) when done
    pub fn download_file(&mut self, file_id, to: Option<PathBuf> /* None = ~/Downloads */, cx) -> Task<Result<PathBuf>>;
}
pub trait PostCipher: Send + Sync { fn reveal(&self, post: &Post) -> Option<Revealed>; }  // called off the main thread for posts with the E2EE prop
pub struct Sessions { pub list: Vec<Entity<Session>>, pub active: usize }  impl Global;      // + add/remove/activate, persisted server list
pub fn active_session(cx: &App) -> Option<Entity<Session>>;
```

### 3.4 Contract between views
```rust
// conversation and shared UI
conversation::ConversationView::new(session: Entity<Session>, channel_id: Id, window, cx) -> Self   // header-less: list + typing + composer
    .scroll_to_post(post_id, highlight: bool, cx), .focus_composer(window, cx);   emits ConversationEvent
conversation::ThreadPanel::new(session, root_id: Id, window, cx)                                       emits ConversationEvent
pub enum ConversationEvent { OpenThread(Id), OpenChannel(Id), OpenUser(Id) /* open DM */, OpenPermalink{channel_id, post_id}, CloseThread, CompareKeys(Id /*user*/) }
ui::avatar(session: &Entity<Session>, user_id: &str, size: Pixels, show_status: bool, cx: &mut App) -> impl IntoElement
ui::team_icon(..), ui::channel_icon(kind, ..), ui::icon_button(id, icon, tooltip) , ui::unread_badge(count, mention: bool), ui::tooltip(text), ui::tooltip_with_keys(text, keystroke)
ui::Composer hooks for E2EE: conversation::EncryptionControl is a small trait object `src/e2ee` implements and the composer renders next to "+":
    trait EncryptionControl { fn state(&self, channel_id, cx:&App) -> LockState /* Hidden | Off{tooltip} | On{tooltip} | Warning{tooltip} */; fn toggle(&self, channel_id, cx:&mut App);
                              fn prepare(&self, new: NewPost, files: Vec<UploadSource>, cx:&mut App) -> Task<Result<NewPost>> /* seals text+files when on */ }
    registered as a GPUI global: `conversation::set_encryption_control(Rc<dyn EncryptionControl>, cx)`; absent => no lock button.
// login, settings, search, threads, drafts
login::LoginView::new(window, cx)                     emits LoginEvent::Connected(Entity<Session>) | Cancelled
settings::SettingsView::new(window, cx)
search::SearchPanel::new(session, scope: SearchScope /* Channel(id) | Team(id) | All */, window, cx)   emits SearchEvent::Open{channel_id, post_id} | Close
threads_view::ThreadsView::new(session, team_id, window, cx)   emits ConversationEvent
drafts_view::DraftsView::new(session, window, cx)              emits DraftsEvent::Open{channel_id, root_id}
// e2ee
e2ee::init(cx)  /* registers EncryptionControl, installs PostCipher on every Session as it connects */;  e2ee::open_compare_keys(session, user_id, window, cx);  e2ee::SettingsSection
```
All views take colors from `crate::theme` (`theme::palette::*` constants and `cx.theme()`), never hard-coded hex.

## 4. Look (Delta)
| Token | Value | Used for |
|---|---|---|
| `BG` | `#131519` | message area, main views |
| `SIDEBAR` | `#191c20` | channel sidebar, right panels |
| `TITLEBAR` | `#17191d` | title bar, server rail |
| `RECESSED` | `#111216` | composer field, code blocks, inputs, search field |
| `BORDER` | `#23262b` | every divider, 1 px |
| `HOVER` | `#24282d` | row/message hover |
| `SELECTED` | `#2e3339` | active channel, selected list row |
| `TEXT` | `#dee0e2` | primary text |
| `MUTED` | `#8b8e90`, `MUTED_2` `#acaeb0` | timestamps, section headers / secondary text |
| `PLACEHOLDER` | `#5c5e62` | placeholders, disabled |
| `ACCENT` | `#4f8ff7` | focus ring, primary button, unread pill, selection, lock (on) |
| `LINK` | `#74ade8` | links, mentions text (`MENTION_BG` = accent @ 18 %), channel links |
| status | online `#3fb950`, away `#d29922`, dnd `#e5534b`, offline `#5c5e62` (ring only) | presence dots |
| `MENTION_BADGE` | `#e5534b` text white | mention counts |
| `HIGHLIGHT` | `#d29922` @ 12 % + 2 px left bar | messages mentioning me, permalink flash |

Flat: no gradients, no shadows except popovers/dialogs (soft, 1 px border). Radii 4 px (inputs,
buttons, rows), 6 px (popovers, images), 8 px (dialogs). UI font: system (SF) 13 px; message text
14 px / line height 20 px; timestamps and section headers 11–12 px muted; mono: SF Mono/Menlo 12.5 px.
Section headers are small muted sentence-case text ("Favorites", "Channels", "Direct messages"),
no uppercase shouting. Rows 28 px in the sidebar, 6 px horizontal inset, 4 px radius.
Icons: Lucide set shipped in `assets/icons` (16 px, 1.5 px stroke, muted; text color on hover).
Transparent macOS title bar, traffic lights at (12, 11), content drawn under it.

### Window layout
```
┌─────────────────────────────── title bar 36 px (TITLEBAR): ●●● [sidebar toggle] [⌘K search field, centered] … [connection state] [panel toggle] ─┐
│ rail 56 │ sidebar 248 (resizable 200–400) │ main (min 420)                                        │ right panel 380 (resizable 300–600) │
│ TITLEBAR│ SIDEBAR                         │ BG                                                    │ SIDEBAR                              │
│ Home    │ Team name ⌄ / server host       │ header 44: # name · ★ · members · header text …  🔍 📌 📎 👥 ⓘ │ Thread / Search / Members / Pinned / Files │
│ ─────   │ Threads (n)  Drafts (n)         │ message list                                          │                                      │
│ teams…  │ Favorites / Channels / DMs …    │ [new-messages pill]            [jump to bottom]       │                                      │
│ ─────   │                                 │ typing indicator 18 px                                │                                      │
│ +  me   │ (user strip: avatar, status)    │ composer                                              │                                      │
└─────────┴─────────────────────────────────┴───────────────────────────────────────────────────────┴──────────────────────────────────────┘
```
Below 900 px width the right panel overlays the main area; below 700 px the sidebar auto-collapses.

## 5. Features, in detail

### 5.1 Servers, login
- Add server: URL field (accepts `chat.example.com`, adds `https://`, strips path), `GET /api/v4/system/ping`
  + `/config/client?format=old` to validate and discover login methods; shows site name.
- Methods: **password** (login id + password, then MFA code field if the server answers
  `mfa.validate_token.authenticate.app_error`/requires MFA), **personal access token**, **SSO**
  (GitLab/Google/Office365/OpenID/SAML buttons as enabled in config): open the system browser at
  `{server}/oauth/{service}/mobile_login?redirect_to=mmauth://callback` (SAML: `/login/sso/saml?action=mobile&redirect_to=…`);
  the app registers the `mmauth` URL scheme and receives `mmauth://callback?MMAUTHTOKEN=…&MMCSRF=…`
  via `cx.on_open_urls`; a "Paste token instead" fallback stays visible while waiting.
- Tokens live only in the macOS Keychain: service `Rustymatter.mattermost-token`, account = server URL.
- Session expiry (`401`): state → `AuthExpired`, banner "Signed out — sign in again", login view
  prefilled; cached data stays visible read-only.
- Multiple servers: each is a `Session`; rail shows all servers' teams grouped per server with a
  hairline separator; ⌘⌥↑/↓ cycles teams, ⌘1…9 jumps. Remove server = logout + delete token + cache.
- `mattermost://` deep links and pasted permalinks (`/{team}/pl/{post}`, `/{team}/channels/{name}`,
  `/{team}/messages/@user`) open in-app.

### 5.2 Server rail (Discord)
- Top: **Home** button (all DMs and group DMs of the active server, a "Direct
  Messages" view), badge = DM mentions. Then one 40 px rounded-square icon per team (team icon image or
  1–2 letter initials on a deterministic muted color), per server.
- Active team: 3 px white pill at the left edge, icon corner radius 12 → 8; hover: pill half height.
  Unread (non-muted) team: small dot pill. Mention count: red badge bottom-right (99+).
- Tooltips to the right with team name and server host. Right-click: Mark team as read, Leave team,
  Copy invite link, Server settings (logout / remove). Drag to reorder teams (persisted `teams_order` pref).
- Bottom: "+" (add server / join team), then my avatar with status dot → popover: set status
  (Online/Away/Do not disturb with duration/Offline), custom status (emoji + text + clear after),
  Profile, Settings (⌘,), Sign out.

### 5.3 Channel sidebar
- Header: team display name + chevron menu (Browse channels, Create channel, Invite people,
  New category, Mark all as read, Team settings link), server host under it in muted text.
- Fixed rows: **Threads** (unread count / mention badge), **Drafts** (count; hidden when zero).
- Categories from the server (`/users/me/teams/{team}/channels/categories`): Favorites, custom ones,
  Channels, Direct messages. Each: collapse chevron on hover, "+" (create/browse channel, new DM),
  right-click (rename, delete, mute category, sort: manual / A–Z / recent, new category).
  Collapsed categories still show their unread channels.
- Row: icon (`#` open, lock private, avatar + status dot for DM, member-count square for GM, bot tag),
  name (ellipsis), custom-status emoji for DMs, draft pencil if a draft exists, muted = 50 % opacity,
  unread = bold TEXT + small dot at the left edge, mentions = red count badge at the right,
  hover = `HOVER`, active = `SELECTED`. E2EE-capable DMs show a tiny lock after the name.
- Right-click row: Mark as read / unread, Favorite, Mute, Notification preferences (all / mentions /
  nothing, per channel), Move to category ▸, Copy link, Channel info, Add members, Leave channel /
  Close conversation. Hover shows "×" on DMs (close = hide via preference).
- Drag a channel to reorder inside a category (switches category to manual sort) or into another
  category; drag categories to reorder; drop indicator is a 2 px accent line.
- DM list honours `direct_channel_show` / `group_channel_show` prefs and "number of DMs to show"
  (default 40, most recent first or A–Z per category sorting). A closed DM reappears on a new message.
- Optional "Unreads" filter toggle at the top and "group unreads at top" setting.
- Keyboard: ⌥↑/↓ previous/next channel, ⌥⇧↑/↓ previous/next unread, ⌘⇧A Threads, ⌘⇧D Drafts (when shown),
  ⌘[ / ⌘] history back/forward across channels.
- Bottom strip: my avatar + name + custom status; connection state line when not online
  ("Connecting…", "Offline — retrying in 8 s · Retry now").

### 5.4 Quick switcher (⌘K, ⌘T)
Centered command palette. Empty query: unread channels first, then recent channels. Typing fuzzy-matches
channels (all teams of all servers), DMs/GMs, people (opens DM, creating it if needed), and — after a
short debounce — server-side channel/user search for not-yet-joined channels ("Join #name"). Prefixes:
`@` people only, `~` channels only, `>` actions (set status, toggle mute, settings …). Rows show icon,
name, team, unread/mention badge; ↵ opens, ⌘↵ opens in the right panel is not needed (skip). Esc closes.

### 5.5 Search (⌘F in channel, ⌘⇧F everywhere)
Right panel. Field with filter chips and autocomplete for `from:@user`, `in:~channel`, `before:`,
`after:`, `on:` (date picker suggestions: today, yesterday, date), `-exclude`, `"exact phrase"`,
`#hashtag`. Tabs: Messages | Files; people/channels search lives in the quick switcher. Results:
compact post rows grouped by channel with highlighted terms, timestamp, channel name; click jumps to
the post (loads around it, flashes `HIGHLIGHT` for 2 s). Also: Recent mentions (`@`), Saved messages,
Pinned (per channel), Channel files — same panel with different sources. Encrypted messages are not
searchable server-side; note this in the empty state of a DM search (local decrypted cache is searched instead).

### 5.6 Message list
- GPUI `list` (variable heights, virtualized) via gpui-component `MessageScroller`; bottom aligned.
  Overdraw 400 px. Row = one post (or a separator row); rows are cheap value renders reading the store;
  parsed markdown is cached per post id + `update_at` (LRU 2 000) so scrolling never re-parses.
- **Paging:** 60 posts per page. Scrolling within 1 200 px of the top loads older (`before=`), keeping
  the viewport anchored (prepend without jump). A skeleton row shows while loading. "Beginning of
  #channel" intro block at the very top (channel icon, name, purpose/header, created by, add members).
  When opened around an old post/unread position, scrolling down loads newer (`after=`) until live.
- **Bottom pinning:** when at the bottom, new posts keep it pinned (also while images load: reserve
  image height from `metadata.images`/`FileInfo.width/height` so layout never jumps). When scrolled up,
  the view never moves; a **jump-to-bottom** round button appears bottom-right with a count of new
  messages ("3 new messages ↓"), ⎋ jumps to bottom and marks read.
- **Unread handling:** on open, if the channel has unreads, scroll to the first unread and insert the
  red "New messages" divider line (label right-aligned) at `last_viewed_at`; a top pill
  "12 new messages since 14:02 · Mark as read ✕" jumps there. The divider stays until the channel is
  left. Mark-read happens when the list is at the bottom and the window is key (immediately on open if
  everything fits; otherwise when the bottom is reached). ⎋ = mark read + jump to bottom. ⌥-click a
  message = mark unread from here.
- **Date separators:** centered muted "Today", "Yesterday", "Monday, 14 December", with hairlines.
- **Grouping:** consecutive posts by the same author within 5 min, same root-ness, no separator
  between, not system posts → compact follow-up rows (no avatar/name; time appears in the gutter on
  hover, "14:07"). First row: 36 px avatar, display name (bold, clickable → profile popover), bot tag,
  custom-status emoji, time ("14:02", tooltip =
  full date/time "Tuesday, 15 December 2026 at 14:02:31"), "(edited)" muted with tooltip of edit time
  (click → edit history), pin/saved markers, lock icon for E2EE posts (tooltip "End-to-end encrypted";
  warning variant "Couldn't verify who sent this" / "Couldn't decrypt this message").
- **Replies (Discord style):** a post with `root_id` shows a one-line reference above it: elbow
  connector, small avatar, author, truncated plain-text preview of the root (click → jump/flash, or open
  thread). Root posts with replies show a footer: participant avatars, "4 replies", "last reply 2 h ago",
  Follow/Following; click opens the thread panel. With server CRT on and the user preference
  "collapsed" set, replies are hidden from the channel list and only the footer shows (setting:
  "Show replies in channel": inline (default) | thread only).
- **Hover toolbar** (top-right of the row, floating, 1 px border): 3 quick reactions (recents), Add
  reaction, Reply (inline reply-to), Thread, Save, More (…): Edit (E), Copy text (C), Copy link (L), Pin (P), Mark
  unread (U), Forward-as-quote, Remind (skip), Delete (⌫, confirm; ⇧ skips confirm). Right-click = the same menu
  plus context items for links/images (Copy link address, Copy image, Save image as…, Open in browser).
  Single-key shortcuts act on the hovered/keyboard-selected message when the composer is empty or unfocused.
- **States:** sending (shown at Enter, also while an encrypted message is being sealed: muted text, media slightly
  dimmed; only the colour changes once the server confirms it), failed (red "Failed to send · Retry · Delete" on an
  error or "Couldn't encrypt: …"; "Not sent yet" when still unconfirmed 30 s after Enter), edited, deleted
  (removed; in threads the root shows "(message deleted)"), ephemeral ("Only visible to you" tag, dismiss).
- **System messages** (join/leave/add/remove, header/purpose/display-name change, channel archived,
  `system_*` types): compact muted single line with small icon, combined ("A, B and 3 others joined").
- **Markdown** (crate `rustymatter-markdown`): bold/italic/strike, inline code, fenced code with syntax
  highlighting (tree-sitter via gpui-component highlighter; header strip with language + Copy button;
  long lines wrap, max height 400 px with expand), block quotes (2 px bar), ordered/unordered/task
  lists, tables (hairline grid, horizontally scrollable), headings (sized down: 18/16/15), rules, links
  (tooltip = URL, ⌘-click not required; right-click copy), autolinks, `@mentions` (pill; me/`@channel`/
  `@all`/`@here` highlighted stronger; click → profile popover), `~channel` links (click → open),
  hashtags (click → search), `:emoji:` + unicode emoji (jumbo 32 px when the message is 1–3 emoji only),
  custom emoji (images, tooltip `:name:`), inline images `![]()` (as attachments below). Text is
  selectable across a message; ⌘C copies markdown source of the selection range.
- **Attachments & embeds:** images/GIFs inline (max 400×300, aspect kept, rounded 6 px, blur-up from
  `mini_preview`; GIFs animate only when visible + window active; "GIF" tag otherwise), multiple images
  in a grid; click → **lightbox** (fit/100 %, zoom with pinch/⌘+/⌘−, drag to pan, ←/→ between images in
  the channel, Save, Copy, Open original, Esc). Other files: card with type icon, name, size, Download
  (progress ring, then "Open" / "Show in Finder"; Quick Look on space). Audio/video: card with open-externally.
  Link previews (OpenGraph embeds): site, title, description, thumbnail; collapsible ("×" collapses and
  persists `collapse_previews` per post locally). Slack-style `props.attachments` (bots, GitLab, CI):
  color bar, pretext, author, title link, text (markdown), fields grid, image, footer; interactive
  buttons/menus render disabled except simple buttons posting to `/api/v4/posts/{id}/actions/{action}`.
  Permalink embeds render as a quoted mini-post.
- **Reactions:** chips under the post (emoji + count; mine = accent border/bg); click toggles; tooltip
  ":tada: — You, Bruno and Dylan reacted"; "+" chip at the end on hover. Max 40 distinct.
- **Profile popover** (click avatar/name/mention): large avatar, name, @username, position, status +
  custom status, local time (if timezone differs), email, bot description; buttons: Message, Copy
  @username, Compare keys (E2EE users), Add to channel… ; own profile: Edit status.
- **Tooltips everywhere**: every icon button (with shortcut), timestamps, reactions, truncated names,
  presence dots, lock icons, file names, links. 400 ms delay, no delay when moving between neighbours.
- **Keyboard:** ↑ in empty composer edits my last message; ⇧↑ replies to the latest message; PgUp/PgDn/
  Home/End scroll; ⌘↑ jump to first unread; ⌥⏎ … ; Tab cycles list ↔ composer; with list focus ↑/↓ move
  a message selection ring and the single-key shortcuts apply.

### 5.7 Threads
- **Thread panel** (right): root post, "N replies" separator, replies (same row component, no reply
  reference lines), own composer ("Reply to thread…", checkbox "Also send to channel" is not a
  Mattermost concept — skip), Follow/Unfollow button, "Open in channel" jump, close (Esc). Typing
  indicator per thread. Marks the thread read while open and focused.
- **Inline reply** (Discord): Reply on a message sets the channel composer's reply target: bar above the
  composer "Replying to **Bruno** — preview…" with × (Esc cancels); sends with `root_id` = that
  post's root (Mattermost threads are flat). The bar's accent is the left 2 px line (see screenshot).
- **Threads view** (main area, CRT servers): followed threads, All | Unread tabs, each row: channel,
  participants, root preview, last reply preview, unread dot / mention badge, time; selecting opens the
  thread beside it (list 360 px + thread). "Mark all as read". On non-CRT servers: empty state explaining
  that the server has collapsed reply threads disabled; show recent threads I participated in from cache.

### 5.8 Composer
- Auto-growing multi-line field (1–12 lines, then scrolls) on `RECESSED`, 6 px radius, hairline
  border, accent ring when focused. Left: "+" (attach menu: Upload files…, Paste from clipboard) and,
  in DMs/GMs, the **lock toggle**; right: emoji button, send button (only when there is content).
  Placeholder: "Message #channel" / "Message Bruno" / "Encrypted message to Bruno" / "Encrypted message
  to the group" / "Reply to thread…". Optional formatting bar is off by default (setting).
- ↵ sends, ⇧↵ newline (setting to swap: ⌘↵ sends); inside an open code fence ↵ inserts a newline and
  ⌘↵ sends. IME composition never sends. Max length from config (`MaxPostSize`, default 16 383):
  counter appears at 90 %, send disabled beyond; oversize paste offers "send as file".
- Markdown shortcuts: ⌘B bold, ⌘I italic, ⌘⇧X strike, ⌘E inline code, ⌘⌥C code block, ⌘⇧K link
  (wraps selection, pastes URL over selection → link), ⌘⇧9 quote, ⌘⇧7/8 lists; list continuation on ↵,
  Tab/⇧Tab indent in lists and code; typing ``` + ↵ opens a fence.
- **Formatting popup** above selected text (after the mouse is released, or with a keyboard selection):
  bold, italic, strike, code, code block, link, quote. Code turns a multi-line selection into a block.
  A new block gets a language tag when the code is recognised (`crates/markdown/src/detect.rs`).
  The selection stays, so a second click undoes it; Esc closes the popup.
- **Autocomplete** popup above the caret, ↑/↓/Tab/↵/Esc: `@` users (channel members first, then others
  with "not in channel" hint, plus `@channel`, `@all`, `@here`; shows avatar, name, username, status),
  `~` channels, `:` emoji after 2 chars (system + custom, recents first), `/` at start → slash commands
  (server list via `/commands/autocomplete`; built-ins handled locally where it matters: `/shrug`, `/me`,
  `/away`, `/online`, `/dnd`, `/offline`, `/mute`, `/leave`, `/join`, `/header`, `/purpose`, `/search`, `/status`), executed through `/commands/execute`.
- **Edit:** ↑ in an empty composer or E on a message turns that message into an inline editor (same
  field features), ↵ saves, Esc cancels, empty text = delete confirm.
- **Drafts:** per channel and per thread; text, attachments, reply target and encryption choice;
  persisted to SQLite (debounced 400 ms, flushed on blur/quit); restored on channel switch and restart;
  synced with server drafts when `AllowSyncedDrafts` is on (GET/UPSERT/DELETE `/drafts`), never for
  encrypted conversations (plaintext must not hit the server).
- **Attachments:** paste (image data → `image.png` with timestamp name, files, long text), drag-drop onto the
  conversation (full-area drop overlay "Upload to #channel"), "+" picker. Preview chips above the field:
  thumbnail/icon, name, size, progress bar, × to cancel/remove, failed state with retry. Limits: 10
  files per post (config `MaxFileCount`?), `MaxFileSize`; uploads are resumable only by retry. Send is
  disabled while uploads run (⏎ queues the send for when they finish).
- **Typing:** send `user_typing` (WS action) at most every 4 s while typing non-command text; show
  "Bruno is typing…", "Bruno and Dylan are typing…", "Several people are typing…" with three static
  dots (no animation loop); entries expire after 5 s or on that user's post.
- **Emoji picker** (button, ⌘⇧E; also for reactions): search field, category tabs, recents, custom
  emoji, skin-tone selector (persisted), keyboard grid navigation, hover preview with `:shortcode:`.
- **Encryption toggle (DM/GM only):** lock button next to "+". States — off (muted open lock, tooltip
  "Not encrypted. Click to encrypt new messages end to end."), on (accent closed lock, "End-to-end
  encrypted: only the people here can read new messages. Click to send unencrypted."), unavailable
  ("Not encrypted: not everyone here uses encryption. Click to encrypt anyway (they'll see a
  placeholder)."), warning ("X: keys changed since you verified them. Compare keys again from their
  profile."). Choice is remembered per channel (`encryptionChoice`).
  Default on when every member has published device keys. Encrypted sends put the placeholder text in
  `message`, the envelope in the `PROP_ENCRYPTED` post prop (`rustymatter_crypto::wire`), encrypt attachments before upload
  ("Encrypted file"), and skip server drafts, link previews and server-side mentions.

### 5.9 End-to-end encryption — see `docs/e2ee-format.md`
- Identity = this user's device keys (X25519 agreement + Ed25519 signing + device id), stored in
  Rustymatter's own secret store item (`Rustymatter.e2ee-device`, account `{server}|{user id}`; Keychain on
  macOS, Secret Service on Linux, Credential Manager on Windows). Trust data (pins, verified marks,
  per-channel choices) is a `0600` JSON file in the data directory. On first sign-in to a server:
  (1) Rustymatter's own item → (2) if the profile already publishes other devices, offer "Get keys from
  your other Mac" (key transfer with a comparison code), "Paste key…" or "Use separate keys on this Mac"
  → (3) otherwise new keys are generated and published right away, so a new user is encrypted
  without doing anything.
- Settings ▸ Encryption ▸ **Copy key…** puts this device's identity on the clipboard
  (`rustymatter-key-v1:` + base64 of the identity blob, `rustymatter_crypto::keyexport`) after a warning,
  and clears it after 60 s. **Paste key…** takes that text (or the bare blob, or the blob as hex), shows
  the device id and fingerprint, and after confirmation makes it this device's key; the previous key is
  kept for reading older messages and the pasted device is published in its place.
- Published device list lives in the user's profile props (`PROP_ENCRYPTED`); publishing never
  rewrites an entry that is already there, so a pasted key shared with another client shows peers no
  key change.
- Trust on first use: the first device list seen for a user is pinned; later changes show "Bruno's
  encryption keys changed" and are not used until accepted or re-verified. **Compare keys** dialog from the
  profile popover / lock menu: shield icon, "Compare keys with Bruno", 12 groups of 5 digits in a 4×3
  mono grid on a recessed card, explanatory text, buttons Done / Mark as verified (or Mark as not
  verified). Verified peers get a small check shield next to their name in DMs.
- Decryption happens off the main thread as posts arrive; results are cached in memory (and the
  decrypted text in the local SQLite cache only if the setting "Keep decrypted history on this Mac" is on,
  default on, DB file is `0600`). Failures render as a muted italic line with the reason.
- Notifications for encrypted messages show the decrypted text (setting: hide content → "Encrypted message").
- Settings ▸ Encryption: enable/disable on this Mac (removes this device from the profile), device id +
  fingerprint, send keys to another Mac, reset keys (danger, confirm).

### 5.10 Presence, read state, notifications
- Presence: statuses fetched in batches for visible users (`/users/status/ids`), updated by
  `status_change`; my status auto-away is left to the server; DND with expiry; custom status with emoji,
  text, and expiry, shown in DM rows, profile popover and next to names (emoji only, tooltip text).
- Read state: `channels/members/me/view` on open/leave and when reaching the bottom; multi-device sync
  through `channel_viewed`/`multiple_channels_viewed`/`post_unread`; threads via `thread_read_changed`.
- **Notifications** (UserNotifications; permission asked on first sign-in): rules follow the user's and
  channel's `notify_props` (all / mentions / none, mention keys, first-name, channel-wide mentions, muted
  channels, thread reply notifications for followed threads); never for own posts, for the conversation
  currently visible in the key window, or while status is DND/OOO. Title = sender (+ "in #channel"), body
  = plain text (emoji rendered, markdown stripped, attachment → "📎 image.png"), sender avatar as
  attachment image, grouped per channel (thread identifier). Click → activate app + open the post;
  inline reply action. Sounds: none / system default / a few bundled short sounds (setting; per channel
  override not needed). **Dock badge** = total mentions + unread DMs across servers ("•" when only
  unreads, setting). Bounce dock once on mention (setting, default off).
- App nap friendly: nothing runs when idle; the socket thread wakes only on data.

### 5.11 Connection lifecycle
- WebSocket: `wss://{host}/api/v4/websocket`, authentication challenge with the token. Reliable
  resume with `connection_id` + `sequence_number` when the server supports it.
- Liveness: the socket read has a 75 s timeout (server pings every ~30–60 s); on timeout → ping, 10 s
  grace, then reconnect. Reconnect backoff 1, 2, 4, 8, 15, 30 s (cap 30 s, ±20 % jitter), immediate retry on
  wake from sleep (`NSWorkspaceDidWakeNotification`) and on network path change; "Retry now" in the UI.
- Catch-up after reconnect (when resume failed or the gap is unknown): refetch teams/channels/members/
  unreads/preferences/categories, statuses for visible users, and for every loaded timeline
  `posts?since={last update}` (if >1 000 changes or >1 h gap for a non-visible channel: drop the timeline
  and reload on demand); refetch open thread; followed threads list.
- Offline: banner in the sidebar strip; composer still accepts sends → shown as failed ("You're offline")
  but kept queued and sent in order on reconnect (after 3 failed tries only by Retry). Edits/reactions fail fast with a toast.
- Rate limits (`429`): honour `X-Ratelimit-Reset`; batch user/status fetches (≤100 ids per call).

### 5.12 Settings (⌘,)
General (launch at login, show in menu bar: no, default server), Appearance (message density
compact/cozy, font size 12–16, 24 h clock, show link previews, show inline images, animate GIFs
always/on hover/never, jumbo emoji, teammate name display), Messages (send on ↵ vs ⌘↵, show replies inline,
quick reactions), Notifications (desktop notifications for all/mentions/none, sound, DND schedule
passthrough, dock badge style, hide message content), Sidebar (unreads on top, DM count, group by team),
Encryption (5.9), Accounts (servers list: sign out, remove, re-auth), Shortcuts (read-only cheat sheet,
also ⌘/), About (version, licenses). Settings persist in SQLite `settings` (app-level) and in Mattermost
preferences where an equivalent exists (so they roam): display settings, favorites, sidebar.

### 5.13 Keyboard shortcuts (all in the app menu too)
| Keys | Action | | Keys | Action |
|---|---|---|---|---|
| ⌘K / ⌘T | Quick switcher | | ⌘F / ⌘⇧F | Search channel / everywhere |
| ⌥↑ / ⌥↓ | Prev / next channel | | ⌥⇧↑ / ⌥⇧↓ | Prev / next unread channel |
| ⌘[ / ⌘] | Back / forward | | ⌘⌥↑ / ⌘⌥↓, ⌘1…9 | Prev / next team, team n |
| ⌘⇧A | Threads | | ⌘⇧D | Drafts |
| ⌘⇧M | Recent mentions | | ⌘⇧S | Saved messages |
| ⌘. | Toggle right panel | | ⌘⇧L / ⌘\ | Toggle sidebar |
| ⌘⇧U | Upload file | | ⌘⇧E | Emoji picker |
| ⌘N | New direct message | | ⌘⇧N | New channel / browse |
| ⌘I (list focus) | Channel info | | ⌘⇧I | Members panel |
| Esc | Close panel/popover → cancel reply/edit → mark read + jump to bottom | | ⇧Esc | Mark all channels read (confirm) |
| ↑ (empty composer) | Edit last message | | ⇧↑ | Reply to last message |
| ⌘B ⌘I ⌘⇧X ⌘E ⌘⌥C ⌘⇧K | Formatting | | ⌘↵ | Send (in code block / alt mode) |
| E R T C L P U S ⌫ + (message focused) | Edit, Reply, Thread, Copy, Copy link, Pin, Mark unread, Save, Delete, React | | ⌘/ | Shortcut cheat sheet |
| ⌘, | Settings | | ⌘⇧O | Add server |
| ⌘+ ⌘− ⌘0 | Zoom UI | | ⌘W / ⌘Q | Hide window (keeps running) / quit |
| ⌘R | Reconnect & refresh | | ⌘⇧K (outside composer) | Compare keys (DM) |

### 5.14 Persistence (`~/Library/Application Support/dev.rustymatter.app/rustymatter.db`, WAL)
`servers(id, url, name, user_id, position, last_team_id)`, `settings(key, value)`, `kv(server_id, key, value)`
(last channel per team, collapsed categories fallback, recent emoji, skin tone, collapsed previews, window
state), `drafts(server_id, channel_id, root_id, json, updated_at)`, `snapshot(server_id, kind, id, json,
updated_at)` (users, teams, channels, members, categories, prefs), `posts(server_id, channel_id, id,
create_at, json, revealed_json)` (newest N per channel for instant open + local search of decrypted text),
`e2ee(server_id, key, json)` (pins, verified, per-channel choice). Images/files:
`~/Library/Caches/dev.rustymatter.app/{server}/{kind}/{id}` with LRU cap 500 MB.

### 5.15 Voice calls
With Mattermost's Calls plugin; the protocol is in `crates/calls/README.md`.
- `Calls` (`src/calls`) is one entity for all servers. Sessions emit `SessionEvent::Call` for the plugin's
  events and `Synced` after each sync, when the ongoing calls are fetched again.
- Header: phone button (start), green "Join call · n" while one is going on; hidden where calls aren't
  possible (no plugin, off for the channel, or no licence for calls outside direct messages).
- Call panel at the bottom of the sidebar: state, mute, leave, participants with a ring around who is
  speaking. It floats when the sidebar is hidden or Settings is open.
- Direct and group messages start with the microphone on, channel calls muted.
- Incoming calls in direct and group messages show a card and ring for 40 s, also when the server's own
  ringing setting is off (its default). Not in Do Not Disturb or for muted conversations; without sound while in another call.
- The message of a call is a card (`src/calls/card.rs`): in progress with Join, ended with its duration,
  missed, canceled or declined.
- Sounds: someone joins or leaves, my microphone goes on or off, the call ends.
- Calling someone in a direct or group message plays a ringing tone until the first person answers.
- The call thread and the devices exist only during a call. The microphone opens at the first unmute.

## 6. Library notes (read the source — these crates are newer than your training data)
- Boot: `gpui_platform::application().with_assets(..).run(|cx| { gpui_component::init(cx); … })`,
  root view wrapped in `gpui_component::Root`.
- Chat list: `gpui_component::message_scroller::{MessageScroller, MessageScrollerState}` on top of
  `gpui::list` / `ListState` (`splice`, `prepend`, `append`, `scroll_to_item`, tail following, jump
  button). Uniform lists: `gpui::uniform_list`, `gpui_component::virtual_list`.
- Inputs: `gpui_component::input::{InputState, Input, TextareaState, Textarea, EditorState, Editor}`.
- Also there: `avatar`, `badge`, `bubble`, `message`, `attachment`, `command` (palette), `popover`,
  `hover_card`, `menu` (context/dropdown), `dialog`, `sheet`, `notification` (toasts), `tooltip`, `kbd`,
  `resizable`, `sidebar`, `tree`, `tab`, `switch`, `checkbox`, `select`, `setting`, `skeleton`,
  `spinner`, `progress`, `scroll`, `text` (markdown/text views + selection), `highlighter`
  (tree-sitter), `title_bar`, `native_menu`, `clipboard`, `link`, `tag`, `emoji?` (check).
- Images: `gpui::img(path | Arc<RenderImage> | url)`; authenticated Mattermost images must go through
  `Session::image` (downloaded to the disk cache, then `img(path)`).
- Background work: `cx.background_spawn(async move { blocking call })` + `cx.spawn(async move |this, cx| …)`.
- Theme: JSON theme → `gpui_component::Theme`; see `src/theme.rs` (palette constants for custom drawing).

## 7. Milestones
1. Contract skeletons, theme and shell window, demo data and avatar widgets, E2EE format.
2. Sign in to a real server, sidebar + rail live, timeline renders and sends plain messages.
3. Threads, reactions, files/images, search, switcher, drafts, notifications, reconnect.
4. E2EE end to end; settings; polish; `bundle.sh` → `Rustymatter.app`.

## 8. Testing
- Never run tests against a production server.
- Local test server: `scripts/dev-server.sh` starts and seeds a Docker Mattermost 12.1 at
  `http://127.0.0.1:8065` (users `alex` (admin), `bruno`, `dylan`, `cleo`, password `Rustymatter-1`; teams
  `tidewater`, `lumen`; channels `dev`, `random`, `secret-plans`, `long-history` (2 000 posts); DMs + a GM).
  `scripts/dev-server.sh token <user>` prints a session token. Post freely there.
- Dev run without Keychain: `RUSTYMATTER_DEV_SERVER=http://127.0.0.1:8065 RUSTYMATTER_DEV_TOKEN=$(scripts/dev-server.sh token alex) cargo run`.
- UI without any server: `RUSTYMATTER_DEMO=1 cargo run` (demo data).
- E2EE on the test server uses generated identities in files only; a real identity never leaves the Keychain.

## 9. Further requirements
- **Discord split of people and servers.** The rail shows one Home button (DMs and group DMs), then DMs/GMs with unread messages as round avatars with a count badge (click opens that conversation), a separator, then the teams of every server. A team's sidebar shows only that team's channels; Home shows only people. DMs never appear in a team's channel list.
- **Discord chat features, Delta look:** reaction pill chips (mine highlighted, toggle on click, tooltip with who reacted, add-reaction chip), a hover toolbar (3 recent emoji, react, reply, more), grouping with the gutter time shown on hover, reply count links, a "Replying to" bar plus a quoted parent line on replies, /me in italics, jumbo emoji-only messages, a full emoji picker and `:` autocomplete with custom emoji.
- **Encryption lock is a toggle** per DM/GM, default ON for DMs, persisted per channel. ON encrypts outgoing messages and shows encrypted posts decrypted. OFF sends plain text and shows every encrypted post in that chat in its original encrypted form (ciphertext); flipping back reveals them instantly.
- **Interop with other clients of the E2EE format:** byte-for-byte the same wire format (`rustymatter_crypto::wire`), two-way. An existing key can be brought over with Paste key…; Rustymatter never reads another app's storage.
- **Quality bar:** feature complete, and every basic flow works without quirks. UI tests drive the real app (`src/devdrive.rs`, `scripts/drive.py`, `GPUI_SNAPSHOT`) against the local server.
- **Mattermost semantics first, Discord looks second.** Every Discord-style affordance maps to standard Mattermost behaviour, and plain Mattermost content from other clients must render correctly:
  - Replies are Mattermost thread replies (`root_id` = the thread root; replying to a reply uses that reply's root). The Discord "Replying to" bar and quoted parent line are only the presentation of that.
  - **Collapsed Reply Threads (CRT)** follows the server config and the user's preference. With CRT ON, the channel shows only roots, with an "N replies · last reply …" footer and participants; replies live in the thread panel, and threads are followed and unfollowed through the Threads view with unread and mention counts. With CRT OFF, replies appear inline in the channel in time order with the quoted parent line ("replied to …"), and the thread panel still opens the full thread.
  - Other Mattermost features that must render and work:
    - `@here`, `@channel` and `@all`, including the confirmation for large channels, and `@group` mentions;
    - ephemeral system posts, and combined join/leave system messages;
    - bot posts with `props.attachments` (message attachments with colour bar, fields and buttons/menus via integrations), and `from_webhook` posts with an override username or icon;
    - post priority and acknowledgements (urgent/important labels);
    - permalink embeds, opengraph previews, edited posts and the edit-time limit, pinned and saved posts;
    - file-only posts, and `/me` and the other slash commands.
- **Composer (final):** a single clean container like Discord's: radius 10, `POPOVER` fill, `BORDER` hairline (`SELECTED` on focus, no accent ring), 44px for one line. Left: "+" (attach menu), then in DMs/GMs a small 12px lock right next to it (about 8px gap, 24px click target). The lock is soft orange when on, a muted open lock when off, and a red shield when keys changed; its tooltip says "Encryption on/off — …" and a click toggles it. A hairline follows. Right: GIF, emoji, and an accent send button when there is content. The reply bar and uploads sit inside the container above a hairline. The typing indicator sits in a 20px strip below it.
- **`/gif <text>`** is handled locally and opens a GIF finder above the composer, prefilled with the text; a GIF button opens it too. It searches Giphy with the server's `GiphySdkKey` (`EnableGifPicker`) and sends the picked GIF's URL as a normal post, which goes through encryption in locked DMs.
- **Avatar colours** for users without a profile picture come from 12 distinct colours, and other people never get the signed-in user's colour (`theme::user_color`).
