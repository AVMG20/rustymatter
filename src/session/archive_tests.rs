//! The search archive as a running session writes it: real reducers, timers and database, with a
//! cipher whose envelope is the text itself (`BAD…` can't be decrypted).

use super::engine::Runtime;
use super::*;
use gpui::TestAppContext;
use mm_api::models::*;
use rustymatter_store::{ArchiveQuery, Change, Page, PostsChange, RevealError, SendState, Trust};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<String>>,
}

impl PostCipher for Fake {
    fn reveal(&self, p: &Post) -> Option<Revealed> {
        self.seen.lock().unwrap().push(p.id.clone());
        let env = p.props.get(E2EE_PROP)?.as_str()?.to_string();
        Some(if env.starts_with("BAD") {
            Revealed::Failed(RevealError::NotForThisDevice)
        } else {
            Revealed::Text { text: env, files: vec![], verified: Trust::Trusted }
        })
    }
}

fn enc(id: &str, at: i64, text: &str) -> Post {
    let mut p = Post {
        id: id.into(),
        channel_id: "d1".into(),
        user_id: "u2".into(),
        create_at: at,
        update_at: at,
        message: "placeholder".into(),
        ..Default::default()
    };
    p.props.insert(E2EE_PROP.into(), text.into());
    p
}

fn reply(id: &str, root: &str, at: i64, text: &str) -> Post {
    Post { root_id: root.into(), ..enc(id, at, text) }
}

fn list(posts: &[Post]) -> PostList {
    let mut l = PostList::default();
    for p in posts {
        l.order.push(p.id.clone());
        l.posts.insert(p.id.clone(), p.clone());
    }
    l
}

fn dm(id: &str) -> (Channel, ChannelMember) {
    (
        Channel { id: id.into(), kind: ChannelType::Direct, name: "me__u2".into(), ..Default::default() },
        ChannelMember { channel_id: id.into(), user_id: "me".into(), ..Default::default() },
    )
}

struct Run<'a> {
    s: Entity<Session>,
    db: Arc<Db>,
    cx: &'a mut TestAppContext,
}

impl<'a> Run<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        // The server address refuses connections.
        cx.executor().allow_parking();
        let db = Arc::new(Db::open_in_memory().unwrap());
        let mut st = ServerState::new(ServerInfo { id: "s1".into(), url: "http://127.0.0.1:1".into(), user_id: "me".into(), ..Default::default() });
        for u in ["me", "u2"] {
            st.users.insert(u.into(), User { id: u.into(), username: u.into(), ..Default::default() });
            st.statuses.insert(u.into(), Presence::Online);
        }
        let (c, m) = dm("d1");
        st.set_channels(vec![c], vec![m]);
        let rt = Runtime::new(Some(db.clone()), None, std::env::temp_dir().join("rustymatter-archive-tests"), true, false);
        let s = cx.new(|_| Session { client: mm_api::Client::new("http://127.0.0.1:1"), state: st, cipher: Some(Arc::new(Fake::default())), rt });
        Run { s, db, cx }
    }

    /// Runs `f`'s reducer and applies what it changed.
    fn apply(&mut self, f: impl FnOnce(&mut ServerState) -> Vec<Change>) {
        self.s.update(self.cx, |s, cx| {
            let changes = f(&mut s.state);
            s.apply(changes, cx);
        });
    }

    fn page(&mut self, posts: &[Post], page: Page, per_page: u32) {
        self.apply(|st| st.apply_page("d1", &list(posts), page, per_page));
    }

    fn wait(&mut self, ms: u64) {
        self.cx.run_until_parked();
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }

    /// Lets the queued writes happen.
    fn written(&mut self) -> Vec<String> {
        self.wait(2000);
        let found = self.db.archive_search("s1", "me", &ArchiveQuery { limit: 1000, ..Default::default() }).unwrap();
        let mut rows: Vec<String> = found
            .into_iter()
            .map(|(p, r)| match r {
                Revealed::Text { text, .. } => format!("{}={text}", p.id),
                _ => format!("{}=?", p.id),
            })
            .collect();
        rows.sort();
        rows
    }
}

#[gpui::test]
fn a_message_right_after_a_page_is_kept(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "first")], Page::Latest, 60);
    r.wait(500);
    r.apply(|st| st.apply_posted(enc("live", 20, "second"), &[], false));
    assert_eq!(r.written(), ["a=first", "live=second"]);
}

#[gpui::test]
fn a_reply_right_after_its_thread_is_kept(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("root", 10, "root")], Page::Latest, 60);
    r.apply(|st| st.apply_thread("root", &list(&[enc("root", 10, "root"), reply("r1", "root", 11, "one")])));
    r.wait(500);
    r.apply(|st| st.apply_posted(reply("r2", "root", 12, "two"), &[], false));
    assert_eq!(r.written(), ["r1=one", "r2=two", "root=root"]);
}

#[gpui::test]
fn edits_replace_the_text_and_unreadable_ones_remove_it(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "old a"), enc("b", 20, "old b"), enc("c", 30, "old c")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=old a", "b=old b", "c=old c"]);
    // Encrypted edits keep the placeholder message and `edit_at` 0.
    r.apply(|st| st.apply_edited(Post { update_at: 50, ..enc("a", 10, "new a") }));
    r.apply(|st| st.apply_edited(Post { update_at: 50, ..enc("b", 20, "BAD not for me") }));
    // Edited to plain text.
    r.apply(|st| st.apply_edited(Post { update_at: 50, edit_at: 50, props: Default::default(), message: "plain".into(), ..enc("c", 30, "") }));
    assert_eq!(r.written(), ["a=new a"]);
}

#[gpui::test]
fn an_edit_to_plain_text_of_a_message_that_is_not_loaded(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "old")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=old"]);
    r.s.update(r.cx, |s, _| {
        s.state.posts.clear();
        s.state.timelines.clear();
    });
    r.apply(|st| st.apply_edited(Post { update_at: 50, edit_at: 50, props: Default::default(), message: "plain".into(), ..enc("a", 10, "") }));
    assert!(r.written().is_empty());
}

#[gpui::test]
fn an_unreadable_edit_before_the_write_stores_nothing(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "old")], Page::Latest, 60);
    r.wait(500);
    r.apply(|st| st.apply_edited(Post { update_at: 50, ..enc("a", 10, "BAD") }));
    assert!(r.written().is_empty());
}

#[gpui::test]
fn deletes_before_and_after_the_write(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("root", 10, "root"), reply("r1", "root", 11, "one"), enc("b", 20, "b")], Page::Latest, 60);
    r.wait(500);
    r.apply(|st| st.apply_deleted(&enc("root", 10, "root")));
    assert_eq!(r.written(), ["b=b"]);
    r.apply(|st| st.apply_deleted(&enc("b", 20, "b")));
    assert!(r.written().is_empty());
}

#[gpui::test]
fn a_failed_delete_keeps_the_message_and_its_replies(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "keep me"), reply("r1", "a", 11, "me too")], Page::Latest, 60);
    assert_eq!(r.written().len(), 2);
    r.s.update(r.cx, |s, cx| s.delete_post("a", cx));
    r.wait(2000);
    r.s.update(r.cx, |s, _| assert!(s.state.post("a").is_some_and(|e| e.post.delete_at == 0), "rolled back"));
    assert_eq!(r.written(), ["a=keep me", "r1=me too"]);
}

#[gpui::test]
fn posts_unloaded_before_the_write_are_stored(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    let newer: Vec<Post> = (0..400).map(|i| enc(&format!("n{i:03}"), 1000 + i, "new")).collect();
    let older: Vec<Post> = (0..60).map(|i| enc(&format!("o{i:03}"), 100 + i, "old")).collect();
    r.page(&newer, Page::Latest, 400);
    r.s.update(r.cx, |s, _| s.state.viewing_channel = Some("d1".into()));
    assert_eq!(r.written().len(), 400);
    r.page(&older, Page::Older, 60);
    r.wait(500);
    // Another conversation: the long timeline is trimmed.
    r.s.update(r.cx, |s, cx| s.set_viewing(None, None, true, cx));
    r.s.update(r.cx, |s, _| assert!(s.state.post("o000").is_none()));
    assert_eq!(r.written().len(), 460);
}

#[gpui::test]
fn the_first_message_of_a_new_conversation_is_stored(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    let p = Post { channel_id: "d9".into(), ..enc("x", 10, "hello") };
    r.apply(|st| st.apply_posted(p, &[], false).into_iter().filter(|c| !matches!(c, Change::FetchChannel(_))).collect());
    // The conversation arrives later than the write.
    assert!(r.written().is_empty());
    r.apply(|st| {
        let (c, m) = dm("d9");
        let mut out = st.upsert_channel(c);
        out.extend(st.upsert_member(m));
        out
    });
    assert_eq!(r.written(), ["x=hello"]);
}

#[gpui::test]
fn leaving_forgets_and_stores_nothing_more(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "a")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=a"]);
    r.apply(|st| st.apply_posted(enc("b", 20, "b"), &[], false));
    // Found by search, in no timeline.
    r.apply(|st| st.add_loose_posts(&[enc("old", 1, "old")]));
    r.apply(|st| st.remove_channel("d1"));
    assert!(r.written().is_empty());
    r.s.update(r.cx, |s, _| assert!(s.state.posts.is_empty()));
}

#[gpui::test]
fn deleted_while_disconnected(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "a"), enc("b", 20, "b")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=a", "b=b"]);
    r.s.update(r.cx, |s, _| s.state.unconfirm_posts());
    r.page(&[enc("a", 10, "a")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=a"]);
    r.s.update(r.cx, |s, _| assert!(s.state.post("b").is_none()));
}

#[gpui::test]
fn a_deleted_message_does_not_return_from_the_cached_page(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    // Cached and restored, but deleted meanwhile (its archive row is gone).
    let text = |t: &str| Some(Revealed::Text { text: t.into(), files: vec![], verified: Trust::Trusted });
    r.s.update(r.cx, |s, cx| {
        engine::restore_timeline(&mut s.state, "d1", vec![(enc("x", 10, "gone"), text("gone")), (enc("a", 20, "here"), text("here"))]);
        for id in ["x", "a"] {
            s.reveal_again(id, cx);
        }
    });
    assert!(r.written().is_empty());
    r.page(&[enc("a", 20, "here")], Page::Latest, 60);
    assert_eq!(r.written(), ["a=here"]);
}

#[gpui::test]
fn pending_and_failed_sends_are_not_stored(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    r.page(&[enc("a", 10, "a"), enc("p", 20, "p")], Page::Latest, 60);
    r.s.update(r.cx, |s, cx| {
        s.rt.archive_store.clear();
        s.rt.archived.clear();
        s.state.posts.get_mut("p").unwrap().state = SendState::Pending;
        s.apply(vec![Change::Posts { channel_id: "d1".into(), change: PostsChange::Reset }], cx);
    });
    assert_eq!(r.written(), ["a=a"]);
}

#[gpui::test]
fn found_messages_let_the_cipher_learn_their_attachments(cx: &mut TestAppContext) {
    let mut r = Run::new(cx);
    let cipher = Arc::new(Fake::default());
    let with_file = Revealed::Text { text: "see file".into(), files: vec![FileInfo { id: "f".into(), ..Default::default() }], verified: Trust::Trusted };
    r.db.archive_upsert("s1", "me", &[(enc("a", 10, "see file"), with_file), (enc("b", 20, "x"), Revealed::Text { text: "see nothing".into(), files: vec![], verified: Trust::Trusted })]).unwrap();
    let c2 = cipher.clone();
    let task = r.s.update(r.cx, |s, cx| {
        s.cipher = Some(c2);
        s.search_archive(ArchiveLookup { phrase: "see".into(), ..Default::default() }, cx)
    });
    r.wait(1000);
    // The server can't be reached: both are found all the same.
    let (found, check) = r.cx.foreground_executor().block_on(task);
    r.cx.foreground_executor().block_on(check);
    assert_eq!(found, ["b", "a"]);
    assert_eq!(*cipher.seen.lock().unwrap(), ["a"]);
    // Not dropped from the archive for being unreachable.
    assert_eq!(r.written().len(), 2);
}
