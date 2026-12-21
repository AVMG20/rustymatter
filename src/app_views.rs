//! Glue between the shell and the views owned by other agents (DESIGN.md §3.4).
//! Every function builds a view, wires its events to the shell and returns it type-erased.
use crate::app::{PanelKind, Shell};
use crate::conversation::{ConversationEvent, ConversationView, ThreadPanel};
use crate::drafts_view::{DraftsEvent, DraftsView};
use crate::login::{LoginEvent, LoginView};
use crate::search::{SearchEvent, SearchPanel, SearchScope, SearchSource};
use crate::session::{Session, Sessions};
use crate::settings::SettingsView;
use crate::threads_view::ThreadsView;
use gpui::*;

/// What every conversation-like view can ask the shell to do.
fn on_conversation(this: &mut Shell, ev: &ConversationEvent, window: &mut Window, cx: &mut Context<Shell>) {
    match ev.clone() {
        ConversationEvent::OpenThread(root) => this.open_thread(&root, window, cx),
        ConversationEvent::OpenChannel(id) => this.open_channel(&id, window, cx),
        ConversationEvent::OpenUser(id) => this.open_user(&id, window, cx),
        ConversationEvent::OpenProfile(id) => this.open_profile(&id, false, window, cx),
        ConversationEvent::OpenPermalink { channel_id, post_id } => this.open_post(&channel_id, &post_id, window, cx),
        ConversationEvent::CloseThread => this.close_panel(window, cx),
        ConversationEvent::CompareKeys(user) => {
            if let Some(session) = this.active_session() {
                crate::e2ee::open_compare_keys(&session, &user, window, cx);
            }
        }
        ConversationEvent::Search(terms) => this.open_search(&terms, window, cx),
        // Views other than the channel conversation have nothing to fall back to.
        ConversationEvent::Escape => {
            this.escape_panel(window, cx);
        }
    }
}

pub fn conversation(
    _: &mut Shell,
    session: &Entity<Session>,
    channel_id: &str,
    subs: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> (AnyView, Option<FocusHandle>) {
    let view = cx.new(|cx| ConversationView::new(session.clone(), channel_id.to_string(), window, cx));
    subs.push(cx.subscribe_in(&view, window, |this, view, ev: &ConversationEvent, window, cx| match ev {
        // Esc order: switcher → overlay → right panel → mark read (DESIGN.md §5.13).
        ConversationEvent::Escape => {
            if !this.escape_panel(window, cx) {
                view.update(cx, |v, cx| v.mark_read_and_jump(cx));
            }
        }
        ev => on_conversation(this, ev, window, cx),
    }));
    let focus = view.read(cx).composer_focus(cx);
    (view.into(), Some(focus))
}

pub fn scroll_to_post(view: &AnyView, post_id: &str, cx: &mut Context<Shell>) {
    if let Ok(view) = view.clone().downcast::<ConversationView>() {
        view.update(cx, |v, cx| v.scroll_to_post(post_id, true, cx));
    }
}

pub fn thread(_: &mut Shell, session: &Entity<Session>, root_id: &str, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Shell>) -> AnyView {
    let view = cx.new(|cx| ThreadPanel::new(session.clone(), root_id.to_string(), window, cx));
    subs.push(cx.subscribe_in(&view, window, |this, _, ev: &ConversationEvent, window, cx| on_conversation(this, ev, window, cx)));
    view.into()
}

pub fn threads(_: &mut Shell, session: &Entity<Session>, team_id: &str, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Shell>) -> AnyView {
    let view = cx.new(|cx| ThreadsView::new(session.clone(), team_id.to_string(), window, cx));
    subs.push(cx.subscribe_in(&view, window, |this, _, ev: &ConversationEvent, window, cx| match ev {
        // The threads view shows threads in its own embedded panel; closing it must not close the shell panel.
        ConversationEvent::CloseThread => {}
        ev => on_conversation(this, ev, window, cx),
    }));
    view.into()
}

pub fn drafts(_: &mut Shell, session: &Entity<Session>, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Shell>) -> AnyView {
    let view = cx.new(|cx| DraftsView::new(session.clone(), window, cx));
    subs.push(cx.subscribe_in(&view, window, |this, _, ev: &DraftsEvent, window, cx| match ev.clone() {
        DraftsEvent::Open { channel_id, root_id } => {
            this.open_channel(&channel_id, window, cx);
            if !root_id.is_empty() {
                this.open_thread(&root_id, window, cx);
            }
        }
    }));
    view.into()
}

pub fn search(
    shell: &mut Shell,
    session: &Entity<Session>,
    kind: PanelKind,
    channel: Option<&str>,
    subs: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> AnyView {
    let team_scope = match shell.team() {
        Some(t) => SearchScope::Team(t),
        None => SearchScope::All,
    };
    let ch = channel.map(str::to_string);
    let (scope, source) = match (kind, &ch) {
        (PanelKind::SearchChannel, Some(id)) => (SearchScope::Channel(id.clone()), SearchSource::Messages),
        (PanelKind::Mentions, _) => (team_scope, SearchSource::Mentions),
        (PanelKind::Saved, _) => (team_scope, SearchSource::Saved),
        (PanelKind::Pinned, Some(id)) => (SearchScope::Channel(id.clone()), SearchSource::Pinned),
        (PanelKind::Files, Some(id)) => (SearchScope::Channel(id.clone()), SearchSource::ChannelFiles),
        _ => (team_scope, SearchSource::Messages),
    };
    let view = cx.new(|cx| SearchPanel::with_source(session.clone(), scope, source, ch, window, cx));
    // Typing right after ⌘⇧F / the search button must go into the search field, not the composer.
    view.read(cx).focus_handle(cx).focus(window, cx);
    subs.push(cx.subscribe_in(&view, window, |this, _, ev: &SearchEvent, window, cx| match ev.clone() {
        SearchEvent::Open { channel_id, post_id } => this.open_post(&channel_id, &post_id, window, cx),
        SearchEvent::Reveal { channel_id, post_id } => this.reveal_post(&channel_id, &post_id, window, cx),
        SearchEvent::Close => this.close_panel(window, cx),
    }));
    view.into()
}

/// Puts `terms` into an open search panel.
/// Puts the cursor in an open search panel's field with its text selected (⌘F again).
pub fn focus_search(view: &AnyView, window: &mut Window, cx: &mut Context<Shell>) {
    if let Ok(view) = view.clone().downcast::<SearchPanel>() {
        view.update(cx, |v, cx| v.focus_field(window, cx));
    }
}

pub fn set_search_query(view: &AnyView, terms: &str, window: &mut Window, cx: &mut Context<Shell>) {
    if let Ok(view) = view.clone().downcast::<SearchPanel>() {
        view.update(cx, |v, cx| v.set_query(terms, window, cx));
    }
}

pub fn login(_: &mut Shell, server: Option<&str>, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Shell>) -> AnyView {
    let view = cx.new(|cx| match server {
        Some(url) => LoginView::for_server(url, window, cx),
        None => LoginView::new(window, cx),
    });
    subs.push(cx.subscribe_in(&view, window, |this, _, ev: &LoginEvent, window, cx| match ev {
        LoginEvent::Connected(session) => {
            let ix = cx.try_global::<Sessions>().and_then(|s| s.list.iter().position(|e| e == session));
            this.finish_login(ix, window, cx);
        }
        LoginEvent::Cancelled => this.close_overlay(window, cx),
    }));
    view.into()
}

pub fn settings(_: &mut Shell, _: &mut Vec<Subscription>, page: Option<&str>, window: &mut Window, cx: &mut Context<Shell>) -> AnyView {
    let view = cx.new(|cx| SettingsView::new(window, cx));
    if let Some(page) = page {
        view.update(cx, |v, cx| v.show(page, cx));
    }
    view.into()
}

/// `open_channel` of the shell as the callback the dialogs take.
pub fn open_channel_cb(cx: &mut Context<Shell>) -> crate::dialogs::OpenChannel {
    let shell = cx.entity().downgrade();
    std::rc::Rc::new(move |id: &str, window: &mut Window, cx: &mut App| {
        shell.update(cx, |s, cx| s.open_channel(id, window, cx)).ok();
    })
}

pub fn compare_keys(session: &Entity<Session>, user_id: &str, window: &mut Window, cx: &mut Context<Shell>) {
    crate::e2ee::open_compare_keys(session, user_id, window, cx);
}
