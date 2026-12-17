//! Timeline → list rows: date separators, grouping, new-messages divider, combined system
//! messages (DESIGN.md §5.6). Pure logic over `ServerState`.
use mm_api::models::{Id, Post};
use rustymatter_store::ServerState;

use crate::ui::time;

const GROUP_WINDOW_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// "Beginning of #channel" block at the very top.
    Intro,
    /// Skeleton shown at the top while older posts load (or exist and will load on scroll).
    LoadingOlder,
    LoadingNewer,
    /// The timeline has not been fetched yet.
    Unloaded,
    Date { day: i32, at: i64 },
    NewMessages,
    Post { id: Id, grouped: bool, reference: bool },
    /// One or more system posts rendered as a single muted line.
    System { ids: Vec<Id> },
    /// Thread panel: separator after the root post.
    RepliesHeader(usize),
}

impl Row {
    pub fn post_id(&self) -> Option<&str> {
        match self {
            Row::Post { id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn contains(&self, post_id: &str) -> bool {
        match self {
            Row::Post { id, .. } => id == post_id,
            Row::System { ids } => ids.iter().any(|i| i == post_id),
            _ => false,
        }
    }
}

pub struct RowsInput<'a> {
    pub order: &'a [Id],
    pub loaded: bool,
    pub has_older: bool,
    pub has_newer: bool,
    /// Divider position (`Timeline::new_messages_from`).
    pub new_from: Option<i64>,
    /// `Some(root)` for a thread panel (root first, no reply references, no intro).
    pub thread_root: Option<&'a str>,
    /// Channel view with "thread only" replies: hide posts that have a root.
    pub hide_replies: bool,
}

const COMBINABLE: [&str; 8] = [
    "system_join_channel",
    "system_leave_channel",
    "system_add_to_channel",
    "system_remove_from_channel",
    "system_join_team",
    "system_leave_team",
    "system_add_to_team",
    "system_remove_from_team",
];

/// System posts render as a muted line; ephemeral ones ("Only visible to you") are normal rows.
pub fn is_system_row(post: &Post) -> bool {
    post.is_system() && !post.is_ephemeral()
}

fn webhook_name(post: &Post) -> &str {
    post.prop_str("override_username").unwrap_or("")
}

/// Whether a post counts as encrypted for grouping: sealed already, or still being encrypted
/// before it is sent (it gets its encrypted prop only then, which would regroup it a moment later).
fn looks_encrypted(entry: &rustymatter_store::PostEntry) -> bool {
    entry.post.is_encrypted() || entry.unsealed && entry.revealed.is_some()
}

fn groups_with((prev, prev_sealed): (&Post, bool), (post, sealed): (&Post, bool)) -> bool {
    prev.user_id == post.user_id
        && post.create_at - prev.create_at < GROUP_WINDOW_MS
        && post.create_at >= prev.create_at
        && prev.root_id == post.root_id
        && !is_system_row(prev)
        && !is_system_row(post)
        && prev.is_ephemeral() == post.is_ephemeral()
        && webhook_name(prev) == webhook_name(post)
        // A plain message after an encrypted one (or the other way round) starts its own group,
        // so its lock (or warning padlock) shows in a header instead of only on hover.
        && prev_sealed == sealed
        // Reactions and attachments close a message visually; the next one starts a new group.
        && prev.metadata.reactions.is_empty()
        && prev.metadata.files.is_empty()
        && prev.file_ids.is_empty()
}

pub fn build_rows(state: &ServerState, input: &RowsInput) -> Vec<Row> {
    let mut rows = Vec::with_capacity(input.order.len() + 8);
    if !input.loaded && input.order.is_empty() {
        rows.push(Row::Unloaded);
        return rows;
    }
    let thread = input.thread_root.is_some();
    if !thread {
        rows.push(if input.has_older { Row::LoadingOlder } else { Row::Intro });
    }

    let thread_spans_days = thread && {
        let mut days = input.order.iter().filter_map(|id| state.posts.get(id)).map(|e| time::day_key(e.post.create_at));
        days.next().is_some_and(|first| days.any(|d| d != first))
    };
    let mut prev: Option<(&Post, bool)> = None; // previous post row (None after a separator)
    let mut last_day: Option<i32> = None;
    let mut divider_done = input.new_from.is_none();
    let mut replies_header_at: Option<usize> = None;
    let mut reply_count = 0usize;

    for (ix, id) in input.order.iter().enumerate() {
        let Some(entry) = state.posts.get(id) else { continue };
        let post = &entry.post;
        let is_root_of_thread = input.thread_root == Some(id.as_str());
        if post.delete_at > 0 && !is_root_of_thread {
            continue;
        }
        if input.hide_replies && !thread && !post.root_id.is_empty() {
            continue;
        }

        let day = time::day_key(post.create_at);
        if last_day != Some(day) {
            // A thread that stays on one day shows no date at all. One that spans days also dates
            // its root, so "Today" under the root never reads as if the root were today too.
            let first_row = thread && last_day.is_none() && (is_root_of_thread || ix == 0);
            if !first_row || thread_spans_days {
                rows.push(Row::Date { day, at: post.create_at });
            }
            last_day = Some(day);
            prev = None;
        }
        if !divider_done {
            if let Some(from) = input.new_from {
                // Above the first unread message, not above join/leave lines (Discord).
                if post.create_at > from && post.user_id != state.me && !is_system_row(post) {
                    // No divider when everything is new and nothing precedes it in a thread.
                    rows.push(Row::NewMessages);
                    divider_done = true;
                    prev = None;
                }
            }
        }

        if is_system_row(post) {
            let combinable = COMBINABLE.contains(&post.kind.as_str());
            if combinable {
                if let Some(Row::System { ids }) = rows.last_mut() {
                    let same = ids
                        .last()
                        .and_then(|last| state.posts.get(last))
                        .is_some_and(|last| {
                            last.post.kind == post.kind
                                && (!post.kind.starts_with("system_add_to") || last.post.user_id == post.user_id)
                        });
                    if same {
                        ids.push(id.clone());
                        continue;
                    }
                }
            }
            rows.push(Row::System { ids: vec![id.clone()] });
            prev = None;
            continue;
        }

        // Under CRT a root with replies ends with a thread footer: the next post starts a new group.
        let prev_has_footer = !thread
            && input.hide_replies
            && prev.is_some_and(|(p, _)| p.reply_count > 0 || state.threads.get(&p.id).is_some_and(|t| t.reply_count > 0));
        let grouped = !is_root_of_thread && !prev_has_footer && prev.is_some_and(|p| groups_with(p, (post, looks_encrypted(entry))));
        let reference = !thread && !post.root_id.is_empty() && !grouped;
        rows.push(Row::Post { id: id.clone(), grouped, reference });
        prev = Some((post, looks_encrypted(entry)));

        if thread {
            if is_root_of_thread {
                replies_header_at = Some(rows.len());
                prev = None;
            } else {
                reply_count += 1;
            }
        }
    }

    if let Some(at) = replies_header_at {
        if reply_count > 0 {
            rows.insert(at, Row::RepliesHeader(reply_count));
        }
    }
    if input.has_newer {
        rows.push(Row::LoadingNewer);
    }
    rows
}

/// Smallest splice that turns `old` into `new`: `(start, old_len, new_len)` with the common
/// prefix and suffix left untouched. `None` when nothing changed.
pub fn diff(old: &[Row], new: &[Row]) -> Option<(usize, usize, usize)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    Some((prefix, old.len() - prefix - suffix, new.len() - prefix - suffix))
}

/// "A", "A and B", "A, B and C", "A, B and 3 others".
pub fn join_names(names: &[String]) -> String {
    match names {
        [] => "Someone".into(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// Text of a (possibly combined) system row.
pub fn system_text(state: &ServerState, ids: &[Id]) -> String {
    let posts: Vec<&Post> = ids.iter().filter_map(|id| state.posts.get(id)).map(|e| &e.post).collect();
    let Some(first) = posts.first() else { return String::new() };
    let name_of = |username: Option<&str>, user_id: &str| -> String {
        if let Some(user) = username.and_then(|u| state.user_by_username(u)) {
            return state.display_name(&user.id);
        }
        if !user_id.is_empty() && state.user(user_id).is_some() {
            return state.display_name(user_id);
        }
        username.map(|u| format!("@{u}")).unwrap_or_else(|| "Someone".into())
    };
    let mut names: Vec<String> = Vec::new();
    let mut push = |name: String| {
        if !names.contains(&name) {
            names.push(name);
        }
    };
    let actor = |p: &Post| name_of(p.prop_str("username"), &p.user_id);
    let were = |n: usize| if n == 1 { "was" } else { "were" };
    match first.kind.as_str() {
        "system_join_channel" | "system_join_team" | "system_leave_channel" | "system_leave_team" => {
            for p in &posts {
                push(actor(p));
            }
            let what = match first.kind.as_str() {
                "system_join_channel" => "joined the channel",
                "system_join_team" => "joined the team",
                "system_leave_channel" => "left the channel",
                _ => "left the team",
            };
            format!("{} {what}", join_names(&names))
        }
        "system_add_to_channel" | "system_add_to_team" => {
            for p in &posts {
                push(name_of(p.prop_str("addedUsername"), p.prop_str("addedUserId").unwrap_or("")));
            }
            let place = if first.kind == "system_add_to_channel" { "channel" } else { "team" };
            format!("{} {} added to the {place} by {}", join_names(&names), were(names.len()), actor(first))
        }
        "system_remove_from_channel" | "system_remove_from_team" => {
            for p in &posts {
                push(name_of(p.prop_str("removedUsername"), p.prop_str("removedUserId").unwrap_or("")));
            }
            let place = if first.kind == "system_remove_from_channel" { "channel" } else { "team" };
            format!("{} {} removed from the {place}", join_names(&names), were(names.len()))
        }
        _ => super::markdown_view::plain_preview(&first.message, 400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustymatter_store::{PostEntry, ServerInfo};

    fn state_with(posts: Vec<Post>) -> (ServerState, Vec<Id>) {
        let mut state = ServerState::new(ServerInfo::default());
        state.me = "me".into();
        let order = posts.iter().map(|p| p.id.clone()).collect();
        for p in posts {
            state.posts.insert(p.id.clone(), PostEntry::sent(p));
        }
        (state, order)
    }

    fn post(id: &str, user: &str, at: i64) -> Post {
        Post { id: id.into(), user_id: user.into(), create_at: at, message: id.into(), ..Default::default() }
    }

    const T: i64 = 1_797_343_351_000;

    fn input<'a>(order: &'a [Id]) -> RowsInput<'a> {
        RowsInput { order, loaded: true, has_older: false, has_newer: false, new_from: None, thread_root: None, hide_replies: false }
    }

    #[test]
    fn groups_consecutive_posts_and_separates_days() {
        let (state, order) = state_with(vec![
            post("a", "u1", T),
            post("b", "u1", T + 60_000),
            post("c", "u2", T + 120_000),
            post("d", "u2", T + 120_000 + GROUP_WINDOW_MS),
            post("e", "u2", T + 3 * 86_400_000),
        ]);
        let rows = build_rows(&state, &input(&order));
        assert_eq!(rows[0], Row::Intro);
        assert!(matches!(rows[1], Row::Date { .. }));
        assert_eq!(rows[2], Row::Post { id: "a".into(), grouped: false, reference: false });
        assert_eq!(rows[3], Row::Post { id: "b".into(), grouped: true, reference: false });
        assert_eq!(rows[4], Row::Post { id: "c".into(), grouped: false, reference: false });
        assert_eq!(rows[5], Row::Post { id: "d".into(), grouped: false, reference: false });
        assert!(matches!(rows[6], Row::Date { .. }));
        assert_eq!(rows[7], Row::Post { id: "e".into(), grouped: false, reference: false });
    }

    #[test]
    fn divider_goes_before_first_foreign_post_after_marker() {
        let (state, order) = state_with(vec![post("a", "u1", T), post("b", "me", T + 1000), post("c", "u1", T + 2000)]);
        let mut inp = input(&order);
        inp.new_from = Some(T);
        let rows = build_rows(&state, &inp);
        let at = rows.iter().position(|r| *r == Row::NewMessages).unwrap();
        assert_eq!(rows[at + 1].post_id(), Some("c"));
        // The divider breaks grouping.
        assert_eq!(rows[at + 1], Row::Post { id: "c".into(), grouped: false, reference: false });
    }

    #[test]
    fn divider_skips_system_lines_and_follows_the_date() {
        let mut join = post("j", "u2", T - 86_400_000);
        join.kind = "system_join_channel".into();
        let (state, order) = state_with(vec![join, post("a", "u1", T)]);
        let mut inp = input(&order);
        inp.new_from = Some(0);
        let rows = build_rows(&state, &inp);
        let at = rows.iter().position(|r| *r == Row::NewMessages).unwrap();
        assert!(matches!(rows[at - 1], Row::Date { .. }), "{rows:?}");
        assert_eq!(rows[at + 1].post_id(), Some("a"));
    }

    #[test]
    fn thread_dates_only_when_it_spans_days() {
        let mut reply = post("r", "u1", T + 1000);
        reply.root_id = "root".into();
        let (state, order) = state_with(vec![post("root", "u1", T), reply.clone()]);
        let mut inp = input(&order);
        inp.thread_root = Some("root");
        let rows = build_rows(&state, &inp);
        assert!(!rows.iter().any(|r| matches!(r, Row::Date { .. })), "{rows:?}");

        reply.create_at = T + 86_400_000;
        let (state, order) = state_with(vec![post("root", "u1", T), reply]);
        let mut inp = input(&order);
        inp.thread_root = Some("root");
        let rows = build_rows(&state, &inp);
        assert!(matches!(rows[0], Row::Date { .. }), "{rows:?}");
        assert_eq!(rows.iter().filter(|r| matches!(r, Row::Date { .. })).count(), 2, "{rows:?}");
    }

    #[test]
    fn message_being_encrypted_joins_the_encrypted_group() {
        let mut sealed = post("a", "u1", T);
        sealed.props.insert(mm_api::models::E2EE_PROP.into(), serde_json::Value::String("{}".into()));
        let (mut state, order) = state_with(vec![sealed, post("b", "u1", T + 1000)]);
        let pending = state.posts.get_mut("b").unwrap();
        pending.unsealed = true;
        pending.revealed = Some(rustymatter_store::Revealed::Text {
            text: "hi".into(),
            files: Vec::new(),
            verified: rustymatter_store::Trust::Verified,
        });
        let rows = build_rows(&state, &input(&order));
        assert_eq!(rows[3], Row::Post { id: "b".into(), grouped: true, reference: false });
    }

    #[test]
    fn plain_after_encrypted_starts_a_new_group() {
        let mut sealed = post("a", "u1", T);
        sealed.props.insert(mm_api::models::E2EE_PROP.into(), serde_json::Value::String("{}".into()));
        let (state, order) = state_with(vec![sealed, post("b", "u1", T + 1000), post("c", "u1", T + 2000)]);
        let rows = build_rows(&state, &input(&order));
        assert_eq!(rows[3], Row::Post { id: "b".into(), grouped: false, reference: false });
        assert_eq!(rows[4], Row::Post { id: "c".into(), grouped: true, reference: false });
    }

    #[test]
    fn replies_get_a_reference_unless_hidden() {
        let mut reply = post("b", "u2", T + 1000);
        reply.root_id = "a".into();
        let (state, order) = state_with(vec![post("a", "u1", T), reply]);
        let rows = build_rows(&state, &input(&order));
        assert_eq!(rows[3], Row::Post { id: "b".into(), grouped: false, reference: true });
        let mut inp = input(&order);
        inp.hide_replies = true;
        assert_eq!(build_rows(&state, &inp).len(), 3);
    }

    #[test]
    fn thread_rows_have_a_replies_header() {
        let mut r1 = post("b", "u2", T + 1000);
        r1.root_id = "a".into();
        let mut r2 = post("c", "u2", T + 2000);
        r2.root_id = "a".into();
        let (state, order) = state_with(vec![post("a", "u2", T), r1, r2]);
        let mut inp = input(&order);
        inp.thread_root = Some("a");
        let rows = build_rows(&state, &inp);
        assert_eq!(rows[0], Row::Post { id: "a".into(), grouped: false, reference: false });
        assert_eq!(rows[1], Row::RepliesHeader(2));
        assert_eq!(rows.last().unwrap(), &Row::Post { id: "c".into(), grouped: true, reference: false });
    }

    #[test]
    fn combines_join_messages() {
        let mut posts = Vec::new();
        for (i, name) in ["anna", "bob", "cleo", "dan"].iter().enumerate() {
            let mut p = post(&format!("s{i}"), name, T + i as i64);
            p.kind = "system_join_channel".into();
            p.props.insert("username".into(), (*name).into());
            posts.push(p);
        }
        let (state, order) = state_with(posts);
        let rows = build_rows(&state, &input(&order));
        let Row::System { ids } = &rows[2] else { panic!("{rows:?}") };
        assert_eq!(ids.len(), 4);
        assert_eq!(system_text(&state, ids), "@anna, @bob and 2 others joined the channel");
    }

    #[test]
    fn diff_finds_minimal_splice() {
        let a = vec![Row::Intro, Row::NewMessages, Row::LoadingNewer];
        assert_eq!(diff(&a, &a), None);
        let mut b = a.clone();
        b.insert(1, Row::LoadingOlder);
        assert_eq!(diff(&a, &b), Some((1, 0, 1)));
        assert_eq!(diff(&b, &a), Some((1, 1, 0)));
        let c = vec![Row::Intro, Row::Unloaded, Row::LoadingNewer];
        assert_eq!(diff(&a, &c), Some((1, 1, 1)));
        assert_eq!(diff(&[], &a), Some((0, 0, 3)));
    }

    #[test]
    fn names() {
        let n = |v: &[&str]| join_names(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(n(&["A"]), "A");
        assert_eq!(n(&["A", "B"]), "A and B");
        assert_eq!(n(&["A", "B", "C"]), "A, B and C");
        assert_eq!(n(&["A", "B", "C", "D", "E"]), "A, B and 3 others");
    }
}
