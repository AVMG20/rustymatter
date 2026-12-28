//! Live tests against the local Docker dev server (scripts/dev-server.sh). Throwaway test credentials.
//!   cargo test -p mm-api --test live -- --ignored --test-threads=1
use mm_api::models::*;
use mm_api::{Client, PostsQuery, SecretToken, SocketEvent};
use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const URL: &str = "http://127.0.0.1:8065";
const PASSWORD: &str = "Rustymatter-1";

fn login(user: &str) -> (Client, User, SecretToken) {
    let anon = Client::new(URL);
    let res = anon.login(user, PASSWORD, "", "").expect("login");
    let token = SecretToken::new(&res.token);
    (anon.with_token(token.clone()), res.user, token)
}

fn wait_for(rx: &async_channel::Receiver<SocketEvent>, secs: u64, mut pred: impl FnMut(&SocketEvent) -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        match rx.try_recv() {
            Ok(ev) if pred(&ev) => return true,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    false
}

#[test]
#[ignore]
fn auth_errors() {
    let anon = Client::new(URL);
    anon.ping().unwrap();
    let cfg = anon.client_config().unwrap();
    assert!(cfg.version().starts_with("12."));
    let err = anon.login("alex", "wrong-password", "", "").unwrap_err();
    assert!(err.is_auth(), "{err:?}");
    assert!(!err.id().is_empty());
    let err = anon.clone().with_token(SecretToken::new("invalidtoken")).me().unwrap_err();
    assert!(err.is_auth());
    let err = Client::new("http://127.0.0.1:9").ping().unwrap_err();
    assert!(err.is_network(), "{err:?}");
    let (client, me, _) = login("alex");
    assert_eq!(client.me().unwrap().id, me.id);
    assert!(client.user("doesnotexistdoesnotexist00").unwrap_err().is_not_found());
    client.logout().unwrap();
    assert!(client.me().unwrap_err().is_auth());
}

#[test]
#[ignore]
fn rest_roundtrip() {
    let (alex, me, _) = login("alex");
    let (_bruno, bruno_user, _) = login("bruno");

    // users
    assert_eq!(alex.users_by_ids(&[me.id.clone(), bruno_user.id.clone()]).unwrap().len(), 2);
    assert_eq!(alex.user_by_username("bruno").unwrap().id, bruno_user.id);
    assert!(alex.search_users("bru", None, None, 20).unwrap().iter().any(|u| u.id == bruno_user.id));
    assert!(!alex.statuses_by_ids(&[me.id.clone()]).unwrap().is_empty());
    assert!(!alex.profile_image(&me.id, me.last_picture_update).unwrap().is_empty());

    // teams / channels
    let teams = alex.my_teams().unwrap();
    let team = teams.iter().find(|t| t.name == "tidewater").expect("team tidewater");
    assert!(!alex.my_team_members().unwrap().is_empty());
    assert!(!alex.my_team_unreads().unwrap().is_empty());
    let channels = alex.my_channels(&team.id).unwrap();
    let dev = channels.iter().find(|c| c.name == "dev").expect("dev channel");
    let long = channels.iter().find(|c| c.name == "long-history").expect("long-history");
    assert!(alex.my_channel_members(&team.id).unwrap().iter().any(|m| m.channel_id == dev.id));
    assert!(alex.all_my_channels().unwrap().iter().any(|c| c.kind == ChannelType::Direct));
    assert!(alex.channel_stats(&dev.id).unwrap().member_count >= 2);
    assert!(!alex.channel_members(&dev.id, 0, 100).unwrap().is_empty());
    assert!(!alex.users_in_channel(&dev.id, 0, 100).unwrap().is_empty());
    assert!(alex.autocomplete_users("br", Some(&team.id), Some(&dev.id), 20).unwrap().users.iter().any(|u| u.username == "bruno"));
    assert!(alex.search_channels(&team.id, "dev").unwrap().iter().any(|c| c.id == dev.id));
    assert!(!alex.public_channels(&team.id, 0, 50).unwrap().is_empty());
    assert_eq!(alex.channel_by_name(&team.id, "dev").unwrap().id, dev.id);
    assert_eq!(alex.team_by_name("tidewater").unwrap().id, team.id);

    // paging
    let page1 = alex.posts(&long.id, &PostsQuery { per_page: 60, ..Default::default() }).unwrap();
    assert_eq!(page1.order.len(), 60);
    let oldest = page1.order.last().unwrap().clone();
    let page2 = alex.posts(&long.id, &PostsQuery { per_page: 60, before: Some(oldest.clone()), ..Default::default() }).unwrap();
    assert_eq!(page2.order.len(), 60);
    assert!(!page2.posts.contains_key(&oldest));
    let after = alex.posts(&long.id, &PostsQuery { per_page: 10, after: Some(oldest.clone()), ..Default::default() }).unwrap();
    assert_eq!(after.order.len(), 10);
    alex.posts_around_unread(&long.id, 30, 30, false).unwrap();
    alex.posts(&long.id, &PostsQuery { since: Some(page1.posts[&page1.order[0]].create_at), ..Default::default() }).unwrap();

    // notes-to-self DM: create, post, thread, edit, react, pin, flag, search, delete
    let dm = alex.create_direct_channel(&me.id, &me.id).unwrap();
    assert_eq!(dm.kind, ChannelType::Direct);
    let marker = format!("livetest{}", fastrand_like());
    let root = alex
        .create_post(&Post { channel_id: dm.id.clone(), message: format!("root {marker}"), pending_post_id: format!("{}:{marker}", me.id), ..Default::default() })
        .unwrap();
    // The REST answer may not echo pending_post_id (the `posted` WS event does).
    assert_eq!(root.channel_id, dm.id);
    let reply = alex
        .create_post(&Post { channel_id: dm.id.clone(), root_id: root.id.clone(), message: "reply".into(), ..Default::default() })
        .unwrap();
    let thread = alex.thread(&root.id, false).unwrap();
    assert_eq!(thread.posts.len(), 2);
    let edited = alex.patch_post(&root.id, &json!({ "message": format!("edited {marker}") })).unwrap();
    assert!(edited.edit_at > 0);
    assert!(!alex.post_edit_history(&root.id).unwrap().is_empty());
    let r = alex.add_reaction(&me.id, &root.id, "tada").unwrap();
    assert_eq!(r.emoji_name, "tada");
    assert_eq!(alex.post(&root.id).unwrap().metadata.reactions.len(), 1);
    alex.remove_reaction(&me.id, &root.id, "tada").unwrap();
    alex.pin_post(&root.id, true).unwrap();
    assert!(alex.pinned_posts(&dm.id).unwrap().posts.contains_key(&root.id));
    alex.pin_post(&root.id, false).unwrap();
    let flag = Preference { user_id: me.id.clone(), category: "flagged_post".into(), name: root.id.clone(), value: "true".into() };
    alex.save_preferences(std::slice::from_ref(&flag)).unwrap();
    assert!(alex.flagged_posts(0, 60).unwrap().posts.contains_key(&root.id));
    assert!(alex.preferences().unwrap().contains(&flag));
    alex.delete_preferences(std::slice::from_ref(&flag)).unwrap();
    assert_eq!(alex.posts_by_ids(&[root.id.clone(), reply.id.clone()]).unwrap().len(), 2);
    let unread = alex.set_post_unread(&reply.id).unwrap();
    assert_eq!(unread.channel_id, dm.id);
    alex.view_channel(&dm.id, "").unwrap();
    assert_eq!(alex.my_channel_member(&dm.id).unwrap().channel_id, dm.id);

    // files: upload with progress, info, bytes, download to path, thumbnail of an image
    let png = tiny_png();
    let cancel = AtomicBool::new(false);
    let mut calls = 0u32;
    let up = alex
        .upload_file(&dm.id, "pixel \"q\".png", "image/png", &mut &png[..], png.len() as u64, "cid-1", &cancel, &mut |sent, total| {
            calls += 1;
            assert!(sent <= total);
        })
        .unwrap();
    assert!(calls > 0);
    assert_eq!(up.client_ids, ["cid-1"]);
    let info = &up.file_infos[0];
    assert_eq!(info.size as usize, png.len());
    assert_eq!(alex.file_info(&info.id).unwrap().id, info.id);
    assert_eq!(alex.file_bytes(&info.id).unwrap(), png);
    let dest = std::env::temp_dir().join(format!("rustymatter-live-{marker}.png"));
    let mut last = 0;
    alex.download_file(&info.id, &dest, &cancel, &mut |done, _| last = done).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), png);
    assert_eq!(last as usize, png.len());
    std::fs::remove_file(&dest).unwrap();
    let with_file = alex
        .create_post(&Post { channel_id: dm.id.clone(), message: "file".into(), file_ids: vec![info.id.clone()], ..Default::default() })
        .unwrap();
    assert_eq!(with_file.metadata.files.len(), 1);
    // cancelled upload
    let cancelled = AtomicBool::new(true);
    let err = alex.upload_file(&dm.id, "x.bin", "", &mut &png[..], png.len() as u64, "cid-2", &cancelled, &mut |_, _| {}).unwrap_err();
    assert_eq!(err, mm_api::ApiError::Cancelled);

    // search (database backend indexes synchronously)
    let found = alex.search_posts(None, &marker, false, 0, 20, 0).unwrap();
    assert!(found.posts.contains_key(&root.id), "search should find the edited root");
    alex.search_files(Some(&team.id), "pixel", 0, 20).unwrap();

    // categories
    let cats = alex.categories(&team.id).unwrap();
    assert!(cats.categories.iter().any(|c| c.kind == "channels"));
    assert_eq!(alex.category_order(&team.id).unwrap(), cats.order);
    let created = alex.create_category(&team.id, &me.id, &format!("Cat {marker}")).unwrap();
    let mut renamed = created.clone();
    renamed.display_name = "Renamed".into();
    renamed.channel_ids = vec![dev.id.clone()];
    let updated = alex.update_category(&team.id, &renamed).unwrap();
    assert_eq!(updated.channel_ids, [dev.id.clone()]);
    alex.delete_category(&team.id, &created.id).unwrap();

    // status & custom status & profile patch
    alex.set_status(&me.id, "dnd", 0).unwrap();
    assert_eq!(alex.status(&me.id).unwrap().status, "dnd");
    alex.set_status(&me.id, "online", 0).unwrap();
    alex.set_custom_status(&CustomStatus { emoji: "coffee".into(), text: "brb".into(), ..Default::default() }).unwrap();
    assert_eq!(alex.me().unwrap().custom_status_raw().unwrap().text, "brb");
    alex.clear_custom_status().unwrap();
    let patched = alex.patch_me(&json!({ "props": { "rustymatter_test": marker } })).unwrap();
    assert_eq!(patched.props.get("rustymatter_test"), Some(&marker));

    // commands, emoji, drafts, threads
    assert!(alex.autocomplete_commands(&team.id).unwrap().iter().any(|c| c.trigger == "shrug"));
    assert!(!alex.command_suggestions(&team.id, &dev.id, "", "/aw").unwrap().is_empty());
    let resp = alex.execute_command(&team.id, &dm.id, "", "/away").unwrap();
    assert!(!resp.text.is_empty());
    alex.set_status(&me.id, "online", 0).unwrap();
    let emoji = alex.custom_emoji(0, 100).unwrap();
    if let Some(e) = emoji.first() {
        assert!(!alex.custom_emoji_image(&e.id).unwrap().is_empty());
        assert_eq!(alex.custom_emoji_by_name(&e.name).unwrap().id, e.id);
        assert!(!alex.autocomplete_emoji(&e.name[..1]).unwrap().is_empty());
    }
    let draft = alex.upsert_draft(&ServerDraft { user_id: me.id.clone(), channel_id: dev.id.clone(), message: "draft".into(), ..Default::default() });
    if draft.is_ok() {
        assert!(alex.drafts(&team.id).unwrap().iter().any(|d| d.channel_id == dev.id));
        alex.delete_draft(&dev.id, "").unwrap();
    }
    let threads = alex.user_threads(&team.id, false, 25, None, None).unwrap();
    assert!(threads.total >= 0);
    alex.user_thread_totals(&team.id).unwrap();
    alex.publish_typing(&dev.id, "").unwrap();

    // channel lifecycle
    let ch = alex.create_channel(&team.id, &format!("t-{marker}"), "Temp", "purpose", "", ChannelType::Open).unwrap();
    assert_eq!(alex.patch_channel(&ch.id, &json!({ "header": "hdr" })).unwrap().header, "hdr");
    alex.add_channel_member(&ch.id, &bruno_user.id).unwrap();
    alex.remove_channel_member(&ch.id, &bruno_user.id).unwrap();
    let mut props = StrMap::new();
    props.insert("mark_unread".into(), "mention".into());
    alex.update_channel_notify_props(&ch.id, &me.id, &props).unwrap();
    assert_eq!(alex.my_channel_member(&ch.id).unwrap().notify_props["mark_unread"], "mention");
    alex.archive_channel(&ch.id).unwrap();

    // cleanup
    alex.delete_post(&with_file.id).unwrap();
    alex.delete_post(&reply.id).unwrap();
    alex.delete_post(&root.id).unwrap();
    alex.view_channel(&dm.id, "").unwrap();
}

#[test]
#[ignore]
fn websocket_events_from_second_user() {
    let (alex, me, token) = login("alex");
    let (bruno, bruno_user, _) = login("bruno");
    let dm = alex.create_direct_channel(&me.id, &bruno_user.id).unwrap();

    let socket = mm_api::ws::connect(URL, token, || {}).unwrap();
    let rx = socket.events();
    assert!(wait_for(&rx, 10, |e| matches!(e, SocketEvent::Connected { resumed: false, .. })), "connect");

    bruno.publish_typing(&dm.id, "").unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::Typing { user_id, channel_id, .. }) if *user_id == bruno_user.id && *channel_id == dm.id)), "typing");

    let post = bruno.create_post(&Post { channel_id: dm.id.clone(), message: "ws test @alex".into(), ..Default::default() }).unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::Posted { post: p, channel_type: ChannelType::Direct, .. }) if p.id == post.id)), "posted");

    bruno.add_reaction(&bruno_user.id, &post.id, "wave").unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::ReactionAdded { reaction }) if reaction.post_id == post.id)), "reaction");

    bruno.patch_post(&post.id, &json!({ "message": "ws test edited" })).unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::PostEdited { post: p }) if p.id == post.id && p.edit_at > 0)), "edited");

    // status_change is only broadcast to the user it concerns (other users' presence must be fetched).
    alex.set_status(&me.id, "away", 0).unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::StatusChange { user_id, status }) if *user_id == me.id && status == "away")), "status");
    alex.set_status(&me.id, "online", 0).unwrap();

    alex.view_channel(&dm.id, "").unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::MultipleChannelsViewed { channel_times }) if channel_times.contains_key(&dm.id)) || matches!(e, SocketEvent::Event(WsEvent::ChannelViewed { channel_id }) if *channel_id == dm.id)), "viewed");

    // our own typing action over the socket reaches bruno
    let (_, _, bruno_token) = login("bruno");
    let bruno_socket = mm_api::ws::connect(URL, bruno_token, || {}).unwrap();
    let jrx = bruno_socket.events();
    assert!(wait_for(&jrx, 10, |e| matches!(e, SocketEvent::Connected { .. })));
    socket.send_typing(&dm.id, "");
    assert!(wait_for(&jrx, 5, |e| matches!(e, SocketEvent::Event(WsEvent::Typing { user_id, .. }) if *user_id == me.id)), "typing via ws action");

    // retry_now on a healthy connection keeps it alive (ping answered)
    socket.retry_now();
    bruno.delete_post(&post.id).unwrap();
    assert!(wait_for(&rx, 6, |e| matches!(e, SocketEvent::Event(WsEvent::PostDeleted { post: p }) if p.id == post.id)), "deleted after retry_now");
    socket.close();
    bruno_socket.close();
}

#[test]
#[ignore]
fn websocket_auth_failure_and_unreachable() {
    let socket = mm_api::ws::connect(URL, SecretToken::new("definitelynotavalidtoken"), || {}).unwrap();
    assert!(wait_for(&socket.events(), 15, |e| matches!(e, SocketEvent::AuthFailed)), "auth failed");
    drop(socket);

    let socket = mm_api::ws::connect("http://127.0.0.1:9", SecretToken::new("x"), || {}).unwrap();
    let rx = socket.events();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Disconnected { attempt: 1, retry_in: Some(_), .. })), "first failure");
    socket.retry_now();
    assert!(wait_for(&rx, 5, |e| matches!(e, SocketEvent::Disconnected { attempt: 2, .. })), "retry_now skips the backoff");
    socket.close();
}

fn fastrand_like() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 % 1_000_000_007
}

/// A valid 1×1 PNG.
fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49,
        0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D,
        0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}
