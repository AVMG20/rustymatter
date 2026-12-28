//! WebSocket connection on a dedicated thread (DESIGN.md §5.11).
//!
//! The thread blocks in `mio::Poll` on the socket and a waker, so it uses no CPU while idle and
//! can still be woken for commands (typing, retry now, close). Reconnect with backoff, liveness
//! pings and reliable-websocket resume all happen inside the thread; the GPUI side just awaits
//! `SocketHandle::events()`.

use crate::client::{Client, SecretToken};
use crate::models::{WsEvent, WsMessage};
#[cfg(unix)]
use mio::unix::SourceFd;
use mio::{Events, Interest, Poll, Token, Waker};
use serde_json::json;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Connector, Message, WebSocket};

#[derive(Debug, Clone, PartialEq)]
pub enum SocketEvent {
    /// Authenticated and receiving events. `resumed` = the server replayed everything we missed,
    /// so no catch-up sync is needed. `connection_id` is the server's id for this connection.
    Connected { resumed: bool, connection_id: String },
    /// The connection dropped or could not be established. `retry_in` = time until the next attempt.
    Disconnected { reason: String, retry_in: Option<Duration>, attempt: u32 },
    /// The token was rejected. The thread waits for `retry_now` (with a new handle after re-login).
    AuthFailed,
    Event(WsEvent),
}

/// `data` of an action sent with `SocketHandle::send_action`.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionData {
    Json(serde_json::Value),
    /// Sent as a binary (MessagePack) frame with `data: { "data": <bytes> }`: the server only hands
    /// bytes to plugins that way.
    Bytes(Vec<u8>),
}

enum Cmd {
    Typing { channel_id: String, parent_id: String },
    Action { action: String, data: ActionData },
    RetryNow,
    Close,
}

/// Handle to the socket thread. Dropping it closes the connection.
pub struct SocketHandle {
    cmd: mpsc::Sender<Cmd>,
    waker: Arc<Waker>,
    events: async_channel::Receiver<SocketEvent>,
}

impl SocketHandle {
    /// Await this on the UI side.
    pub fn events(&self) -> async_channel::Receiver<SocketEvent> {
        self.events.clone()
    }
    fn push(&self, cmd: Cmd) {
        if self.cmd.send(cmd).is_ok() {
            let _ = self.waker.wake();
        }
    }
    /// Sends the `user_typing` action (dropped silently while disconnected).
    pub fn send_typing(&self, channel_id: &str, parent_id: &str) {
        self.push(Cmd::Typing { channel_id: channel_id.to_string(), parent_id: parent_id.to_string() });
    }
    /// Sends any other action, such as a plugin's (dropped while disconnected).
    pub fn send_action(&self, action: &str, data: ActionData) {
        self.push(Cmd::Action { action: action.to_string(), data });
    }
    /// Skip the backoff wait; when connected, verify the connection is alive (ping with a short grace).
    pub fn retry_now(&self) {
        self.push(Cmd::RetryNow);
    }
    pub fn close(&self) {
        self.push(Cmd::Close);
    }
}

impl Drop for SocketHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// How often a connected client tells the server "this user is active" (`user_update_active_status`).
/// Without it the server marks an idle user away after its `UserStatusAwayTimeout` (5 minutes by
/// default), like Mattermost's own apps do when you step away. Rustymatter keeps you online while it
/// runs (user request, Discord-style): only the status you pick yourself or quitting changes it. A
/// status picked by hand (away, do not disturb, offline) is never overridden by this.
const KEEP_ONLINE: Duration = Duration::from_secs(60);

const SOCKET: Token = Token(0);
const WAKE: Token = Token(1);
const READ_TIMEOUT: Duration = Duration::from_secs(75);
const PING_GRACE: Duration = Duration::from_secs(10);
const RETRY_PING_GRACE: Duration = Duration::from_secs(4);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Reconnect delay for the n-th consecutive failure (1-based): 1, 2, 4, 8, 15, 30 s (cap), ±20 % jitter.
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    const STEPS: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 15.0, 30.0];
    let base = STEPS[(attempt.max(1) as usize - 1).min(STEPS.len() - 1)];
    Duration::from_secs_f64(base * (1.0 + jitter.clamp(-1.0, 1.0) * 0.2))
}

/// Starts the socket thread. `wake` is called after every event pushed to the channel (optional
/// extra wake-up for non-async consumers; pass `|| {}` when awaiting `events()`).
pub fn connect(base_url: &str, token: SecretToken, wake: impl Fn() + Send + 'static) -> std::io::Result<SocketHandle> {
    let poll = Poll::new()?;
    let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let client = Client::new(base_url).with_token(token);
    std::thread::Builder::new().name("mm-websocket".into()).spawn(move || {
        let mut worker = Worker {
            client,
            poll,
            cmd: cmd_rx,
            tx: ev_tx,
            wake: Box::new(wake),
            connection_id: String::new(),
            server_seq: 0,
            attempt: 0,
            #[cfg(windows)]
            win_sock: None,
        };
        worker.run();
    })?;
    Ok(SocketHandle { cmd: cmd_tx, waker, events: ev_rx })
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

struct Worker {
    client: Client,
    poll: Poll,
    cmd: mpsc::Receiver<Cmd>,
    tx: async_channel::Sender<SocketEvent>,
    wake: Box<dyn Fn() + Send>,
    connection_id: String,
    /// Next expected server sequence number.
    server_seq: i64,
    attempt: u32,
    /// Windows: mio can't watch a foreign socket handle, so a clone of the socket is registered
    /// as a mio stream (same underlying socket, so the same readiness) and re-armed before every
    /// wait. Reads and writes still go through tungstenite's stream.
    #[cfg(windows)]
    win_sock: Option<mio::net::TcpStream>,
}

enum End {
    /// Handle closed: stop the thread.
    Closed,
    Lost(String),
    /// Sequence gap: reconnect right away to resume.
    Resume,
    AuthFailed,
}

// ring is the provider ureq uses too; the deprecation only concerns post-quantum key exchange.
#[allow(deprecated)]
fn tls_connector() -> Result<Connector, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

fn raw_stream(ws: &Ws) -> Option<&TcpStream> {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => Some(s),
        MaybeTlsStream::Rustls(s) => Some(s.get_ref()),
        _ => None,
    }
}

impl Worker {
    fn emit(&self, ev: SocketEvent) -> bool {
        let ok = self.tx.try_send(ev).is_ok();
        (self.wake)();
        ok
    }

    fn run(&mut self) {
        loop {
            let end = match self.open() {
                Ok(ws) => self.pump(ws),
                Err(end) => end,
            };
            match end {
                End::Closed => return,
                End::Resume => continue,
                End::AuthFailed => {
                    self.connection_id.clear();
                    self.server_seq = 0;
                    if !self.emit(SocketEvent::AuthFailed) || !self.wait(None) {
                        return;
                    }
                }
                End::Lost(reason) => {
                    self.attempt += 1;
                    let delay = backoff(self.attempt, fastrand::f64() * 2.0 - 1.0);
                    let ev = SocketEvent::Disconnected { reason, retry_in: Some(delay), attempt: self.attempt };
                    if !self.emit(ev) || !self.wait(Some(delay)) {
                        return;
                    }
                }
            }
        }
    }

    /// Sleeps until the timeout, `RetryNow` (→ true) or `Close` (→ false).
    fn wait(&mut self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut events = Events::with_capacity(4);
        loop {
            loop {
                match self.cmd.try_recv() {
                    Ok(Cmd::Close) | Err(mpsc::TryRecvError::Disconnected) => return false,
                    Ok(Cmd::RetryNow) => return true,
                    Ok(Cmd::Typing { .. } | Cmd::Action { .. }) => {}
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let remaining = match deadline {
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return true;
                    }
                    Some(d - now)
                }
                None => None,
            };
            if let Err(e) = self.poll.poll(&mut events, remaining) {
                if e.kind() != ErrorKind::Interrupted {
                    return false;
                }
            }
        }
    }

    fn open(&mut self) -> Result<Ws, End> {
        let mut url = self.client.websocket_url();
        if !self.connection_id.is_empty() {
            url.push_str(&format!("?connection_id={}&sequence_number={}", self.connection_id, self.server_seq));
        }
        let lost = |e: String| End::Lost(e);
        let uri: tungstenite::http::Uri = url.parse().map_err(|_| lost("invalid server address".into()))?;
        let host = uri.host().unwrap_or("").to_string();
        let secure = uri.scheme_str() == Some("wss");
        let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
        let addrs: Vec<_> = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| lost(format!("can't resolve {host}: {e}")))?
            .collect();
        let mut stream = None;
        let mut last_err = format!("can't resolve {host}");
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        let stream = stream.ok_or_else(|| lost(last_err))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
        let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
        let connector = if secure { tls_connector().map_err(lost)? } else { Connector::Plain };
        let (mut ws, _response) =
            match tungstenite::client_tls_with_config(url.as_str(), stream, None, Some(connector)) {
                Ok(ok) => ok,
                Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(resp)))
                    if resp.status().as_u16() == 401 =>
                {
                    return Err(End::AuthFailed);
                }
                Err(e) => return Err(lost(format!("websocket handshake failed: {e}"))),
            };
        // Authentication challenge (seq 1).
        if let Some(token) = self.client.token() {
            let msg = json!({ "seq": 1, "action": "authentication_challenge", "data": { "token": token.expose() } });
            ws.send(Message::text(msg.to_string())).map_err(|e| lost(e.to_string()))?;
        }
        let tcp = raw_stream(&ws).ok_or_else(|| lost("unsupported stream".into()))?;
        tcp.set_nonblocking(true).map_err(|e| lost(e.to_string()))?;
        let _ = tcp.set_write_timeout(None);
        let _ = tcp.set_read_timeout(None);
        #[cfg(unix)]
        {
            let fd = tcp.as_raw_fd();
            self.poll
                .registry()
                .register(&mut SourceFd(&fd), SOCKET, Interest::READABLE)
                .map_err(|e| lost(e.to_string()))?;
        }
        #[cfg(windows)]
        {
            let mut sock = mio::net::TcpStream::from_std(tcp.try_clone().map_err(|e| lost(e.to_string()))?);
            self.poll.registry().register(&mut sock, SOCKET, Interest::READABLE).map_err(|e| lost(e.to_string()))?;
            self.win_sock = Some(sock);
        }
        Ok(ws)
    }

    fn pump(&mut self, mut ws: Ws) -> End {
        let end = self.pump_inner(&mut ws);
        #[cfg(unix)]
        if let Some(tcp) = raw_stream(&ws) {
            let fd = tcp.as_raw_fd();
            let _ = self.poll.registry().deregister(&mut SourceFd(&fd));
        }
        #[cfg(windows)]
        if let Some(mut sock) = self.win_sock.take() {
            let _ = self.poll.registry().deregister(&mut sock);
        }
        let _ = ws.close(None);
        let _ = ws.flush();
        end
    }

    fn pump_inner(&mut self, ws: &mut Ws) -> End {
        let mut events = Events::with_capacity(8);
        let mut last_rx = Instant::now();
        // (when the ping was sent, how long to wait for any data)
        let mut ping: Option<(Instant, Duration)> = None;
        let mut hello = false;
        let mut action_seq: i64 = 2;
        let mut next_active: Option<Instant> = None;
        loop {
            // 1. commands
            loop {
                match self.cmd.try_recv() {
                    Ok(Cmd::Close) | Err(mpsc::TryRecvError::Disconnected) => return End::Closed,
                    Ok(Cmd::RetryNow) => {
                        if ping.is_none() {
                            let _ = ws.write(Message::Ping(Vec::new().into()));
                            ping = Some((Instant::now(), RETRY_PING_GRACE));
                        }
                    }
                    Ok(Cmd::Typing { channel_id, parent_id }) => {
                        if hello {
                            let msg = json!({
                                "seq": action_seq, "action": "user_typing",
                                "data": { "channel_id": channel_id, "parent_id": parent_id },
                            });
                            action_seq += 1;
                            let _ = ws.write(Message::text(msg.to_string()));
                        }
                    }
                    Ok(Cmd::Action { action, data }) => {
                        if hello {
                            let msg = match data {
                                ActionData::Json(data) => Message::text(
                                    json!({ "seq": action_seq, "action": action, "data": data }).to_string(),
                                ),
                                ActionData::Bytes(bytes) => Message::binary(msgpack_action(&action, action_seq, &bytes)),
                            };
                            action_seq += 1;
                            let _ = ws.write(msg);
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            // 2. read everything available
            loop {
                match ws.read() {
                    Ok(msg) => {
                        last_rx = Instant::now();
                        ping = None;
                        match msg {
                            Message::Text(text) => {
                                if let Some(end) = self.handle_text(text.as_str(), &mut hello) {
                                    return end;
                                }
                            }
                            Message::Close(frame) => {
                                let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                                return self.closed_by_server(hello, reason);
                            }
                            _ => {}
                        }
                    }
                    Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                        return self.closed_by_server(hello, String::new());
                    }
                    Err(e) => {
                        return if hello { End::Lost(e.to_string()) } else { self.closed_by_server(false, e.to_string()) };
                    }
                }
            }
            // 2b. keep the user online (see KEEP_ONLINE)
            if hello {
                let now = Instant::now();
                match next_active {
                    None => next_active = Some(now + KEEP_ONLINE),
                    Some(at) if now >= at => {
                        let msg = json!({
                            "seq": action_seq, "action": "user_update_active_status",
                            "data": { "user_is_active": true, "manual": false },
                        });
                        action_seq += 1;
                        let _ = ws.write(Message::text(msg.to_string()));
                        next_active = Some(now + KEEP_ONLINE);
                    }
                    Some(_) => {}
                }
            }
            // 3. flush queued writes (pongs, actions)
            match ws.flush() {
                Ok(()) => {}
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return End::Lost(e.to_string()),
            }
            // 4. wait for data, a command, or the liveness deadline
            let now = Instant::now();
            let timeout = match ping {
                Some((sent, grace)) => {
                    if now.duration_since(sent) >= grace {
                        return End::Lost("connection timed out".into());
                    }
                    grace - now.duration_since(sent)
                }
                None => {
                    let idle = now.duration_since(last_rx);
                    if idle >= READ_TIMEOUT {
                        let _ = ws.write(Message::Ping(Vec::new().into()));
                        ping = Some((now, PING_GRACE));
                        continue;
                    }
                    READ_TIMEOUT - idle
                }
            };
            let timeout = match next_active {
                Some(at) => timeout.min(at.saturating_duration_since(now)),
                None => timeout,
            };
            // Windows: re-arm the readiness poll (reads bypass mio, so it never re-arms itself),
            // and wake at least every 2 s in case a readiness edge was still missed.
            #[cfg(windows)]
            let timeout = {
                if let Some(sock) = self.win_sock.as_mut() {
                    let _ = self.poll.registry().reregister(sock, SOCKET, Interest::READABLE);
                }
                timeout.min(Duration::from_secs(2))
            };
            if let Err(e) = self.poll.poll(&mut events, Some(timeout)) {
                if e.kind() != ErrorKind::Interrupted {
                    return End::Lost(e.to_string());
                }
            }
        }
    }

    /// The server closed the socket. Before `hello` this usually means the token was rejected:
    /// verify over REST so an expired session is reported as such instead of retrying forever.
    fn closed_by_server(&mut self, hello: bool, reason: String) -> End {
        if !hello && self.client.token().is_some() {
            if let Err(e) = self.client.me() {
                if e.is_auth() {
                    return End::AuthFailed;
                }
            }
        }
        End::Lost(if reason.is_empty() { "connection closed by the server".into() } else { reason })
    }

    fn handle_text(&mut self, text: &str, hello: &mut bool) -> Option<End> {
        match WsMessage::parse(text)? {
            WsMessage::Response { seq_reply, ok, .. } => {
                if seq_reply == 1 && !ok {
                    return Some(End::AuthFailed);
                }
                None
            }
            WsMessage::Event { event, seq, .. } => {
                if let WsEvent::Hello { connection_id, .. } = &event {
                    let resumed = !self.connection_id.is_empty() && self.connection_id == *connection_id;
                    if !resumed {
                        self.server_seq = 0;
                    }
                    self.connection_id = connection_id.clone();
                    if seq != self.server_seq {
                        // Should not happen; start over with a fresh connection.
                        self.connection_id.clear();
                        self.server_seq = 0;
                        return Some(End::Resume);
                    }
                    self.server_seq = seq + 1;
                    *hello = true;
                    self.attempt = 0;
                    if !self.emit(SocketEvent::Connected { resumed, connection_id: self.connection_id.clone() }) {
                        return Some(End::Closed);
                    }
                    return None;
                }
                if seq != self.server_seq {
                    log::warn!("websocket: missed events (got seq {seq}, expected {})", self.server_seq);
                    if self.connection_id.is_empty() {
                        self.server_seq = 0;
                    }
                    // Reconnect with connection_id + sequence_number: the server replays the gap,
                    // or answers with a new connection id (→ Connected { resumed: false }).
                    return Some(End::Resume);
                }
                self.server_seq = seq + 1;
                if !self.emit(SocketEvent::Event(event)) {
                    return Some(End::Closed);
                }
                None
            }
        }
    }
}

/// MessagePack for `{ "action": action, "seq": seq, "data": { "data": <bytes> } }`.
fn msgpack_action(action: &str, seq: i64, bytes: &[u8]) -> Vec<u8> {
    fn str(out: &mut Vec<u8>, s: &str) {
        out.push(0xda); // str 16
        out.extend((s.len() as u16).to_be_bytes());
        out.extend(s.as_bytes());
    }
    let mut out = Vec::with_capacity(bytes.len() + action.len() + 48);
    out.push(0x83); // map of 3
    str(&mut out, "action");
    str(&mut out, action);
    str(&mut out, "seq");
    out.push(0xd3); // int 64
    out.extend(seq.to_be_bytes());
    str(&mut out, "data");
    out.push(0x81); // map of 1
    str(&mut out, "data");
    out.push(0xc6); // bin 32
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msgpack_frame() {
        let mut want = vec![0x83, 0xda, 0, 6];
        want.extend(b"action\xda\x00\x01a\xda\x00\x03seq\xd3\0\0\0\0\0\0\0\x07\xda\x00\x04data\x81\xda\x00\x04data");
        want.extend([0xc6, 0, 0, 0, 2, 1, 2]);
        assert_eq!(msgpack_action("a", 7, &[1, 2]), want);
    }

    #[test]
    fn backoff_schedule() {
        let secs: Vec<u64> = (1..=8).map(|a| backoff(a, 0.0).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 15, 30, 30, 30]);
        assert!((backoff(6, 1.0).as_secs_f64() - 36.0).abs() < 1e-9);
        assert!((backoff(6, -1.0).as_secs_f64() - 24.0).abs() < 1e-9);
        assert_eq!(backoff(0, 0.0).as_secs(), 1);
    }

    #[test]
    fn tls_config_builds() {
        assert!(tls_connector().is_ok());
    }
}
