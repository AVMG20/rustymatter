//! Blocking REST v4 client. `Client` is `Clone + Send + Sync`; one method per endpoint.

use crate::models::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use ureq::http;

/// A session token / personal access token. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretToken(Arc<str>);

impl SecretToken {
    pub fn new(token: impl AsRef<str>) -> Self {
        Self(Arc::from(token.as_ref().trim()))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretToken(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    /// Could not reach the server (offline, DNS, TLS, timeout).
    #[error("Can't reach the server ({0})")]
    Network(String),
    /// 401: the session is gone or the credentials are wrong.
    #[error("{message}")]
    Auth { id: String, message: String },
    /// Any other non-2xx answer.
    #[error("{message}")]
    Server { status: u16, id: String, message: String },
    #[error("Unexpected answer from the server ({0})")]
    Decode(String),
    #[error("Cancelled")]
    Cancelled,
    #[error("{0}")]
    Io(String),
}

impl ApiError {
    pub fn is_network(&self) -> bool {
        matches!(self, ApiError::Network(_))
    }
    pub fn is_auth(&self) -> bool {
        matches!(self, ApiError::Auth { .. })
    }
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Auth { .. } => Some(401),
            ApiError::Server { status, .. } => Some(*status),
            _ => None,
        }
    }
    /// Mattermost error id, e.g. `api.user.login.invalid_credentials_email_username`.
    pub fn id(&self) -> &str {
        match self {
            ApiError::Auth { id, .. } | ApiError::Server { id, .. } => id,
            _ => "",
        }
    }
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }
    /// The server wants an MFA code for this login.
    pub fn needs_mfa(&self) -> bool {
        let id = self.id();
        id.contains("mfa") || id == "ent.mfa.validate_token.authenticate.app_error"
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Normalizes user input into a base URL: adds `https://`, strips path/query and trailing slashes.
/// Returns `None` if no host remains.
pub fn normalize_server_url(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((sch, rest)) => (sch.to_ascii_lowercase(), rest),
        None => {
            let host = s.split('/').next().unwrap_or("");
            let local = host.starts_with("localhost") || host.starts_with("127.0.0.1") || host.starts_with("[::1]");
            (if local { "http".to_string() } else { "https".to_string() }, s)
        }
    };
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").trim_end_matches('.');
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('@') {
        return None;
    }
    Some(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

/// Percent-encodes a query/path component.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

struct Inner {
    base_url: String,
    agent: ureq::Agent,
    /// Agent without a global timeout, for uploads/downloads.
    transfer_agent: ureq::Agent,
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
    token: Option<SecretToken>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("base_url", &self.inner.base_url).finish()
    }
}

enum Payload<'a> {
    None,
    Json(Vec<u8>),
    Reader { reader: &'a mut dyn Read, len: u64, content_type: String },
}

/// Query builder that skips empty values.
#[derive(Default)]
struct Q(String);

impl Q {
    fn new() -> Self {
        Self::default()
    }
    fn add(mut self, k: &str, v: impl AsRef<str>) -> Self {
        let v = v.as_ref();
        if !v.is_empty() {
            self.0.push(if self.0.is_empty() { '?' } else { '&' });
            self.0.push_str(k);
            self.0.push('=');
            self.0.push_str(&enc(v));
        }
        self
    }
    fn num(self, k: &str, v: i64) -> Self {
        self.add(k, v.to_string())
    }
    fn flag(self, k: &str, v: bool) -> Self {
        if v { self.add(k, "true") } else { self }
    }
    fn to(self, path: &str) -> String {
        format!("{path}{}", self.0)
    }
}

/// Options for fetching a page of channel posts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostsQuery {
    pub page: u32,
    pub per_page: u32,
    pub before: Option<Id>,
    pub after: Option<Id>,
    pub since: Option<i64>,
    /// Ask for CRT-style root posts with reply counts (`collapsedThreads=true`).
    pub collapsed_threads: bool,
}

impl Client {
    pub fn new(base_url: &str) -> Self {
        let cfg = |global: Option<Duration>| {
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(global)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_resolve(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(60)))
                .user_agent("Rustymatter")
                .max_idle_connections_per_host(4)
                .build()
        };
        Self {
            inner: Arc::new(Inner {
                base_url: base_url.trim_end_matches('/').to_string(),
                agent: cfg(Some(Duration::from_secs(40))).into(),
                transfer_agent: cfg(None).into(),
            }),
            token: None,
        }
    }

    pub fn with_token(mut self, token: SecretToken) -> Self {
        self.token = Some(token);
        self
    }

    pub fn base_url(&self) -> &str {
        &self.inner.base_url
    }

    pub fn token(&self) -> Option<&SecretToken> {
        self.token.as_ref()
    }

    /// `wss://host/api/v4/websocket` (or `ws://` for plain http servers).
    pub fn websocket_url(&self) -> String {
        let base = &self.inner.base_url;
        let ws = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            format!("wss://{base}")
        };
        format!("{ws}/api/v4/websocket")
    }

    /// REST path → URL. Paths under `/plugins/` are served by a plugin, outside the API root.
    fn url(&self, path: &str) -> String {
        if path.starts_with("/plugins/") {
            return format!("{}{}", self.inner.base_url, path);
        }
        format!("{}/api/v4{}", self.inner.base_url, path)
    }

    // ---- transport ---------------------------------------------------------------------------

    fn send(
        &self,
        method: &str,
        path: &str,
        payload: Payload<'_>,
        transfer: bool,
    ) -> ApiResult<http::Response<ureq::Body>> {
        dev_faults::apply(&self.inner.base_url, method, path)?;
        let agent = if transfer { &self.inner.transfer_agent } else { &self.inner.agent };
        let mut builder = http::Request::builder().method(method).uri(self.url(path));
        if let Some(t) = &self.token {
            builder = builder.header("Authorization", format!("Bearer {}", t.expose()));
        }
        builder = builder.header("X-Requested-With", "XMLHttpRequest");
        let map_build = |e: http::Error| ApiError::Io(e.to_string());
        let result = match payload {
            Payload::None => agent.run(builder.body(()).map_err(map_build)?),
            Payload::Json(bytes) => {
                agent.run(builder.header("Content-Type", "application/json").body(bytes).map_err(map_build)?)
            }
            Payload::Reader { reader, len, content_type } => agent.run(
                builder
                    .header("Content-Type", content_type)
                    .header("Content-Length", len.to_string())
                    .body(ureq::SendBody::from_reader(reader))
                    .map_err(map_build)?,
            ),
        };
        result.map_err(map_ureq_error)
    }

    /// Runs a request, retrying on 429 (honouring `X-Ratelimit-Reset`, at most twice) and mapping errors.
    fn exec(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<http::Response<ureq::Body>> {
        let bytes = match body {
            Some(v) => Some(serde_json::to_vec(v).map_err(|e| ApiError::Io(e.to_string()))?),
            None => None,
        };
        let mut attempt = 0;
        loop {
            let payload = match &bytes {
                Some(b) => Payload::Json(b.clone()),
                None => Payload::None,
            };
            let mut resp = self.send(method, path, payload, false)?;
            let status = resp.status().as_u16();
            if status == 429 && attempt < 2 {
                attempt += 1;
                let wait = resp
                    .headers()
                    .get("X-Ratelimit-Reset")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(1)
                    .clamp(1, 10);
                std::thread::sleep(Duration::from_secs(wait));
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(error_from_response(status, &mut resp));
            }
            return Ok(resp);
        }
    }

    fn json<T: DeserializeOwned>(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<T> {
        let mut resp = self.exec(method, path, body)?;
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| ApiError::Network(e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| ApiError::Decode(format!("{method} {path}: {e}")))
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        self.json("GET", path, None)
    }

    fn post_json<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> ApiResult<T> {
        self.json("POST", path, Some(&to_value(body)?))
    }

    fn put_json<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> ApiResult<T> {
        self.json("PUT", path, Some(&to_value(body)?))
    }

    /// Request whose answer body is ignored (`{"status":"OK"}` or empty).
    fn ok(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<()> {
        self.exec(method, path, body).map(|_| ())
    }

    pub(crate) fn plugin_json<T: DeserializeOwned>(&self, method: &str, path: &str) -> ApiResult<T> {
        self.json(method, &format!("/plugins/com.mattermost.calls{path}"), None)
    }

    pub(crate) fn plugin_ok(&self, method: &str, path: &str) -> ApiResult<()> {
        self.ok(method, &format!("/plugins/com.mattermost.calls{path}"), None)
    }

    fn bytes(&self, path: &str) -> ApiResult<Vec<u8>> {
        let mut resp = self.exec("GET", path, None)?;
        resp.body_mut()
            .with_config()
            .limit(512 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    // ---- system ------------------------------------------------------------------------------

    pub fn ping(&self) -> ApiResult<()> {
        self.ok("GET", "/system/ping", None)
    }

    pub fn client_config(&self) -> ApiResult<ClientConfig> {
        self.get_json("/config/client?format=old")
    }

    pub fn client_license(&self) -> ApiResult<StrMap> {
        self.get_json("/license/client?format=old")
    }

    // ---- auth --------------------------------------------------------------------------------

    /// Password login. `mfa_token` is the 6-digit code when the server asks for it.
    pub fn login(&self, login_id: &str, password: &str, mfa_token: &str, device_id: &str) -> ApiResult<LoginResult> {
        let mut body = json!({ "login_id": login_id, "password": password });
        if !mfa_token.is_empty() {
            body["token"] = json!(mfa_token);
        }
        if !device_id.is_empty() {
            body["device_id"] = json!(device_id);
        }
        let mut resp = self.exec("POST", "/users/login", Some(&body))?;
        let token = resp
            .headers()
            .get("Token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if token.is_empty() {
            return Err(ApiError::Decode("login answer without a session token".into()));
        }
        let user: User = resp.body_mut().read_json().map_err(|e| ApiError::Decode(e.to_string()))?;
        Ok(LoginResult { user, token })
    }

    pub fn logout(&self) -> ApiResult<()> {
        self.ok("POST", "/users/logout", Some(&json!({})))
    }

    // ---- users -------------------------------------------------------------------------------

    pub fn me(&self) -> ApiResult<User> {
        self.get_json("/users/me")
    }

    pub fn user(&self, user_id: &str) -> ApiResult<User> {
        self.get_json(&format!("/users/{}", enc(user_id)))
    }

    pub fn user_by_username(&self, username: &str) -> ApiResult<User> {
        self.get_json(&format!("/users/username/{}", enc(username)))
    }

    /// At most 100 ids per call are recommended.
    pub fn users_by_ids(&self, ids: &[Id]) -> ApiResult<Vec<User>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.post_json("/users/ids", &ids)
    }

    pub fn users_by_usernames(&self, usernames: &[String]) -> ApiResult<Vec<User>> {
        if usernames.is_empty() {
            return Ok(Vec::new());
        }
        self.post_json("/users/usernames", &usernames)
    }

    /// Profiles of a channel's members, sorted by status (page size ≤ 200).
    pub fn users_in_channel(&self, channel_id: &str, page: u32, per_page: u32) -> ApiResult<Vec<User>> {
        self.get_json(
            &Q::new()
                .add("in_channel", channel_id)
                .num("page", page as i64)
                .num("per_page", per_page as i64)
                .add("sort", "status")
                .to("/users"),
        )
    }

    pub fn users_in_team(&self, team_id: &str, page: u32, per_page: u32) -> ApiResult<Vec<User>> {
        self.get_json(
            &Q::new()
                .add("in_team", team_id)
                .num("page", page as i64)
                .num("per_page", per_page as i64)
                .add("sort", "")
                .to("/users"),
        )
    }

    pub fn search_users(
        &self,
        term: &str,
        team_id: Option<&str>,
        in_channel_id: Option<&str>,
        limit: u32,
    ) -> ApiResult<Vec<User>> {
        let mut body = json!({ "term": term, "limit": limit, "allow_inactive": false });
        if let Some(t) = team_id.filter(|t| !t.is_empty()) {
            body["team_id"] = json!(t);
        }
        if let Some(c) = in_channel_id.filter(|c| !c.is_empty()) {
            body["in_channel_id"] = json!(c);
        }
        self.post_json("/users/search", &body)
    }

    /// `@` autocomplete: `users` are in the channel/team, `out_of_channel` are the rest.
    pub fn autocomplete_users(
        &self,
        name: &str,
        team_id: Option<&str>,
        channel_id: Option<&str>,
        limit: u32,
    ) -> ApiResult<UserAutocomplete> {
        let mut q = Q::new().add("in_team", team_id.unwrap_or("")).add("in_channel", channel_id.unwrap_or(""));
        q = q.num("limit", limit as i64);
        // `name` may be empty (list members), so always send it.
        let path = format!("{}&name={}", q.to("/users/autocomplete"), enc(name));
        self.get_json(&path)
    }

    pub fn statuses_by_ids(&self, ids: &[Id]) -> ApiResult<Vec<Status>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.post_json("/users/status/ids", &ids)
    }

    pub fn status(&self, user_id: &str) -> ApiResult<Status> {
        self.get_json(&format!("/users/{}/status", enc(user_id)))
    }

    /// `status`: online | away | dnd | offline. `dnd_end_time` in unix **seconds** (0 = none).
    pub fn set_status(&self, user_id: &str, status: &str, dnd_end_time: i64) -> ApiResult<Status> {
        let mut body = json!({ "user_id": user_id, "status": status });
        if status == "dnd" && dnd_end_time > 0 {
            body["dnd_end_time"] = json!(dnd_end_time);
        }
        self.put_json(&format!("/users/{}/status", enc(user_id)), &body)
    }

    pub fn set_custom_status(&self, status: &CustomStatus) -> ApiResult<()> {
        // `duration` / `expires_at` must be left out when unset ("" is rejected).
        let mut body = json!({ "emoji": status.emoji, "text": status.text });
        if !status.duration.is_empty() {
            body["duration"] = json!(status.duration);
        }
        if !status.expires_at.is_empty() {
            body["expires_at"] = json!(status.expires_at);
        }
        self.ok("PUT", "/users/me/status/custom", Some(&body))
    }

    pub fn clear_custom_status(&self) -> ApiResult<()> {
        self.ok("DELETE", "/users/me/status/custom", None)
    }

    /// Partial update of my profile (`props`, `notify_props`, names, `timezone` …).
    pub fn patch_me(&self, patch: &Value) -> ApiResult<User> {
        self.put_json("/users/me/patch", patch)
    }

    /// Uploads a profile picture (`POST /users/{id}/image`, multipart field `image`); the server
    /// scales and crops it.
    pub fn set_profile_image(&self, user_id: &str, filename: &str, mime_type: &str, bytes: &[u8]) -> ApiResult<()> {
        let boundary = format!("----rustymatter{:016x}{:016x}", fastrand::u64(..), fastrand::u64(..));
        let safe_name = filename.replace(['"', '\r', '\n'], "_");
        let mime = if mime_type.is_empty() { "application/octet-stream" } else { mime_type };
        let mut body = Vec::with_capacity(bytes.len() + 256);
        let _ = write!(
            body,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n"
        );
        body.extend_from_slice(bytes);
        let _ = write!(body, "\r\n--{boundary}--\r\n");
        let len = body.len() as u64;
        let mut reader = std::io::Cursor::new(body);
        let mut resp = self.send(
            "POST",
            &format!("/users/{}/image", enc(user_id)),
            Payload::Reader { reader: &mut reader, len, content_type: format!("multipart/form-data; boundary={boundary}") },
            true,
        )?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(error_from_response(status, &mut resp));
        }
        Ok(())
    }

    pub fn profile_image(&self, user_id: &str, last_picture_update: i64) -> ApiResult<Vec<u8>> {
        self.bytes(&Q::new().num("_", last_picture_update).to(&format!("/users/{}/image", enc(user_id))))
    }

    /// Tell the channel I am typing (REST alternative to the WebSocket action).
    pub fn publish_typing(&self, channel_id: &str, parent_id: &str) -> ApiResult<()> {
        self.ok("POST", "/users/me/typing", Some(&json!({ "channel_id": channel_id, "parent_id": parent_id })))
    }

    // ---- teams -------------------------------------------------------------------------------

    pub fn my_teams(&self) -> ApiResult<Vec<Team>> {
        self.get_json("/users/me/teams")
    }

    pub fn my_team_members(&self) -> ApiResult<Vec<TeamMember>> {
        self.get_json("/users/me/teams/members")
    }

    pub fn my_team_unreads(&self) -> ApiResult<Vec<TeamUnread>> {
        self.get_json("/users/me/teams/unread?include_collapsed_threads=true")
    }

    pub fn team(&self, team_id: &str) -> ApiResult<Team> {
        self.get_json(&format!("/teams/{}", enc(team_id)))
    }

    pub fn team_by_name(&self, name: &str) -> ApiResult<Team> {
        self.get_json(&format!("/teams/name/{}", enc(name)))
    }

    pub fn team_icon(&self, team_id: &str, last_team_icon_update: i64) -> ApiResult<Vec<u8>> {
        self.bytes(&Q::new().num("_", last_team_icon_update).to(&format!("/teams/{}/image", enc(team_id))))
    }

    /// Adds an existing user to a team (`POST /teams/{id}/members`).
    pub fn add_team_member(&self, team_id: &str, user_id: &str) -> ApiResult<TeamMember> {
        self.post_json(&format!("/teams/{}/members", enc(team_id)), &json!({ "team_id": team_id, "user_id": user_id }))
    }

    /// Emails an invitation to join the team to each address (`POST /teams/{id}/invite/email`).
    pub fn invite_by_email(&self, team_id: &str, emails: &[String]) -> ApiResult<()> {
        self.ok("POST", &format!("/teams/{}/invite/email", enc(team_id)), Some(&json!(emails)))
    }

    pub fn leave_team(&self, team_id: &str, user_id: &str) -> ApiResult<()> {
        self.ok("DELETE", &format!("/teams/{}/members/{}", enc(team_id), enc(user_id)), None)
    }

    // ---- channels ----------------------------------------------------------------------------

    /// My channels in a team (includes DMs/GMs).
    pub fn my_channels(&self, team_id: &str) -> ApiResult<Vec<Channel>> {
        self.get_json(&format!("/users/me/teams/{}/channels?include_deleted=false", enc(team_id)))
    }

    pub fn my_channel_members(&self, team_id: &str) -> ApiResult<Vec<ChannelMember>> {
        self.get_json(&format!("/users/me/teams/{}/channels/members", enc(team_id)))
    }

    /// All my channels across teams, including DMs/GMs (`GET /users/me/channels`).
    pub fn all_my_channels(&self) -> ApiResult<Vec<Channel>> {
        self.get_json("/users/me/channels?include_deleted=false")
    }

    /// One page of all my channel memberships across teams.
    pub fn all_my_channel_members(&self, page: u32, per_page: u32) -> ApiResult<Vec<ChannelMember>> {
        self.get_json(&format!("/users/me/channel_members?page={page}&per_page={per_page}"))
    }

    pub fn channel(&self, channel_id: &str) -> ApiResult<Channel> {
        self.get_json(&format!("/channels/{}", enc(channel_id)))
    }

    pub fn channel_by_name(&self, team_id: &str, name: &str) -> ApiResult<Channel> {
        self.get_json(&format!("/teams/{}/channels/name/{}", enc(team_id), enc(name)))
    }

    pub fn my_channel_member(&self, channel_id: &str) -> ApiResult<ChannelMember> {
        self.get_json(&format!("/channels/{}/members/me", enc(channel_id)))
    }

    /// Marks `channel_id` as read (and tells the server which channel I left).
    pub fn view_channel(&self, channel_id: &str, prev_channel_id: &str) -> ApiResult<()> {
        self.ok(
            "POST",
            "/channels/members/me/view",
            Some(&json!({
                "channel_id": channel_id,
                "prev_channel_id": prev_channel_id,
                "collapsed_threads_supported": true,
            })),
        )
    }

    pub fn channel_stats(&self, channel_id: &str) -> ApiResult<ChannelStats> {
        self.get_json(&format!("/channels/{}/stats", enc(channel_id)))
    }

    pub fn channel_members(&self, channel_id: &str, page: u32, per_page: u32) -> ApiResult<Vec<ChannelMember>> {
        self.get_json(&format!("/channels/{}/members?page={page}&per_page={per_page}", enc(channel_id)))
    }

    pub fn channel_unread(&self, channel_id: &str) -> ApiResult<ChannelUnread> {
        self.get_json(&format!("/users/me/channels/{}/unread", enc(channel_id)))
    }

    /// `kind`: Open or Private. `name` is the URL slug.
    pub fn create_channel(
        &self,
        team_id: &str,
        name: &str,
        display_name: &str,
        purpose: &str,
        header: &str,
        kind: ChannelType,
    ) -> ApiResult<Channel> {
        self.post_json(
            "/channels",
            &json!({
                "team_id": team_id, "name": name, "display_name": display_name,
                "purpose": purpose, "header": header, "type": kind.as_str(),
            }),
        )
    }

    pub fn add_channel_member(&self, channel_id: &str, user_id: &str) -> ApiResult<ChannelMember> {
        self.post_json(&format!("/channels/{}/members", enc(channel_id)), &json!({ "user_id": user_id }))
    }

    pub fn remove_channel_member(&self, channel_id: &str, user_id: &str) -> ApiResult<()> {
        self.ok("DELETE", &format!("/channels/{}/members/{}", enc(channel_id), enc(user_id)), None)
    }

    /// Partial update: `display_name`, `name`, `header`, `purpose`.
    pub fn patch_channel(&self, channel_id: &str, patch: &Value) -> ApiResult<Channel> {
        self.put_json(&format!("/channels/{}/patch", enc(channel_id)), patch)
    }

    pub fn archive_channel(&self, channel_id: &str) -> ApiResult<()> {
        self.ok("DELETE", &format!("/channels/{}", enc(channel_id)), None)
    }

    pub fn update_channel_notify_props(&self, channel_id: &str, user_id: &str, props: &StrMap) -> ApiResult<()> {
        self.ok(
            "PUT",
            &format!("/channels/{}/members/{}/notify_props", enc(channel_id), enc(user_id)),
            Some(&to_value(props)?),
        )
    }

    /// Creates (or returns) the DM channel between two users (the same id twice = notes to self).
    pub fn create_direct_channel(&self, user_a: &str, user_b: &str) -> ApiResult<Channel> {
        self.post_json("/channels/direct", &json!([user_a, user_b]))
    }

    pub fn create_group_channel(&self, user_ids: &[Id]) -> ApiResult<Channel> {
        self.post_json("/channels/group", &user_ids)
    }

    /// Public channels (and my private ones) matching `term`.
    pub fn search_channels(&self, team_id: &str, term: &str) -> ApiResult<Vec<Channel>> {
        self.post_json(&format!("/teams/{}/channels/search", enc(team_id)), &json!({ "term": term }))
    }

    pub fn autocomplete_channels(&self, team_id: &str, name: &str) -> ApiResult<Vec<Channel>> {
        self.get_json(&format!("/teams/{}/channels/autocomplete?name={}", enc(team_id), enc(name)))
    }

    /// Public channels of a team, paged.
    pub fn public_channels(&self, team_id: &str, page: u32, per_page: u32) -> ApiResult<Vec<Channel>> {
        self.get_json(&format!("/teams/{}/channels?page={page}&per_page={per_page}", enc(team_id)))
    }

    pub fn archived_channels(&self, team_id: &str, page: u32, per_page: u32) -> ApiResult<Vec<Channel>> {
        self.get_json(&format!("/teams/{}/channels/deleted?page={page}&per_page={per_page}", enc(team_id)))
    }

    // ---- sidebar categories ------------------------------------------------------------------

    pub fn categories(&self, team_id: &str) -> ApiResult<SidebarCategories> {
        self.get_json(&format!("/users/me/teams/{}/channels/categories", enc(team_id)))
    }

    pub fn create_category(&self, team_id: &str, user_id: &str, display_name: &str) -> ApiResult<SidebarCategory> {
        self.post_json(
            &format!("/users/me/teams/{}/channels/categories", enc(team_id)),
            &json!({
                "user_id": user_id, "team_id": team_id, "display_name": display_name,
                "type": "custom", "channel_ids": [],
            }),
        )
    }

    pub fn update_categories(&self, team_id: &str, categories: &[SidebarCategory]) -> ApiResult<Vec<SidebarCategory>> {
        self.put_json(&format!("/users/me/teams/{}/channels/categories", enc(team_id)), &categories)
    }

    pub fn update_category(&self, team_id: &str, category: &SidebarCategory) -> ApiResult<SidebarCategory> {
        self.put_json(
            &format!("/users/me/teams/{}/channels/categories/{}", enc(team_id), enc(&category.id)),
            category,
        )
    }

    pub fn delete_category(&self, team_id: &str, category_id: &str) -> ApiResult<()> {
        self.ok(
            "DELETE",
            &format!("/users/me/teams/{}/channels/categories/{}", enc(team_id), enc(category_id)),
            None,
        )
    }

    pub fn category_order(&self, team_id: &str) -> ApiResult<Vec<Id>> {
        self.get_json(&format!("/users/me/teams/{}/channels/categories/order", enc(team_id)))
    }

    pub fn update_category_order(&self, team_id: &str, order: &[Id]) -> ApiResult<Vec<Id>> {
        self.put_json(&format!("/users/me/teams/{}/channels/categories/order", enc(team_id)), &order)
    }

    // ---- preferences -------------------------------------------------------------------------

    pub fn preferences(&self) -> ApiResult<Vec<Preference>> {
        self.get_json("/users/me/preferences")
    }

    pub fn save_preferences(&self, prefs: &[Preference]) -> ApiResult<()> {
        self.ok("PUT", "/users/me/preferences", Some(&to_value(&prefs)?))
    }

    pub fn delete_preferences(&self, prefs: &[Preference]) -> ApiResult<()> {
        self.ok("POST", "/users/me/preferences/delete", Some(&to_value(&prefs)?))
    }

    // ---- posts -------------------------------------------------------------------------------

    pub fn posts(&self, channel_id: &str, q: &PostsQuery) -> ApiResult<PostList> {
        let mut query = Q::new();
        if let Some(since) = q.since {
            query = query.num("since", since);
        } else {
            query = query.num("page", q.page as i64).num("per_page", q.per_page.max(1) as i64);
            query = query.add("before", q.before.as_deref().unwrap_or(""));
            query = query.add("after", q.after.as_deref().unwrap_or(""));
        }
        query = query.flag("collapsedThreads", q.collapsed_threads).flag("collapsedThreadsExtended", q.collapsed_threads);
        self.get_json(&query.to(&format!("/channels/{}/posts", enc(channel_id))))
    }

    /// Posts around my oldest unread post in the channel.
    pub fn posts_around_unread(
        &self,
        channel_id: &str,
        limit_before: u32,
        limit_after: u32,
        collapsed_threads: bool,
    ) -> ApiResult<PostList> {
        let q = Q::new()
            .num("limit_before", limit_before as i64)
            .num("limit_after", limit_after.max(1) as i64)
            .add("skipFetchThreads", "false")
            .flag("collapsedThreads", collapsed_threads)
            .flag("collapsedThreadsExtended", collapsed_threads);
        self.get_json(&q.to(&format!("/users/me/channels/{}/posts/unread", enc(channel_id))))
    }

    pub fn post(&self, post_id: &str) -> ApiResult<Post> {
        self.get_json(&format!("/posts/{}", enc(post_id)))
    }

    pub fn posts_by_ids(&self, ids: &[Id]) -> ApiResult<Vec<Post>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.post_json("/posts/ids", &ids)
    }

    /// The posts of `ids` that exist, and the time up to which the server withholds posts
    /// (history limit; 0 = none): a missing post is only known to be deleted if it is newer.
    pub fn existing_posts(&self, ids: &[Id]) -> ApiResult<(Vec<Post>, i64)> {
        if ids.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let mut resp = match self.exec("POST", "/posts/ids", Some(&to_value(&ids)?)) {
            // Mattermost's own answer when none of them exist (not a proxy's, and not that of a
            // server without this endpoint).
            Err(e) if e.is_not_found() && !e.id().is_empty() && e.id() != "api.context.404.app_error" => return Ok((Vec::new(), 0)),
            r => r?,
        };
        let withheld = resp
            .headers()
            .get("First-Inaccessible-Post-Time")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| ApiError::Network(e.to_string()))?;
        let posts = serde_json::from_slice(&bytes).map_err(|e| ApiError::Decode(format!("POST /posts/ids: {e}")))?;
        Ok((posts, withheld))
    }

    /// Creates a post. Only the relevant fields of `post` are sent.
    pub fn create_post(&self, post: &Post) -> ApiResult<Post> {
        let mut body = json!({
            "channel_id": post.channel_id,
            "message": post.message,
            "root_id": post.root_id,
            "file_ids": post.file_ids,
            "props": post.props,
            "pending_post_id": post.pending_post_id,
        });
        if !post.kind.is_empty() {
            body["type"] = json!(post.kind);
        }
        if let Some(p) = &post.metadata.priority {
            body["metadata"] = json!({ "priority": p });
        }
        self.post_json("/posts", &body)
    }

    /// Partial update: `message`, `props`, `file_ids`, `is_pinned`.
    pub fn patch_post(&self, post_id: &str, patch: &Value) -> ApiResult<Post> {
        self.put_json(&format!("/posts/{}/patch", enc(post_id)), patch)
    }

    pub fn delete_post(&self, post_id: &str) -> ApiResult<()> {
        self.ok("DELETE", &format!("/posts/{}", enc(post_id)), None)
    }

    pub fn pin_post(&self, post_id: &str, pinned: bool) -> ApiResult<()> {
        let action = if pinned { "pin" } else { "unpin" };
        self.ok("POST", &format!("/posts/{}/{action}", enc(post_id)), Some(&json!({})))
    }

    /// The whole thread of a post (root + replies).
    pub fn thread(&self, post_id: &str, collapsed_threads: bool) -> ApiResult<PostList> {
        let q = Q::new()
            .add("skipFetchThreads", "false")
            .flag("collapsedThreads", collapsed_threads)
            .flag("collapsedThreadsExtended", collapsed_threads);
        self.get_json(&q.to(&format!("/posts/{}/thread", enc(post_id))))
    }

    /// `team_id` None searches all teams. `page` starts at 0.
    pub fn search_posts(
        &self,
        team_id: Option<&str>,
        terms: &str,
        is_or_search: bool,
        page: u32,
        per_page: u32,
        time_zone_offset_s: i32,
    ) -> ApiResult<PostList> {
        let body = json!({
            "terms": terms, "is_or_search": is_or_search, "include_deleted_channels": false,
            "time_zone_offset": time_zone_offset_s, "page": page, "per_page": per_page,
        });
        match team_id.filter(|t| !t.is_empty()) {
            Some(t) => self.post_json(&format!("/teams/{}/posts/search", enc(t)), &body),
            None => self.post_json("/posts/search", &body),
        }
    }

    pub fn search_files(
        &self,
        team_id: Option<&str>,
        terms: &str,
        page: u32,
        per_page: u32,
    ) -> ApiResult<FileSearchResults> {
        let body = json!({
            "terms": terms, "is_or_search": false, "include_deleted_channels": false,
            "page": page, "per_page": per_page,
        });
        match team_id.filter(|t| !t.is_empty()) {
            Some(t) => self.post_json(&format!("/teams/{}/files/search", enc(t)), &body),
            None => self.post_json("/files/search", &body),
        }
    }

    /// Saved ("flagged") posts.
    pub fn flagged_posts(&self, page: u32, per_page: u32) -> ApiResult<PostList> {
        self.get_json(&format!("/users/me/posts/flagged?page={page}&per_page={per_page}"))
    }

    pub fn pinned_posts(&self, channel_id: &str) -> ApiResult<PostList> {
        self.get_json(&format!("/channels/{}/pinned", enc(channel_id)))
    }

    /// Marks the channel unread from this post on.
    pub fn set_post_unread(&self, post_id: &str) -> ApiResult<ChannelUnread> {
        self.post_json(
            &format!("/users/me/posts/{}/set_unread", enc(post_id)),
            &json!({ "collapsed_threads_supported": true }),
        )
    }

    pub fn post_edit_history(&self, post_id: &str) -> ApiResult<Vec<Post>> {
        self.get_json(&format!("/posts/{}/edit_history", enc(post_id)))
    }

    /// Triggers an interactive message button.
    pub fn do_post_action(&self, post_id: &str, action_id: &str) -> ApiResult<()> {
        self.do_post_action_with(post_id, action_id, None)
    }

    /// Acknowledge a post that requested it (priority "request acknowledgement").
    pub fn acknowledge_post(&self, user_id: &str, post_id: &str, ack: bool) -> ApiResult<()> {
        let path = format!("/users/{}/posts/{}/ack", enc(user_id), enc(post_id));
        if ack { self.ok("POST", &path, Some(&json!({}))) } else { self.ok("DELETE", &path, None) }
    }

    /// Interactive message action; `selected_option` for select menus.
    pub fn do_post_action_with(&self, post_id: &str, action_id: &str, selected_option: Option<&str>) -> ApiResult<()> {
        let body = match selected_option {
            Some(v) => json!({ "selected_option": v }),
            None => json!({}),
        };
        self.ok("POST", &format!("/posts/{}/actions/{}", enc(post_id), enc(action_id)), Some(&body))
    }

    // ---- reactions ---------------------------------------------------------------------------

    pub fn add_reaction(&self, user_id: &str, post_id: &str, emoji_name: &str) -> ApiResult<Reaction> {
        self.post_json("/reactions", &json!({ "user_id": user_id, "post_id": post_id, "emoji_name": emoji_name }))
    }

    pub fn remove_reaction(&self, user_id: &str, post_id: &str, emoji_name: &str) -> ApiResult<()> {
        self.ok(
            "DELETE",
            &format!("/users/{}/posts/{}/reactions/{}", enc(user_id), enc(post_id), enc(emoji_name)),
            None,
        )
    }

    // ---- files -------------------------------------------------------------------------------

    /// Multipart upload of one file. `progress(sent, total)` is called as bytes go out; setting
    /// `cancel` aborts with `ApiError::Cancelled`.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_file(
        &self,
        channel_id: &str,
        filename: &str,
        mime_type: &str,
        reader: &mut dyn Read,
        size: u64,
        client_id: &str,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> ApiResult<FileUploadResponse> {
        let boundary = format!("----rustymatter{:016x}{:016x}", fastrand::u64(..), fastrand::u64(..));
        let mut head = Vec::new();
        for (name, value) in [("channel_id", channel_id), ("client_ids", client_id)] {
            if value.is_empty() {
                continue;
            }
            let _ = write!(head, "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n");
        }
        let safe_name = filename.replace(['"', '\r', '\n'], "_");
        let mime = if mime_type.is_empty() { "application/octet-stream" } else { mime_type };
        let _ = write!(
            head,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n"
        );
        let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
        let total = head.len() as u64 + size + tail.len() as u64;
        let mut body = ProgressReader {
            inner: std::io::Cursor::new(head).chain(reader.take(size)).chain(std::io::Cursor::new(tail)),
            sent: 0,
            total,
            cancel,
            progress,
        };
        let result = self.send(
            "POST",
            "/files",
            Payload::Reader {
                reader: &mut body,
                len: total,
                content_type: format!("multipart/form-data; boundary={boundary}"),
            },
            true,
        );
        if cancel.load(Ordering::Relaxed) {
            return Err(ApiError::Cancelled);
        }
        let mut resp = result?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(error_from_response(status, &mut resp));
        }
        resp.body_mut().read_json().map_err(|e| ApiError::Decode(e.to_string()))
    }

    pub fn file_info(&self, file_id: &str) -> ApiResult<FileInfo> {
        self.get_json(&format!("/files/{}/info", enc(file_id)))
    }

    pub fn file_bytes(&self, file_id: &str) -> ApiResult<Vec<u8>> {
        self.bytes(&format!("/files/{}", enc(file_id)))
    }

    pub fn file_thumbnail(&self, file_id: &str) -> ApiResult<Vec<u8>> {
        self.bytes(&format!("/files/{}/thumbnail", enc(file_id)))
    }

    pub fn file_preview(&self, file_id: &str) -> ApiResult<Vec<u8>> {
        self.bytes(&format!("/files/{}/preview", enc(file_id)))
    }

    pub fn file_public_link(&self, file_id: &str) -> ApiResult<String> {
        let v: Value = self.get_json(&format!("/files/{}/link", enc(file_id)))?;
        Ok(v.get("link").and_then(|l| l.as_str()).unwrap_or("").to_string())
    }

    /// Streams a file to `dest` (written to `dest.part` first, then renamed).
    pub fn download_file(
        &self,
        file_id: &str,
        dest: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> ApiResult<()> {
        self.download_path(&format!("/files/{}", enc(file_id)), dest, cancel, progress)
    }

    /// Streams any API path (below `/api/v4`) to a file.
    pub fn download_path(
        &self,
        path: &str,
        dest: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> ApiResult<()> {
        let mut resp = self.send("GET", path, Payload::None, true)?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(error_from_response(status, &mut resp));
        }
        let total = resp.body().content_length();
        let io = |e: std::io::Error| ApiError::Io(e.to_string());
        let mut part = dest.as_os_str().to_owned();
        part.push(".part");
        let part = std::path::PathBuf::from(part);
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let result = (|| {
            let mut file = std::fs::File::create(&part).map_err(io)?;
            let mut reader = resp.body_mut().with_config().limit(u64::MAX).reader();
            let mut buf = vec![0u8; 64 * 1024];
            let mut done = 0u64;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ApiError::Cancelled);
                }
                let n = reader.read(&mut buf).map_err(|e| ApiError::Network(e.to_string()))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n]).map_err(io)?;
                done += n as u64;
                progress(done, total);
            }
            file.flush().map_err(io)?;
            Ok(())
        })();
        match result {
            Ok(()) => std::fs::rename(&part, dest).map_err(io),
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }

    // ---- emoji -------------------------------------------------------------------------------

    pub fn custom_emoji(&self, page: u32, per_page: u32) -> ApiResult<Vec<CustomEmoji>> {
        self.get_json(&format!("/emoji?page={page}&per_page={per_page}&sort=name"))
    }

    pub fn custom_emoji_by_name(&self, name: &str) -> ApiResult<CustomEmoji> {
        self.get_json(&format!("/emoji/name/{}", enc(name)))
    }

    pub fn custom_emoji_image(&self, emoji_id: &str) -> ApiResult<Vec<u8>> {
        self.bytes(&format!("/emoji/{}/image", enc(emoji_id)))
    }

    pub fn autocomplete_emoji(&self, name: &str) -> ApiResult<Vec<CustomEmoji>> {
        self.get_json(&format!("/emoji/autocomplete?name={}", enc(name)))
    }

    // ---- threads (collapsed reply threads) ---------------------------------------------------

    /// Followed threads of a team, newest reply first. `before`: thread id to page from.
    pub fn user_threads(
        &self,
        team_id: &str,
        unread_only: bool,
        page_size: u32,
        before: Option<&str>,
        since: Option<i64>,
    ) -> ApiResult<UserThreads> {
        let mut q = Q::new()
            .add("extended", "true")
            .num("per_page", page_size as i64)
            .flag("unread", unread_only)
            .add("before", before.unwrap_or(""));
        if let Some(s) = since {
            q = q.num("since", s).add("deleted", "true");
        }
        self.get_json(&q.to(&format!("/users/me/teams/{}/threads", enc(team_id))))
    }

    /// Totals only (cheap; for badges).
    pub fn user_thread_totals(&self, team_id: &str) -> ApiResult<UserThreads> {
        self.get_json(&format!("/users/me/teams/{}/threads?totalsOnly=true", enc(team_id)))
    }

    pub fn user_thread(&self, team_id: &str, thread_id: &str) -> ApiResult<UserThread> {
        self.get_json(&format!("/users/me/teams/{}/threads/{}?extended=true", enc(team_id), enc(thread_id)))
    }

    pub fn follow_thread(&self, team_id: &str, thread_id: &str, follow: bool) -> ApiResult<()> {
        let method = if follow { "PUT" } else { "DELETE" };
        self.ok(method, &format!("/users/me/teams/{}/threads/{}/following", enc(team_id), enc(thread_id)), None)
    }

    pub fn mark_thread_read(&self, team_id: &str, thread_id: &str, timestamp: i64) -> ApiResult<()> {
        self.ok(
            "PUT",
            &format!("/users/me/teams/{}/threads/{}/read/{timestamp}", enc(team_id), enc(thread_id)),
            None,
        )
    }

    pub fn set_thread_unread(&self, team_id: &str, thread_id: &str, post_id: &str) -> ApiResult<()> {
        self.ok(
            "POST",
            &format!("/users/me/teams/{}/threads/{}/set_unread/{}", enc(team_id), enc(thread_id), enc(post_id)),
            None,
        )
    }

    pub fn mark_all_threads_read(&self, team_id: &str) -> ApiResult<()> {
        self.ok("PUT", &format!("/users/me/teams/{}/threads/read", enc(team_id)), None)
    }

    // ---- slash commands ----------------------------------------------------------------------

    pub fn commands(&self, team_id: &str) -> ApiResult<Vec<Command>> {
        self.get_json(&format!("/commands?team_id={}", enc(team_id)))
    }

    /// Commands the user can autocomplete in a team (system + custom).
    pub fn autocomplete_commands(&self, team_id: &str) -> ApiResult<Vec<Command>> {
        self.get_json(&format!("/teams/{}/commands/autocomplete", enc(team_id)))
    }

    pub fn command_suggestions(
        &self,
        team_id: &str,
        channel_id: &str,
        root_id: &str,
        user_input: &str,
    ) -> ApiResult<Vec<CommandSuggestion>> {
        let q = Q::new().add("user_input", user_input).add("channel_id", channel_id).add("root_id", root_id);
        self.get_json(&q.to(&format!("/teams/{}/commands/autocomplete_suggestions", enc(team_id))))
    }

    pub fn execute_command(
        &self,
        team_id: &str,
        channel_id: &str,
        root_id: &str,
        command: &str,
    ) -> ApiResult<CommandResponse> {
        let mut body = json!({ "command": command, "channel_id": channel_id });
        if !team_id.is_empty() {
            body["team_id"] = json!(team_id);
        }
        if !root_id.is_empty() {
            body["root_id"] = json!(root_id);
        }
        self.post_json("/commands/execute", &body)
    }

    // ---- server-synced drafts ----------------------------------------------------------------

    pub fn drafts(&self, team_id: &str) -> ApiResult<Vec<ServerDraft>> {
        self.get_json(&format!("/users/me/teams/{}/drafts", enc(team_id)))
    }

    pub fn upsert_draft(&self, draft: &ServerDraft) -> ApiResult<ServerDraft> {
        self.post_json("/drafts", draft)
    }

    pub fn delete_draft(&self, channel_id: &str, root_id: &str) -> ApiResult<()> {
        let path = if root_id.is_empty() {
            format!("/users/me/channels/{}/drafts", enc(channel_id))
        } else {
            format!("/users/me/channels/{}/drafts/{}", enc(channel_id), enc(root_id))
        };
        self.ok("DELETE", &path, None)
    }

    // ---- misc --------------------------------------------------------------------------------

    /// API path (below `/api/v4`) of the image proxy for an external URL.
    pub fn image_proxy_path(url: &str) -> String {
        format!("/image?url={}", enc(url))
    }

    pub fn open_graph(&self, url: &str) -> ApiResult<OpenGraph> {
        self.post_json("/opengraph", &json!({ "url": url }))
    }

    /// GET an absolute URL without credentials (external images when there is no image proxy).
    /// Only public addresses are fetched (no loopback, private, link-local … targets, unless the
    /// Mattermost server itself lives there), redirects are followed by hand and checked the
    /// same way, and nothing is written past `max_bytes`.
    pub fn fetch_external(&self, url: &str, dest: &Path, max_bytes: u64) -> ApiResult<()> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(40)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .user_agent("Rustymatter")
            .build()
            .into();
        let server_host = host_of(&self.inner.base_url).map(str::to_ascii_lowercase);
        let mut url = url.to_string();
        for _ in 0..5 {
            if !external_target_allowed(&url, server_host.as_deref()) {
                return Err(ApiError::Io("image address not allowed".into()));
            }
            let req = http::Request::builder()
                .method("GET")
                .uri(&url)
                .body(())
                .map_err(|e| ApiError::Io(e.to_string()))?;
            let mut resp = agent.run(req).map_err(map_ureq_error)?;
            let status = resp.status().as_u16();
            if (300..400).contains(&status) {
                let location = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                url = resolve_location(&url, &location).ok_or_else(|| ApiError::Io("bad redirect".into()))?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(ApiError::Server { status, id: String::new(), message: format!("HTTP {status}") });
            }
            let bytes = resp
                .body_mut()
                .with_config()
                .limit(max_bytes)
                .read_to_vec()
                .map_err(|e| ApiError::Network(e.to_string()))?;
            if let Some(dir) = dest.parent() {
                std::fs::create_dir_all(dir).map_err(|e| ApiError::Io(e.to_string()))?;
            }
            return std::fs::write(dest, bytes).map_err(|e| ApiError::Io(e.to_string()));
        }
        Err(ApiError::Io("too many redirects".into()))
    }

    /// Any admin/other endpoint not covered by a typed method (tests, config toggles).
    pub fn raw_json(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<Value> {
        let mut resp = self.exec(method, path, body)?;
        let bytes = resp.body_mut().read_to_vec().map_err(|e| ApiError::Network(e.to_string()))?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| ApiError::Decode(e.to_string()))
    }
}

struct ProgressReader<'a, R: Read> {
    inner: R,
    sent: u64,
    total: u64,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(u64, u64),
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.sent += n as u64;
        (self.progress)(self.sent, self.total);
        Ok(n)
    }
}

fn to_value(v: &impl Serialize) -> ApiResult<Value> {
    serde_json::to_value(v).map_err(|e| ApiError::Io(e.to_string()))
}

fn map_ureq_error(e: ureq::Error) -> ApiError {
    match e {
        ureq::Error::StatusCode(status) => {
            ApiError::Server { status, id: String::new(), message: format!("HTTP {status}") }
        }
        ureq::Error::Http(e) => ApiError::Io(e.to_string()),
        ureq::Error::BadUri(u) => ApiError::Io(format!("bad address: {u}")),
        other => ApiError::Network(other.to_string()),
    }
}

fn error_from_response(status: u16, resp: &mut http::Response<ureq::Body>) -> ApiError {
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Body {
        id: String,
        message: String,
    }
    let body: Body = resp
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let message = if body.message.is_empty() { format!("The server answered with HTTP {status}") } else { body.message };
    if status == 401 {
        ApiError::Auth { id: body.id, message }
    } else {
        ApiError::Server { status, id: body.id, message }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_server_url("chat.example.com").as_deref(), Some("https://chat.example.com"));
        assert_eq!(normalize_server_url(" https://Chat.Example.com/team/channels/x?y ").as_deref(), Some("https://chat.example.com"));
        assert_eq!(normalize_server_url("http://127.0.0.1:8065/").as_deref(), Some("http://127.0.0.1:8065"));
        assert_eq!(normalize_server_url("localhost:8065").as_deref(), Some("http://localhost:8065"));
        assert_eq!(normalize_server_url("ftp://x"), None);
        assert_eq!(normalize_server_url("   "), None);
        assert_eq!(normalize_server_url("https://user@evil"), None);
    }

    #[test]
    fn websocket_urls() {
        assert_eq!(Client::new("https://a.b").websocket_url(), "wss://a.b/api/v4/websocket");
        assert_eq!(Client::new("http://127.0.0.1:8065/").websocket_url(), "ws://127.0.0.1:8065/api/v4/websocket");
    }

    #[test]
    fn query_builder_skips_empty() {
        assert_eq!(Q::new().add("a", "").add("b", "x y").num("c", 3).flag("d", false).to("/p"), "/p?b=x%20y&c=3");
        assert_eq!(Q::new().to("/p"), "/p");
    }

    #[test]
    fn token_is_redacted() {
        let t = SecretToken::new("abc123secret");
        assert!(!format!("{t:?}").contains("abc123"));
    }
}

/// Host part of an `http(s)://` URL (no port, brackets kept off IPv6).
fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next();
    }
    authority.split(':').next().filter(|h| !h.is_empty())
}

/// An address on the public internet (not loopback, private, link-local, CGNAT, multicast,
/// unspecified, documentation or unique-local).
fn is_public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80)
        }
    }
}

/// Whether an external image URL may be fetched: `http(s)`, and every address its host
/// resolves to is public, except for the Mattermost server's own host.
fn external_target_allowed(url: &str, server_host: Option<&str>) -> bool {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    let Some(host) = host_of(url) else { return false };
    if server_host.is_some_and(|s| s == host.to_ascii_lowercase()) {
        return true;
    }
    let port = if lower.starts_with("https://") { 443 } else { 80 };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return is_public_ip(ip);
    }
    use std::net::ToSocketAddrs as _;
    match (host, port).to_socket_addrs() {
        Ok(addrs) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty() && addrs.iter().all(|a| is_public_ip(a.ip()))
        }
        Err(_) => false,
    }
}

/// A redirect's `Location` made absolute against the URL that answered it.
fn resolve_location(base: &str, location: &str) -> Option<String> {
    if location.is_empty() {
        return None;
    }
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(location.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(net) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{net}"));
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if location.starts_with('/') {
        return Some(format!("{scheme}://{authority}{location}"));
    }
    let path = rest[authority.len()..].split(['?', '#']).next().unwrap_or("");
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    Some(format!("{scheme}://{authority}{dir}/{location}"))
}

#[cfg(test)]
mod external_fetch_tests {
    use super::*;

    #[test]
    fn private_and_local_targets_are_refused() {
        for url in [
            "http://127.0.0.1/x.png",
            "http://localhost/x.png",
            "http://192.168.1.1/admin",
            "http://10.0.0.5/x",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/x",
            "http://[fd00::1]/x",
            "http://100.64.0.1/x",
            "http://0.0.0.0/x",
            "file:///etc/passwd",
            "ftp://example.test/x",
        ] {
            assert!(!external_target_allowed(url, None), "{url}");
        }
        assert!(external_target_allowed("https://93.184.215.14/x.png", None));
        // The Mattermost server's own host is fine (a local test server serves its images).
        assert!(external_target_allowed("http://127.0.0.1:8065/x.png", Some("127.0.0.1")));
    }

    #[test]
    fn redirect_locations_resolve() {
        assert_eq!(resolve_location("https://a.example.test/p/q.png", "/r.png").as_deref(), Some("https://a.example.test/r.png"));
        assert_eq!(resolve_location("https://a.example.test/p/q.png", "r.png").as_deref(), Some("https://a.example.test/p/r.png"));
        assert_eq!(resolve_location("https://a.example.test/p", "//b.example.test/x").as_deref(), Some("https://b.example.test/x"));
        assert_eq!(resolve_location("https://a.example.test/", "http://127.0.0.1/").as_deref(), Some("http://127.0.0.1/"));
        assert_eq!(host_of("https://user@[::1]:8080/x"), Some("::1"));
    }
}

/// Fault injection for testing against a local development server only (never applies to any
/// other server). `RUSTYMATTER_DEV_FAULTS=<file>`: while that file exists, each of its lines
/// `fail <METHOD|*> <path prefix>` or `delay <ms> <METHOD|*> <path prefix>` (path below
/// `/api/v4`) makes matching requests fail as if offline or wait first.
mod dev_faults {
    use super::{ApiError, ApiResult};
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::time::Duration;

    fn file() -> Option<&'static PathBuf> {
        static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
        FILE.get_or_init(|| std::env::var_os("RUSTYMATTER_DEV_FAULTS").filter(|v| !v.is_empty()).map(PathBuf::from)).as_ref()
    }

    fn local(base_url: &str) -> bool {
        let host = base_url.split("://").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("");
        matches!(host, "127.0.0.1" | "localhost")
    }

    pub(super) fn apply(base_url: &str, method: &str, path: &str) -> ApiResult<()> {
        let Some(file) = file() else { return Ok(()) };
        if !local(base_url) {
            return Ok(());
        }
        let Ok(rules) = std::fs::read_to_string(file) else { return Ok(()) };
        for line in rules.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let (delay, rest) = match words.as_slice() {
                ["fail", rest @ ..] => (None, rest),
                ["delay", ms, rest @ ..] => (ms.parse::<u64>().ok(), rest),
                _ => continue,
            };
            let [m, prefix] = rest else { continue };
            if (*m != "*" && !m.eq_ignore_ascii_case(method)) || !path.starts_with(prefix) {
                continue;
            }
            match delay {
                Some(ms) => std::thread::sleep(Duration::from_millis(ms)),
                None => return Err(ApiError::Network(format!("dev fault: {method} {path} blocked"))),
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn only_local_servers() {
            assert!(super::local("http://127.0.0.1:8065"));
            assert!(super::local("http://localhost:8065"));
            assert!(!super::local("https://chat.example.com"));
            assert!(!super::local("https://127.0.0.1.example.com"));
        }
    }
}
