//! Serde models for the Mattermost REST v4 API and WebSocket events (DESIGN.md §3.1).
//!
//! Every field is `#[serde(default)]`, unknown fields are ignored and `null` is accepted wherever
//! Mattermost is known to send it instead of an empty collection/string.

use crate::calls::CallEvent;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub type Id = String;
pub type StrMap = HashMap<String, String>;
pub type JsonMap = serde_json::Map<String, Value>;

/// `null` → `T::default()`.
fn nd<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A string map whose values may be sent as non-strings (bools/numbers) by some server versions.
fn strmap<'de, D: Deserializer<'de>>(d: D) -> Result<StrMap, D::Error> {
    let raw = Option::<HashMap<String, Value>>::deserialize(d)?.unwrap_or_default();
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            let v = match v {
                Value::String(s) => s,
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (k, v)
        })
        .collect())
}

/// Number that some endpoints send as a string (or the other way round).
fn lenient_i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        Value::Bool(b) => b as i64,
        _ => 0,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: Id,
    pub username: String,
    pub first_name: String,
    pub last_name: String,
    pub nickname: String,
    pub email: String,
    pub position: String,
    pub roles: String,
    pub locale: String,
    pub create_at: i64,
    pub update_at: i64,
    pub delete_at: i64,
    pub last_picture_update: i64,
    pub is_bot: bool,
    pub bot_description: String,
    pub auth_service: String,
    pub mfa_active: bool,
    #[serde(deserialize_with = "strmap")]
    pub props: StrMap,
    #[serde(deserialize_with = "strmap")]
    pub notify_props: StrMap,
    #[serde(deserialize_with = "strmap")]
    pub timezone: StrMap,
}

impl User {
    pub fn full_name(&self) -> String {
        format!("{} {}", self.first_name.trim(), self.last_name.trim()).trim().to_string()
    }
    /// Custom status stored in `props["customStatus"]` (a JSON string). Does not check expiry.
    pub fn custom_status_raw(&self) -> Option<CustomStatus> {
        let raw = self.props.get("customStatus")?;
        if raw.is_empty() {
            return None;
        }
        let cs: CustomStatus = serde_json::from_str(raw).ok()?;
        (!cs.emoji.is_empty() || !cs.text.is_empty()).then_some(cs)
    }
    /// The effective IANA timezone name, if any.
    pub fn timezone_name(&self) -> Option<&str> {
        let auto = self.timezone.get("useAutomaticTimezone").map(|v| v == "true").unwrap_or(true);
        let key = if auto { "automaticTimezone" } else { "manualTimezone" };
        self.timezone.get(key).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }
    pub fn is_system_admin(&self) -> bool {
        self.roles.split_whitespace().any(|r| r == "system_admin")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub id: Id,
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub last_team_icon_update: i64,
    pub delete_at: i64,
    pub update_at: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub allow_open_invite: bool,
    pub invite_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TeamMember {
    pub team_id: Id,
    pub user_id: Id,
    pub roles: String,
    pub delete_at: i64,
    pub scheme_admin: bool,
    pub scheme_user: bool,
    pub scheme_guest: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelType {
    #[serde(rename = "P")]
    Private,
    #[serde(rename = "D")]
    Direct,
    #[serde(rename = "G")]
    Group,
    #[default]
    #[serde(rename = "O", other)]
    Open,
}

impl ChannelType {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelType::Open => "O",
            ChannelType::Private => "P",
            ChannelType::Direct => "D",
            ChannelType::Group => "G",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "P" => ChannelType::Private,
            "D" => ChannelType::Direct,
            "G" => ChannelType::Group,
            _ => ChannelType::Open,
        }
    }
    /// Direct or group message channel.
    pub fn is_dm_or_gm(self) -> bool {
        matches!(self, ChannelType::Direct | ChannelType::Group)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: Id,
    pub team_id: Id,
    #[serde(rename = "type")]
    pub kind: ChannelType,
    pub name: String,
    pub display_name: String,
    pub header: String,
    pub purpose: String,
    pub creator_id: Id,
    pub create_at: i64,
    pub update_at: i64,
    pub last_post_at: i64,
    pub last_root_post_at: i64,
    pub total_msg_count: i64,
    pub total_msg_count_root: i64,
    pub delete_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelMember {
    pub channel_id: Id,
    pub user_id: Id,
    pub roles: String,
    pub last_viewed_at: i64,
    pub msg_count: i64,
    pub mention_count: i64,
    pub mention_count_root: i64,
    pub msg_count_root: i64,
    pub urgent_mention_count: i64,
    #[serde(deserialize_with = "strmap")]
    pub notify_props: StrMap,
    pub last_update_at: i64,
    pub scheme_admin: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelStats {
    pub channel_id: Id,
    pub member_count: i64,
    pub guest_count: i64,
    pub pinnedpost_count: i64,
    pub files_count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelUnread {
    pub team_id: Id,
    pub channel_id: Id,
    pub msg_count: i64,
    pub mention_count: i64,
    pub mention_count_root: i64,
    pub msg_count_root: i64,
    pub urgent_mention_count: i64,
    pub last_viewed_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Post {
    pub id: Id,
    pub create_at: i64,
    pub update_at: i64,
    pub edit_at: i64,
    pub delete_at: i64,
    pub is_pinned: bool,
    pub user_id: Id,
    pub channel_id: Id,
    pub root_id: Id,
    pub original_id: Id,
    pub message: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(deserialize_with = "nd")]
    pub props: JsonMap,
    pub hashtags: String,
    #[serde(deserialize_with = "nd")]
    pub file_ids: Vec<Id>,
    pub pending_post_id: String,
    pub reply_count: i64,
    pub last_reply_at: i64,
    #[serde(deserialize_with = "nd")]
    pub participants: Vec<User>,
    pub is_following: Option<bool>,
    #[serde(deserialize_with = "nd")]
    pub metadata: PostMetadata,
}

impl Post {
    pub fn is_system(&self) -> bool {
        self.kind.starts_with("system_")
    }
    pub fn is_ephemeral(&self) -> bool {
        self.kind == "system_ephemeral"
    }
    pub fn is_reply(&self) -> bool {
        !self.root_id.is_empty()
    }
    /// Id of the thread this post belongs to (its own id for a root post).
    pub fn thread_id(&self) -> &str {
        if self.root_id.is_empty() { &self.id } else { &self.root_id }
    }
    pub fn prop_str(&self, key: &str) -> Option<&str> {
        self.props.get(key).and_then(|v| v.as_str())
    }
    /// Posted through a webhook / by a bot (`props.from_webhook` / `from_bot` == "true").
    pub fn from_webhook(&self) -> bool {
        self.prop_str("from_webhook") == Some("true")
    }
    pub fn from_bot(&self) -> bool {
        self.prop_str("from_bot") == Some("true")
    }
    /// Carries an E2EE envelope (`docs/e2ee-format.md`).
    pub fn is_encrypted(&self) -> bool {
        self.props.contains_key(E2EE_PROP)
    }
}

/// Post/profile prop holding the E2EE payload. A wire constant of the interoperable E2EE
/// format: the same value as `rustymatter_crypto::wire::PROP_ENCRYPTED` (this crate does not
/// depend on the crypto crate; a test in `src/e2ee` keeps the two equal).
pub const E2EE_PROP: &str = "swiftymost_encrypted";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostMetadata {
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<Embed>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub emojis: Vec<CustomEmoji>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileInfo>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "HashMap::is_empty")]
    pub images: HashMap<String, PostImage>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<PostPriority>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub acknowledgements: Vec<PostAcknowledgement>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostImage {
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub frame_count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostPriority {
    #[serde(deserialize_with = "nd")]
    pub priority: String,
    #[serde(deserialize_with = "nd")]
    pub requested_ack: bool,
    #[serde(deserialize_with = "nd")]
    pub persistent_notifications: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostAcknowledgement {
    pub user_id: Id,
    pub post_id: Id,
    pub acknowledged_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostList {
    #[serde(deserialize_with = "nd")]
    pub order: Vec<Id>,
    #[serde(deserialize_with = "nd")]
    pub posts: HashMap<Id, Post>,
    pub next_post_id: Id,
    pub prev_post_id: Id,
    pub has_next: bool,
    /// Only set by search endpoints: post id → matched terms.
    #[serde(deserialize_with = "nd", skip_serializing_if = "HashMap::is_empty")]
    pub matches: HashMap<Id, Vec<String>>,
}

impl PostList {
    /// Posts in `order` (the server's order: newest first for channel pages).
    pub fn ordered(&self) -> impl Iterator<Item = &Post> {
        self.order.iter().filter_map(|id| self.posts.get(id))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Embed {
    /// opengraph | image | message_attachment | permalink | link
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileInfo {
    pub id: Id,
    pub user_id: Id,
    pub post_id: Id,
    pub channel_id: Id,
    pub create_at: i64,
    pub name: String,
    pub extension: String,
    pub size: i64,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub has_preview_image: bool,
    /// Base64 JPEG (tiny blur-up preview).
    pub mini_preview: Option<String>,
}

impl FileInfo {
    pub fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileUploadResponse {
    #[serde(deserialize_with = "nd")]
    pub file_infos: Vec<FileInfo>,
    #[serde(deserialize_with = "nd")]
    pub client_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSearchResults {
    #[serde(deserialize_with = "nd")]
    pub order: Vec<Id>,
    #[serde(deserialize_with = "nd")]
    pub file_infos: HashMap<Id, FileInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Reaction {
    pub user_id: Id,
    pub post_id: Id,
    pub emoji_name: String,
    pub create_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub user_id: Id,
    /// online | away | dnd | offline
    pub status: String,
    pub manual: bool,
    pub last_activity_at: i64,
    pub dnd_end_time: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomStatus {
    pub emoji: String,
    pub text: String,
    /// "" | thirty_minutes | one_hour | four_hours | today | this_week | date_and_time
    pub duration: String,
    /// RFC 3339 timestamp, or "" / "0001-01-01T00:00:00Z" for "don't clear".
    pub expires_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Preference {
    pub user_id: Id,
    pub category: String,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarCategory {
    pub id: Id,
    pub user_id: Id,
    pub team_id: Id,
    pub sort_order: i64,
    /// "" | manual | recent | alpha
    pub sorting: String,
    /// favorites | channels | direct_messages | custom
    #[serde(rename = "type")]
    pub kind: String,
    pub display_name: String,
    pub muted: bool,
    pub collapsed: bool,
    #[serde(deserialize_with = "nd")]
    pub channel_ids: Vec<Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarCategories {
    #[serde(deserialize_with = "nd")]
    pub categories: Vec<SidebarCategory>,
    #[serde(deserialize_with = "nd")]
    pub order: Vec<Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomEmoji {
    pub id: Id,
    pub name: String,
    pub creator_id: Id,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserThread {
    /// Root post id.
    pub id: Id,
    pub reply_count: i64,
    pub last_reply_at: i64,
    pub last_viewed_at: i64,
    #[serde(deserialize_with = "nd")]
    pub participants: Vec<User>,
    #[serde(deserialize_with = "nd")]
    pub post: Post,
    pub unread_replies: i64,
    pub unread_mentions: i64,
    pub is_urgent: bool,
    pub delete_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserThreads {
    pub total: i64,
    pub total_unread_threads: i64,
    pub total_unread_mentions: i64,
    pub total_unread_urgent_mentions: i64,
    #[serde(deserialize_with = "nd")]
    pub threads: Vec<UserThread>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TeamUnread {
    pub team_id: Id,
    pub msg_count: i64,
    pub mention_count: i64,
    pub mention_count_root: i64,
    pub msg_count_root: i64,
    pub thread_count: i64,
    pub thread_mention_count: i64,
    pub thread_urgent_mention_count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Command {
    pub id: Id,
    pub trigger: String,
    pub auto_complete: bool,
    pub auto_complete_desc: String,
    pub auto_complete_hint: String,
    pub display_name: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandResponse {
    pub response_type: String,
    pub text: String,
    pub goto_location: String,
    pub trigger_id: String,
    pub username: String,
    pub channel_id: Id,
    #[serde(deserialize_with = "nd")]
    pub props: JsonMap,
}

/// `GET /commands/autocomplete_suggestions` item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandSuggestion {
    #[serde(rename = "Complete", alias = "complete")]
    pub complete: String,
    #[serde(rename = "Suggestion", alias = "suggestion")]
    pub suggestion: String,
    #[serde(rename = "Hint", alias = "hint")]
    pub hint: String,
    #[serde(rename = "Description", alias = "description")]
    pub description: String,
    #[serde(rename = "IconData", alias = "icon_data")]
    pub icon_data: String,
}

/// Server-synced draft (`/drafts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerDraft {
    pub create_at: i64,
    pub update_at: i64,
    pub delete_at: i64,
    pub user_id: Id,
    pub channel_id: Id,
    pub root_id: Id,
    pub message: String,
    #[serde(deserialize_with = "nd")]
    pub props: JsonMap,
    #[serde(deserialize_with = "nd")]
    pub file_ids: Vec<Id>,
    #[serde(deserialize_with = "nd")]
    pub metadata: PostMetadata,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserAutocomplete {
    #[serde(deserialize_with = "nd")]
    pub users: Vec<User>,
    #[serde(deserialize_with = "nd")]
    pub out_of_channel: Vec<User>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenGraph {
    pub url: String,
    pub title: String,
    pub description: String,
    pub site_name: String,
    #[serde(deserialize_with = "nd")]
    pub images: Vec<OpenGraphImage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenGraphImage {
    pub url: String,
    pub secure_url: String,
    #[serde(deserialize_with = "lenient_i64")]
    pub width: i64,
    #[serde(deserialize_with = "lenient_i64")]
    pub height: i64,
}

/// Result of `POST /users/login`: the user plus the session token from the `Token` header.
#[derive(Clone)]
pub struct LoginResult {
    pub user: User,
    pub token: String,
}

impl std::fmt::Debug for LoginResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginResult").field("user", &self.user.id).field("token", &"<redacted>").finish()
    }
}

/// `GET /config/client?format=old`: a flat string map with typed getters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientConfig(pub StrMap);

impl ClientConfig {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map(|s| s.as_str()).unwrap_or("")
    }
    pub fn flag(&self, key: &str) -> bool {
        self.get(key).eq_ignore_ascii_case("true")
    }
    fn int(&self, key: &str, default: i64) -> i64 {
        self.get(key).parse().unwrap_or(default)
    }
    pub fn site_name(&self) -> &str {
        match self.get("SiteName") {
            "" => "Mattermost",
            s => s,
        }
    }
    pub fn site_url(&self) -> &str {
        self.get("SiteURL")
    }
    pub fn version(&self) -> &str {
        self.get("Version")
    }
    /// `(major, minor)` of the server version.
    pub fn version_tuple(&self) -> (u32, u32) {
        let mut it = self.version().split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    }
    pub fn max_file_size(&self) -> i64 {
        self.int("MaxFileSize", 100 * 1024 * 1024)
    }
    pub fn max_post_size(&self) -> usize {
        self.int("MaxPostSize", 16383) as usize
    }
    pub fn max_file_count(&self) -> usize {
        10
    }
    /// Server-side collapsed reply threads setting: disabled | default_off | default_on | always_on.
    pub fn collapsed_threads(&self) -> &str {
        match self.get("CollapsedThreads") {
            "" => "disabled",
            s => s,
        }
    }
    pub fn enable_custom_emoji(&self) -> bool {
        self.flag("EnableCustomEmoji")
    }
    /// username | nickname_full_name | full_name
    pub fn teammate_name_display(&self) -> &str {
        match self.get("TeammateNameDisplay") {
            "" => "username",
            s => s,
        }
    }
    pub fn lock_teammate_name_display(&self) -> bool {
        self.flag("LockTeammateNameDisplay")
    }
    pub fn enable_gitlab(&self) -> bool {
        self.flag("EnableSignUpWithGitLab")
    }
    pub fn enable_saml(&self) -> bool {
        self.flag("EnableSaml")
    }
    pub fn enable_openid(&self) -> bool {
        self.flag("EnableSignUpWithOpenId")
    }
    pub fn enable_google(&self) -> bool {
        self.flag("EnableSignUpWithGoogle")
    }
    pub fn enable_office365(&self) -> bool {
        self.flag("EnableSignUpWithOffice365")
    }
    pub fn enable_ldap(&self) -> bool {
        self.flag("EnableLdap")
    }
    pub fn enable_signin_with_email(&self) -> bool {
        self.flag("EnableSignInWithEmail")
    }
    pub fn enable_signin_with_username(&self) -> bool {
        self.flag("EnableSignInWithUsername")
    }
    pub fn enable_mfa(&self) -> bool {
        self.flag("EnableMultifactorAuthentication")
    }
    pub fn enable_user_access_tokens(&self) -> bool {
        self.flag("EnableUserAccessTokens")
    }
    pub fn allow_synced_drafts(&self) -> bool {
        self.flag("AllowSyncedDrafts")
    }
    pub fn has_image_proxy(&self) -> bool {
        self.flag("HasImageProxy")
    }
    pub fn enable_link_previews(&self) -> bool {
        self.flag("EnableLinkPreviews")
    }
    pub fn enable_public_link(&self) -> bool {
        self.flag("EnablePublicLink")
    }
    pub fn enable_custom_user_statuses(&self) -> bool {
        self.flag("EnableCustomUserStatuses")
    }
    /// -1 = always, 0 = never, else seconds after posting.
    pub fn post_edit_time_limit(&self) -> i64 {
        self.int("PostEditTimeLimit", -1)
    }
    pub fn allow_edit_post(&self) -> &str {
        self.get("AllowEditPost")
    }
    pub fn custom_description_text(&self) -> &str {
        self.get("CustomDescriptionText")
    }
    pub fn time_between_user_typing_updates_ms(&self) -> i64 {
        self.int("TimeBetweenUserTypingUpdatesMilliseconds", 5000)
    }
}

/// `broadcast` part of a WebSocket event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Broadcast {
    #[serde(deserialize_with = "nd")]
    pub channel_id: Id,
    #[serde(deserialize_with = "nd")]
    pub team_id: Id,
    #[serde(deserialize_with = "nd")]
    pub user_id: Id,
}

/// A parsed WebSocket frame.
#[derive(Debug, Clone, PartialEq)]
pub enum WsMessage {
    Event { event: WsEvent, seq: i64, broadcast: Broadcast },
    /// Reply to an action we sent (`seq_reply` echoes our `seq`).
    Response { seq_reply: i64, ok: bool, error_id: String, data: Value },
}

#[derive(Debug, Clone, PartialEq)]
pub enum WsEvent {
    Hello { server_version: String, connection_id: String },
    Posted {
        post: Post,
        channel_type: ChannelType,
        channel_name: String,
        channel_display_name: String,
        sender_name: String,
        team_id: Id,
        /// User ids the server decided are mentioned.
        mentions: Vec<Id>,
        followers: Vec<Id>,
        set_online: bool,
    },
    PostEdited { post: Post },
    PostDeleted { post: Post },
    PostUnread {
        channel_id: Id,
        team_id: Id,
        last_viewed_at: i64,
        msg_count: i64,
        msg_count_root: i64,
        mention_count: i64,
        mention_count_root: i64,
        urgent_mention_count: i64,
    },
    EphemeralMessage { post: Post },
    ReactionAdded { reaction: Reaction },
    ReactionRemoved { reaction: Reaction },
    Typing { channel_id: Id, parent_id: Id, user_id: Id },
    ChannelViewed { channel_id: Id },
    MultipleChannelsViewed { channel_times: HashMap<Id, i64> },
    StatusChange { user_id: Id, status: String },
    UserUpdated { user: User },
    NewUser { user_id: Id },
    UserAdded { channel_id: Id, user_id: Id, team_id: Id },
    UserRemoved { channel_id: Id, user_id: Id, remover_id: Id },
    ChannelCreated { channel_id: Id, team_id: Id },
    ChannelUpdated { channel: Channel },
    ChannelDeleted { channel_id: Id, delete_at: i64 },
    ChannelRestored { channel_id: Id },
    ChannelConverted { channel_id: Id },
    ChannelMemberUpdated { member: ChannelMember },
    DirectAdded { channel_id: Id, teammate_id: Id },
    GroupAdded { channel_id: Id },
    PreferencesChanged { prefs: Vec<Preference> },
    PreferencesDeleted { prefs: Vec<Preference> },
    SidebarCategoryCreated { team_id: Id, category_id: Id },
    SidebarCategoryUpdated { team_id: Id, categories: Vec<SidebarCategory> },
    SidebarCategoryDeleted { team_id: Id, category_id: Id },
    SidebarCategoryOrderUpdated { team_id: Id, order: Vec<Id> },
    ThreadUpdated { thread: UserThread, team_id: Id, previous_unread_replies: i64, previous_unread_mentions: i64 },
    ThreadFollowChanged { thread_id: Id, team_id: Id, following: bool, reply_count: i64 },
    /// `thread_id` empty = "all threads of the team were marked read".
    ThreadReadChanged { thread_id: Id, team_id: Id, channel_id: Id, timestamp: i64, unread_replies: i64, unread_mentions: i64 },
    EmojiAdded { emoji: CustomEmoji },
    LeaveTeam { team_id: Id, user_id: Id },
    UpdateTeam { team: Team },
    AddedToTeam { team_id: Id, user_id: Id },
    DraftCreated { draft: ServerDraft },
    DraftUpdated { draft: ServerDraft },
    DraftDeleted { draft: ServerDraft },
    ConfigChanged { config: ClientConfig },
    LicenseChanged,
    RoleUpdated,
    /// An event of the Calls plugin.
    Call(CallEvent),
    Unknown { event: String, data: Value },
}

/// Reads `data[key]` which is either a JSON-encoded string or an inline value.
pub(crate) fn embedded<T: DeserializeOwned>(data: &Value, key: &str) -> Option<T> {
    match data.get(key)? {
        Value::String(s) => serde_json::from_str(s).ok(),
        Value::Null => None,
        other => T::deserialize(other).ok(),
    }
}

pub(crate) fn s(data: &Value, key: &str) -> String {
    data.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn n(data: &Value, key: &str) -> i64 {
    match data.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn b(data: &Value, key: &str) -> bool {
    match data.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

pub(crate) fn or(a: String, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { a }
}

impl WsMessage {
    /// Parses one text frame. Returns `None` only for JSON that is not an object.
    pub fn parse(text: &str) -> Option<WsMessage> {
        let v: Value = serde_json::from_str(text).ok()?;
        let obj = v.as_object()?;
        if let Some(event) = obj.get("event").and_then(|e| e.as_str()) {
            let data = obj.get("data").cloned().unwrap_or(Value::Null);
            let broadcast: Broadcast =
                obj.get("broadcast").and_then(|b| Broadcast::deserialize(b).ok()).unwrap_or_default();
            let seq = obj.get("seq").and_then(|s| s.as_i64()).unwrap_or(0);
            let event = WsEvent::from_parts(event, data, &broadcast);
            return Some(WsMessage::Event { event, seq, broadcast });
        }
        if obj.contains_key("seq_reply") || obj.contains_key("status") {
            let ok = obj.get("status").and_then(|s| s.as_str()) == Some("OK");
            let error_id = obj
                .get("error")
                .and_then(|e| e.get("id"))
                .and_then(|i| i.as_str())
                .unwrap_or("")
                .to_string();
            return Some(WsMessage::Response {
                seq_reply: obj.get("seq_reply").and_then(|s| s.as_i64()).unwrap_or(0),
                ok,
                error_id,
                data: obj.get("data").cloned().unwrap_or(Value::Null),
            });
        }
        Some(WsMessage::Event {
            event: WsEvent::Unknown { event: String::new(), data: v },
            seq: 0,
            broadcast: Broadcast::default(),
        })
    }
}

impl WsEvent {
    /// Event name as sent by the server (for logging).
    pub fn name(&self) -> &str {
        match self {
            WsEvent::Hello { .. } => "hello",
            WsEvent::Posted { .. } => "posted",
            WsEvent::PostEdited { .. } => "post_edited",
            WsEvent::PostDeleted { .. } => "post_deleted",
            WsEvent::PostUnread { .. } => "post_unread",
            WsEvent::EphemeralMessage { .. } => "ephemeral_message",
            WsEvent::ReactionAdded { .. } => "reaction_added",
            WsEvent::ReactionRemoved { .. } => "reaction_removed",
            WsEvent::Typing { .. } => "typing",
            WsEvent::ChannelViewed { .. } => "channel_viewed",
            WsEvent::MultipleChannelsViewed { .. } => "multiple_channels_viewed",
            WsEvent::StatusChange { .. } => "status_change",
            WsEvent::UserUpdated { .. } => "user_updated",
            WsEvent::NewUser { .. } => "new_user",
            WsEvent::UserAdded { .. } => "user_added",
            WsEvent::UserRemoved { .. } => "user_removed",
            WsEvent::ChannelCreated { .. } => "channel_created",
            WsEvent::ChannelUpdated { .. } => "channel_updated",
            WsEvent::ChannelDeleted { .. } => "channel_deleted",
            WsEvent::ChannelRestored { .. } => "channel_restored",
            WsEvent::ChannelConverted { .. } => "channel_converted",
            WsEvent::ChannelMemberUpdated { .. } => "channel_member_updated",
            WsEvent::DirectAdded { .. } => "direct_added",
            WsEvent::GroupAdded { .. } => "group_added",
            WsEvent::PreferencesChanged { .. } => "preferences_changed",
            WsEvent::PreferencesDeleted { .. } => "preferences_deleted",
            WsEvent::SidebarCategoryCreated { .. } => "sidebar_category_created",
            WsEvent::SidebarCategoryUpdated { .. } => "sidebar_category_updated",
            WsEvent::SidebarCategoryDeleted { .. } => "sidebar_category_deleted",
            WsEvent::SidebarCategoryOrderUpdated { .. } => "sidebar_category_order_updated",
            WsEvent::ThreadUpdated { .. } => "thread_updated",
            WsEvent::ThreadFollowChanged { .. } => "thread_follow_changed",
            WsEvent::ThreadReadChanged { .. } => "thread_read_changed",
            WsEvent::EmojiAdded { .. } => "emoji_added",
            WsEvent::LeaveTeam { .. } => "leave_team",
            WsEvent::UpdateTeam { .. } => "update_team",
            WsEvent::AddedToTeam { .. } => "added_to_team",
            WsEvent::DraftCreated { .. } => "draft_created",
            WsEvent::DraftUpdated { .. } => "draft_updated",
            WsEvent::DraftDeleted { .. } => "draft_deleted",
            WsEvent::ConfigChanged { .. } => "config_changed",
            WsEvent::LicenseChanged => "license_changed",
            WsEvent::RoleUpdated => "role_updated",
            WsEvent::Call(_) => "call",
            WsEvent::Unknown { event, .. } => event,
        }
    }

    /// Builds a typed event; anything unknown or malformed becomes `Unknown`.
    pub fn from_parts(event: &str, data: Value, bc: &Broadcast) -> WsEvent {
        let d = &data;
        if let Some(call) = event.strip_prefix(crate::calls::EVENT_PREFIX).and_then(|e| CallEvent::parse(e, d, bc)) {
            return WsEvent::Call(call);
        }
        let parsed = match event {
            "hello" => Some(WsEvent::Hello {
                server_version: s(d, "server_version"),
                connection_id: s(d, "connection_id"),
            }),
            "posted" => embedded::<Post>(d, "post").map(|post| WsEvent::Posted {
                post,
                channel_type: ChannelType::parse(&s(d, "channel_type")),
                channel_name: s(d, "channel_name"),
                channel_display_name: s(d, "channel_display_name"),
                sender_name: s(d, "sender_name"),
                team_id: or(s(d, "team_id"), &bc.team_id),
                mentions: embedded(d, "mentions").unwrap_or_default(),
                followers: embedded(d, "followers").unwrap_or_default(),
                set_online: b(d, "set_online"),
            }),
            "post_edited" => embedded(d, "post").map(|post| WsEvent::PostEdited { post }),
            "post_deleted" => embedded(d, "post").map(|post| WsEvent::PostDeleted { post }),
            "ephemeral_message" => embedded(d, "post").map(|post| WsEvent::EphemeralMessage { post }),
            "post_unread" => Some(WsEvent::PostUnread {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                team_id: or(s(d, "team_id"), &bc.team_id),
                last_viewed_at: n(d, "last_viewed_at"),
                msg_count: n(d, "msg_count"),
                msg_count_root: n(d, "msg_count_root"),
                mention_count: n(d, "mention_count"),
                mention_count_root: n(d, "mention_count_root"),
                urgent_mention_count: n(d, "urgent_mention_count"),
            }),
            "reaction_added" => embedded(d, "reaction").map(|reaction| WsEvent::ReactionAdded { reaction }),
            "reaction_removed" => embedded(d, "reaction").map(|reaction| WsEvent::ReactionRemoved { reaction }),
            "typing" => Some(WsEvent::Typing {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                parent_id: s(d, "parent_id"),
                user_id: s(d, "user_id"),
            }),
            "channel_viewed" => Some(WsEvent::ChannelViewed { channel_id: or(s(d, "channel_id"), &bc.channel_id) }),
            "multiple_channels_viewed" => Some(WsEvent::MultipleChannelsViewed {
                channel_times: embedded(d, "channel_times").unwrap_or_default(),
            }),
            "status_change" => Some(WsEvent::StatusChange { user_id: s(d, "user_id"), status: s(d, "status") }),
            "user_updated" => embedded(d, "user").map(|user| WsEvent::UserUpdated { user }),
            "new_user" => Some(WsEvent::NewUser { user_id: s(d, "user_id") }),
            "user_added" => Some(WsEvent::UserAdded {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                user_id: s(d, "user_id"),
                team_id: s(d, "team_id"),
            }),
            "user_removed" => Some(WsEvent::UserRemoved {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                user_id: or(s(d, "user_id"), &bc.user_id),
                remover_id: s(d, "remover_id"),
            }),
            "channel_created" => {
                Some(WsEvent::ChannelCreated { channel_id: s(d, "channel_id"), team_id: s(d, "team_id") })
            }
            "channel_updated" => embedded(d, "channel").map(|channel| WsEvent::ChannelUpdated { channel }),
            "channel_deleted" => Some(WsEvent::ChannelDeleted {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                delete_at: n(d, "delete_at"),
            }),
            "channel_restored" => {
                Some(WsEvent::ChannelRestored { channel_id: or(s(d, "channel_id"), &bc.channel_id) })
            }
            "channel_converted" => {
                Some(WsEvent::ChannelConverted { channel_id: or(s(d, "channel_id"), &bc.channel_id) })
            }
            "channel_member_updated" => {
                embedded(d, "channelMember").map(|member| WsEvent::ChannelMemberUpdated { member })
            }
            "direct_added" => Some(WsEvent::DirectAdded {
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                teammate_id: s(d, "teammate_id"),
            }),
            "group_added" => Some(WsEvent::GroupAdded { channel_id: or(s(d, "channel_id"), &bc.channel_id) }),
            "preferences_changed" => {
                embedded(d, "preferences").map(|prefs| WsEvent::PreferencesChanged { prefs })
            }
            "preferences_deleted" => {
                embedded(d, "preferences").map(|prefs| WsEvent::PreferencesDeleted { prefs })
            }
            "sidebar_category_created" => Some(WsEvent::SidebarCategoryCreated {
                team_id: or(s(d, "team_id"), &bc.team_id),
                category_id: s(d, "category_id"),
            }),
            "sidebar_category_updated" => Some(WsEvent::SidebarCategoryUpdated {
                team_id: or(s(d, "team_id"), &bc.team_id),
                categories: embedded(d, "updatedCategories").unwrap_or_default(),
            }),
            "sidebar_category_deleted" => Some(WsEvent::SidebarCategoryDeleted {
                team_id: or(s(d, "team_id"), &bc.team_id),
                category_id: s(d, "category_id"),
            }),
            "sidebar_category_order_updated" => Some(WsEvent::SidebarCategoryOrderUpdated {
                team_id: or(s(d, "team_id"), &bc.team_id),
                order: embedded(d, "order").unwrap_or_default(),
            }),
            "thread_updated" => embedded(d, "thread").map(|thread| WsEvent::ThreadUpdated {
                thread,
                team_id: or(s(d, "team_id"), &bc.team_id),
                previous_unread_replies: n(d, "previous_unread_replies"),
                previous_unread_mentions: n(d, "previous_unread_mentions"),
            }),
            "thread_follow_changed" => Some(WsEvent::ThreadFollowChanged {
                thread_id: s(d, "thread_id"),
                team_id: or(s(d, "team_id"), &bc.team_id),
                following: b(d, "state"),
                reply_count: n(d, "reply_count"),
            }),
            "thread_read_changed" => Some(WsEvent::ThreadReadChanged {
                thread_id: s(d, "thread_id"),
                team_id: or(s(d, "team_id"), &bc.team_id),
                channel_id: or(s(d, "channel_id"), &bc.channel_id),
                timestamp: n(d, "timestamp"),
                unread_replies: n(d, "unread_replies"),
                unread_mentions: n(d, "unread_mentions"),
            }),
            "emoji_added" => embedded(d, "emoji").map(|emoji| WsEvent::EmojiAdded { emoji }),
            "leave_team" => Some(WsEvent::LeaveTeam {
                team_id: or(s(d, "team_id"), &bc.team_id),
                user_id: or(s(d, "user_id"), &bc.user_id),
            }),
            "update_team" => embedded(d, "team").map(|team| WsEvent::UpdateTeam { team }),
            "added_to_team" => {
                Some(WsEvent::AddedToTeam { team_id: s(d, "team_id"), user_id: or(s(d, "user_id"), &bc.user_id) })
            }
            "draft_created" => embedded(d, "draft").map(|draft| WsEvent::DraftCreated { draft }),
            "draft_updated" => embedded(d, "draft").map(|draft| WsEvent::DraftUpdated { draft }),
            "draft_deleted" => embedded(d, "draft").map(|draft| WsEvent::DraftDeleted { draft }),
            "config_changed" => Some(WsEvent::ConfigChanged { config: embedded(d, "config").unwrap_or_default() }),
            "license_changed" => Some(WsEvent::LicenseChanged),
            "role_updated" => Some(WsEvent::RoleUpdated),
            _ => None,
        };
        parsed.unwrap_or_else(|| WsEvent::Unknown { event: event.to_string(), data })
    }
}
