//! Live test of the sync engine's data path against the local Docker dev server
//! (scripts/dev-server.sh): initial sync → reducers → sidebar → paging → WebSocket events posted
//! by a second user. Throwaway test credentials.
//!   cargo test -p rustymatter-store --test live -- --ignored --nocapture
use mm_api::models::*;
use mm_api::{Client, PostsQuery, SecretToken, SocketEvent};
use rustymatter_store::*;
use std::time::{Duration, Instant};

const URL: &str = "http://127.0.0.1:8065";
const PASSWORD: &str = "Rustymatter-1";

fn login(user: &str) -> (Client, User, SecretToken) {
    let anon = Client::new(URL);
    let res = anon.login(user, PASSWORD, "", "").expect("login");
    let token = SecretToken::new(&res.token);
    (anon.with_token(token.clone()), res.user, token)
}

/// Feeds socket events into the state until `pred` holds (or times out).
fn pump(rx: &async_channel::Receiver<SocketEvent>, state: &mut ServerState, secs: u64, mut pred: impl FnMut(&ServerState, &[Change]) -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        match rx.try_recv() {
            Ok(SocketEvent::Event(ev)) => {
                let changes = state.apply_ws(ev, now_ms());
                if pred(state, &changes) {
                    return true;
                }
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    false
}

#[test]
#[ignore]
fn sync_sidebar_paging_and_live_events() {
    let (alex, me, token) = login("alex");
    let (bruno, bruno_user, _) = login("bruno");

    // ---- initial sync
    let t0 = Instant::now();
    let data = sync::fetch(&alex, true).expect("sync");
    println!("initial sync: {:?}", t0.elapsed());
    let mut st = ServerState::new(ServerInfo { id: "live".into(), url: URL.into(), ..Default::default() });
    st.apply_sync(data);
    assert_eq!(st.me, me.id);
    let big = st.teams.iter().find(|t| t.name == "tidewater").expect("team tidewater").id.clone();
    assert!(st.teams.iter().any(|t| t.name == "lumen"));
    assert!(st.categories.contains_key(&big), "categories loaded");
    let dev = st.channels.values().find(|c| c.name == "dev" && c.team_id == big).expect("dev").id.clone();
    let long = st.channels.values().find(|c| c.name == "long-history").expect("long-history").id.clone();
    let dm = st.dm_by_user.get(&bruno_user.id).expect("DM with bruno").clone();
    assert_eq!(st.channel_name(&dm), st.display_name(&bruno_user.id));
    let gm = st.channels.values().find(|c| c.kind == ChannelType::Group).expect("GM").id.clone();
    assert!(st.gm_members(&gm).len() >= 2, "GM members fetched");
    assert!(st.prefs.list.len() > 0);
    assert!(st.statuses.contains_key(&me.id));

    // ---- sidebar
    let team_rows: Vec<Id> = st.sidebar(Some(&big), SidebarFilter::default()).into_iter().flat_map(|s| s.rows).collect();
    assert!(team_rows.contains(&dev) && team_rows.contains(&long), "team sidebar lists channels");
    assert!(!team_rows.contains(&dm), "DMs live under Home");
    let home_rows: Vec<Id> = st.sidebar(None, SidebarFilter::default()).into_iter().flat_map(|s| s.rows).collect();
    assert!(home_rows.contains(&dm) && home_rows.contains(&gm), "Home lists DMs and GMs: {home_rows:?}");
    assert!(st.search_channels("long", Some(&big), 5).contains(&long));
    assert!(st.search_users("bru", None, 5).contains(&bruno_user.id));

    // ---- paging
    let q = PostsQuery { per_page: PAGE_SIZE, ..Default::default() };
    let page = alex.posts(&long, &q).unwrap();
    st.apply_page(&long, &page, Page::Latest, PAGE_SIZE);
    let tl = st.timeline(&long).unwrap();
    assert_eq!(tl.order.len(), PAGE_SIZE as usize);
    assert!(tl.has_older && !tl.has_newer);
    let first = tl.order[0].clone();
    let created: Vec<i64> = tl.order.iter().map(|id| st.post(id).unwrap().post.create_at).collect();
    assert!(created.windows(2).all(|w| w[0] <= w[1]), "ascending");
    let older = alex.posts(&long, &PostsQuery { before: Some(first.clone()), ..q.clone() }).unwrap();
    let ch = st.apply_page(&long, &older, Page::Older, PAGE_SIZE);
    assert!(ch.contains(&Change::Posts { channel_id: long.clone(), change: PostsChange::Prepended(PAGE_SIZE as usize) }));
    assert_eq!(st.timeline(&long).unwrap().order.len(), 2 * PAGE_SIZE as usize);
    assert_eq!(st.timeline(&long).unwrap().order[PAGE_SIZE as usize], first);
    // Around the unread position.
    let around = alex.posts_around_unread(&dev, 30, 30, false).unwrap();
    assert!(!around.order.is_empty());

    // ---- live events from bruno
    let dev_page = alex.posts(&dev, &q).unwrap();
    st.apply_page(&dev, &dev_page, Page::Latest, PAGE_SIZE);
    alex.view_channel(&dev, "").unwrap();
    let viewed_total = st.channels[&dev].total_msg_count;
    st.mark_channel_read(&dev, now_ms());
    let sock = mm_api::ws::connect(URL, token, || {}).unwrap();
    let rx = sock.events();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until && !matches!(rx.try_recv(), Ok(SocketEvent::Connected { .. })) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = format!("live test @{} {}", me.username, now_ms());
    let sent = bruno.create_post(&Post { channel_id: dev.clone(), message: text.clone(), ..Default::default() }).unwrap();
    let got = pump(&rx, &mut st, 10, |s, changes| {
        changes.iter().any(|c| matches!(c, Change::NewPost { post_id, mentioned: true } if *post_id == sent.id))
            && s.timeline(&dev).unwrap().order.last() == Some(&sent.id)
    });
    assert!(got, "posted event reduced into the timeline");
    assert_eq!(st.channels[&dev].total_msg_count, viewed_total + 1);
    let u = st.unread(&dev);
    assert!(u.is_unread && u.mentions >= 1, "unread with mention: {u:?}");
    assert!(st.total_mentions() >= 1);

    bruno.publish_typing(&dev, "").ok();
    assert!(pump(&rx, &mut st, 5, |s, _| !s.typing_in(&dev, "", now_ms()).is_empty()), "typing");

    bruno.add_reaction(&bruno_user.id, &sent.id, "tada").unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| s.reactions(&sent.id).iter().any(|g| g.emoji == "tada")), "reaction");

    bruno.patch_post(&sent.id, &serde_json::json!({ "message": "edited live" })).unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| s.post_text(&sent.id) == "edited live"), "edit");

    // Reply → root reply count.
    let reply = bruno.create_post(&Post { channel_id: dev.clone(), root_id: sent.id.clone(), message: "a reply".into(), ..Default::default() }).unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| s.timeline(&dev).unwrap().order.contains(&reply.id)), "reply");
    assert!(st.post(&sent.id).unwrap().post.reply_count >= 1);

    bruno.delete_post(&sent.id).unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| !s.timeline(&dev).unwrap().order.contains(&sent.id)), "delete");

    // Multi-device read: viewing on "another device" clears the unread state here.
    alex.view_channel(&dev, "").unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| !s.unread(&dev).is_unread), "channel_viewed");

    // Optimistic send + reconcile through the socket echo.
    let pending_id = format!("{}:{}", me.id, now_ms());
    st.add_pending(Post {
        id: pending_id.clone(),
        pending_post_id: pending_id.clone(),
        channel_id: dev.clone(),
        user_id: me.id.clone(),
        message: "from alex".into(),
        create_at: now_ms(),
        ..Default::default()
    });
    let mine = alex
        .create_post(&Post { channel_id: dev.clone(), message: "from alex".into(), pending_post_id: pending_id.clone(), ..Default::default() })
        .unwrap();
    assert!(pump(&rx, &mut st, 5, |s, _| s.post(&pending_id).is_none() && s.timeline(&dev).unwrap().order.contains(&mine.id)), "pending reconciled");
    assert_eq!(st.timeline(&dev).unwrap().order.iter().filter(|id| **id == mine.id).count(), 1);

    // Catch-up path: posts since.
    let since = alex.posts(&dev, &PostsQuery { since: Some(st.timeline(&dev).unwrap().last_sync_at - 60_000), ..Default::default() }).unwrap();
    st.apply_page(&dev, &since, Page::Since, PAGE_SIZE);
    assert!(st.timeline(&dev).unwrap().order.contains(&mine.id));

    // Snapshot round trip.
    let db = Db::open_in_memory().unwrap();
    db.save_snapshot("live", &Snapshot::from_state(&st)).unwrap();
    let mut st2 = ServerState::new(st.server.clone());
    db.snapshot("live").unwrap().restore_into(&mut st2);
    assert_eq!(st2.sidebar(Some(&big), SidebarFilter::default()), st.sidebar(Some(&big), SidebarFilter::default()));
    drop(sock);
}
