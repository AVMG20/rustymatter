//! Demo data and a demo window (`RUSTYMATTER_DEMO=1`): an offline `Session` filled with users,
//! channels, threads, reactions, markdown, attachments and E2EE posts, so every conversation view
//! can be checked without a server.
//!
//! Env knobs: `RUSTYMATTER_DEMO_CHANNEL=general|dev|random|dm|gm` (opened channel),
//! `RUSTYMATTER_DEMO_PANEL=thread|search|mentions|saved|threads|drafts` (right panel / main view).
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Root, TitleBar};
use serde_json::{Value, json};

use crate::conversation::{ConversationEvent, ConversationView, ThreadPanel};
use crate::drafts_view::{DraftsEvent, DraftsView};
use crate::search::{SearchEvent, SearchPanel, SearchScope, SearchSource};
use crate::session::{
    Channel, ChannelMember, Draft, DraftKey, Post, PostEntry, Presence, Revealed, ServerInfo, ServerState, Session,
    Team, ThreadList, ThreadState, Trust, User,
};
use crate::theme::{color, metrics, palette};
use crate::threads_view::ThreadsView;
use crate::ui::{self, time};

pub const ME: &str = "u-alex";
const BRUNO: &str = "u-bruno";
const DYLAN: &str = "u-dylan";
const CLEO: &str = "u-cleo";
const GITLAB: &str = "u-gitlab";
const TEAM: &str = "t-tidewater";
pub const GENERAL: &str = "c-general";
const DEV: &str = "c-dev";
const RANDOM: &str = "c-random";
const DM: &str = "c-dm-bruno";
const GM: &str = "c-gm";
pub const THREAD_ROOT: &str = "p-g-plan";

const MIN: i64 = 60_000;

fn from<T: serde::de::DeserializeOwned + Default>(v: Value) -> T {
    serde_json::from_value(v).unwrap_or_default()
}

fn user(id: &str, username: &str, first: &str, last: &str, extra: Value) -> User {
    let mut v = json!({ "id": id, "username": username, "first_name": first, "last_name": last, "email": format!("{username}@example.com") });
    if let (Value::Object(base), Value::Object(more)) = (&mut v, extra) {
        base.extend(more);
    }
    from(v)
}

struct Builder {
    state: ServerState,
    now: i64,
}

impl Builder {
    fn post(&mut self, id: &str, channel: &str, user_id: &str, minutes_ago: i64, message: &str) -> &mut PostEntry {
        let at = self.now - minutes_ago * MIN;
        let p: Post = from(json!({
            "id": id, "channel_id": channel, "user_id": user_id, "create_at": at, "update_at": at, "message": message,
        }));
        self.state.timelines.entry(channel.to_string()).or_default().order.push(id.to_string());
        self.state.posts.insert(id.to_string(), PostEntry::sent(p));
        self.state.posts.get_mut(id).unwrap()
    }

    fn reply(&mut self, id: &str, root: &str, user_id: &str, minutes_ago: i64, message: &str) {
        let channel = self.state.posts[root].post.channel_id.clone();
        let at = self.now - minutes_ago * MIN;
        let entry = self.post(id, &channel, user_id, minutes_ago, message);
        entry.post.root_id = root.to_string();
        let thread = self.state.threads.entry(root.to_string()).or_default();
        if thread.order.is_empty() {
            thread.order.push(root.to_string());
        }
        thread.order.push(id.to_string());
        thread.channel_id = channel;
        thread.reply_count += 1;
        thread.last_reply_at = at;
        if !thread.participants.iter().any(|p| p == user_id) {
            thread.participants.push(user_id.to_string());
        }
        let root_post = &mut self.state.posts.get_mut(root).unwrap().post;
        root_post.reply_count += 1;
        root_post.last_reply_at = at;
    }

    fn react(&mut self, post: &str, emoji: &str, users: &[&str]) {
        let entry = self.state.posts.get_mut(post).unwrap();
        for (i, u) in users.iter().enumerate() {
            entry.post.metadata.reactions.push(from(json!({
                "user_id": u, "post_id": post, "emoji_name": emoji, "create_at": entry.post.create_at + 1000 + i as i64,
            })));
        }
    }

    fn system(&mut self, id: &str, channel: &str, kind: &str, user_id: &str, username: &str, minutes_ago: i64) {
        let entry = self.post(id, channel, user_id, minutes_ago, &format!("@{username} joined the channel."));
        entry.post.kind = kind.to_string();
        entry.post.props.insert("username".into(), json!(username));
    }
}

/// Draws a fake "sidebar mockup" picture (`w`×`h`) in the Delta palette.
fn mockup_image(w: u32, h: u32) -> image::RgbImage {
    let rgb = |c: u32| image::Rgb([(c >> 16) as u8, (c >> 8) as u8, c as u8]);
    let mut im = image::RgbImage::from_pixel(w, h, rgb(palette::BG));
    let mut rect = |x0: f32, y0: f32, x1: f32, y1: f32, c: u32| {
        let (x0, y0, x1, y1) = ((x0 * w as f32) as u32, (y0 * h as f32) as u32, (x1 * w as f32) as u32, (y1 * h as f32) as u32);
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                im.put_pixel(x, y, rgb(c));
            }
        }
    };
    rect(0., 0., 0.06, 1., palette::TITLEBAR);
    rect(0.06, 0., 0.26, 1., palette::SIDEBAR);
    rect(0.26, 0., 1., 0.07, palette::TITLEBAR);
    for i in 0..9 {
        let y = 0.12 + i as f32 * 0.06;
        rect(0.08, y, if i == 2 { 0.25 } else { 0.2 }, y + 0.035, if i == 2 { palette::SELECTED } else { palette::HOVER });
        rect(0.015, 0.1 + i as f32 * 0.09, 0.045, 0.1 + i as f32 * 0.09 + 0.05, [palette::ACCENT, palette::ONLINE, palette::AWAY][i % 3]);
    }
    for i in 0..7 {
        let y = 0.14 + i as f32 * 0.11;
        rect(0.29, y, 0.32, y + 0.05, [palette::ACCENT, 0x8957e5, palette::ONLINE, palette::DND][i % 4]);
        rect(0.34, y, 0.44, y + 0.018, palette::MUTED_2);
        rect(0.34, y + 0.03, 0.55 + (i % 3) as f32 * 0.12, y + 0.048, palette::MUTED);
    }
    rect(0.28, 0.91, 0.98, 0.97, palette::RECESSED);
    im
}

/// Puts the demo attachment images where the offline session's image cache looks for them and
/// returns the base64 `mini_preview` of the mockup.
fn write_demo_images() -> Option<String> {
    use base64::Engine as _;
    let root = std::env::temp_dir().join("rustymatter-offline");
    let big = mockup_image(1600, 1000);
    for (dir, img) in [("file", &big), ("preview", &image::imageops::thumbnail(&big, 1024, 640))] {
        let path = root.join(dir).join("f-mock");
        std::fs::create_dir_all(path.parent()?).ok()?;
        img.save_with_format(&path, image::ImageFormat::Png).ok()?;
    }
    let tiny = image::imageops::thumbnail(&big, 16, 10);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 60).encode_image(&tiny).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(jpeg))
}

/// The demo server state (deterministic apart from timestamps relative to now).
pub fn demo_state() -> ServerState {
    let now = time::now_ms();
    let server = ServerInfo {
        id: "demo".into(),
        url: "https://demo.rustymatter.invalid".into(),
        name: "Demo".into(),
        user_id: ME.into(),
        config: from(json!({
            "SiteName": "Rustymatter demo", "CollapsedThreads": "default_off", "MaxPostSize": "16383",
            "PostEditTimeLimit": "-1", "TeammateNameDisplay": "full_name", "EnableCustomEmoji": "true",
        })),
        last_team_id: Some(TEAM.into()),
        position: 0,
    };
    let mut b = Builder { state: ServerState::new(server), now };
    let s = &mut b.state;
    s.connection = crate::session::Connection::Online;
    for u in [
        user(ME, "alex", "Alex", "Harlow", json!({ "position": "Developer", "roles": "system_user system_admin" })),
        user(BRUNO, "bruno", "Bruno", "Castaneda", json!({ "position": "Backend", "props": { "customStatus": "{\"emoji\":\"palm_tree\",\"text\":\"On holiday until Monday\"}" }, "timezone": { "useAutomaticTimezone": "false", "manualTimezone": "Asia/Tokyo" } })),
        user(DYLAN, "dylan", "Dylan", "Morrow", json!({ "position": "Design" })),
        user(CLEO, "cleo", "Cleo", "Hartwell", json!({})),
        user(GITLAB, "gitlab", "GitLab", "", json!({ "is_bot": true, "bot_description": "GitLab integration" })),
    ] {
        s.usernames.insert(u.username.clone(), u.id.clone());
        s.users.insert(u.id.clone(), u);
    }
    for (id, p) in [(ME, Presence::Online), (BRUNO, Presence::Online), (DYLAN, Presence::Away), (CLEO, Presence::Offline), (GITLAB, Presence::Online)] {
        s.statuses.insert(id.into(), p);
    }
    s.teams.push(from::<Team>(json!({ "id": TEAM, "name": "tidewater", "display_name": "Tidewater" })));
    let dm_name = format!("{ME}__{BRUNO}");
    let channels = [
        (GENERAL, TEAM, "O", "general", "General", "Company-wide announcements and work-based matters"),
        (DEV, TEAM, "O", "dev", "Dev", "Code, reviews and deploys"),
        (RANDOM, TEAM, "O", "random", "Random", "Off-topic"),
        (DM, "", "D", dm_name.as_str(), "", ""),
        (GM, "", "G", "gm-demo", "alex, bruno, dylan", ""),
    ];
    for (id, team, kind, name, display, purpose) in channels {
        s.channels.insert(
            id.into(),
            from::<Channel>(json!({
                "id": id, "team_id": team, "type": kind, "name": name, "display_name": display, "purpose": purpose,
                "creator_id": ME, "create_at": now - 40 * 86_400_000i64, "total_msg_count": 50, "total_msg_count_root": 40,
            })),
        );
        s.members.insert(
            id.into(),
            from::<ChannelMember>(json!({ "channel_id": id, "user_id": ME, "msg_count": 50, "msg_count_root": 40, "last_viewed_at": now, "notify_props": { "mark_unread": "all" } })),
        );
    }
    s.dm_by_user.insert(BRUNO.into(), DM.into());
    s.channel_users.insert(GM.into(), vec![ME.into(), BRUNO.into(), DYLAN.into()]);
    s.channel_users.insert(GENERAL.into(), vec![ME.into(), BRUNO.into(), DYLAN.into(), CLEO.into(), GITLAB.into()]);
    s.channel_users.insert(DEV.into(), vec![ME.into(), BRUNO.into(), DYLAN.into(), GITLAB.into()]);

    // ---- #general: three days of history
    b.system("p-g-j1", GENERAL, "system_join_channel", DYLAN, "dylan", 3 * 1440 + 30);
    b.system("p-g-j2", GENERAL, "system_join_channel", CLEO, "cleo", 3 * 1440 + 29);
    b.system("p-g-j3", GENERAL, "system_join_channel", BRUNO, "bruno", 3 * 1440 + 28);
    b.post("p-g-1", GENERAL, BRUNO, 3 * 1440, "Morning all! Who's up for the **retro** on Friday?");
    b.post("p-g-2", GENERAL, DYLAN, 3 * 1440 - 2, "Count me in :raised_hand:");
    b.post("p-g-3", GENERAL, DYLAN, 3 * 1440 - 3, "I'll bring the sticky notes");
    b.react("p-g-3", "+1", &[BRUNO, ME, CLEO]);
    b.react("p-g-3", "heart", &[BRUNO]);
    b.post("p-g-4", GENERAL, ME, 2 * 1440 + 60, "Release notes for **v2.4** are up: https://example.com/releases/2.4\n\n- faster sync\n- new emoji picker\n- ~~old settings~~ new settings");
    {
        let e = b.state.posts.get_mut("p-g-4").unwrap();
        e.post.edit_at = now - 2 * 86_400_000 + 3_600_000;
        e.post.metadata.embeds.push(from(json!({
            "type": "opengraph", "url": "https://example.com/releases/2.4",
            "data": { "site_name": "example.com", "title": "Release 2.4 — faster sync, emoji picker", "description": "Everything new in version 2.4: a rewritten sync engine, a full emoji picker with skin tones, and a lot of small fixes." }
        })));
    }
    b.react("p-g-4", "tada", &[BRUNO, DYLAN, CLEO]);
    b.react("p-g-4", "rocket", &[BRUNO]);
    b.react("p-g-4", "eyes", &[ME]);
    let plan = b.post(THREAD_ROOT, GENERAL, BRUNO, 1440 + 120, "Plan for the migration to the new cluster:\n\n1. Freeze deploys on Thursday\n2. Snapshot the database\n3. Switch DNS\n\nAnything I'm missing?");
    plan.post.is_pinned = true;
    b.reply("p-g-plan-r1", THREAD_ROOT, DYLAN, 1440 + 100, "Don't forget the object storage bucket");
    b.reply("p-g-plan-r2", THREAD_ROOT, ME, 1440 + 90, "And warn support a day before :+1:");
    b.reply("p-g-plan-r3", THREAD_ROOT, BRUNO, 1440 + 80, "Good ones, added both");
    b.react("p-g-plan-r3", "white_check_mark", &[ME, DYLAN]);
    b.post("p-g-5", GENERAL, CLEO, 1440 + 30, "🎉🎉🎉");
    b.post("p-g-6", GENERAL, GITLAB, 1440 + 10, "");
    {
        let e = b.state.posts.get_mut("p-g-6").unwrap();
        e.post.props.insert("from_bot".into(), json!("true"));
        e.post.props.insert(
            "attachments".into(),
            json!([{
                "color": "#3fb950", "pretext": "Pipeline **#4812** passed", "author_name": "rustymatter / main",
                "title": "Merge request !231: Virtualized message list", "title_link": "https://example.com/mr/231",
                "text": "Replaces the eager list with `gpui::list`, keeps the scroll anchor while loading older posts.",
                "fields": [ { "title": "Duration", "value": "4m 12s", "short": true }, { "title": "Coverage", "value": "81.4 %", "short": true } ],
                "footer": "GitLab CI"
            }]),
        );
    }
    b.post("p-g-7", GENERAL, ME, 300, "Here's the snippet that fixed it:\n\n```rust\nfn fit(w: u32, h: u32, max_w: f32, max_h: f32) -> (f32, f32) {\n    let scale = (max_w / w as f32).min(max_h / h as f32).min(1.);\n    (w as f32 * scale, h as f32 * scale)\n}\n```\n\n> Measure twice, cut once.\n\n| Metric | Before | After |\n|---|---:|---:|\n| Idle CPU | 3 % | 0 % |\n| Memory | 210 MB | 96 MB |");
    b.react("p-g-7", "100", &[BRUNO, DYLAN]);
    b.post("p-g-8", GENERAL, BRUNO, 290, "@alex nice! Can you also check ~dev when you have a minute? #perf");
    b.post("p-g-9", GENERAL, DYLAN, 120, "Mockups for the new sidebar");
    {
        let e = b.state.posts.get_mut("p-g-9").unwrap();
        let mini = write_demo_images();
        e.post.metadata.files.push(from(json!({ "id": "f-mock", "name": "sidebar-mockup.png", "extension": "png", "size": 482_113, "mime_type": "image/png", "width": 1600, "height": 1000, "has_preview_image": true, "mini_preview": mini })));
        e.post.metadata.files.push(from(json!({ "id": "f-spec", "name": "sidebar-spec.pdf", "extension": "pdf", "size": 1_204_551, "mime_type": "application/pdf" })));
    }
    b.post("p-g-10", GENERAL, CLEO, 60, "is wondering where the coffee went");
    b.state.posts.get_mut("p-g-10").unwrap().post.kind = "me".into();
    b.post("p-g-11", GENERAL, BRUNO, 20, "Looks great Dylan :fire:");
    let r = b.post("p-g-12", GENERAL, ME, 15, "Agreed, ship it");
    r.post.root_id = "p-g-9".into();
    b.state.threads.entry("p-g-9".into()).or_insert_with(|| ThreadState {
        order: vec!["p-g-9".into(), "p-g-12".into()],
        loaded: true,
        reply_count: 1,
        channel_id: GENERAL.into(),
        participants: vec![ME.into()],
        last_reply_at: now - 15 * MIN,
        ..Default::default()
    });
    b.state.posts.get_mut("p-g-9").unwrap().post.reply_count = 1;
    b.post("p-g-13", GENERAL, BRUNO, 5, "Deploying now");
    b.post("p-g-14", GENERAL, BRUNO, 4, "Done ✅");
    b.react("p-g-14", "rocket", &[ME, DYLAN, CLEO]);

    // ---- #dev: unread messages (divider + pill)
    for (i, (who, text)) in [
        (DYLAN, "Is the staging deploy broken or is it just me?"),
        (BRUNO, "Looking into it"),
        (BRUNO, "It was the cache key again. Fixed in `a3f9c21`."),
        (ME, "Thanks! I'll add a test for it"),
    ]
    .iter()
    .enumerate()
    {
        b.post(&format!("p-d-{i}"), DEV, who, 600 - i as i64 * 20, text);
    }
    for (i, (who, text)) in [
        (DYLAN, "New design tokens are merged"),
        (BRUNO, "@alex can you review !232 today?"),
        (DYLAN, "Also: lunch at 12:30 🍜"),
    ]
    .iter()
    .enumerate()
    {
        b.post(&format!("p-d-n{i}"), DEV, who, 50 - i as i64 * 10, text);
    }
    {
        let m = b.state.members.get_mut(DEV).unwrap();
        m.last_viewed_at = now - 55 * MIN;
        m.msg_count = 47;
        m.msg_count_root = 37;
        m.mention_count = 1;
        m.mention_count_root = 1;
    }

    // ---- #random
    b.post("p-r-1", RANDOM, CLEO, 2000, "Anyone seen my keyboard?");
    b.post("p-r-2", RANDOM, DYLAN, 1990, "Check the meeting room :sweat_smile:");

    // ---- DM with Bruno: end-to-end encrypted
    for (i, (who, text, minutes)) in [
        (BRUNO, "Hey! Did you get the new keys working?", 90),
        (ME, "Yes, all encrypted now :lock:", 85),
        (BRUNO, "Great, then I'll send the credentials here", 80),
        (BRUNO, "`staging-db`: in the vault under *ops/staging*", 79),
    ]
    .iter()
    .enumerate()
    {
        let id = format!("p-dm-{i}");
        let e = b.post(&id, DM, who, *minutes, rustymatter_crypto::PLACEHOLDER);
        e.post.props.insert(
            mm_api::models::E2EE_PROP.into(),
            json!("{\"v\":1,\"ciphertext\":\"q8vJ0Zp1m7H2l1yQ9cXo4rW3mT8sKdP0aFz6bNnE1uV5gYhR2tL7wC9jOiS4kXeA3pMfB6qZ+Uy==\",\"keys\":{}}"),
        );
        e.revealed = Some(Revealed::Text { text: text.to_string(), files: Vec::new(), verified: if i == 0 { Trust::Verified } else { Trust::Trusted } });
    }
    b.post("p-dm-5", DM, BRUNO, 2, "This one isn't encrypted (sent from the web app)");

    // ---- group DM
    b.post("p-gm-1", GM, DYLAN, 400, "Gift idea for Cleo's birthday?");
    b.post("p-gm-2", GM, BRUNO, 390, "A new coffee mug ☕");

    // ---- timelines, threads, drafts, saved
    let last_posts: Vec<(String, i64)> = b
        .state
        .timelines
        .iter()
        .map(|(ch, t)| (ch.clone(), t.order.iter().filter_map(|id| b.state.posts.get(id)).map(|e| e.post.create_at).max().unwrap_or(0)))
        .collect();
    for (ch, at) in last_posts {
        if let Some(c) = b.state.channels.get_mut(&ch) {
            c.last_post_at = at;
            c.last_root_post_at = at;
        }
    }
    for (id, t) in b.state.timelines.iter_mut() {
        t.loaded = true;
        t.has_older = false;
        if id == DEV {
            t.new_messages_from = Some(now - 55 * MIN);
        }
    }
    let s = &mut b.state;
    for t in s.threads.values_mut() {
        t.loaded = true;
        t.following = true;
    }
    if let Some(t) = s.threads.get_mut(THREAD_ROOT) {
        t.unread_replies = 1;
        t.last_viewed_at = now - (1440 + 85) * MIN;
    }
    s.followed_threads.insert(
        TEAM.into(),
        ThreadList { order: vec!["p-g-9".into(), THREAD_ROOT.into()], total: 2, total_unread_threads: 1, total_unread_mentions: 0, loaded: true, has_more: false },
    );
    s.drafts.insert(DraftKey::channel(RANDOM), Draft { text: "Half-written thought about the offsite…".into(), updated_at: now - 30 * MIN, ..Default::default() });
    s.drafts.insert(DraftKey::thread(GENERAL, THREAD_ROOT), Draft { text: "One more: rotate the API tokens".into(), updated_at: now - 3 * MIN, ..Default::default() });
    s.saved_posts.insert("p-g-7".into());
    b.state
}

/// Stand-in for the E2EE control in the demo: DMs/GMs get a lock that is on by default;
/// switching it off shows encrypted posts in their encrypted form.
struct DemoEncryption {
    session: WeakEntity<Session>,
    off: std::cell::RefCell<std::collections::HashSet<String>>,
}

impl crate::conversation::EncryptionControl for DemoEncryption {
    fn state(&self, channel_id: &str, cx: &App) -> crate::conversation::LockState {
        use crate::conversation::LockState;
        let dm = self.session.upgrade().is_some_and(|s| s.read(cx).state.channels.get(channel_id).is_some_and(|c| c.kind.is_dm_or_gm()));
        if !dm {
            LockState::Hidden
        } else if self.off.borrow().contains(channel_id) {
            LockState::Off { tooltip: "Not encrypted. Click to encrypt new messages end to end.".into() }
        } else {
            LockState::On { tooltip: "End-to-end encrypted: only the people here can read new messages. Click to send unencrypted.".into() }
        }
    }
    fn toggle(&self, channel_id: &str, _cx: &mut App) {
        let mut off = self.off.borrow_mut();
        if !off.remove(channel_id) {
            off.insert(channel_id.to_string());
        }
    }
    fn prepare(&self, new: crate::session::NewPost, _files: Vec<crate::session::UploadSource>, _cx: &mut App) -> Task<anyhow::Result<crate::session::NewPost>> {
        Task::ready(Ok(new))
    }
    fn reveal_enabled(&self, channel_id: &str, _cx: &App) -> bool {
        !self.off.borrow().contains(channel_id)
    }
}

/// The offline demo session (also registered in `Sessions`, so the main window shows it too).
pub fn demo_session(cx: &mut App) -> Entity<Session> {
    let session = Session::offline(demo_state(), cx);
    if crate::conversation::encryption_control(cx).is_none() {
        let control = DemoEncryption { session: session.downgrade(), off: Default::default() };
        crate::conversation::set_encryption_control(std::rc::Rc::new(control), cx);
    }
    crate::session::Sessions::add(session.clone(), cx);
    session
}

#[derive(Clone, Copy, PartialEq)]
enum Main {
    Channel,
    Threads,
    Drafts,
}

/// A self-contained window: channel list, conversation, right panel.
pub struct DemoRoot {
    session: Entity<Session>,
    channel: String,
    main: Main,
    view: AnyView,
    conversation: Option<Entity<ConversationView>>,
    panel: Option<(AnyView, Vec<Subscription>)>,
    _subs: Vec<Subscription>,
    _session_sub: Subscription,
}

impl DemoRoot {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let channel = match std::env::var("RUSTYMATTER_DEMO_CHANNEL").as_deref() {
            Ok("dev") => DEV,
            Ok("random") => RANDOM,
            Ok("dm") => DM,
            Ok("gm") => GM,
            _ => GENERAL,
        };
        let placeholder: AnyView = cx.new(|_| Blank).into();
        let sidebar_sub = cx.subscribe(&session, |_, _, event: &crate::session::SessionEvent, cx| {
            if matches!(event, crate::session::SessionEvent::Sidebar | crate::session::SessionEvent::Drafts) {
                cx.notify();
            }
        });
        let mut this = Self { session, channel: String::new(), main: Main::Channel, view: placeholder, conversation: None, panel: None, _subs: Vec::new(), _session_sub: sidebar_sub };
        this.open_channel(channel.to_string(), window, cx);
        match std::env::var("RUSTYMATTER_DEMO_PANEL").as_deref() {
            Ok("thread") => this.open_thread(THREAD_ROOT.into(), window, cx),
            Ok("search") => this.open_search(SearchSource::Messages, window, cx),
            Ok("mentions") => this.open_search(SearchSource::Mentions, window, cx),
            Ok("saved") => this.open_search(SearchSource::Saved, window, cx),
            Ok("threads") => this.open_main(Main::Threads, window, cx),
            Ok("drafts") => this.open_main(Main::Drafts, window, cx),
            _ => {}
        }
        this
    }

    fn conversation_event(&mut self, event: &ConversationEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ConversationEvent::OpenThread(root) => self.open_thread(root.clone(), window, cx),
            ConversationEvent::OpenChannel(id) => self.open_channel(id.clone(), window, cx),
            ConversationEvent::OpenUser(id) => {
                if let Some(ch) = self.session.read(cx).state.dm_by_user.get(id).cloned() {
                    self.open_channel(ch, window, cx);
                }
            }
            ConversationEvent::OpenPermalink { channel_id, post_id } => {
                self.open_channel(channel_id.clone(), window, cx);
                if let Some(v) = &self.conversation {
                    let id = post_id.clone();
                    v.update(cx, |v, cx| v.scroll_to_post(&id, true, cx));
                }
            }
            ConversationEvent::CloseThread => {
                self.panel = None;
                cx.notify();
            }
            ConversationEvent::Search(_) => self.open_search(SearchSource::Messages, window, cx),
            ConversationEvent::CompareKeys(_) => ui::toast_info("Compare keys is provided by the E2EE module", cx),
            ConversationEvent::OpenProfile(_) | ConversationEvent::Escape => {}
        }
    }

    fn open_channel(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.main == Main::Channel && self.channel == id && self.conversation.is_some() {
            return;
        }
        let view = cx.new(|cx| ConversationView::new(self.session.clone(), id.clone(), window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event: &ConversationEvent, window, cx| this.conversation_event(event, window, cx));
        self._subs = vec![sub];
        self.channel = id;
        self.main = Main::Channel;
        self.view = view.clone().into();
        view.update(cx, |v, cx| v.focus_composer(window, cx));
        self.conversation = Some(view);
        cx.notify();
    }

    fn open_main(&mut self, main: Main, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation = None;
        self.main = main;
        match main {
            Main::Threads => {
                let view = cx.new(|cx| ThreadsView::new(self.session.clone(), TEAM.into(), window, cx));
                let sub = cx.subscribe_in(&view, window, |this, _, event: &ConversationEvent, window, cx| this.conversation_event(event, window, cx));
                self._subs = vec![sub];
                self.view = view.into();
            }
            Main::Drafts => {
                let view = cx.new(|cx| DraftsView::new(self.session.clone(), window, cx));
                let sub = cx.subscribe_in(&view, window, |this, _, event: &DraftsEvent, window, cx| match event {
                    DraftsEvent::Open { channel_id, root_id } => {
                        this.open_channel(channel_id.clone(), window, cx);
                        if !root_id.is_empty() {
                            this.open_thread(root_id.clone(), window, cx);
                        }
                    }
                });
                self._subs = vec![sub];
                self.view = view.into();
            }
            Main::Channel => {}
        }
        cx.notify();
    }

    fn open_thread(&mut self, root: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| ThreadPanel::new(self.session.clone(), root, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event: &ConversationEvent, window, cx| this.conversation_event(event, window, cx));
        self.panel = Some((view.into(), vec![sub]));
        cx.notify();
    }

    fn open_search(&mut self, source: SearchSource, window: &mut Window, cx: &mut Context<Self>) {
        let scope = SearchScope::Team(TEAM.into());
        let channel = Some(self.channel.clone());
        let view = cx.new(|cx| SearchPanel::with_source(self.session.clone(), scope, source, channel, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event: &SearchEvent, window, cx| match event {
            SearchEvent::Open { channel_id, post_id } | SearchEvent::Reveal { channel_id, post_id } => {
                this.open_channel(channel_id.clone(), window, cx);
                if let Some(v) = &this.conversation {
                    let id = post_id.clone();
                    v.update(cx, |v, cx| v.scroll_to_post(&id, true, cx));
                }
            }
            SearchEvent::Close => {
                this.panel = None;
                cx.notify();
            }
        });
        self.panel = Some((view.into(), vec![sub]));
        cx.notify();
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let entries: Vec<(String, String, crate::session::ChannelType, crate::session::Unread)> = {
            let state = &self.session.read(cx).state;
            [GENERAL, DEV, RANDOM, DM, GM]
                .iter()
                .filter_map(|id| Some((id.to_string(), state.channel_name(id), state.channels.get(*id)?.kind, state.unread(id))))
                .collect()
        };
        let item = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .h(px(metrics::ROW_H))
                .px(px(10.))
                .mx(px(6.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(metrics::UI_FONT))
                .text_color(color(palette::MUTED_2))
                .when(active, |d| d.bg(color(palette::SELECTED)).text_color(color(palette::TEXT)))
                .when(!active, |d| d.hover(|s| s.bg(color(palette::HOVER))))
                .child(label)
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, (id, name, kind, unread)) in entries.into_iter().enumerate() {
            if kind.is_dm_or_gm() && ix == 3 {
                rows.push(ui::section_header("Direct messages").px(px(16.)).pt(px(8.)).into_any_element());
            }
            let active = self.main == Main::Channel && id == self.channel;
            let icon = match kind {
                crate::session::ChannelType::Direct => {
                    let peer = self.session.read(cx).state.dm_peer_id(&id).map(str::to_string).unwrap_or_default();
                    ui::avatar_on(&self.session, &peer, px(18.), true, color(palette::SIDEBAR), cx)
                }
                other => ui::channel_icon(other, px(15.)).into_any_element(),
            };
            rows.push(
                div()
                    .id(("demo-ch", ix))
                    .h(px(metrics::ROW_H))
                    .px(px(10.))
                    .mx(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(metrics::UI_FONT))
                    .text_color(if unread.is_unread || active { color(palette::TEXT) } else { color(palette::MUTED_2) })
                    .when(unread.is_unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(active, |d| d.bg(color(palette::SELECTED)))
                    .when(!active, |d| d.hover(|s| s.bg(color(palette::HOVER))))
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().child(SharedString::from(name)))
                    .child(ui::unread_badge(unread.mentions, true))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_channel(id.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        div()
            .w(px(220.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(1.))
            .pt(px(40.))
            .bg(color(palette::SIDEBAR))
            .border_r_1()
            .border_color(color(palette::BORDER))
            .child(div().px(px(16.)).pb(px(8.)).text_size(px(metrics::MESSAGE_FONT)).font_weight(FontWeight::SEMIBOLD).text_color(color(palette::TEXT)).child("Tidewater (demo)"))
            .child(item("nav-threads", "Threads", self.main == Main::Threads).on_click(cx.listener(|this, _, w, cx| this.open_main(Main::Threads, w, cx))))
            .child(item("nav-drafts", "Drafts", self.main == Main::Drafts).on_click(cx.listener(|this, _, w, cx| this.open_main(Main::Drafts, w, cx))))
            .child(item("nav-search", "Search", false).on_click(cx.listener(|this, _, w, cx| this.open_search(SearchSource::Messages, w, cx))))
            .child(ui::section_header("Channels").px(px(16.)).pt(px(8.)))
            .children(rows)
    }
}

struct Blank;
impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Render for DemoRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = match self.main {
            Main::Channel => self.session.read(cx).state.channel_name(&self.channel).into(),
            Main::Threads => "Threads".into(),
            Main::Drafts => "Drafts".into(),
        };
        div()
            .size_full()
            .flex()
            .bg(color(palette::BG))
            .text_color(color(palette::TEXT))
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(metrics::HEADER_H))
                            .flex_none()
                            .flex()
                            .items_center()
                            .px(px(16.))
                            .border_b_1()
                            .border_color(color(palette::BORDER))
                            .text_size(px(metrics::MESSAGE_FONT - 1.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().flex_1().min_h_0().child(self.view.clone())),
            )
            .when_some(self.panel.as_ref(), |this, (panel, _)| {
                this.child(
                    div()
                        .w(px(metrics::PANEL_W))
                        .h_full()
                        .flex_none()
                        .border_l_1()
                        .border_color(color(palette::BORDER))
                        .bg(color(palette::SIDEBAR))
                        .child(panel.clone()),
                )
            })
    }
}

/// Opens the demo window (`RUSTYMATTER_DEMO=1`). Call after `gpui_component::init`, `theme::init`
/// and `conversation::init`.
pub fn open_demo_window(cx: &mut App) {
    let session = demo_session(cx);
    let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Rustymatter demo".into()), appears_transparent: true, traffic_light_position: Some(point(px(12.), px(11.))) }),
        ..TitleBar::window_options()
    };
    cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| DemoRoot::new(session.clone(), window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })
    .detach();
    cx.activate(true);
}
