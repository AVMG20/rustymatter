use crate::*;
use mm_api::models::*;

fn ch(id: &str, team: &str, kind: ChannelType, name: &str) -> Channel {
    Channel { id: id.into(), team_id: team.into(), kind, name: name.into(), display_name: name.into(), ..Default::default() }
}

fn member(id: &str) -> ChannelMember {
    ChannelMember { channel_id: id.into(), user_id: "me".into(), ..Default::default() }
}

fn post(id: &str, channel: &str, user: &str, at: i64) -> Post {
    Post { id: id.into(), channel_id: channel.into(), user_id: user.into(), create_at: at, update_at: at, message: id.into(), ..Default::default() }
}

fn state() -> ServerState {
    let mut s = ServerState::new(ServerInfo { id: "s".into(), url: "http://x".into(), user_id: "me".into(), ..Default::default() });
    s.add_users(vec![
        User { id: "me".into(), username: "alex".into(), ..Default::default() },
        User { id: "u2".into(), username: "bruno".into(), first_name: "Bruno".into(), ..Default::default() },
    ]);
    s.set_teams(vec![Team { id: "t1".into(), name: "team".into(), display_name: "Team".into(), ..Default::default() }]);
    s.set_channels(
        vec![ch("c1", "t1", ChannelType::Open, "dev"), ch("c2", "t1", ChannelType::Open, "random"), ch("d1", "", ChannelType::Direct, "me__u2")],
        vec![member("c1"), member("c2"), member("d1")],
    );
    s
}

#[test]
fn page_then_live_post_and_pending_reconcile() {
    let mut s = state();
    let mut list = PostList::default();
    for i in 0..3 {
        let p = post(&format!("p{i}"), "c1", "u2", 10 + i);
        list.order.insert(0, p.id.clone());
        list.posts.insert(p.id.clone(), p);
    }
    let ch = s.apply_page("c1", &list, Page::Latest, 60);
    assert!(ch.contains(&Change::Posts { channel_id: "c1".into(), change: PostsChange::Reset }));
    let tl = s.timeline("c1").unwrap();
    assert_eq!(tl.order, vec!["p0", "p1", "p2"]);
    assert!(!tl.has_older);

    // Optimistic post, then the server echo with pending_post_id.
    let mut pending = post("me:100", "c1", "me", 100);
    pending.pending_post_id = "me:100".into();
    s.add_pending(pending);
    assert_eq!(s.timeline("c1").unwrap().order.last().unwrap(), "me:100");
    assert!(s.post("me:100").unwrap().is_pending());
    let mut real = post("real1", "c1", "me", 101);
    real.pending_post_id = "me:100".into();
    let out = s.apply_posted(real.clone(), &[], false);
    assert!(out.contains(&Change::Posts { channel_id: "c1".into(), change: PostsChange::Reset }));
    assert_eq!(s.timeline("c1").unwrap().order.last().unwrap(), "real1");
    assert!(s.post("me:100").is_none());
    assert!(!s.post("real1").unwrap().is_pending());
    // REST answer arriving afterwards changes nothing.
    let again = s.receive_post(real);
    assert!(again.iter().all(|c| !matches!(c, Change::Posts { change: PostsChange::Appended(_), .. })));
    assert_eq!(s.timeline("c1").unwrap().order.iter().filter(|x| *x == "real1").count(), 1);
}

#[test]
fn unread_counts_and_mentions() {
    let mut s = state();
    let out = s.apply_posted(post("x1", "c2", "u2", 50), &["me".to_string()], false);
    assert!(out.contains(&Change::NewPost { post_id: "x1".into(), mentioned: true }));
    let u = s.unread("c2");
    assert_eq!((u.messages, u.mentions, u.is_unread), (1, 1, true));
    assert_eq!(s.total_mentions(), 1);
    s.mark_channel_read("c2", 60);
    assert_eq!(s.unread("c2"), Unread::default());
    // Viewing the channel: counts as read.
    s.apply_posted(post("x2", "c2", "u2", 70), &[], true);
    assert!(!s.unread("c2").is_unread);
}

#[test]
fn reactions_edit_delete() {
    let mut s = state();
    let mut list = PostList::default();
    let root = post("r", "c1", "u2", 10);
    let reply = Post { root_id: "r".into(), ..post("q", "c1", "me", 11) };
    list.order = vec!["q".into(), "r".into()];
    list.posts.insert("r".into(), root.clone());
    list.posts.insert("q".into(), reply);
    s.apply_page("c1", &list, Page::Latest, 60);
    let r = Reaction { user_id: "me".into(), post_id: "r".into(), emoji_name: "tada".into(), create_at: 1 };
    s.apply_reaction(&r, true);
    s.apply_reaction(&r, true);
    assert_eq!(s.reactions("r").len(), 1);
    assert!(s.reactions("r")[0].mine);
    s.apply_reaction(&r, false);
    assert!(s.reactions("r").is_empty());
    let mut edited = root.clone();
    edited.message = "changed".into();
    edited.update_at = 20;
    edited.edit_at = 20;
    let out = s.apply_edited(edited);
    assert!(out.contains(&Change::Posts { channel_id: "c1".into(), change: PostsChange::Updated("r".into()) }));
    assert_eq!(s.post_text("r"), "changed");
    s.apply_deleted(&root);
    assert!(s.timeline("c1").unwrap().order.is_empty());
}

#[test]
fn typing_expires() {
    let mut s = state();
    s.apply_typing("c1", "", "u2", 1000);
    assert_eq!(s.typing_in("c1", "", 500), vec!["u2".to_string()]);
    let (out, next) = s.expire_typing(500);
    assert!(out.is_empty());
    assert_eq!(next, Some(1000));
    let (out, next) = s.expire_typing(1001);
    assert_eq!(out.len(), 1);
    assert_eq!(next, None);
}

#[test]
fn sidebar_sections() {
    let mut s = state();
    s.set_categories(
        "t1",
        SidebarCategories {
            categories: vec![
                SidebarCategory { id: "fav".into(), team_id: "t1".into(), kind: "favorites".into(), display_name: "Favorites".into(), channel_ids: vec!["c2".into()], ..Default::default() },
                SidebarCategory { id: "chs".into(), team_id: "t1".into(), kind: "channels".into(), display_name: "Channels".into(), sorting: "alpha".into(), channel_ids: vec!["c1".into()], ..Default::default() },
                SidebarCategory { id: "dms".into(), team_id: "t1".into(), kind: "direct_messages".into(), display_name: "Direct messages".into(), channel_ids: vec!["d1".into()], ..Default::default() },
            ],
            order: vec!["fav".into(), "chs".into(), "dms".into()],
        },
    );
    let team = s.sidebar(Some("t1"), SidebarFilter::default());
    assert_eq!(team.len(), 2);
    assert_eq!(team[0].rows, vec!["c2"]);
    assert_eq!(team[1].rows, vec!["c1"]);
    assert!(s.is_favorite("c2"));
    let home = s.sidebar(None, SidebarFilter::default());
    assert_eq!(home.last().unwrap().rows, vec!["d1"]);
    assert_eq!(s.channel_name("d1"), "bruno");
    // Hidden DM stays hidden until it has unreads.
    s.upsert_prefs(&[Preference { user_id: "me".into(), category: pref::DIRECT_SHOW.into(), name: "u2".into(), value: "false".into() }]);
    assert!(s.sidebar(None, SidebarFilter::default()).last().unwrap().rows.is_empty());
    s.apply_posted(post("dm1", "d1", "u2", 5), &["me".to_string()], false);
    assert_eq!(s.sidebar(None, SidebarFilter::default()).last().unwrap().rows, vec!["d1"]);
    // Unreads first.
    let f = SidebarFilter { unreads_first: true, ..Default::default() };
    let home = s.sidebar(None, f);
    assert_eq!(home[0].category.kind, "unreads");
    // Local search.
    assert_eq!(s.search_users("bru", None, 5), vec!["u2"]);
    assert_eq!(s.search_channels("ran", Some("t1"), 5), vec!["c2"]);
}

#[test]
fn older_and_since_pages() {
    let mut s = state();
    let mk = |ids: &[(&str, i64)]| {
        let mut l = PostList::default();
        for (id, at) in ids {
            l.order.insert(0, id.to_string());
            l.posts.insert(id.to_string(), post(id, "c1", "u2", *at));
        }
        l
    };
    s.apply_page("c1", &mk(&[("b", 2), ("c", 3)]), Page::Latest, 2);
    assert!(s.timeline("c1").unwrap().has_older);
    let out = s.apply_page("c1", &mk(&[("a", 1)]), Page::Older, 2);
    assert!(out.contains(&Change::Posts { channel_id: "c1".into(), change: PostsChange::Prepended(1) }));
    assert_eq!(s.timeline("c1").unwrap().order, vec!["a", "b", "c"]);
    assert!(!s.timeline("c1").unwrap().has_older);
    let mut since = mk(&[("d", 4)]);
    let mut del = post("b", "c1", "u2", 2);
    del.delete_at = 9;
    del.update_at = 9;
    since.order.push("b".into());
    since.posts.insert("b".into(), del);
    s.apply_page("c1", &since, Page::Since, 60);
    assert_eq!(s.timeline("c1").unwrap().order, vec!["a", "c", "d"]);
}

#[test]
fn crt_keeps_replies_out_of_the_channel() {
    let mut s = state();
    s.server.config.0.insert("CollapsedThreads".into(), "always_on".into());
    assert!(s.crt_enabled());
    let mut list = PostList::default();
    let root = post("r", "c1", "u2", 10);
    let reply = Post { root_id: "r".into(), ..post("q", "c1", "u2", 11) };
    list.order = vec!["q".into(), "r".into()];
    list.posts.insert("r".into(), root);
    list.posts.insert("q".into(), reply);
    s.apply_page("c1", &list, Page::Latest, 60);
    assert_eq!(s.timeline("c1").unwrap().order, vec!["r"]);
    let live = Post { root_id: "r".into(), ..post("q2", "c1", "u2", 12) };
    let out = s.apply_posted(live, &["me".to_string()], false);
    assert_eq!(s.timeline("c1").unwrap().order, vec!["r"], "live reply stays in the thread");
    assert!(out.contains(&Change::Posts { channel_id: "c1".into(), change: PostsChange::Updated("r".into()) }), "root reply count updated");
    assert_eq!(s.post("r").unwrap().post.reply_count, 1);
    // Root counts drive unreads under CRT: a reply does not make the channel unread.
    assert!(!s.unread("c1").is_unread);
}

#[test]
fn live_post_in_viewed_channel_is_read_and_reported() {
    let mut s = state();
    s.viewing_channel = Some("c1".into());
    s.window_active = true;
    let ev = |id: &str, at| WsEvent::Posted {
        post: post(id, "c1", "u2", at),
        channel_type: ChannelType::Open,
        channel_name: String::new(),
        channel_display_name: String::new(),
        sender_name: String::new(),
        team_id: "t1".into(),
        mentions: vec!["me".into()],
        followers: Vec::new(),
        set_online: false,
    };
    let out = s.apply_ws(ev("v1", 10), 10);
    assert!(out.contains(&Change::Viewed("c1".into())), "server must be told: {out:?}");
    assert_eq!(s.unread("c1"), Unread::default());
    assert_eq!(s.total_mentions(), 0);
    // Scrolled up: stays unread, no view call.
    s.viewing_scrolled_up = true;
    let out = s.apply_ws(ev("v2", 20), 20);
    assert!(!out.contains(&Change::Viewed("c1".into())));
    assert_eq!(s.unread("c1").mentions, 1);
    // Window in the background: same.
    s.viewing_scrolled_up = false;
    s.window_active = false;
    s.mark_channel_read("c1", 25);
    let out = s.apply_ws(ev("v3", 30), 30);
    assert!(!out.contains(&Change::Viewed("c1".into())));
    assert!(s.unread("c1").is_unread);
    // Own posts never ask for a view call (sending marks read).
    s.window_active = true;
    let out = s.apply_posted(post("v4", "c1", "me", 40), &[], true);
    assert!(!out.contains(&Change::Viewed("c1".into())));
}

#[test]
fn dnd_end_time_survives_status_change_and_clears_when_online() {
    let mut s = state();
    s.set_statuses(&[Status { user_id: "me".into(), status: "dnd".into(), dnd_end_time: 1234, ..Default::default() }]);
    assert_eq!(s.my_dnd_end_time, 1234);
    // The echo has no end time.
    s.apply_ws(WsEvent::StatusChange { user_id: "me".into(), status: "dnd".into() }, 0);
    assert_eq!(s.my_dnd_end_time, 1234);
    // Changing only the end time is reported (the status dialog shows it).
    let out = s.set_statuses(&[Status { user_id: "me".into(), status: "dnd".into(), dnd_end_time: 99, ..Default::default() }]);
    assert!(out.contains(&Change::Users(vec!["me".into()])));
    s.apply_ws(WsEvent::StatusChange { user_id: "me".into(), status: "online".into() }, 0);
    assert_eq!(s.my_dnd_end_time, 0);
}

#[test]
fn archived_channel_leaves_the_sidebar_unless_open() {
    let mut s = state();
    assert!(!s.is_archived("c2"));
    let out = s.apply_ws(WsEvent::ChannelDeleted { channel_id: "c2".into(), delete_at: 0 }, 77);
    assert!(out.contains(&Change::Sidebar) && out.contains(&Change::FetchChannel("c2".into())));
    assert!(s.is_archived("c2"));
    assert_eq!(s.channels["c2"].delete_at, 77);
    let rows = |s: &ServerState, open: Option<&str>| -> Vec<Id> {
        let filter = SidebarFilter { active_channel: open.map(String::from), ..Default::default() };
        s.sidebar(Some("t1"), filter).into_iter().flat_map(|sec| sec.rows).collect()
    };
    assert!(!rows(&s, None).contains(&"c2".to_string()));
    assert!(rows(&s, Some("c2")).contains(&"c2".to_string()));
}

#[test]
fn leaving_a_team_removes_it_and_its_channels() {
    let mut s = state();
    s.apply_ws(WsEvent::LeaveTeam { team_id: "t1".into(), user_id: "me".into() }, 0);
    assert!(s.team("t1").is_none());
    assert!(!s.channels.contains_key("c1") && s.channels.contains_key("d1"));
}

#[test]
fn local_nickname_wins_over_name_format() {
    let mut s = state();
    s.add_users(vec![User {
        id: "u3".into(),
        username: "cleo".into(),
        first_name: "Cleo".into(),
        last_name: "Smit".into(),
        nickname: "CC".into(),
        ..Default::default()
    }]);
    let cleo = s.user("u3").unwrap().clone();
    // Server nickname format: the Mattermost nickname.
    s.server.config.0.insert("TeammateNameDisplay".into(), "nickname_full_name".into());
    assert_eq!(s.display_name("u3"), "CC");
    s.server.config.0.insert("TeammateNameDisplay".into(), "full_name".into());
    assert_eq!(s.display_name("u3"), "Cleo Smit");
    // The local nickname beats every format...
    assert!(s.set_local_nickname("u3", " Cleopatra "));
    assert!(!s.set_local_nickname("u3", "Cleopatra"));
    assert_eq!(s.display_name("u3"), "Cleopatra");
    assert_eq!(s.format_user(&cleo), "Cleopatra");
    s.server.config.0.insert("TeammateNameDisplay".into(), "username".into());
    assert_eq!(s.display_name("u3"), "Cleopatra");
    // ...but the real name stays available.
    assert_eq!(s.real_name(&cleo), "cleo");
    // DM titles use it.
    s.set_local_nickname("u2", "Brunster");
    assert_eq!(s.channel_name("d1"), "Brunster");
    // Search matches the nickname and the real names.
    assert_eq!(s.search_users("brunst", None, 5), vec!["u2".to_string()]);
    assert_eq!(s.search_users("bruno", None, 5), vec!["u2".to_string()]);
    assert_eq!(s.search_channels("brunst", None, 5), vec!["d1".to_string()]);
    assert_eq!(s.search_channels("bruno", None, 5), vec!["d1".to_string()]);
    // Removing it restores the configured name.
    assert!(s.set_local_nickname("u3", ""));
    assert_eq!(s.display_name("u3"), "cleo");
    assert!(!s.set_local_nickname("u3", ""));
}

fn loaded_dm(s: &mut ServerState) {
    let mut list = PostList::default();
    let p = post("old", "d1", "u2", 10);
    list.order.push(p.id.clone());
    list.posts.insert(p.id.clone(), p);
    s.apply_page("d1", &list, Page::Latest, 60);
}

fn unsealed(s: &mut ServerState, id: &str, channel: &str, text: &str) {
    let mut p = post(id, channel, "me", 100);
    p.pending_post_id = id.into();
    p.message = text.into();
    let revealed = Revealed::Text { text: text.into(), files: Vec::new(), verified: Trust::Verified };
    s.add_unsealed(p, Some(revealed));
}

fn sealed_props() -> JsonMap {
    let mut props = JsonMap::new();
    props.insert(E2EE_PROP.into(), serde_json::Value::String("envelope".into()));
    props
}

#[test]
fn unsealed_post_is_never_sendable() {
    let mut s = state();
    loaded_dm(&mut s);
    unsealed(&mut s, "me:1", "d1", "secret words");
    let e = s.post("me:1").unwrap();
    assert!(e.unsealed && e.is_pending());
    assert_eq!(s.timeline("d1").unwrap().order.last().unwrap(), "me:1");
    // Shown with its plaintext and the lock, but the outbox can't take it.
    assert_eq!(e.text(), "secret words");
    assert!(s.sendable("me:1").is_none());
    let outbox: Vec<Id> = vec!["me:1".into()];
    assert_eq!(s.next_in_outbox(&outbox), None);
    // Failed or retried, it stays unsendable until it is sealed.
    s.set_send_state("me:1", SendState::Failed("Couldn't encrypt: no keys".into()));
    assert!(s.sendable("me:1").is_none());
    s.set_send_state("me:1", SendState::Pending);
    assert!(s.sendable("me:1").is_none());
    assert!(s.expire_pending("me:1").len() > 0);
    assert!(s.sendable("me:1").is_none());
    // Sealing twice can't happen; a missing id is ignored.
    assert!(s.seal_pending("nope", "x".into(), JsonMap::new(), Vec::new()).is_empty());
}

#[test]
fn unsealed_holds_back_its_channel_only() {
    let mut s = state();
    loaded_dm(&mut s);
    unsealed(&mut s, "me:1", "d1", "first");
    let mut second = post("me:2", "d1", "me", 101);
    second.pending_post_id = "me:2".into();
    s.add_pending(second);
    let mut other = post("me:3", "c1", "me", 102);
    other.pending_post_id = "me:3".into();
    s.add_pending(other);
    let outbox: Vec<Id> = vec!["me:1".into(), "me:2".into(), "me:3".into()];
    // me:2 waits for me:1 (same conversation); me:3 in another channel goes ahead.
    assert_eq!(s.next_in_outbox(&outbox), Some(2));
    s.seal_pending("me:1", "(encrypted)".into(), sealed_props(), Vec::new());
    assert_eq!(s.next_in_outbox(&outbox), Some(0));
    // A stale id (discarded post) is handed out so the caller drops it.
    let stale: Vec<Id> = vec!["gone".into(), "me:2".into()];
    assert_eq!(s.next_in_outbox(&stale), Some(0));
}

#[test]
fn sealing_replaces_content_and_keeps_pending_id() {
    let mut s = state();
    loaded_dm(&mut s);
    unsealed(&mut s, "me:1", "d1", "secret words");
    let out = s.seal_pending("me:1", "(encrypted)".into(), sealed_props(), vec!["blob1".into()]);
    assert!(out.contains(&Change::Posts { channel_id: "d1".into(), change: PostsChange::Updated("me:1".into()) }));
    let e = s.post("me:1").unwrap();
    assert!(!e.unsealed && e.is_pending());
    assert_eq!(e.post.id, "me:1");
    assert_eq!(e.post.pending_post_id, "me:1");
    assert_eq!(e.post.message, "(encrypted)");
    assert!(e.post.is_encrypted());
    assert_eq!(e.post.file_ids, vec!["blob1".to_string()]);
    // Still shows what I typed, now from the sealed post.
    assert_eq!(e.text(), "secret words");
    let sent = s.sendable("me:1").unwrap();
    assert!(!sent.message.contains("secret"));
    assert!(sent.props.get(E2EE_PROP).is_some());

    // The server echo re-keys it by pending_post_id and keeps the revealed text.
    let mut real = post("real1", "d1", "me", 105);
    real.pending_post_id = "me:1".into();
    real.message = "(encrypted)".into();
    real.props = sealed_props();
    s.receive_post(real);
    assert!(s.post("me:1").is_none());
    let e = s.post("real1").unwrap();
    assert_eq!(e.state, SendState::Sent);
    assert_eq!(e.text(), "secret words");
    assert_eq!(s.timeline("d1").unwrap().order.last().unwrap(), "real1");
}

#[test]
fn sealing_to_plain_drops_the_optimistic_reveal() {
    let mut s = state();
    loaded_dm(&mut s);
    unsealed(&mut s, "me:1", "d1", "hello");
    // `prepare` decided this conversation is not encrypted: the post goes as it is.
    s.seal_pending("me:1", "hello".into(), JsonMap::new(), Vec::new());
    let e = s.post("me:1").unwrap();
    assert!(e.revealed.is_none() && !e.unsealed);
    assert_eq!(s.sendable("me:1").unwrap().message, "hello");
}

#[test]
fn failed_prepare_and_send_timeout() {
    let mut s = state();
    loaded_dm(&mut s);
    unsealed(&mut s, "me:1", "d1", "secret words");
    s.set_send_state("me:1", SendState::Failed("Couldn't encrypt: Bruno has no keys".into()));
    let e = s.post("me:1").unwrap();
    assert!(e.is_failed() && e.unsealed);
    assert_eq!(e.text(), "secret words");
    // An already failed post doesn't get the timeout reason on top.
    assert!(s.expire_pending("me:1").is_empty());
    assert_eq!(s.post("me:1").unwrap().state, SendState::Failed("Couldn't encrypt: Bruno has no keys".into()));
    assert!(s.drop_post("me:1").len() > 0);
    assert!(s.post("me:1").is_none());

    // A plain send still unconfirmed after the timeout (30 s) turns red, then succeeds.
    assert_eq!(SEND_TIMEOUT_MS, 30_000);
    let mut p = post("me:2", "d1", "me", 110);
    p.pending_post_id = "me:2".into();
    s.add_pending(p);
    let out = s.expire_pending("me:2");
    assert!(out.contains(&Change::Posts { channel_id: "d1".into(), change: PostsChange::Updated("me:2".into()) }));
    assert_eq!(s.post("me:2").unwrap().state, SendState::Failed(NOT_SENT_YET.into()));
    assert!(s.sendable("me:2").is_some(), "a timed-out post can still go out");
    let mut real = post("real2", "d1", "me", 111);
    real.pending_post_id = "me:2".into();
    s.receive_post(real);
    assert!(s.post("me:2").is_none());
    assert_eq!(s.post("real2").unwrap().state, SendState::Sent);
    // The timer firing afterwards changes nothing.
    assert!(s.expire_pending("me:2").is_empty());
}

#[test]
fn deletes_edits_and_left_channels_reach_the_search_archive() {
    let mut s = state();
    loaded_dm(&mut s);
    let mut p = post("e1", "d1", "u2", 200);
    p.props = sealed_props();
    s.receive_post(p.clone());
    // Deleting asks to forget it (and, for a root, its replies).
    let out = s.apply_deleted(&p);
    assert!(out.contains(&Change::Forget(vec!["e1".into()])));
    // An edit of an encrypted post that isn't loaded is decrypted again for the archive.
    let mut edited = post("far", "d1", "u2", 5);
    edited.props = sealed_props();
    edited.edit_at = 300;
    edited.update_at = 300;
    let out = s.apply_edited(edited);
    assert!(out.contains(&Change::Reveal("far".into())));
    // Leaving a channel forgets its posts.
    let out = s.remove_channel("c2");
    assert!(out.contains(&Change::ForgetChannel("c2".into())));
}

#[test]
fn archived_posts_are_adopted_without_overwriting_loaded_ones() {
    let mut s = state();
    loaded_dm(&mut s);
    let mut loaded = post("l1", "d1", "u2", 200);
    loaded.props = sealed_props();
    s.receive_post(loaded.clone());
    s.posts.get_mut("l1").unwrap().revealed = Some(Revealed::Text { text: "current".into(), files: Vec::new(), verified: Trust::Trusted });
    let archived = |id: &str, ch: &str, user: &str, t: &str| {
        let mut p = post(id, ch, user, 100);
        p.props = sealed_props();
        (p, Revealed::Text { text: t.into(), files: Vec::new(), verified: Trust::Trusted })
    };
    let (ids, changes) = s.adopt_archived(vec![
        archived("l1", "d1", "u2", "stale"),
        archived("a1", "d1", "u2", "older"),
        archived("x1", "gone", "u2", "left channel"),
        archived("a2", "d1", "stranger", "who"),
    ]);
    assert_eq!(ids, vec!["l1", "a1", "a2"]);
    assert_eq!(s.post_text("l1"), "current");
    assert_eq!(s.post_text("a1"), "older");
    assert!(s.post("x1").is_none());
    assert!(changes.contains(&Change::FetchUsers(vec!["stranger".into()])));
}

#[test]
fn pages_and_threads_reconcile_the_search_archive() {
    let mut s = state();
    loaded_dm(&mut s);
    let page = |posts: &[(&str, i64, i64)]| {
        let mut list = PostList::default();
        for (id, at, del) in posts {
            let mut p = post(id, "c1", "u2", *at);
            p.delete_at = *del;
            list.order.push(p.id.clone());
            list.posts.insert(p.id.clone(), p);
        }
        list
    };
    let window = |out: &[Change]| out.iter().find_map(|c| if let Change::Reconcile(w) = c { Some(w.clone()) } else { None });
    // A post known only from the archive (maybe deleted meanwhile) is not vouched for.
    s.posts.insert("ghost".into(), PostEntry::sent(post("ghost", "c1", "u2", 30)));
    s.unconfirmed.insert("ghost".into());
    // Newest page, not full: the whole channel is known.
    let out = s.apply_page("c1", &page(&[("p1", 10, 0), ("p2", 20, 0), ("gone", 15, 99)]), Page::Latest, 60);
    assert!(out.contains(&Change::Forget(vec!["gone".into()])));
    let w = window(&out).unwrap();
    assert_eq!((w.from, w.to, w.root_id.clone()), (i64::MIN, i64::MAX, None));
    assert!(w.keep.contains(&"p1".to_string()) && w.keep.contains(&"p2".to_string()));
    assert!(!w.keep.contains(&"ghost".to_string()) && !w.keep.contains(&"gone".to_string()));
    // A full newest page: older posts exist, so its oldest millisecond is left out.
    let w = window(&s.apply_page("c1", &page(&[("p1", 10, 0), ("p2", 20, 0)]), Page::Latest, 2)).unwrap();
    assert_eq!((w.from, w.to), (11, i64::MAX));
    // A full older page: between its edges; not full: everything before it too.
    let w = window(&s.apply_page("c1", &page(&[("o1", 3, 0), ("o2", 5, 0)]), Page::Older, 2)).unwrap();
    assert_eq!((w.from, w.to), (4, 4));
    let w = window(&s.apply_page("c1", &page(&[("o0", 1, 0)]), Page::Older, 2)).unwrap();
    assert_eq!((w.from, w.to), (i64::MIN, 0));
    // A live post that arrived meanwhile is kept.
    s.receive_post(post("live", "c1", "u2", 40));
    let w = window(&s.apply_page("c1", &page(&[("p1", 10, 0)]), Page::Latest, 60)).unwrap();
    assert!(w.keep.contains(&"live".to_string()));
    // A `since` page only reports deletions: it is not a complete stretch.
    let out = s.apply_page("c1", &page(&[("p1", 10, 50)]), Page::Since, 60);
    assert!(out.contains(&Change::Forget(vec!["p1".into()])));
    assert!(window(&out).is_none());
    // A thread comes complete.
    let mut thread = PostList::default();
    let root = post("p2", "c1", "u2", 20);
    let mut reply = post("r1", "c1", "me", 30);
    reply.root_id = "p2".into();
    for p in [root, reply] {
        thread.order.push(p.id.clone());
        thread.posts.insert(p.id.clone(), p);
    }
    let w = window(&s.apply_thread("p2", &thread)).unwrap();
    assert_eq!((w.root_id.as_deref(), w.from, w.to, w.keep.clone()), (Some("p2"), i64::MIN, i64::MAX, vec!["r1".to_string()]));
}

#[test]
fn ended_memberships_forget_their_archive() {
    let mut s = state();
    // A browsed channel I'm not a member of: archived posts from it are not shown.
    s.channels.insert("pub".into(), ch("pub", "t1", ChannelType::Open, "public"));
    let mut p = post("x", "pub", "u2", 10);
    p.props = sealed_props();
    let (ids, _) = s.adopt_archived(vec![(p, Revealed::Text { text: "t".into(), files: Vec::new(), verified: Trust::Trusted })]);
    assert!(ids.is_empty() && s.post("x").is_none());
    // Removed from c2 while the app was closed: the next sync unloads it.
    s.posts.insert("cached".into(), PostEntry::sent(post("cached", "c2", "u2", 10)));
    s.timelines.insert("c2".into(), Timeline { order: vec!["cached".into()], ..Default::default() });
    s.timelines.insert("c1".into(), Timeline::default());
    let out = s.set_channels(
        vec![ch("c1", "t1", ChannelType::Open, "dev"), ch("d1", "", ChannelType::Direct, "me__u2")],
        vec![member("c1"), member("d1")],
    );
    assert!(out.contains(&Change::Posts { channel_id: "c2".into(), change: PostsChange::Reset }));
    assert!(s.post("cached").is_none() && s.timeline("c2").is_none() && s.timeline("c1").is_some());
    // Leaving a team forgets all its channels.
    let out = s.apply_ws(WsEvent::LeaveTeam { team_id: "t1".into(), user_id: "me".into() }, 0);
    assert!(out.contains(&Change::ForgetChannel("c1".into())));
}

fn dm_page(posts: &[(&str, i64)]) -> PostList {
    let mut list = PostList::default();
    for (id, at) in posts {
        let mut p = post(id, "d1", "u2", *at);
        p.props = sealed_props();
        list.order.push(p.id.clone());
        list.posts.insert(p.id.clone(), p);
    }
    list
}

fn windows(out: &[Change]) -> Vec<ArchiveWindow> {
    out.iter().filter_map(|c| if let Change::Reconcile(w) = c { Some(w.clone()) } else { None }).collect()
}

#[test]
fn posts_deleted_while_disconnected_are_unloaded_and_not_vouched_for() {
    let mut s = state();
    s.apply_page("d1", &dm_page(&[("a", 10), ("b", 20)]), Page::Latest, 60);
    // Slept: the timeline was dropped but its posts are still loaded; `b` was deleted meanwhile.
    s.unconfirm_posts();
    s.timelines.remove("d1");
    let out = s.apply_page("d1", &dm_page(&[("a", 10)]), Page::Latest, 60);
    assert_eq!(windows(&out)[0].keep, vec!["a".to_string()]);
    assert!(s.post("a").is_some() && s.post("b").is_none());
}

#[test]
fn incomplete_pages_do_not_drop_archived_posts() {
    let mut s = state();
    let edges = |w: &[ArchiveWindow]| w.iter().map(|w| (w.from, w.to)).collect::<Vec<_>>();
    // Loaded around a post: others of its millisecond are in neither half.
    let out = s.apply_page("d1", &dm_page(&[("o", 10), ("t", 20), ("n", 30)]), Page::Around { has_newer: false, target_at: Some(20) }, u32::MAX);
    assert_eq!(edges(&windows(&out)), vec![(11, 19), (21, i64::MAX)]);
    // Fewer posts than asked for, but the server says there are older ones.
    let mut page = dm_page(&[("p", 10), ("q", 20)]);
    page.prev_post_id = "older".into();
    assert_eq!(edges(&windows(&s.apply_page("d1", &page, Page::Latest, 60))), vec![(11, i64::MAX)]);
    // Older posts withheld by a history limit aren't deleted.
    let mut page = dm_page(&[("p", 10), ("q", 20)]);
    page.first_inaccessible_post_time = 5;
    assert_eq!(edges(&windows(&s.apply_page("d1", &page, Page::Latest, 60))), vec![(6, i64::MAX)]);
}

#[test]
fn late_answers_do_not_bring_deleted_posts_back() {
    let mut s = state();
    s.apply_page("d1", &dm_page(&[("a", 10), ("b", 20)]), Page::Latest, 60);
    let b = s.post("b").unwrap().post.clone();
    s.apply_deleted(&b);
    // A page and a search answered before the deletion.
    s.apply_page("d1", &dm_page(&[("a", 10), ("b", 20)]), Page::Latest, 60);
    s.add_loose_posts(std::slice::from_ref(&b));
    let (ids, _) = s.adopt_archived(vec![(b, Revealed::Text { text: "b".into(), files: Vec::new(), verified: Trust::Trusted })]);
    assert!(ids.is_empty() && s.post("b").is_none());
    assert_eq!(s.timeline("d1").unwrap().order, vec!["a".to_string()]);
}

#[test]
fn a_conversation_joined_during_a_sync_is_not_lost() {
    let mut s = state();
    s.joined.clear(); // the sync starts
    s.upsert_channel(ch("d2", "", ChannelType::Direct, "me__u3"));
    s.upsert_member(member("d2"));
    // Its list was made before.
    let list = || (vec![ch("c1", "t1", ChannelType::Open, "dev")], vec![member("c1")]);
    let (c, m) = list();
    let out = s.set_channels(c, m);
    assert!(!out.iter().any(|c| matches!(c, Change::Posts { channel_id, .. } if channel_id == "d2")));
    assert!(!s.members.contains_key("d1"));
    assert!(s.members.contains_key("d2") && s.channels.contains_key("d2"));
    // The next sync knows better.
    let (c, m) = list();
    s.set_channels(c, m);
    assert!(!s.members.contains_key("d2"));
}

#[test]
fn a_timeline_is_not_trimmed_while_older_posts_load() {
    let mut s = state();
    s.apply_page("d1", &dm_page(&[("a", 10), ("b", 20), ("c", 30)]), Page::Latest, 3);
    s.timelines.get_mut("d1").unwrap().loading_older = true;
    assert!(!s.trim_timeline("d1", 1));
    s.timelines.get_mut("d1").unwrap().loading_older = false;
    assert!(s.trim_timeline("d1", 1));
}

#[test]
fn a_failed_delete_restores_the_post_and_its_replies() {
    let mut s = state();
    let mut root = post("root", "d1", "u2", 10);
    root.reply_count = 1;
    let mut reply = post("r1", "d1", "u2", 11);
    reply.root_id = "root".into();
    let mut list = PostList::default();
    for p in [root.clone(), reply.clone()] {
        list.order.push(p.id.clone());
        list.posts.insert(p.id.clone(), p);
    }
    s.apply_page("d1", &list, Page::Latest, 60);
    s.apply_thread("root", &list); // the thread is open
    let order = s.timeline("d1").unwrap().order.clone();
    s.apply_deleted(&root);
    assert!(s.timeline("d1").unwrap().order.is_empty());
    s.undelete(Post { update_at: 99, ..root }, vec![reply]);
    assert_eq!(s.timeline("d1").unwrap().order, order);
    assert_eq!(s.thread("root").unwrap().order, vec!["root".to_string(), "r1".into()]);
    assert_eq!((s.thread("root").unwrap().reply_count, s.post("root").unwrap().post.reply_count), (1, 1));
    assert!(s.post("root").unwrap().post.delete_at == 0);
}

#[test]
fn a_root_deleted_while_disconnected_takes_its_replies() {
    let mut s = state();
    let root = post("root", "d1", "u2", 10);
    let mut reply = post("r1", "d1", "u2", 11);
    reply.root_id = "root".into();
    s.add_loose_posts(&[root.clone(), reply.clone()]);
    let mut list = PostList::default();
    list.order.push("root".into());
    list.posts.insert("root".into(), Post { delete_at: 50, update_at: 50, ..root });
    s.apply_page("d1", &list, Page::Since, 60);
    assert!(s.post("r1").is_none());
    s.add_loose_posts(&[reply]);
    assert!(s.post("r1").is_none());
}

#[test]
fn old_posts_that_changed_do_not_hide_a_gap() {
    let mut s = state();
    s.apply_page("d1", &dm_page(&[("n1", 100), ("n2", 200)]), Page::Latest, 2);
    // Someone reacted to a much older message while the app slept.
    s.apply_page("d1", &dm_page(&[("old", 1), ("n3", 300)]), Page::Since, 60);
    assert_eq!(s.timeline("d1").unwrap().order, vec!["n1".to_string(), "n2".into(), "n3".into()]);
    // Nor does one whose deletion failed.
    let old = s.post("old").unwrap().post.clone();
    s.apply_deleted(&old);
    s.undelete(old, Vec::new());
    assert!(s.post("old").is_some() && !s.timeline("d1").unwrap().order.contains(&"old".to_string()));
    // With everything loaded it has its place.
    s.timelines.get_mut("d1").unwrap().has_older = false;
    s.apply_page("d1", &dm_page(&[("old", 1)]), Page::Since, 60);
    assert_eq!(s.timeline("d1").unwrap().order[0], "old");
}

#[test]
fn answers_without_thread_details_keep_them() {
    let mut s = state();
    let mut root = post("root", "c1", "u2", 10);
    (root.reply_count, root.last_reply_at, root.is_following) = (2, 50, Some(true));
    root.participants = vec![User { id: "u2".into(), ..Default::default() }];
    s.add_loose_posts(&[root.clone()]);
    let bare = Post { last_reply_at: 0, is_following: None, participants: Vec::new(), ..root.clone() };
    assert!(s.add_loose_posts(&[bare]).iter().all(|c| !matches!(c, Change::Posts { .. })));
    assert_eq!(s.post("root").unwrap().post, root);
}
