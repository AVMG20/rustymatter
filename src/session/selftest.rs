//! End-to-end self-test of `Session` against the local dev server (never a real server):
//!
//!   RUSTYMATTER_DEV_SERVER=http://127.0.0.1:8065 RUSTYMATTER_DEV_TOKEN=$(scripts/dev-server.sh token alex) \
//!   RUSTYMATTER_SELFTEST=1 cargo run
//!
//! Drives the real entity (sync, socket, timelines, posting, uploads, drafts, images, threads,
//! search, typing expiry) while `bruno` acts on the server, prints `SELFTEST PASS`/`FAIL` and quits.

use super::*;
use gpui::AsyncApp;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const PASSWORD: &str = "Rustymatter-1";

pub(super) fn run(session: Entity<Session>, cx: &mut App) {
    let url = session.read(cx).state.server.url.clone();
    if !(url.contains("127.0.0.1") || url.contains("localhost")) {
        eprintln!("SELFTEST refuses to run against {url}");
        return;
    }
    cx.spawn(async move |cx| {
        let t0 = Instant::now();
        let r = steps(&session, &url, cx).await;
        match r {
            Ok(()) => eprintln!("SELFTEST PASS ({:.1} s)", t0.elapsed().as_secs_f32()),
            Err(e) => eprintln!("SELFTEST FAIL: {e:#}"),
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

async fn wait(cx: &mut AsyncApp, session: &Entity<Session>, what: &str, secs: u64, f: impl Fn(&Session) -> bool) -> Result<Duration> {
    let t0 = Instant::now();
    loop {
        if session.read_with(cx, |s, _| f(s)) {
            eprintln!("  ok   {what} ({} ms)", t0.elapsed().as_millis());
            return Ok(t0.elapsed());
        }
        if t0.elapsed() > Duration::from_secs(secs) {
            return Err(anyhow!("timed out: {what}"));
        }
        cx.background_executor().timer(Duration::from_millis(25)).await;
    }
}

fn check(ok: bool, what: &str) -> Result<()> {
    if ok {
        eprintln!("  ok   {what}");
        Ok(())
    } else {
        Err(anyhow!("failed: {what}"))
    }
}

async fn steps(session: &Entity<Session>, url: &str, cx: &mut AsyncApp) -> Result<()> {
    let events: Rc<RefCell<Vec<SessionEvent>>> = Rc::default();
    let log = events.clone();
    let _sub = cx.update(|cx| cx.subscribe(session, move |_, ev: &SessionEvent, _| log.borrow_mut().push(ev.clone())));
    let cached = session.read_with(cx, |s, _| (s.state.channels.len(), s.state.timelines.len()));
    eprintln!("SELFTEST start: {} channels / {} timelines from the cache", cached.0, cached.1);

    wait(cx, session, "connected + initial sync", 20, |s| s.state.connection == Connection::Online && s.rt.synced).await?;
    let (dev, long, me) = session.read_with(cx, |s, _| {
        let find = |n: &str| s.state.channels.values().find(|c| c.name == n).map(|c| c.id.clone()).unwrap_or_default();
        (find("dev"), find("long-history"), s.state.me.clone())
    });
    check(!dev.is_empty() && !long.is_empty(), "channels dev + long-history present")?;
    let sections = session.read_with(cx, |s, _| {
        let team = s.state.channels[&dev].team_id.clone();
        s.state.sidebar(Some(&team), SidebarFilter::default())
    });
    check(sections.iter().any(|sec| sec.rows.contains(&dev)), "sidebar lists #dev")?;

    // bruno, acting on the server.
    let url2 = url.to_string();
    let (bruno, bruno_id) = cx
        .background_spawn(async move {
            let anon = mm_api::Client::new(&url2);
            let r = anon.login("bruno", PASSWORD, "", "").map_err(anyhow::Error::new)?;
            anyhow::Ok((anon.with_token(SecretToken::new(&r.token)), r.user.id))
        })
        .await?;

    // ---- timeline
    session.update(cx, |s, cx| {
        s.set_viewing(Some(dev.clone()), None, false, cx);
        s.open_channel(&dev, cx);
    });
    wait(cx, session, "open #dev: latest page", 10, |s| s.rt.fresh.contains(&dev) && s.state.timeline(&dev).is_some_and(|t| t.loaded && !t.loading_newer)).await?;
    session.update(cx, |s, cx| s.open_channel(&long, cx));
    wait(cx, session, "open #long-history", 10, |s| s.state.timeline(&long).is_some_and(|t| t.order.len() >= 60 && !t.loading_older)).await?;
    session.update(cx, |s, cx| s.load_older(&long, cx));
    wait(cx, session, "load older (#long-history)", 10, |s| s.state.timeline(&long).is_some_and(|t| t.order.len() >= 120 && !t.loading_older)).await?;
    check(events.borrow().iter().any(|e| matches!(e, SessionEvent::Posts { change: PostsChange::Prepended(60), .. })), "Prepended(60) event")?;
    let anchor = session.read_with(cx, |s, _| s.state.timeline(&long).unwrap().order[0].clone());
    session.update(cx, |s, cx| {
        s.state.timelines.remove(&long);
        s.load_around(&long, &anchor, cx)
    });
    wait(cx, session, "load around a post", 10, |s| s.state.timeline(&long).is_some_and(|t| t.order.contains(&anchor) && t.has_newer)).await?;
    session.update(cx, |s, cx| s.load_newer(&long, cx));
    wait(cx, session, "load newer", 10, |s| s.state.timeline(&long).is_some_and(|t| t.order.len() > 31 && !t.loading_newer)).await?;

    // ---- a live post from bruno (window not key → counts as unread, would notify)
    events.borrow_mut().clear();
    let (j, d) = (bruno.clone(), dev.clone());
    let me_name = session.read_with(cx, |s, _| s.state.me().map(|u| u.username.clone()).unwrap_or_default());
    let text = format!("selftest ping @{me_name}");
    let p = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: text, ..Default::default() }) }).await?;
    wait(cx, session, "bruno's post appended live", 10, |s| s.state.timeline(&dev).is_some_and(|t| t.order.last() == Some(&p.id))).await?;
    check(events.borrow().iter().any(|e| *e == SessionEvent::Posts { channel_id: dev.clone(), change: PostsChange::Appended(1) }), "Appended(1) event")?;
    let decision = session.read_with(cx, |s, _| crate::notify::decide(&s.state, &p.id, true, "account"));
    check(decision.is_some(), "notification decided for a mention while the window is not key")?;

    // ---- avatar download
    let key = ImageKey::Avatar(bruno_id.clone());
    session.update(cx, |s, cx| s.image(key.clone(), cx));
    wait(cx, session, "avatar downloaded to the disk cache", 10, |s| matches!(s.image_cached(&key), ImageState::Ready(ref p) if p.exists())).await?;

    // ---- optimistic send + reconcile
    events.borrow_mut().clear();
    session.update(cx, |s, cx| {
        s.set_viewing(Some(dev.clone()), None, true, cx);
        s.send_post(NewPost { channel_id: dev.clone(), message: "selftest send".into(), ..Default::default() }, cx)
    });
    let pending = session.read_with(cx, |s, _| s.state.timeline(&dev).unwrap().order.last().cloned().unwrap_or_default());
    check(session.read_with(cx, |s, _| s.state.post(&pending).is_some_and(|e| e.is_pending())), "pending post shown immediately")?;
    wait(cx, session, "pending post reconciled", 10, |s| s.state.post(&pending).is_none()).await?;
    let sent = session.read_with(cx, |s, _| s.state.timeline(&dev).unwrap().order.last().cloned().unwrap_or_default());
    check(session.read_with(cx, |s, _| s.state.post(&sent).is_some_and(|e| e.post.message == "selftest send" && !e.is_pending())), "real post in timeline")?;
    check(session.read_with(cx, |s, _| s.state.timeline(&dev).unwrap().order.iter().filter(|x| **x == sent).count() == 1), "no duplicate after the socket echo")?;

    // ---- react / edit / pin / save / delete
    session.update(cx, |s, cx| s.react(&sent, "tada", true, cx));
    check(session.read_with(cx, |s, _| s.state.reactions(&sent).iter().any(|g| g.mine)), "reaction optimistic")?;
    let sid = sent.clone();
    let j = bruno.clone();
    let jid = bruno_id.clone();
    cx.background_spawn(async move { j.add_reaction(&jid, &sid, "eyes") }).await?;
    wait(cx, session, "bruno's reaction arrives", 10, |s| s.state.reactions(&sent).len() == 2).await?;
    session.update(cx, |s, cx| s.edit_post(&sent, "selftest edited".into(), cx));
    wait(cx, session, "edit confirmed", 10, |s| s.state.post(&sent).is_some_and(|e| e.post.message == "selftest edited" && e.post.edit_at > 0)).await?;
    // Let the edit land before pinning: the server's patch and pin race on the same row.
    cx.background_executor().timer(Duration::from_millis(400)).await;
    session.update(cx, |s, cx| {
        s.pin(&sent, true, cx);
        s.save_post(&sent, true, cx)
    });
    wait(cx, session, "pinned + saved", 10, |s| s.state.is_saved(&sent) && s.state.post(&sent).is_some_and(|e| e.post.is_pinned)).await?;
    // The optimistic state is there at once; give the requests a moment to land.
    let mut listed = (false, false);
    for _ in 0..40 {
        let pinned = session.update(cx, |s, cx| s.pinned_posts(&dev, cx)).await?;
        let saved = session.update(cx, |s, cx| s.saved(cx)).await?;
        listed = (pinned.contains(&sent), saved.contains(&sent));
        if listed == (true, true) {
            break;
        }
        cx.background_executor().timer(Duration::from_millis(50)).await;
    }
    if !listed.0 {
        let notices: Vec<String> = events.borrow().iter().filter_map(|e| match e { SessionEvent::Notify(n) => Some(n.text.clone()), _ => None }).collect();
        let pinned_now = session.read_with(cx, |s, _| s.state.post(&sent).map(|e| e.post.is_pinned));
        eprintln!("  pin debug: notices {notices:?}, is_pinned {pinned_now:?}");
    }
    check(listed.0, "pinned_posts lists it")?;
    check(listed.1, "saved lists it")?;
    let history = session.update(cx, |s, cx| s.edit_history(&sent, cx)).await?;
    check(!history.is_empty(), "edit history")?;

    // ---- thread
    let (j, d, root) = (bruno.clone(), dev.clone(), sent.clone());
    let reply = cx
        .background_spawn(async move { j.create_post(&Post { channel_id: d, root_id: root, message: "thread reply".into(), ..Default::default() }) })
        .await?;
    session.update(cx, |s, cx| s.open_thread(&sent, cx));
    wait(cx, session, "thread loaded with the reply", 10, |s| s.state.thread(&sent).is_some_and(|t| t.loaded && t.order.contains(&reply.id))).await?;
    session.update(cx, |s, cx| s.send_post(NewPost { channel_id: dev.clone(), root_id: sent.clone(), message: "my reply".into(), ..Default::default() }, cx));
    wait(cx, session, "my reply in the thread", 10, |s| {
        s.state.thread(&sent).is_some_and(|t| t.order.iter().any(|id| s.state.post(id).is_some_and(|e| e.post.message == "my reply" && !e.is_pending())))
    })
    .await?;

    // ---- upload + post with file
    let key = DraftKey::channel(dev.clone());
    session.update(cx, |s, cx| s.set_draft(key.clone(), None, cx));
    let png = tiny_png();
    let cid = session.update(cx, |s, cx| s.upload(key.clone(), UploadSource::Bytes { name: "selftest.png".into(), mime: "image/png".into(), data: Arc::new(png) }, cx));
    wait(cx, session, "upload finished", 15, |s| s.state.draft(&key).is_some_and(|d| d.files.iter().any(|f| f.client_id == cid && f.file_id().is_some()))).await?;
    check(events.borrow().iter().any(|e| matches!(e, SessionEvent::Upload { client_id, .. } if *client_id == cid)), "Upload event")?;
    let file_id = session.read_with(cx, |s, _| {
        s.state.draft(&key).unwrap().files.iter().find(|f| f.client_id == cid).and_then(|f| f.file_id()).unwrap().to_string()
    });
    session.update(cx, |s, cx| s.send_post(NewPost { channel_id: dev.clone(), message: "with file".into(), file_ids: vec![file_id.clone()], ..Default::default() }, cx));
    let r = wait(cx, session, "post with file reconciled", 10, |s| {
        s.state.timeline(&dev).unwrap().order.iter().rev().take(3).any(|id| s.state.post(id).is_some_and(|e| !e.is_pending() && e.post.metadata.files.iter().any(|f| f.id == file_id)))
    })
    .await;
    if r.is_err() {
        session.read_with(cx, |s, _| {
            for id in s.state.timeline(&dev).unwrap().order.iter().rev().take(4) {
                let e = s.state.post(id).unwrap();
                eprintln!("  debug: {id} {:?} {:?} files={:?} file_ids={:?}", e.post.message, e.state, e.post.metadata.files.iter().map(|f| &f.id).collect::<Vec<_>>(), e.post.file_ids);
            }
        });
        eprintln!("  debug: notices {:?}", events.borrow().iter().filter(|e| matches!(e, SessionEvent::Notify(_))).collect::<Vec<_>>());
        r?;
    }
    let thumb = ImageKey::FileThumb(file_id.clone());
    session.update(cx, |s, cx| s.image(thumb.clone(), cx));
    wait(cx, session, "file thumbnail cached", 10, |s| matches!(s.image_cached(&thumb), ImageState::Ready(_))).await?;
    let dl = std::env::temp_dir().join("rustymatter-selftest-download.png");
    let path = session.update(cx, |s, cx| s.download_file(&file_id, Some(dl.clone()), cx)).await?;
    check(std::fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false), "file downloaded")?;
    let _ = std::fs::remove_file(&path);

    // ---- drafts
    session.update(cx, |s, cx| {
        s.set_draft(key.clone(), Some(Draft { text: "draft text".into(), ..Default::default() }), cx);
        s.flush_drafts(cx);
    });
    let server_id = session.read_with(cx, |s, _| s.state.server.id.clone());
    let db = cx.update(Sessions::db).ok_or_else(|| anyhow!("no db"))?;
    let mut stored = false;
    for _ in 0..40 {
        if db.drafts(&server_id)?.get(&key).is_some_and(|d| d.text == "draft text") {
            stored = true;
            break;
        }
        cx.background_executor().timer(Duration::from_millis(25)).await;
    }
    check(stored, "draft persisted to SQLite")?;
    session.update(cx, |s, cx| {
        s.set_draft(key.clone(), None, cx);
        s.flush_drafts(cx);
    });

    // ---- typing indicator with expiry
    let (j, d) = (bruno.clone(), dev.clone());
    cx.background_spawn(async move { j.publish_typing(&d, "") }).await?;
    wait(cx, session, "bruno is typing", 10, |s| !s.state.typing_in(&dev, "", now_ms()).is_empty()).await?;
    wait(cx, session, "typing expired (timer dropped)", 10, |s| s.state.typing.is_empty() && s.rt.typing_timer.is_none()).await?;

    // ---- search, users, channels, DMs
    let hits = session.update(cx, |s, cx| s.search_posts(None, "selftest".into(), cx)).await?;
    check(!hits.is_empty(), "search_posts")?;
    let users = session.update(cx, |s, cx| s.search_users_remote("dylan".into(), None, None, cx)).await?;
    check(!users.is_empty(), "search_users_remote")?;
    let team = session.read_with(cx, |s, _| s.state.channels[&dev].team_id.clone());
    let browse = session.update(cx, |s, cx| s.browse_channels(&team, 0, cx)).await?;
    check(browse.contains(&dev), "browse_channels")?;
    let dm = session.update(cx, |s, cx| s.open_dm(&bruno_id, cx)).await?;
    check(session.read_with(cx, |s, _| s.state.channel_name(&dm) == s.state.display_name(&bruno_id)), "open_dm")?;
    let members = session.update(cx, |s, cx| s.channel_members(&dev, cx)).await?;
    check(members.contains(&me), "channel_members")?;
    let link = session.read_with(cx, |s, _| s.permalink(&sent));
    let resolved = session.update(cx, |s, cx| s.resolve_permalink(&link, cx)).await?;
    check(resolved == (dev.clone(), sent.clone()), "permalink round trip")?;
    let files = session.update(cx, |s, cx| s.channel_files(&dev, cx)).await?;
    check(files.iter().any(|f| f.id == file_id), "channel_files")?;
    let sugg = session.update(cx, |s, cx| s.autocomplete_commands(&dev, "", "/ec".into(), cx)).await?;
    check(sugg.iter().any(|c| c.complete.contains("echo")), "slash command autocomplete")?;

    // ---- delete, read state, status
    session.update(cx, |s, cx| s.delete_post(&sent, cx));
    check(session.read_with(cx, |s, _| !s.state.timeline(&dev).unwrap().order.contains(&sent)), "delete is optimistic")?;
    session.update(cx, |s, cx| s.mark_read(&dev, cx));
    check(session.read_with(cx, |s, _| !s.state.unread(&dev).is_unread), "mark_read")?;
    session.update(cx, |s, cx| s.set_status(Presence::Away, cx));
    wait(cx, session, "status echo", 10, |s| s.state.presence(&me) == Presence::Away).await?;
    session.update(cx, |s, cx| s.set_status(Presence::Online, cx));

    // ---- threads (collapsed reply threads; switched on for the test when the server defaults to off)
    let crt_pref = |v: &str| Preference {
        user_id: me.clone(),
        category: store::pref::DISPLAY.into(),
        name: "collapsed_reply_threads".into(),
        value: v.into(),
    };
    let had_crt = session.read_with(cx, |s, _| s.state.crt_enabled());
    if !had_crt {
        session.update(cx, |s, cx| s.set_preferences(vec![crt_pref("on")], cx));
    }
    if session.read_with(cx, |s, _| s.state.crt_enabled()) {
        let (j, d) = (bruno.clone(), dev.clone());
        let root = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: "thread root for CRT".into(), ..Default::default() }) }).await?;
        let (j, d, r) = (bruno.clone(), dev.clone(), root.id.clone());
        // A thread exists once it has a reply.
        let reply = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, root_id: r, message: "first reply".into(), ..Default::default() }) }).await?;
        wait(cx, session, "thread root arrived", 10, |s| s.state.post(&reply.root_id).is_some()).await?;
        session.update(cx, |s, cx| s.follow_thread(&reply.root_id, true, cx));
        cx.background_executor().timer(Duration::from_millis(300)).await;
        session.update(cx, |s, cx| s.load_threads(&team, false, cx));
        wait(cx, session, "followed threads loaded", 10, |s| s.state.followed_threads.get(&team).is_some_and(|l| l.loaded && l.order.contains(&reply.root_id))).await?;
        let (j, d, root) = (bruno.clone(), dev.clone(), reply.root_id.clone());
        cx.background_spawn(async move { j.create_post(&Post { channel_id: d, root_id: root, message: "another reply".into(), ..Default::default() }) }).await?;
        wait(cx, session, "thread_updated: unread reply", 10, |s| s.state.thread(&reply.root_id).is_some_and(|t| t.unread_replies > 0)).await?;
        session.update(cx, |s, cx| s.mark_thread_read(&reply.root_id, cx));
        check(session.read_with(cx, |s, _| s.state.thread(&reply.root_id).is_some_and(|t| t.unread_replies == 0)), "mark_thread_read")?;
    } else {
        eprintln!("  skip threads: collapsed reply threads are off on this server");
    }
    if !had_crt {
        session.update(cx, |s, cx| s.set_preferences(vec![crt_pref("off")], cx));
    }

    // ---- catch-up after a disconnect: bruno posts while the socket is down
    // (the CRT switch above may still be reloading #dev, which would fetch the post over REST)
    wait(cx, session, "timeline settled", 10, |s| s.state.timeline(&dev).is_some_and(|t| t.loaded && !t.loading_newer && !t.loading_older)).await?;
    session.update(cx, |s, _| {
        s.rt.socket = None;
        s.rt.socket_task = None;
        s.rt.disconnected_at = Some(now_ms());
    });
    let (j, d) = (bruno.clone(), dev.clone());
    let missed = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: "posted while you were away".into(), ..Default::default() }) }).await?;
    cx.background_executor().timer(Duration::from_millis(300)).await;
    check(session.read_with(cx, |s, _| !s.state.timeline(&dev).unwrap().order.contains(&missed.id)), "missed post not seen while disconnected")?;

    // ---- reconnect
    session.update(cx, |s, cx| s.reconnect(cx));
    wait(cx, session, "missed post caught up after reconnect", 15, |s| s.state.timeline(&dev).is_some_and(|t| t.order.contains(&missed.id))).await?;
    wait(cx, session, "back online after reconnect", 15, |s| s.state.connection == Connection::Online && !s.rt.syncing).await?;
    session.update(cx, |s, cx| s.flush_now(cx));
    check(db.snapshot(&server_id).is_some_and(|snap| !snap.channels.is_empty()), "snapshot written")?;
    check(!db.posts(&server_id, &dev)?.is_empty(), "posts of #dev cached")?;

    // ---- wake from sleep: the dead socket is replaced at once and the gap caught up
    #[cfg(target_os = "macos")]
    {
        session.update(cx, |s, _| {
            s.rt.socket = None;
            s.rt.socket_task = None;
            s.rt.disconnected_at = Some(now_ms());
        });
        let (j, d) = (bruno.clone(), dev.clone());
        let asleep = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: "posted while asleep".into(), ..Default::default() }) }).await?;
        cx.background_executor().timer(Duration::from_millis(300)).await;
        check(session.read_with(cx, |s, _| !s.state.timeline(&dev).unwrap().order.contains(&asleep.id)), "post while asleep not seen yet")?;
        cx.update(|_| super::wake::simulate_wake());
        wait(cx, session, "wake: reconnected and caught up", 10, |s| {
            s.rt.socket.is_some() && s.state.timeline(&dev).is_some_and(|t| t.order.contains(&asleep.id))
        })
        .await?;
    }

    // ---- a live post in the channel on screen is read at once, on the server too
    session.update(cx, |s, cx| {
        s.set_viewing(Some(dev.clone()), None, true, cx);
        s.set_viewing_scrolled_up(false, cx);
    });
    let (j, d) = (bruno.clone(), dev.clone());
    let live = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: "seen live @alex".into(), ..Default::default() }) }).await?;
    wait(cx, session, "live post in the viewed channel arrives", 10, |s| s.state.post(&live.id).is_some()).await?;
    check(session.read_with(cx, |s, _| { let u = s.state.unread(&dev); !u.is_unread && u.mentions == 0 }), "live post in the viewed channel counts as read")?;
    let client = session.read_with(cx, |s, _| s.client());
    let mut server_read = false;
    for _ in 0..40 {
        let (c, d) = (client.clone(), dev.clone());
        let u = cx.background_spawn(async move { c.channel_unread(&d) }).await?;
        if u.msg_count == 0 && u.mention_count == 0 {
            server_read = true;
            break;
        }
        cx.background_executor().timer(Duration::from_millis(50)).await;
    }
    check(server_read, "server told: viewed channel has no unreads")?;
    // Scrolled up: the next live post stays unread.
    session.update(cx, |s, cx| s.set_viewing_scrolled_up(true, cx));
    let (j, d) = (bruno.clone(), dev.clone());
    let later = cx.background_spawn(async move { j.create_post(&Post { channel_id: d, message: "while scrolled up".into(), ..Default::default() }) }).await?;
    wait(cx, session, "post while scrolled up arrives", 10, |s| s.state.post(&later.id).is_some()).await?;
    check(session.read_with(cx, |s, _| s.state.unread(&dev).is_unread), "post while scrolled up stays unread")?;
    session.update(cx, |s, cx| s.set_viewing_scrolled_up(false, cx));
    check(session.read_with(cx, |s, _| !s.state.unread(&dev).is_unread), "back at the bottom: read")?;

    round4(session, &bruno, &dev, &team, cx).await?;

    // ---- notification click → open handler with (server, channel, post)
    #[cfg(target_os = "macos")]
    {
        let opened: Rc<RefCell<Option<crate::notify::OpenRequest>>> = Rc::default();
        let o = opened.clone();
        cx.update(|cx| crate::notify::set_open_handler(move |req, _| *o.borrow_mut() = Some(req.clone()), cx));
        let req = crate::notify::OpenRequest { server_id: server_id.clone(), channel_id: dev.clone(), post_id: live.id.clone() };
        if cx.update(|_| crate::notify::simulate_click(&req)) {
            let t0 = Instant::now();
            while opened.borrow().is_none() && t0.elapsed() < Duration::from_secs(3) {
                cx.background_executor().timer(Duration::from_millis(20)).await;
            }
            check(opened.borrow().as_ref() == Some(&req), "notification click reaches the open handler")?;
        } else {
            eprintln!("  skip notification click: no notification center in this process");
        }
    }
    Ok(())
}

/// Stands in for the E2EE engine for one fake "encrypted" post: reveals it with one attachment
/// and decrypts that file (XOR). Everything else goes to the real cipher, if any.
struct FakeCipher {
    inner: Option<Arc<dyn PostCipher>>,
    file_id: Id,
}

const FAKE_ENVELOPE: &str = "rustymatter-selftest-fake-envelope";

fn xor(b: &[u8]) -> Vec<u8> {
    b.iter().map(|x| x ^ 0x5a).collect()
}

impl PostCipher for FakeCipher {
    fn reveal(&self, post: &Post) -> Option<Revealed> {
        if post.props.get(models::E2EE_PROP).and_then(|v| v.as_str()) == Some(FAKE_ENVELOPE) {
            let file = FileInfo { id: self.file_id.clone(), name: "secret.png".into(), mime_type: "image/png".into(), extension: "png".into(), ..Default::default() };
            return Some(Revealed::Text { text: "fake secret".into(), files: vec![file], verified: Trust::Unverified });
        }
        self.inner.as_ref()?.reveal(post)
    }
    fn open_file(&self, file_id: &str, bytes: &[u8]) -> Option<anyhow::Result<Vec<u8>>> {
        if file_id == self.file_id {
            return Some(Ok(xor(bytes)));
        }
        self.inner.as_ref()?.open_file(file_id, bytes)
    }
}

/// Round 4: DND end time, archiving (own call + WebSocket), profile + picture, team invite and
/// leave, encrypted attachments through `PostCipher::open_file`.
async fn round4(session: &Entity<Session>, bruno: &mm_api::Client, dev: &str, team: &str, cx: &mut AsyncApp) -> Result<()> {
    let me = session.read_with(cx, |s, _| s.state.me.clone());
    let client = session.read_with(cx, |s, _| s.client());

    // ---- DND until: kept in state, survives the status_change echo
    let end = now_ms() / 1000 + 3600;
    session.update(cx, |s, cx| s.set_dnd_until(end, cx));
    check(session.read_with(cx, |s, _| s.state.my_dnd_end_time == end), "set_dnd_until sets my_dnd_end_time")?;
    cx.background_executor().timer(Duration::from_millis(700)).await;
    check(
        session.read_with(cx, |s, _| s.state.presence(&me) == Presence::Dnd && (s.state.my_dnd_end_time - end).abs() <= 60),
        "DND end time still set after the server answer + status_change",
    )?;
    // Set elsewhere (another client): the WS event has no end time, the session fetches it.
    let (c, m, end2) = (client.clone(), me.clone(), end + 1800);
    session.update(cx, |s, _| s.state.my_dnd_end_time = 0);
    cx.background_spawn(async move { c.set_status(&m, "dnd", end2) }).await?;
    wait(cx, session, "DND end time set elsewhere arrives", 10, |s| (s.state.my_dnd_end_time - end2).abs() <= 60).await?;
    session.update(cx, |s, cx| s.set_status(Presence::Online, cx));
    check(session.read_with(cx, |s, _| s.state.my_dnd_end_time == 0), "online clears my_dnd_end_time")?;

    // ---- archive through the session: read-only, out of the sidebar unless open, system post
    let name = format!("Selftest archive {}", now_ms() % 1_000_000);
    let ch = session.update(cx, |s, cx| s.create_channel(team, name, String::new(), false, cx)).await?;
    session.update(cx, |s, cx| s.open_channel(&ch, cx));
    wait(cx, session, "new channel opened", 10, |s| s.state.timeline(&ch).is_some_and(|t| t.loaded)).await?;
    session.update(cx, |s, cx| s.archive_channel(&ch, cx)).await?;
    check(session.read_with(cx, |s, _| s.state.is_archived(&ch)), "archive_channel → is_archived")?;
    let in_sidebar = |s: &Session, open: bool| {
        let filter = SidebarFilter { active_channel: open.then(|| ch.clone()), ..Default::default() };
        s.state.sidebar(Some(team), filter).iter().any(|sec| sec.rows.contains(&ch))
    };
    check(session.read_with(cx, |s, _| !in_sidebar(s, false) && in_sidebar(s, true)), "archived: hidden from the sidebar unless open")?;
    let system_post = |s: &Session, ch: &str| {
        s.state.timeline(ch).is_some_and(|t| t.order.iter().any(|id| s.state.post(id).is_some_and(|e| e.post.kind == "system_channel_deleted")))
    };
    wait(cx, session, "\"archived the channel\" system post in the timeline", 10, |s| system_post(s, &ch)).await?;

    // ---- archived elsewhere: the channel_deleted event alone does the same
    let name = format!("Selftest archive ws {}", now_ms() % 1_000_000);
    let ch2 = session.update(cx, |s, cx| s.create_channel(team, name, String::new(), false, cx)).await?;
    session.update(cx, |s, cx| s.open_channel(&ch2, cx));
    wait(cx, session, "second channel opened", 10, |s| s.state.timeline(&ch2).is_some_and(|t| t.loaded)).await?;
    let (c, id) = (client.clone(), ch2.clone());
    cx.background_spawn(async move { c.archive_channel(&id) }).await?;
    wait(cx, session, "channel_deleted event → is_archived + system post", 10, |s| s.state.is_archived(&ch2) && system_post(s, &ch2)).await?;

    // ---- profile fields
    let old_position = session.read_with(cx, |s, _| s.state.me().map(|u| u.position.clone()).unwrap_or_default());
    let position = format!("selftest {}", now_ms() % 1000);
    session.update(cx, |s, cx| s.set_profile(serde_json::json!({ "position": position }), cx)).await?;
    check(session.read_with(cx, |s, _| s.state.me().is_some_and(|u| u.position == position)), "set_profile updates me")?;
    session.update(cx, |s, cx| s.set_profile(serde_json::json!({ "position": old_position }), cx)).await?;

    // ---- profile picture: avatar reloads (new last_picture_update → new cache file)
    let avatar = ImageKey::Avatar(me.clone());
    session.update(cx, |s, cx| s.image(avatar.clone(), cx));
    wait(cx, session, "my avatar cached", 10, |s| matches!(s.image_cached(&avatar), ImageState::Ready(_))).await?;
    let (old_path, old_lpu) = session.read_with(cx, |s, _| {
        let ImageState::Ready(p) = s.image_cached(&avatar) else { unreachable!() };
        (p.to_path_buf(), s.state.me().map(|u| u.last_picture_update).unwrap_or(0))
    });
    let original = std::fs::read(&old_path)?;
    let tmp = std::env::temp_dir().join("rustymatter-selftest-avatar.png");
    // A real picture: the server decodes it (the 1×1 test PNG is refused).
    let picture = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 160]));
    picture.save(&tmp)?;
    session.update(cx, |s, cx| s.set_profile_image(tmp.clone(), cx)).await?;
    check(session.read_with(cx, |s, _| s.state.me().is_some_and(|u| u.last_picture_update > old_lpu)), "set_profile_image: new last_picture_update")?;
    session.update(cx, |s, cx| s.image(avatar.clone(), cx));
    wait(cx, session, "avatar reloaded from the new picture", 10, |s| matches!(s.image_cached(&avatar), ImageState::Ready(ref p) if **p != *old_path)).await?;
    // Put the original picture back (a negative `last_picture_update` = the generated default).
    if old_lpu <= 0 {
        let (c, m) = (client.clone(), me.clone());
        cx.background_spawn(async move { c.raw_json("DELETE", &format!("/users/{m}/image"), None) }).await?;
    } else {
        let ext = if original.starts_with(b"\x89PNG") { "png" } else { "jpg" };
        let restore = std::env::temp_dir().join(format!("rustymatter-selftest-avatar-orig.{ext}"));
        std::fs::write(&restore, &original)?;
        session.update(cx, |s, cx| s.set_profile_image(restore.clone(), cx)).await?;
        let _ = std::fs::remove_file(&restore);
    }
    let _ = std::fs::remove_file(&tmp);

    // ---- invite to a team, leave it (a throwaway invite-only team)
    let bruno_id = cx.background_spawn({ let j = bruno.clone(); async move { j.me() } }).await?.id;
    let tname = format!("selftest-{}", now_ms() % 1_000_000_000);
    let (c, n) = (client.clone(), tname.clone());
    let created = cx
        .background_spawn(async move { c.raw_json("POST", "/teams", Some(&serde_json::json!({ "name": n, "display_name": "Selftest team", "type": "I" }))) })
        .await?;
    let tid = created.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    wait(cx, session, "new team arrives (added_to_team)", 10, |s| s.state.team(&tid).is_some()).await?;
    let n = session.update(cx, |s, cx| s.invite_to_team(&tid, vec![bruno_id.clone()], Vec::new(), cx)).await?;
    let (j, t) = (bruno.clone(), tid.clone());
    let bruno_teams = cx.background_spawn(async move { j.my_teams() }).await?;
    check(n == 1 && bruno_teams.iter().any(|x| x.id == t), "invite_to_team adds bruno")?;
    let (j, t, jid) = (bruno.clone(), tid.clone(), bruno_id.clone());
    cx.background_spawn(async move { j.leave_team(&t, &jid) }).await?;
    session.update(cx, |s, cx| s.select_team(Some(tid.clone()), cx));
    session.update(cx, |s, cx| s.leave_team(&tid, cx)).await?;
    check(
        session.read_with(cx, |s, _| s.state.team(&tid).is_none() && s.state.selected_team.as_deref() != Some(tid.as_str())),
        "leave_team: team gone from the rail, selection moved",
    )?;
    let (c, t) = (client.clone(), tid.clone());
    let _ = cx.background_spawn(async move { c.raw_json("DELETE", &format!("/teams/{t}"), None) }).await;

    // ---- encrypted attachment: thumb/preview/file decoded from the full file, saved decrypted
    let png = tiny_png();
    let cipher_bytes = xor(&png);
    let (j, d, b) = (bruno.clone(), dev.to_string(), cipher_bytes.clone());
    let up = cx
        .background_spawn(async move {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            j.upload_file(&d, "Encrypted file", "", &mut std::io::Cursor::new(b.clone()), b.len() as u64, "", &cancel, &mut |_, _| {})
        })
        .await?;
    let fid = up.file_infos[0].id.clone();
    let previous = session.read_with(cx, |s, _| s.cipher.clone());
    session.update(cx, |s, cx| s.set_cipher(Arc::new(FakeCipher { inner: previous.clone(), file_id: fid.clone() }), cx));
    let mut props = models::JsonMap::new();
    props.insert(models::E2EE_PROP.into(), FAKE_ENVELOPE.into());
    let (j, d, f) = (bruno.clone(), dev.to_string(), fid.clone());
    let post = cx
        .background_spawn(async move { j.create_post(&Post { channel_id: d, message: "🔒 selftest".into(), file_ids: vec![f], props, ..Default::default() }) })
        .await?;
    wait(cx, session, "fake encrypted post revealed", 10, |s| s.state.post(&post.id).is_some_and(|e| e.revealed.is_some())).await?;
    for key in [ImageKey::FileThumb(fid.clone()), ImageKey::FilePreview(fid.clone()), ImageKey::File(fid.clone())] {
        session.update(cx, |s, cx| s.image(key.clone(), cx));
        wait(cx, session, &format!("encrypted {key:?} decoded"), 10, |s| {
            matches!(s.image_cached(&key), ImageState::Ready(ref p) if std::fs::read(p).is_ok_and(|b| b == png))
        })
        .await?;
    }
    let dl = std::env::temp_dir().join("rustymatter-selftest-encrypted.png");
    let path = session.update(cx, |s, cx| s.download_file(&fid, Some(dl.clone()), cx)).await?;
    check(std::fs::read(&path).is_ok_and(|b| b == png), "encrypted file saved decrypted")?;
    let _ = std::fs::remove_file(&path);
    if let Some(c) = previous {
        session.update(cx, |s, cx| s.set_cipher(c, cx));
    } else {
        session.update(cx, |s, _| s.cipher = None);
    }
    let (j, pid) = (bruno.clone(), post.id.clone());
    cx.background_spawn(async move { j.delete_post(&pid) }).await?;
    Ok(())
}

fn tiny_png() -> Vec<u8> {
    // 1×1 transparent PNG.
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41,
        0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}
