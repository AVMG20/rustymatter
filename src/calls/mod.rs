//! Voice calls (Mattermost Calls plugin): the calls of every server, the one I'm in, and ringing
//! for incoming ones. The connection and the audio are in `crates/calls`; views read [`Calls`] and
//! observe it. See `crates/calls/README.md`.

mod bar;
mod card;
mod state;

pub use bar::{CallBar, IncomingCalls, OpenCall};
pub use card::CallCard;

use crate::session::{ChannelType, Id, Presence, Session, SessionEvent, Sessions, now_ms};
use crate::settings;
use crate::ui::toast_error;
use gpui::*;
use mm_api::calls::{Call, CallEvent, CallsConfig, ChannelCalls};
use rustymatter_calls::{CallConfig, CallHandle, CallUpdate, Cue, Ring, Ringer};
use state::ServerCalls;
use std::collections::HashMap;
use std::time::Duration;

/// How long an incoming call rings and stays on screen.
const RING_FOR: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Connected,
    Reconnecting,
}

/// The call I'm in.
pub struct Active {
    pub session: Entity<Session>,
    pub channel_id: Id,
    /// My own entry among the call's sessions; empty until the server accepted me.
    pub session_id: Id,
    pub phase: Phase,
    /// What I asked for; the server's view of it follows.
    pub muted: bool,
    /// I called and nobody has answered yet: the tone I hear meanwhile.
    ringback: Option<Ringback>,
    handle: CallHandle,
    _updates: Task<()>,
}

/// Waiting for an answer; the sound is missing in silent test runs.
struct Ringback(#[allow(dead_code)] Option<Ringer>);

impl Active {
    fn is_in(&self, session: &Entity<Session>, channel_id: &str) -> bool {
        self.channel_id == channel_id && self.session == *session
    }
}

/// A call that rings here.
pub struct Incoming {
    pub session: Entity<Session>,
    pub channel_id: Id,
    pub caller_id: Id,
    call_id: Id,
    _timeout: Task<()>,
}

#[derive(Default)]
pub struct Calls {
    /// By server id.
    servers: HashMap<String, ServerCalls>,
    active: Option<Active>,
    incoming: Vec<Incoming>,
    ringer: Option<Ringer>,
    subs: HashMap<EntityId, Subscription>,
}

struct CallsGlobal(Entity<Calls>);
impl Global for CallsGlobal {}

/// Call after `session::init` and `settings::init`.
pub fn init(cx: &mut App) {
    let calls = cx.new(|cx| {
        cx.observe_global::<Sessions>(Calls::sync_sessions).detach();
        cx.observe_global::<settings::AppSettings>(|this: &mut Calls, cx| {
            if let Some(active) = &this.active {
                let s = settings::settings(cx);
                active.handle.set_devices(s.call_input, s.call_output);
            }
        })
        .detach();
        cx.on_app_quit(|this: &mut Calls, cx| {
            // Dropping the handle leaves the call; give the message a moment to get out.
            let left = this.active.take().map(|a| a.handle.updates());
            let timer = cx.background_executor().timer(Duration::from_millis(80));
            async move {
                if left.is_some() {
                    timer.await;
                }
            }
        })
        .detach();
        let mut this = Calls::default();
        this.sync_sessions(cx);
        this
    });
    cx.set_global(CallsGlobal(calls));
}

/// `None` in demo windows and tests, which don't call [`init`].
pub fn calls(cx: &App) -> Option<Entity<Calls>> {
    cx.try_global::<CallsGlobal>().map(|g| g.0.clone())
}

/// Development builds: `RUSTYMATTER_CALL_TONE=440` sends this tone instead of using the microphone
/// and speakers, so UI tests stay silent.
fn test_tone() -> Option<f32> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("RUSTYMATTER_CALL_TONE").ok()?.parse().ok()
}

/// Hung up, not answered, or cut off: without a sound that goes unnoticed.
fn play_ended(cx: &App) {
    if test_tone().is_none() {
        Cue::Ended.play(settings::settings(cx).call_output);
    }
}

fn server_id(session: &Entity<Session>, cx: &App) -> String {
    session.read(cx).state.server.id.clone()
}

impl Calls {
    // ---- what views read -----------------------------------------------------------------------

    pub fn active(&self) -> Option<&Active> {
        self.active.as_ref()
    }

    pub fn incoming(&self) -> &[Incoming] {
        &self.incoming
    }

    /// The ongoing call of a channel.
    pub fn call(&self, session: &Entity<Session>, channel_id: &str, cx: &App) -> Option<&Call> {
        self.servers.get(&session.read(cx).state.server.id)?.call(channel_id)
    }

    pub fn can_start(&self, session: &Entity<Session>, channel_id: &str, cx: &App) -> bool {
        let st = &session.read(cx).state;
        let Some(ch) = st.channels.get(channel_id).filter(|c| c.delete_at == 0) else { return false };
        // Talking to myself or to a bot is no use.
        let peer = st.dm_peer_id(channel_id);
        if ch.kind == ChannelType::Direct && peer.is_none_or(|p| p == st.me || st.user(p).is_some_and(|u| u.is_bot)) {
            return false;
        }
        let admin = st.user(&st.me).is_some_and(|u| u.is_system_admin());
        self.servers.get(&st.server.id).is_some_and(|s| s.can_start(channel_id, ch.kind == ChannelType::Direct, admin))
    }

    pub fn is_active(&self, session: &Entity<Session>, channel_id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.is_in(session, channel_id))
    }

    // ---- actions -------------------------------------------------------------------------------

    /// Joins the channel's call, or starts one. Leaves the call I'm in.
    pub fn join(&mut self, session: &Entity<Session>, channel_id: &str, cx: &mut Context<Self>) {
        self.connect(session, channel_id, String::new(), cx);
    }

    fn connect(&mut self, session: &Entity<Session>, channel_id: &str, expected_post_id: String, cx: &mut Context<Self>) {
        if self.is_active(session, channel_id) {
            return;
        }
        self.leave(cx);
        self.stop_ringing(|i| i.session == *session && i.channel_id == channel_id, cx);
        let client = session.read(cx).client();
        let Some(token) = client.token().cloned() else { return };
        let app = settings::settings(cx);
        let ice_servers = self
            .servers
            .get(&server_id(session, cx))
            .and_then(|s| s.config.as_ref())
            .map(|c| c.ice_servers.iter().flat_map(|s| s.urls.clone()).collect())
            .unwrap_or_default();
        let config = CallConfig {
            server_url: client.base_url().to_string(),
            token,
            channel_id: channel_id.to_string(),
            expected_post_id,
            ice_servers,
            input: app.call_input,
            output: app.call_output,
            test_tone: test_tone(),
        };
        let starting = self.call(session, channel_id, cx).is_none();
        let speakers = config.output.clone();
        let handle = match rustymatter_calls::join(config) {
            Ok(h) => h,
            Err(e) => return toast_error(format!("Can't start the call: {e}"), cx),
        };
        // In a private conversation people pick up to talk; walking into a channel's call with an
        // open microphone would surprise everybody.
        let private = session.read(cx).state.channels.get(channel_id).is_some_and(|c| c.kind.is_dm_or_gm());
        if private {
            handle.set_muted(false);
        }
        let updates = handle.updates();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(u) = updates.recv().await {
                if this.update(cx, |this, cx| this.on_update(u, cx)).is_err() {
                    break;
                }
            }
        });
        self.active = Some(Active {
            session: session.clone(),
            channel_id: channel_id.to_string(),
            session_id: Id::new(),
            phase: Phase::Connecting,
            muted: !private,
            // From the first moment: connecting takes a second, and silence feels broken.
            ringback: (private && starting).then(|| Ringback(test_tone().is_none().then(|| Ringer::start(Ring::Outgoing, speakers)))),
            handle,
            _updates: task,
        });
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.active.take().is_some() {
            play_ended(cx);
            cx.notify();
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = &mut self.active {
            a.muted = !a.muted;
            a.handle.set_muted(a.muted);
            cx.notify();
        }
    }

    pub fn accept(&mut self, session: &Entity<Session>, channel_id: &str, cx: &mut Context<Self>) {
        let post = self.call(session, channel_id, cx).map(|c| c.post_id.clone()).unwrap_or_default();
        self.connect(session, channel_id, post, cx);
    }

    pub fn decline(&mut self, session: &Entity<Session>, channel_id: &str, cx: &mut Context<Self>) {
        self.stop_ringing(|i| i.session == *session && i.channel_id == channel_id, cx);
        let (client, channel_id) = (session.read(cx).client(), channel_id.to_string());
        let direct = session.read(cx).state.channels.get(&channel_id).is_some_and(|c| c.kind == ChannelType::Direct);
        cx.background_spawn(async move {
            let mut result = if direct { client.decline_call(&channel_id) } else { client.dismiss_call(&channel_id) };
            if direct && result.as_ref().is_err_and(|e| e.is_not_found()) {
                result = client.dismiss_call(&channel_id);
            }
            if let Err(e) = result {
                log::info!("declining a call: {e}");
            }
        })
        .detach();
    }

    // ---- events --------------------------------------------------------------------------------

    fn on_update(&mut self, u: CallUpdate, cx: &mut Context<Self>) {
        let Some(a) = &mut self.active else { return };
        match u {
            CallUpdate::Joined { session_id } => a.session_id = session_id,
            CallUpdate::Connected => {
                if a.phase == Phase::Connecting && a.ringback.is_none() {
                    a.handle.play(Cue::Joined);
                }
                a.phase = Phase::Connected;
            }
            CallUpdate::Reconnecting => a.phase = Phase::Reconnecting,
            CallUpdate::Muted(muted) => a.muted = muted,
            CallUpdate::Problem(text) => toast_error(text, cx),
            CallUpdate::Ended { error } => {
                self.active = None;
                play_ended(cx);
                if let Some(e) = error {
                    toast_error(e, cx);
                }
            }
            CallUpdate::Heard(_) => {}
        }
        cx.notify();
    }

    fn sync_sessions(&mut self, cx: &mut Context<Self>) {
        let list = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
        self.subs.retain(|id, _| list.iter().any(|s| s.entity_id() == *id));
        let ids: Vec<String> = list.iter().map(|s| server_id(s, cx)).collect();
        self.servers.retain(|id, _| ids.contains(id));
        if self.active.as_ref().is_some_and(|a| !list.contains(&a.session)) {
            self.leave(cx);
        }
        self.stop_ringing(|i| !list.contains(&i.session), cx);
        for session in list {
            if let std::collections::hash_map::Entry::Vacant(e) = self.subs.entry(session.entity_id()) {
                e.insert(cx.subscribe(&session, |this, session, ev: &SessionEvent, cx| match ev {
                    SessionEvent::Synced => this.refresh(session, cx),
                    SessionEvent::Call(ev) => this.on_event(&session, ev, cx),
                    SessionEvent::AuthExpired if this.active.as_ref().is_some_and(|a| a.session == session) => this.leave(cx),
                    _ => {}
                }));
            }
        }
    }

    /// Fetches the server's calls. Events that come in meanwhile may be newer than the answer, so
    /// then it asks again.
    fn refresh(&mut self, session: Entity<Session>, cx: &mut Context<Self>) {
        let (client, id) = (session.read(cx).client(), server_id(&session, cx));
        cx.spawn(async move |this, cx| {
            for _ in 0..4 {
                let Ok(before) = this.update(cx, |this, _| this.servers.get(&id).map_or(0, |s| s.revision)) else { return };
                let client = client.clone();
                let fetched = cx
                    .background_spawn(async move { Ok::<_, mm_api::ApiError>((client.calls_config()?, client.calls_channels()?)) })
                    .await;
                let done = this.update(cx, |this, cx| match fetched {
                    Ok(_) if this.servers.get(&id).map_or(0, |s| s.revision) != before => false,
                    Ok((config, channels)) => {
                        this.loaded(&session, config, channels, cx);
                        true
                    }
                    Err(e) => {
                        if e.is_not_found() && this.servers.remove(&id).is_some() {
                            cx.notify();
                        }
                        log::info!("no calls on this server: {e}");
                        true
                    }
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn loaded(&mut self, session: &Entity<Session>, config: CallsConfig, channels: Vec<ChannelCalls>, cx: &mut Context<Self>) {
        let server = self.servers.entry(server_id(session, cx)).or_default();
        server.load(config, channels);
        let users: Vec<Id> = server.calls().flat_map(|(_, c)| c.sessions.iter().map(|s| s.user_id.clone())).collect();
        let ongoing: Vec<Id> = server.calls().map(|(id, _)| id.clone()).collect();
        self.check_answered(cx);
        session.update(cx, |s, cx| s.ensure_users(&users, cx));
        // A call may have ended, or started ringing, while this computer was away.
        self.stop_ringing(|i| i.session == *session && !ongoing.contains(&i.channel_id), cx);
        for channel_id in ongoing {
            // Not hours later: the caller has given up.
            let recent = self.call(session, &channel_id, cx).is_some_and(|c| now_ms() - c.start_at < RING_FOR.as_millis() as i64);
            if recent {
                self.ring(session, &channel_id, cx);
            }
        }
        cx.notify();
    }

    fn on_event(&mut self, session: &Entity<Session>, ev: &CallEvent, cx: &mut Context<Self>) {
        let me = session.read(cx).state.me.clone();
        log::debug!("{ev:?}");
        self.servers.entry(server_id(session, cx)).or_default().apply(ev, &me);
        self.check_answered(cx);
        match ev {
            CallEvent::Started { channel_id, .. } => self.ring(session, channel_id, cx),
            CallEvent::Joined { channel_id, user_id, session_id } => {
                session.update(cx, |s, cx| s.ensure_users(std::slice::from_ref(user_id), cx));
                if *user_id == me {
                    // Answered here or on another device.
                    self.stop_ringing(|i| i.session == *session && i.channel_id == *channel_id, cx);
                } else if let Some(a) = self.active.as_ref().filter(|a| a.is_in(session, channel_id) && a.session_id != *session_id) {
                    a.handle.play(Cue::Joined);
                }
            }
            CallEvent::Left { channel_id, session_id, .. } => {
                if let Some(a) = self.active.as_ref().filter(|a| a.is_in(session, channel_id) && a.session_id != *session_id) {
                    a.handle.play(Cue::Left);
                }
                if self.call(session, channel_id, cx).is_none() {
                    self.stop_ringing(|i| i.session == *session && i.channel_id == *channel_id, cx);
                }
            }
            CallEvent::Ended { channel_id } => self.stop_ringing(|i| i.session == *session && i.channel_id == *channel_id, cx),
            CallEvent::Dismissed { call_id, user_id } if *user_id == me => self.stop_ringing(|i| i.call_id == *call_id, cx),
            _ => {}
        }
        cx.notify();
    }

    // ---- ringing -------------------------------------------------------------------------------

    /// Ends the tone I hear while calling once somebody else is in the call. It doesn't come back
    /// when they leave.
    fn check_answered(&mut self, cx: &App) {
        let Some(a) = self.active.as_ref().filter(|a| a.ringback.is_some()) else { return };
        let me = &a.session.read(cx).state.me;
        let answered = self.call(&a.session, &a.channel_id, cx).is_some_and(|c| c.sessions.iter().any(|s| s.user_id != *me));
        if let Some(a) = self.active.as_mut().filter(|_| answered) {
            log::debug!("answered");
            a.ringback = None;
        }
    }

    /// Rings for a channel's call, if it is one that should. The server's own "enable ringing"
    /// setting is off by default and only meant for Mattermost's apps: being called without hearing
    /// it is no use, so it doesn't count here.
    fn ring(&mut self, session: &Entity<Session>, channel_id: &str, cx: &mut Context<Self>) {
        let st = &session.read(cx).state;
        let Some(server) = self.servers.get(&st.server.id) else { return };
        let Some(call) = server.call(channel_id) else { return };
        let rings = st.channels.get(channel_id).is_some_and(|c| c.kind.is_dm_or_gm())
            && call.owner_id != st.me
            && !call.sessions.iter().any(|s| s.user_id == st.me)
            && !call.dismissed_notification.contains_key(&st.me)
            && !st.is_muted(channel_id)
            && st.presence(&st.me) != Presence::Dnd
            && !self.incoming.iter().any(|i| i.call_id == call.id);
        if !rings {
            return;
        }
        let (call_id, caller_id) = (call.id.clone(), call.owner_id.clone());
        let timeout = cx.spawn({
            let call_id = call_id.clone();
            async move |this, cx| {
                cx.background_executor().timer(RING_FOR).await;
                this.update(cx, |this, cx| this.stop_ringing(|i| i.call_id == call_id, cx)).ok();
            }
        });
        session.update(cx, |s, cx| s.ensure_users(std::slice::from_ref(&caller_id), cx));
        self.incoming.push(Incoming { session: session.clone(), channel_id: channel_id.to_string(), caller_id, call_id, _timeout: timeout });
        // While I'm talking, seeing it is enough.
        if self.active.is_none() && self.ringer.is_none() && test_tone().is_none() {
            self.ringer = Some(Ringer::start(Ring::Incoming, settings::settings(cx).call_output));
        }
        cx.notify();
    }

    fn stop_ringing(&mut self, which: impl Fn(&Incoming) -> bool, cx: &mut Context<Self>) {
        let before = self.incoming.len();
        self.incoming.retain(|i| !which(i));
        if self.incoming.is_empty() || self.active.is_some() {
            self.ringer = None;
        }
        if self.incoming.len() != before {
            cx.notify();
        }
    }
}
