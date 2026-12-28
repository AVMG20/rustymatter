//! Which channels have an ongoing call and who is in it, for one server. Pure data, no GPUI.

use crate::session::Id;
use mm_api::calls::{Call, CallEvent, CallSession, CallsConfig, ChannelCalls};
use std::collections::HashMap;

#[derive(Default)]
pub struct ServerCalls {
    /// `None` = the server has no Calls plugin (or that isn't known yet).
    pub config: Option<CallsConfig>,
    /// Channels with calls turned on or off explicitly.
    enabled: HashMap<Id, bool>,
    calls: HashMap<Id, Call>,
    /// Counts events, to notice that a fetched state may be older than what they said.
    pub revision: u64,
}

impl ServerCalls {
    pub fn call(&self, channel_id: &str) -> Option<&Call> {
        self.calls.get(channel_id)
    }

    pub fn calls(&self) -> impl Iterator<Item = (&Id, &Call)> {
        self.calls.iter()
    }

    /// Whether I can start a call there. Joining an ongoing one is always possible.
    pub fn can_start(&self, channel_id: &str, direct: bool, admin: bool) -> bool {
        let Some(config) = &self.config else { return false };
        (direct || config.group_calls) && self.enabled.get(channel_id).copied().unwrap_or(config.default_enabled || admin)
    }

    /// Replaces everything with what the server says.
    pub fn load(&mut self, config: CallsConfig, channels: Vec<ChannelCalls>) {
        self.config = Some(config);
        self.enabled = channels.iter().filter_map(|c| Some((c.channel_id.clone(), c.enabled?))).collect();
        let before = std::mem::take(&mut self.calls);
        for c in channels {
            let Some(mut call) = c.call.filter(|c| !c.id.is_empty()) else { continue };
            if let Some(old) = before.get(&c.channel_id) {
                keep_speaking(old, &mut call);
            }
            self.calls.insert(c.channel_id, call);
        }
    }

    pub fn apply(&mut self, ev: &CallEvent, me: &str) {
        self.revision += 1;
        match ev {
            // Joins of the same call may have been seen first.
            CallEvent::Started { channel_id, call } => {
                let mut call = call.clone();
                if let Some(old) = self.calls.remove(channel_id).filter(|c| c.id.is_empty() || c.id == call.id) {
                    call.sessions = old.sessions;
                }
                self.calls.insert(channel_id.clone(), call);
            }
            CallEvent::State { channel_id, call } => {
                let mut call = call.clone();
                if let Some(old) = self.calls.get(channel_id) {
                    keep_speaking(old, &mut call);
                }
                self.calls.insert(channel_id.clone(), call);
            }
            CallEvent::Ended { channel_id } => {
                self.calls.remove(channel_id);
            }
            CallEvent::Joined { channel_id, user_id, session_id } => {
                let sessions = &mut self.calls.entry(channel_id.clone()).or_default().sessions;
                if !sessions.iter().any(|s| s.session_id == *session_id) {
                    sessions.push(CallSession { session_id: session_id.clone(), user_id: user_id.clone(), ..Default::default() });
                }
            }
            CallEvent::Left { channel_id, session_id, .. } => {
                if let Some(call) = self.calls.get_mut(channel_id) {
                    call.sessions.retain(|s| s.session_id != *session_id);
                    // The last one out ends the call; the server's "ended" event isn't guaranteed.
                    if call.sessions.is_empty() {
                        self.calls.remove(channel_id);
                    }
                }
            }
            CallEvent::Muted { channel_id, session_id, muted } => {
                if let Some(s) = self.session(channel_id, session_id) {
                    s.unmuted = !muted;
                    s.speaking &= !muted;
                }
            }
            CallEvent::Speaking { channel_id, session_id, speaking } => {
                if let Some(s) = self.session(channel_id, session_id) {
                    s.speaking = *speaking;
                }
            }
            CallEvent::HostChanged { channel_id, host_id } => {
                if let Some(call) = self.calls.get_mut(channel_id) {
                    call.host_id = host_id.clone();
                }
            }
            CallEvent::Dismissed { call_id, user_id } if user_id == me => {
                if let Some(call) = self.calls.values_mut().find(|c| c.id == *call_id) {
                    call.dismissed_notification.insert(me.to_string(), true);
                }
            }
            CallEvent::ChannelEnabled { channel_id, enabled } => {
                self.enabled.insert(channel_id.clone(), *enabled);
            }
            _ => {}
        }
    }

    fn session(&mut self, channel_id: &str, session_id: &str) -> Option<&mut CallSession> {
        self.calls.get_mut(channel_id)?.sessions.iter_mut().find(|s| s.session_id == session_id)
    }
}

/// The server's state doesn't say who is speaking.
fn keep_speaking(old: &Call, new: &mut Call) {
    for s in &mut new.sessions {
        s.speaking = s.unmuted && old.sessions.iter().any(|o| o.session_id == s.session_id && o.speaking);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(s: &str) -> CallEvent {
        CallEvent::Joined { channel_id: "c".into(), user_id: format!("user-{s}"), session_id: s.into() }
    }
    fn left(s: &str) -> CallEvent {
        CallEvent::Left { channel_id: "c".into(), user_id: format!("user-{s}"), session_id: s.into() }
    }
    fn started() -> CallEvent {
        CallEvent::Started { channel_id: "c".into(), call: Call { id: "k".into(), ..Default::default() } }
    }

    #[test]
    fn a_call_from_start_to_end() {
        let mut st = ServerCalls::default();
        for ev in [started(), joined("a"), joined("b"), joined("b")] {
            st.apply(&ev, "me");
        }
        assert_eq!(st.call("c").unwrap().sessions.len(), 2);
        let (channel_id, session_id) = (Id::from("c"), Id::from("a"));
        st.apply(&CallEvent::Muted { channel_id: channel_id.clone(), session_id: session_id.clone(), muted: false }, "me");
        st.apply(&CallEvent::Speaking { channel_id: channel_id.clone(), session_id: session_id.clone(), speaking: true }, "me");
        assert!(st.call("c").unwrap().sessions[0].speaking);
        // A fresh state keeps who is speaking; muting ends it.
        let call = st.call("c").unwrap().clone();
        st.apply(&CallEvent::State { channel_id: channel_id.clone(), call }, "me");
        assert!(st.call("c").unwrap().sessions[0].speaking);
        st.apply(&CallEvent::Muted { channel_id, session_id, muted: true }, "me");
        assert!(!st.call("c").unwrap().sessions[0].speaking);
        st.apply(&left("a"), "me");
        assert!(st.call("c").is_some());
        st.apply(&left("b"), "me");
        assert!(st.call("c").is_none());
    }

    #[test]
    fn events_out_of_order() {
        let mut st = ServerCalls::default();
        st.apply(&joined("a"), "me");
        st.apply(&started(), "me");
        let call = st.call("c").unwrap();
        assert_eq!((call.id.as_str(), call.sessions.len()), ("k", 1));
        // Another call in the same channel starts empty.
        st.apply(&CallEvent::Started { channel_id: "c".into(), call: Call { id: "k2".into(), ..Default::default() } }, "me");
        assert!(st.call("c").unwrap().sessions.is_empty());
    }

    #[test]
    fn where_calls_can_start() {
        let mut st = ServerCalls::default();
        assert!(!st.can_start("c", true, true), "no plugin");
        let off = ChannelCalls { channel_id: "off".into(), enabled: Some(false), call: None };
        st.load(CallsConfig { default_enabled: true, ..Default::default() }, vec![off]);
        assert!(st.can_start("c", true, false) && !st.can_start("c", false, false), "direct messages only without a licence");
        assert!(!st.can_start("off", true, true));
        st.load(CallsConfig { default_enabled: false, group_calls: true, ..Default::default() }, vec![]);
        assert!(st.can_start("c", false, true) && !st.can_start("c", false, false), "test mode: admins only");
        st.apply(&CallEvent::ChannelEnabled { channel_id: "c".into(), enabled: true }, "me");
        assert!(st.can_start("c", false, false));
    }
}
