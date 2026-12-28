//! The Mattermost Calls plugin (`com.mattermost.calls`): its REST endpoints, WebSocket events and
//! models. The media side (WebRTC, audio) is in `crates/calls`.

use crate::client::{ApiResult, Client};
use crate::models::{Broadcast, Id, embedded, or, s};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Prefix of the plugin's WebSocket events and actions.
pub const EVENT_PREFIX: &str = "custom_com.mattermost.calls_";
/// Post type of the message the plugin posts when a call starts.
pub const POST_TYPE: &str = "custom_calls";

fn nd<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// What a client may do with calls on this server.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallsConfig {
    /// Off = "test mode": only system admins can start calls, except in channels where they are
    /// turned on explicitly.
    #[serde(rename = "DefaultEnabled", deserialize_with = "nd")]
    pub default_enabled: bool,
    /// Calls outside direct messages (needs a paid licence).
    #[serde(rename = "GroupCallsAllowed", deserialize_with = "nd")]
    pub group_calls: bool,
    #[serde(rename = "ICEServersConfigs", deserialize_with = "nd")]
    pub ice_servers: Vec<IceServer>,
}

/// STUN or TURN servers, as in WebRTC's `RTCIceServer`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IceServer {
    #[serde(deserialize_with = "nd")]
    pub urls: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallSession {
    #[serde(deserialize_with = "nd")]
    pub session_id: Id,
    #[serde(deserialize_with = "nd")]
    pub user_id: Id,
    #[serde(deserialize_with = "nd")]
    pub unmuted: bool,
    /// Speaking right now. Not part of the plugin's state: set by its voice on/off events.
    #[serde(skip)]
    pub speaking: bool,
}

/// An ongoing call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Call {
    #[serde(deserialize_with = "nd")]
    pub id: Id,
    #[serde(deserialize_with = "nd")]
    pub start_at: i64,
    #[serde(deserialize_with = "nd")]
    pub sessions: Vec<CallSession>,
    #[serde(deserialize_with = "nd")]
    pub post_id: Id,
    #[serde(deserialize_with = "nd")]
    pub owner_id: Id,
    #[serde(deserialize_with = "nd")]
    pub host_id: Id,
    /// Holds only my own entry: I declined or dismissed this call.
    #[serde(deserialize_with = "nd")]
    pub dismissed_notification: std::collections::HashMap<Id, bool>,
}

/// Call settings and the ongoing call of one channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelCalls {
    #[serde(deserialize_with = "nd")]
    pub channel_id: Id,
    /// Turned on or off for this channel; `None` = the server default.
    pub enabled: Option<bool>,
    pub call: Option<Call>,
}

/// Events of the Calls plugin. `channel_id` is the channel the call is in.
#[derive(Debug, Clone, PartialEq)]
pub enum CallEvent {
    Started { channel_id: Id, call: Call },
    /// Full state, sent to me when I join.
    State { channel_id: Id, call: Call },
    Ended { channel_id: Id },
    Joined { channel_id: Id, user_id: Id, session_id: Id },
    Left { channel_id: Id, user_id: Id, session_id: Id },
    Muted { channel_id: Id, session_id: Id, muted: bool },
    Speaking { channel_id: Id, session_id: Id, speaking: bool },
    HostChanged { channel_id: Id, host_id: Id },
    /// I dismissed the call on one of my devices.
    Dismissed { call_id: Id, user_id: Id },
    ChannelEnabled { channel_id: Id, enabled: bool },
    /// The host muted one session (its client has to mute itself).
    HostMuted { channel_id: Id, session_id: Id },
    /// The host removed one session (its client has to leave).
    HostRemoved { channel_id: Id, session_id: Id },
    // ---- only for the connection that joined ----
    /// The server accepted the join.
    JoinOk { conn_id: Id },
    Error { conn_id: Id, message: String },
    /// WebRTC signaling: JSON of an SDP answer/offer or an ICE candidate.
    Signal { conn_id: Id, data: String },
}

impl CallEvent {
    /// `event` without `EVENT_PREFIX`. `None` for events nobody here uses (reactions, captions, …).
    pub(crate) fn parse(event: &str, d: &Value, bc: &Broadcast) -> Option<CallEvent> {
        // The plugin is not consistent about key names.
        let channel_id = or(or(s(d, "channelID"), &s(d, "channel_id")), &bc.channel_id);
        let user_id = or(s(d, "user_id"), &s(d, "userID"));
        let session_id = s(d, "session_id");
        let conn_id = s(d, "connID");
        Some(match event {
            "call_start" => CallEvent::Started { channel_id, call: Call::deserialize(d).ok()? },
            "call_state" => CallEvent::State { channel_id, call: embedded(d, "call")? },
            "call_end" => CallEvent::Ended { channel_id },
            "user_joined" => CallEvent::Joined { channel_id, user_id, session_id },
            "user_left" => CallEvent::Left { channel_id, user_id, session_id },
            "user_muted" => CallEvent::Muted { channel_id, session_id, muted: true },
            "user_unmuted" => CallEvent::Muted { channel_id, session_id, muted: false },
            "user_voice_on" => CallEvent::Speaking { channel_id, session_id, speaking: true },
            "user_voice_off" => CallEvent::Speaking { channel_id, session_id, speaking: false },
            "call_host_changed" => CallEvent::HostChanged { channel_id, host_id: s(d, "hostID") },
            "user_dismissed_notification" => {
                CallEvent::Dismissed { call_id: or(s(d, "callID"), &s(d, "call_id")), user_id }
            }
            "channel_enable_voice" => CallEvent::ChannelEnabled { channel_id, enabled: true },
            "channel_disable_voice" => CallEvent::ChannelEnabled { channel_id, enabled: false },
            "host_mute" => CallEvent::HostMuted { channel_id, session_id },
            "host_removed" => CallEvent::HostRemoved { channel_id, session_id },
            "join" => CallEvent::JoinOk { conn_id },
            "error" => CallEvent::Error { conn_id, message: s(d, "data") },
            "signal" => CallEvent::Signal { conn_id, data: s(d, "data") },
            _ => return None,
        })
    }
}

impl Client {
    /// Fails with "not found" when the server doesn't run the Calls plugin.
    pub fn calls_config(&self) -> ApiResult<CallsConfig> {
        self.plugin_json("GET", "/config")
    }
    /// Channels with an ongoing call or their own on/off setting.
    pub fn calls_channels(&self) -> ApiResult<Vec<ChannelCalls>> {
        self.plugin_json("GET", "/channels")
    }
    /// Decline a direct call: ends it for the caller too, unless it was answered meanwhile. Older
    /// versions of the plugin don't know this ("not found").
    pub fn decline_call(&self, channel_id: &str) -> ApiResult<()> {
        self.plugin_ok("POST", &format!("/calls/{channel_id}/decline"))
    }
    /// Stop ringing for the channel's call, on all my devices.
    pub fn dismiss_call(&self, channel_id: &str) -> ApiResult<()> {
        self.plugin_ok("POST", &format!("/calls/{channel_id}/dismiss-notification"))
    }
}

#[cfg(test)]
mod tests {
    use crate::models::{WsEvent, WsMessage};
    use super::*;

    fn event(text: &str) -> WsEvent {
        match WsMessage::parse(text) {
            Some(WsMessage::Event { event, .. }) => event,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn events() {
        let ev = event(
            r#"{"event":"custom_com.mattermost.calls_call_start","data":{"channelID":"c1","id":"k1","host_id":"u1",
            "owner_id":"u1","post_id":"p1","start_at":17,"thread_id":"p1"},"broadcast":{"channel_id":"c1"},"seq":4}"#,
        );
        let WsEvent::Call(CallEvent::Started { channel_id, call }) = ev else { panic!("{ev:?}") };
        assert_eq!((channel_id.as_str(), call.id.as_str(), call.start_at), ("c1", "k1", 17));

        let ev = event(
            r#"{"event":"custom_com.mattermost.calls_call_state","data":{"channel_id":"c1","call":
            "{\"id\":\"k1\",\"start_at\":17,\"sessions\":[{\"session_id\":\"s1\",\"user_id\":\"u1\",\"unmuted\":true,\"raised_hand\":0}],\"owner_id\":\"u1\",\"host_id\":\"u1\"}"},
            "broadcast":{},"seq":5}"#,
        );
        let WsEvent::Call(CallEvent::State { call, .. }) = ev else { panic!("{ev:?}") };
        assert!(call.sessions[0].unmuted);

        let ev = event(r#"{"event":"custom_com.mattermost.calls_user_voice_on","data":{"channelID":"c1","userID":"u1","session_id":"s1"},"broadcast":{},"seq":6}"#);
        assert_eq!(ev, WsEvent::Call(CallEvent::Speaking { channel_id: "c1".into(), session_id: "s1".into(), speaking: true }));

        // Not used here: stays an unknown event.
        assert!(matches!(event(r#"{"event":"custom_com.mattermost.calls_caption","data":{},"broadcast":{},"seq":7}"#), WsEvent::Unknown { .. }));
    }

    #[test]
    fn rest_models() {
        let c: Vec<ChannelCalls> = serde_json::from_str(
            r#"[{"channel_id":"c1","enabled":false},{"channel_id":"c2","call":{"id":"k","sessions":null,"dismissed_notification":{"me":true}}}]"#,
        )
        .unwrap();
        assert_eq!(c[0].enabled, Some(false));
        assert_eq!((c[1].enabled, c[1].call.as_ref().unwrap().dismissed_notification["me"]), (None, true));
    }
}
