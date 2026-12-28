//! One call: signaling, WebRTC and audio on one thread.

use crate::audio::{self, Block, Input, Output, StreamLost};
use crate::codec::{Decoder, Encoder};
use crate::mixer::Mixer;
use crate::tones::Cue;
use crate::{BLOCK, FRAME, RATE, permission, stun};
use mm_api::calls::{CallEvent, EVENT_PREFIX};
use mm_api::models::WsEvent;
use mm_api::{ActionData, SecretToken, SocketEvent, SocketHandle};
use serde_json::{Value, json};
use sonora::config::{AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, StreamConfig};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive, TcpType};
use str0m::{Candidate, Event, IceConnectionState, Input as RtcInput, Output as RtcOutput, Rtc};

/// How long joining may take, and how long a connection may be gone before the call ends.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const LOST_TIMEOUT: Duration = Duration::from_secs(20);
/// Between two tries of a STUN request, and how many there are.
const STUN_RETRY: Duration = Duration::from_millis(500);
const STUN_TRIES: u32 = 6;
/// Longest nap of the thread: bounds the delay of outgoing audio and of commands.
const TICK: Duration = Duration::from_millis(5);

#[derive(Clone)]
pub struct CallConfig {
    pub server_url: String,
    pub token: SecretToken,
    pub channel_id: String,
    /// Post of the ringing call being answered: the server then refuses to start a new call when
    /// that one is already over. "" = join the channel's call or start one.
    pub expected_post_id: String,
    /// ICE servers of the plugin's configuration; only `stun:` URLs are used.
    pub ice_servers: Vec<String>,
    /// `Device::id`s, `None` = the system default.
    pub input: Option<String>,
    pub output: Option<String>,
    /// For tests: no audio devices; sends this tone (Hz) and reports what it hears in
    /// `CallUpdate::Heard`.
    pub test_tone: Option<f32>,
}

/// What the UI hears about the call. Who is in it, muted or speaking comes from the server's
/// events on the main connection instead.
#[derive(Debug, Clone, PartialEq)]
pub enum CallUpdate {
    /// The server accepted me; `session_id` is my entry in the call.
    Joined { session_id: String },
    /// Audio flows (also after a reconnect).
    Connected,
    Reconnecting,
    /// My microphone was turned on or off: the answer to `set_muted`, or the host's doing.
    Muted(bool),
    /// Something the user should know; the call goes on.
    Problem(String),
    /// The last update. `error` = why, when it wasn't my own doing or a normal end.
    Ended { error: Option<String> },
    /// `test_tone` only: loudness (RMS) of the last second.
    Heard(f32),
}

enum Cmd {
    Muted(bool),
    /// macOS answered whether the microphone may be used.
    MicAllowed(bool),
    Devices { input: Option<String>, output: Option<String> },
    Play(Cue),
    Leave,
    TcpConnected(TcpStream, SocketAddr),
    /// Address of a STUN server.
    Stun(SocketAddr),
}

/// A running call. Dropping it leaves the call.
pub struct CallHandle {
    cmd: mpsc::Sender<Cmd>,
    updates: async_channel::Receiver<CallUpdate>,
}

impl CallHandle {
    pub fn updates(&self) -> async_channel::Receiver<CallUpdate> {
        self.updates.clone()
    }
    /// Calls start muted; the microphone isn't opened before the first unmute.
    pub fn set_muted(&self, muted: bool) {
        let _ = self.cmd.send(Cmd::Muted(muted));
    }
    pub fn set_devices(&self, input: Option<String>, output: Option<String>) {
        let _ = self.cmd.send(Cmd::Devices { input, output });
    }
    /// Plays a sound over the call; only I hear it.
    pub fn play(&self, cue: Cue) {
        let _ = self.cmd.send(Cmd::Play(cue));
    }
}

impl Drop for CallHandle {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Leave);
    }
}

/// Joins the call in a channel, starting one when there is none.
pub fn join(config: CallConfig) -> std::io::Result<CallHandle> {
    let (cmd, cmd_rx) = mpsc::channel();
    let (tx, updates) = async_channel::unbounded();
    let cmd_tx = cmd.clone();
    std::thread::Builder::new().name("call".into()).spawn(move || {
        let error = Worker::start(config, cmd_rx, cmd_tx, tx.clone()).and_then(|mut w| {
            let result = w.run();
            w.leave();
            result
        });
        if let Err(e) = &error {
            log::warn!("call ended: {e}");
        }
        let _ = tx.try_send(CallUpdate::Ended { error: error.err() });
    })?;
    Ok(CallHandle { cmd, updates })
}

/// An RFC 4571 framed TCP connection to the media server, for networks that block UDP.
struct Tcp {
    stream: TcpStream,
    local: SocketAddr,
    remote: SocketAddr,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
}

/// A question to a STUN server that wasn't answered yet.
struct StunQuery {
    server: SocketAddr,
    id: [u8; 12],
    next: Instant,
    left: u32,
}

struct Peer {
    rtc: Rtc,
    /// My audio; the server may also send someone else's on it.
    mid: Mid,
    pending: Option<SdpPendingOffer>,
    /// Candidates that came before the answer.
    early: Vec<Candidate>,
}

struct Worker {
    config: CallConfig,
    cmd: mpsc::Receiver<Cmd>,
    cmd_tx: mpsc::Sender<Cmd>,
    tx: async_channel::Sender<CallUpdate>,
    ws: SocketHandle,
    ws_events: async_channel::Receiver<SocketEvent>,
    /// Id of the first WebSocket connection: my session id for as long as the call lasts.
    session_id: String,
    /// Id of the current one.
    conn_id: String,

    udp: UdpSocket,
    /// Address of `udp` as the network knows it.
    local: SocketAddr,
    tcp: Vec<Tcp>,
    stun: Vec<StunQuery>,
    /// The server's candidates, to explain a failed connection in the log.
    offered: Vec<String>,
    peer: Option<Peer>,
    started: Instant,
    connected: bool,
    /// Since when there is no media connection.
    lost: Option<Instant>,

    muted: bool,
    asked_mic: bool,
    mixer: Arc<Mutex<Mixer>>,
    input: Option<Input>,
    output: Option<Output>,
    mic_tx: mpsc::SyncSender<Block>,
    mic: mpsc::Receiver<Block>,
    played_tx: mpsc::SyncSender<Block>,
    played: mpsc::Receiver<Block>,
    lost_tx: mpsc::Sender<StreamLost>,
    lost_rx: mpsc::Receiver<StreamLost>,
    /// When to try a vanished device again (the system needs a moment to settle on another one).
    reopen: Option<(StreamLost, Instant)>,
    apm: AudioProcessing,
    encoder: Encoder,
    decoders: HashMap<Mid, (Decoder, u64)>,
    frame: Vec<f32>,
    /// RTP clock: samples sent since `started`.
    sent: u64,
    talkspurt: bool,

    test: Option<TestAudio>,
}

/// Stands in for the devices in tests.
struct TestAudio {
    next: Instant,
    hz: f32,
    n: u64,
    heard: Vec<f32>,
}

impl Worker {
    fn start(
        config: CallConfig,
        cmd: mpsc::Receiver<Cmd>,
        cmd_tx: mpsc::Sender<Cmd>,
        tx: async_channel::Sender<CallUpdate>,
    ) -> Result<Self, String> {
        let ws = mm_api::ws::connect(&config.server_url, config.token.clone(), || {})
            .map_err(|e| format!("Can't connect: {e}"))?;
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| format!("Can't open a network port: {e}"))?;
        let port = udp.local_addr().map_err(|e| e.to_string())?.port();
        let local = SocketAddr::new(local_ip(&config.server_url), port);
        // 200 ms at most, should the thread stall.
        let (mic_tx, mic) = mpsc::sync_channel(20);
        let (played_tx, played) = mpsc::sync_channel(20);
        let (lost_tx, lost_rx) = mpsc::channel();
        let test = config.test_tone.map(|hz| TestAudio { next: Instant::now(), hz, n: 0, heard: Vec::new() });
        let mono = StreamConfig::new(RATE, 1);
        let apm = AudioProcessing::builder()
            .config(sonora::Config {
                high_pass_filter: Some(HighPassFilter::default()),
                echo_canceller: Some(EchoCanceller::default()),
                noise_suppression: Some(NoiseSuppression::default()),
                gain_controller2: Some(GainController2 {
                    adaptive_digital: Some(AdaptiveDigital::default()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .capture_config(mono)
            .render_config(mono)
            .build();
        let mut w = Self {
            ws_events: ws.events(),
            ws,
            config,
            cmd,
            cmd_tx,
            tx,
            session_id: String::new(),
            conn_id: String::new(),
            udp,
            local,
            tcp: Vec::new(),
            stun: Vec::new(),
            offered: Vec::new(),
            peer: None,
            started: Instant::now(),
            connected: false,
            lost: None,
            muted: true,
            asked_mic: false,
            mixer: Arc::default(),
            input: None,
            output: None,
            mic_tx,
            mic,
            played_tx,
            played,
            lost_tx,
            lost_rx,
            reopen: None,
            apm,
            encoder: Encoder::new().map_err(|e| format!("Can't start the audio encoder: {e}"))?,
            decoders: HashMap::new(),
            frame: Vec::with_capacity(FRAME),
            sent: 0,
            talkspurt: true,
            test,
        };
        w.open_output();
        Ok(w)
    }

    fn update(&self, u: CallUpdate) {
        let _ = self.tx.try_send(u);
    }

    fn action(&self, name: &str, data: ActionData) {
        self.ws.send_action(&format!("{EVENT_PREFIX}{name}"), data);
    }

    fn leave(&mut self) {
        self.action("leave", ActionData::Json(json!({})));
        if let Some(mut p) = self.peer.take() {
            p.rtc.disconnect();
        }
        // Dropping `ws` closes the connection after the queued message.
    }

    /// Runs until the call ends. `Err` = the reason, when something went wrong.
    fn run(&mut self) -> Result<(), String> {
        let mut buf = vec![0u8; 2000];
        loop {
            while let Ok(c) = self.cmd.try_recv() {
                if !self.command(c) {
                    return Ok(());
                }
            }
            while let Ok(ev) = self.ws_events.try_recv() {
                if !self.socket_event(ev)? {
                    return Ok(());
                }
            }
            self.audio_devices();
            self.send_audio();
            self.read_tcp();
            self.ask_stun();
            let next = self.drain()?;
            self.check_timeouts()?;

            let nap = next.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), TICK);
            let _ = self.udp.set_read_timeout(Some(nap));
            match self.udp.recv_from(&mut buf) {
                Ok((n, source)) => {
                    self.receive(Protocol::Udp, source, self.local, &buf[..n]);
                    // Take what else is there before the next round of housekeeping.
                    let _ = self.udp.set_nonblocking(true);
                    for _ in 0..64 {
                        let Ok((n, source)) = self.udp.recv_from(&mut buf) else { break };
                        self.receive(Protocol::Udp, source, self.local, &buf[..n]);
                    }
                    let _ = self.udp.set_nonblocking(false);
                }
                // Windows reports an ICMP "port unreachable" as a reset: other candidates may work.
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionReset) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("Network error: {e}")),
            }
            if let Some(p) = &mut self.peer {
                p.rtc.handle_input(RtcInput::Timeout(Instant::now())).map_err(|e| e.to_string())?;
            }
        }
    }

    fn check_timeouts(&mut self) -> Result<(), String> {
        if !self.connected && self.lost.is_none() && self.started.elapsed() > CONNECT_TIMEOUT {
            log::warn!("call: no media connection; the server offered {:?}", self.offered);
            return Err(if self.session_id.is_empty() {
                "The server didn't answer.".into()
            } else {
                "No audio connection to the server. The network or the server's firewall may block it (port 8443 by default).".into()
            });
        }
        if self.lost.is_some_and(|t| t.elapsed() > LOST_TIMEOUT) {
            return Err("The connection to the call was lost.".into());
        }
        Ok(())
    }

    // ---- commands ------------------------------------------------------------------------------

    /// `false` = leave.
    fn command(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::Leave => return false,
            Cmd::Muted(true) => self.set_muted(true),
            Cmd::Muted(false) if self.input.is_some() || self.test.is_some() => self.set_muted(false),
            Cmd::Muted(false) => {
                if !std::mem::replace(&mut self.asked_mic, true) {
                    let tx = self.cmd_tx.clone();
                    permission::microphone(move |ok| {
                        let _ = tx.send(Cmd::MicAllowed(ok));
                    });
                }
            }
            Cmd::MicAllowed(ok) => {
                self.asked_mic = false;
                if !ok {
                    self.update(CallUpdate::Problem(permission::DENIED.into()));
                    self.update(CallUpdate::Muted(true));
                } else if self.open_input() {
                    self.set_muted(false);
                } else {
                    self.update(CallUpdate::Muted(true));
                }
            }
            Cmd::Devices { input, output } => {
                if self.config.input != input {
                    self.config.input = input;
                    if self.input.take().is_some() && !self.open_input() {
                        self.set_muted(true);
                    }
                }
                if self.config.output != output {
                    self.config.output = output;
                    self.open_output();
                }
            }
            Cmd::Play(cue) => self.play(cue),
            Cmd::TcpConnected(stream, remote) => {
                if let Err(e) = self.add_tcp(stream, remote) {
                    log::info!("call: tcp {remote}: {e}");
                }
            }
            Cmd::Stun(server) => self.stun.push(StunQuery {
                server,
                id: std::array::from_fn(|_| fastrand::u8(..)),
                next: Instant::now(),
                left: STUN_TRIES,
            }),
        }
        true
    }

    fn play(&self, cue: Cue) {
        audio::lock(&self.mixer).play(&cue.samples());
    }

    fn set_muted(&mut self, muted: bool) {
        if self.muted != muted {
            self.muted = muted;
            self.frame.clear();
            self.talkspurt = true;
            if self.connected {
                self.play(if muted { Cue::Muted } else { Cue::Unmuted });
            }
            // Before the join there is nobody to mute; it sends the state itself.
            if self.peer.is_some() {
                self.send_muted();
            }
        }
        self.update(CallUpdate::Muted(muted));
    }

    fn send_muted(&self) {
        self.action(if self.muted { "mute" } else { "unmute" }, ActionData::Json(json!({})));
    }

    // ---- signaling -----------------------------------------------------------------------------

    /// `Ok(false)` = the call is over.
    fn socket_event(&mut self, ev: SocketEvent) -> Result<bool, String> {
        match ev {
            SocketEvent::Connected { connection_id, .. } if self.session_id.is_empty() => {
                self.session_id = connection_id.clone();
                self.conn_id = connection_id;
                let mut data = json!({ "channelID": self.config.channel_id });
                if !self.config.expected_post_id.is_empty() {
                    data["expectedPostID"] = self.config.expected_post_id.clone().into();
                }
                self.action("join", ActionData::Json(data));
            }
            SocketEvent::Connected { connection_id, .. } => {
                let data = json!({
                    "channelID": self.config.channel_id,
                    "originalConnID": self.session_id,
                    "prevConnID": self.conn_id,
                });
                self.conn_id = connection_id;
                self.action("reconnect", ActionData::Json(data));
                if self.connected {
                    // May have changed while the socket was gone.
                    self.send_muted();
                }
            }
            SocketEvent::Disconnected { reason, .. } => {
                log::info!("call: signaling disconnected: {reason}");
            }
            SocketEvent::AuthFailed => return Err("You are signed out of this server.".into()),
            SocketEvent::Event(WsEvent::Call(ev)) => return self.call_event(ev),
            SocketEvent::Event(_) => {}
        }
        Ok(true)
    }

    fn call_event(&mut self, ev: CallEvent) -> Result<bool, String> {
        let mine = |id: &str| id == self.session_id || id == self.conn_id;
        match ev {
            CallEvent::JoinOk { conn_id } if mine(&conn_id) && self.peer.is_none() => {
                self.update(CallUpdate::Joined { session_id: self.session_id.clone() });
                self.offer()?;
                // The server takes everyone for muted at first.
                if !self.muted {
                    self.send_muted();
                }
            }
            CallEvent::Error { conn_id, message } if mine(&conn_id) => return Err(sentence(&message)),
            CallEvent::Signal { conn_id, data } if mine(&conn_id) => self.signal(&data)?,
            CallEvent::Ended { channel_id } if channel_id == self.config.channel_id => return Ok(false),
            // The server gave up on my session.
            CallEvent::Left { session_id, .. } if session_id == self.session_id => {
                return Err("The connection to the call was lost.".into());
            }
            CallEvent::HostRemoved { session_id, .. } if session_id == self.session_id => {
                return Err("The host removed you from the call.".into());
            }
            CallEvent::HostMuted { session_id, .. } if session_id == self.session_id => self.set_muted(true),
            _ => {}
        }
        Ok(true)
    }

    fn offer(&mut self) -> Result<(), String> {
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_opus(true, false)
            // Only to keep the server happy: once its offer of a shared screen is refused, it can't
            // add anybody's audio any more. What arrives is dropped.
            .enable_vp8(true)
            // Don't hold back audio for long when a packet is missing: Opus can conceal it.
            .set_reordering_size_audio(4)
            .set_reordering_timeout_audio(Some(Duration::from_millis(40)))
            .build(Instant::now());
        // The media server may be elsewhere than the chat server, which a VPN or a local proxy can
        // put on another network: offer the address for the internet at large as well.
        let internet = route(SocketAddr::from(([1, 1, 1, 1], 443))).map(|ip| SocketAddr::new(ip, self.local.port()));
        for addr in [Some(self.local), internet.filter(|a| *a != self.local)].into_iter().flatten() {
            match Candidate::host(addr, Protocol::Udp) {
                Ok(c) => {
                    rtc.add_local_candidate(c);
                }
                Err(e) => log::warn!("call: {addr}: {e}"),
            }
        }
        let mut change = rtc.sdp_api();
        // The server sends nobody's audio before this channel (with this label) is open.
        change.add_channel("calls-dc".into());
        let mid = change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
        let (offer, pending) = change.apply().ok_or("Can't create the audio connection.")?;
        self.send_sdp("offer", &offer.to_sdp_string());
        self.peer = Some(Peer { rtc, mid, pending: Some(pending), early: Vec::new() });
        self.find_stun_servers();
        Ok(())
    }

    /// Looks up the STUN servers' addresses on a thread of their own.
    fn find_stun_servers(&self) {
        let (urls, tx) = (self.config.ice_servers.clone(), self.cmd_tx.clone());
        if urls.is_empty() {
            return;
        }
        let run = move || {
            for addr in urls.iter().filter_map(|u| stun::resolve(u)) {
                let _ = tx.send(Cmd::Stun(addr));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("call-stun".into()).spawn(run) {
            log::warn!("call: {e}");
        }
    }

    fn ask_stun(&mut self) {
        let now = Instant::now();
        self.stun.retain_mut(|q| {
            if now < q.next {
                return true;
            }
            if q.left == 0 {
                log::info!("call: no answer from the STUN server {}", q.server);
                return false;
            }
            q.left -= 1;
            q.next = now + STUN_RETRY;
            let _ = self.udp.send_to(&stun::request(&q.id), q.server);
            true
        });
    }

    /// Tells the server the public address of our socket.
    fn stun_answer(&mut self, packet: &[u8]) {
        let Some(addr) = stun::mapped_address(packet).filter(|a| *a != self.local) else { return };
        let (Some(p), Ok(c)) = (&mut self.peer, Candidate::server_reflexive(addr, self.local, Protocol::Udp)) else { return };
        log::debug!("call: my candidate {c}");
        let init = json!({ "candidate": c.to_sdp_string(), "sdpMid": p.mid.to_string(), "sdpMLineIndex": 0 });
        // `None` = known already, from another STUN server.
        if p.rtc.add_local_candidate(c).is_some() {
            self.action("ice", ActionData::Json(json!({ "data": init.to_string() })));
        }
    }

    fn send_sdp(&self, kind: &str, sdp: &str) {
        let text = json!({ "type": kind, "sdp": sdp }).to_string();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        if let Ok(bytes) = z.write_all(text.as_bytes()).and_then(|()| z.finish()) {
            self.action("sdp", ActionData::Bytes(bytes));
        }
    }

    fn signal(&mut self, data: &str) -> Result<(), String> {
        let (Ok(msg), Some(peer)) = (serde_json::from_str::<Value>(data), &mut self.peer) else { return Ok(()) };
        let sdp = msg["sdp"].as_str().unwrap_or("");
        match msg["type"].as_str() {
            Some("answer") => {
                let Some(pending) = peer.pending.take() else { return Ok(()) };
                let failed = |e: &dyn std::fmt::Display| format!("Can't set up the audio connection: {e}");
                let answer = SdpAnswer::from_sdp_string(sdp).map_err(|e| failed(&e))?;
                peer.rtc.sdp_api().accept_answer(pending, answer).map_err(|e| failed(&e))?;
                for c in std::mem::take(&mut peer.early) {
                    self.add_candidate(c);
                }
            }
            // Somebody's audio (or screen) was added or removed.
            Some("offer") => {
                let answer = SdpOffer::from_sdp_string(sdp)
                    .map_err(|e| e.to_string())
                    .and_then(|o| peer.rtc.sdp_api().accept_offer(o).map_err(|e| e.to_string()));
                match answer {
                    Ok(answer) => self.send_sdp("answer", &answer.to_sdp_string()),
                    Err(e) => log::warn!("call: can't answer the server's offer: {e}"),
                }
            }
            Some("candidate") => {
                let text = msg["candidate"]["candidate"].as_str().unwrap_or("");
                match Candidate::from_sdp_string(text) {
                    Ok(c) if peer.pending.is_some() => peer.early.push(c),
                    Ok(c) => self.add_candidate(c),
                    Err(e) => log::info!("call: skipping candidate {text:?}: {e}"),
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn add_candidate(&mut self, c: Candidate) {
        log::debug!("call: server candidate {c}");
        self.offered.push(c.to_string());
        if c.proto() == Protocol::Tcp && c.tcptype() != Some(TcpType::Active) {
            let (addr, tx) = (c.addr(), self.cmd_tx.clone());
            let _ = std::thread::Builder::new().name("call-tcp".into()).spawn(move || {
                match TcpStream::connect_timeout(&addr, Duration::from_secs(8)) {
                    Ok(s) => drop(tx.send(Cmd::TcpConnected(s, addr))),
                    Err(e) => log::debug!("call: tcp {addr}: {e}"),
                }
            });
        }
        if let Some(p) = &mut self.peer {
            // Testing the TCP path: `RUSTYMATTER_CALL_TCP=1`.
            if cfg!(debug_assertions) && c.proto() == Protocol::Udp && std::env::var_os("RUSTYMATTER_CALL_TCP").is_some() {
                return;
            }
            p.rtc.add_remote_candidate(c);
        }
    }

    fn add_tcp(&mut self, stream: TcpStream, remote: SocketAddr) -> Result<(), String> {
        stream.set_nonblocking(true).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let local = stream.local_addr().map_err(|e| e.to_string())?;
        let c = Candidate::builder().tcp().host(local).tcptype(TcpType::Active).build().map_err(|e| e.to_string())?;
        if let Some(p) = &mut self.peer {
            p.rtc.add_local_candidate(c);
        }
        self.tcp.push(Tcp { stream, local, remote, inbox: Vec::new(), outbox: Vec::new() });
        Ok(())
    }

    // ---- network -------------------------------------------------------------------------------

    fn receive(&mut self, proto: Protocol, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        if let Some(i) = self.stun.iter().position(|q| q.server == source && stun::is_answer(data, &q.id)) {
            self.stun.swap_remove(i);
            return self.stun_answer(data);
        }
        let Some(p) = &mut self.peer else { return };
        let Ok(contents) = data.try_into() else { return };
        let input = RtcInput::Receive(Instant::now(), Receive { proto, source, destination, contents });
        if p.rtc.accepts(&input) {
            if let Err(e) = p.rtc.handle_input(input) {
                log::warn!("call: {e}");
            }
            // The engine wants its output taken after every input.
            if let Err(e) = self.drain() {
                log::warn!("call: {e}");
            }
        }
    }

    fn read_tcp(&mut self) {
        let mut packets = Vec::new();
        self.tcp.retain_mut(|t| {
            let mut buf = [0u8; 8192];
            let alive = loop {
                match t.stream.read(&mut buf) {
                    Ok(0) => break false,
                    Ok(n) => t.inbox.extend_from_slice(&buf[..n]),
                    Err(e) => break matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
                }
            };
            while let Some(len) = t.inbox.first_chunk::<2>().map(|b| u16::from_be_bytes(*b) as usize)
                && t.inbox.len() >= 2 + len
            {
                packets.push((t.remote, t.local, t.inbox[2..2 + len].to_vec()));
                t.inbox.drain(..2 + len);
            }
            alive && t.flush()
        });
        for (remote, local, data) in packets {
            self.receive(Protocol::Tcp, remote, local, &data);
        }
    }

    /// Handles everything the WebRTC engine has to say; returns when it wants to run again.
    fn drain(&mut self) -> Result<Instant, String> {
        loop {
            let Some(p) = &mut self.peer else { return Ok(Instant::now() + TICK) };
            match p.rtc.poll_output().map_err(|e| format!("Audio connection failed: {e}"))? {
                RtcOutput::Timeout(t) => return Ok(t),
                RtcOutput::Transmit(t) if t.proto == Protocol::Udp => {
                    // Errors are per destination (no route, …): ICE tries the others.
                    let _ = self.udp.send_to(&t.contents, t.destination);
                }
                RtcOutput::Transmit(t) => {
                    if let Some(c) = self.tcp.iter_mut().find(|c| c.remote == t.destination) {
                        // A stalled connection must not collect stale audio.
                        if c.outbox.len() < 64 * 1024 {
                            c.outbox.extend((t.contents.len() as u16).to_be_bytes());
                            c.outbox.extend_from_slice(&t.contents);
                        }
                        c.flush();
                    }
                }
                RtcOutput::Event(e) => self.rtc_event(e),
            }
        }
    }

    fn rtc_event(&mut self, ev: Event) {
        match ev {
            Event::Connected => {
                log::info!("call: connected");
                self.connected = true;
                self.lost = None;
                self.update(CallUpdate::Connected);
            }
            // Also reported when the first candidates fail while others are still to come: then the
            // time limit for connecting decides.
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) if self.connected => {
                self.lost = Some(Instant::now());
                self.update(CallUpdate::Reconnecting);
            }
            Event::IceConnectionStateChange(IceConnectionState::Connected | IceConnectionState::Completed) => {
                if self.lost.take().is_some() {
                    self.update(CallUpdate::Connected);
                }
            }
            Event::MediaData(d) if d.params.spec().codec == Codec::Opus => {
                let (first, last) = (**d.seq_range.start(), **d.seq_range.end());
                let entry = match self.decoders.entry(d.mid) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let Ok(dec) = Decoder::new() else { return };
                        e.insert((dec, first.wrapping_sub(1)))
                    }
                };
                let lost = first.saturating_sub(entry.1.wrapping_add(1));
                entry.1 = last;
                let mut pcm = Vec::with_capacity(2 * FRAME);
                entry.0.decode(&d.data, lost, &mut pcm);
                let id = d.mid.bytes().fold(0u64, |h, b| h << 8 | b as u64);
                audio::lock(&self.mixer).push(id, &pcm);
            }
            _ => {}
        }
    }

    // ---- audio ---------------------------------------------------------------------------------

    fn open_input(&mut self) -> bool {
        match Input::open(self.config.input.as_deref(), self.mic_tx.clone(), self.lost_tx.clone()) {
            Ok(i) => {
                self.input = Some(i);
                true
            }
            Err(e) => {
                self.update(CallUpdate::Problem(e));
                false
            }
        }
    }

    fn open_output(&mut self) {
        if self.test.is_some() {
            return;
        }
        self.output = None;
        let played = Some(self.played_tx.clone());
        match Output::open(self.config.output.as_deref(), self.mixer.clone(), played, self.lost_tx.clone()) {
            Ok(o) => self.output = Some(o),
            Err(e) => self.update(CallUpdate::Problem(e)),
        }
    }

    /// Reopens devices that went away (unplugged headset, …), on whatever is there now.
    fn audio_devices(&mut self) {
        while let Ok(what) = self.lost_rx.try_recv() {
            self.reopen = Some((what, Instant::now() + Duration::from_millis(500)));
        }
        if let Some((what, at)) = self.reopen
            && Instant::now() >= at
        {
            self.reopen = None;
            if what == StreamLost::Output {
                self.open_output();
            }
            // A headset is both: an input that vanished with it reports on its own.
            if what == StreamLost::Input && self.input.take().is_some() && !self.open_input() {
                self.set_muted(true);
            }
        }
    }

    fn send_audio(&mut self) {
        self.test_audio();
        let mut clean = [0.0; BLOCK];
        // What was played has to reach the echo canceller before what the microphone heard of it.
        while let Ok(b) = self.played.try_recv() {
            let _ = self.apm.process_render_f32(&[&b[..]], &mut [&mut clean]);
        }
        while let Ok(b) = self.mic.try_recv() {
            // Also while muted, so the canceller knows the room when the talking starts.
            if self.apm.process_capture_f32(&[&b[..]], &mut [&mut clean]).is_err() || self.muted {
                continue;
            }
            self.frame.extend_from_slice(&clean);
            if self.frame.len() == FRAME {
                self.send_frame();
                self.frame.clear();
            }
        }
    }

    fn send_frame(&mut self) {
        let Ok(pcm) = <&[f32; FRAME]>::try_from(&self.frame[..]) else { return };
        let Some(packet) = self.encoder.encode(pcm) else { return };
        let power = pcm.iter().map(|s| s * s).sum::<f32>() / FRAME as f32;
        let level = (10.0 * power.max(1e-12).log10()).clamp(-127.0, 0.0) as i8;
        if self.talkspurt {
            // The clock kept running while I was muted.
            self.sent = self.sent.max(self.started.elapsed().as_millis() as u64 * (RATE / 1000) as u64);
        }
        let time = MediaTime::new(self.sent, str0m::media::Frequency::FORTY_EIGHT_KHZ);
        self.sent += FRAME as u64;
        let Some(p) = self.peer.as_mut().filter(|_| self.connected) else { return };
        let Some(w) = p.rtc.writer(p.mid) else { return };
        let Some(pt) = w.payload_params().next().map(|p| p.pt()) else { return };
        let start = std::mem::take(&mut self.talkspurt);
        let sent = w.audio_level(level, level > -50).start_of_talkspurt(start).write(pt, Instant::now(), time, packet);
        if let Err(e) = sent.map_err(|e| e.to_string()).and_then(|()| self.drain().map(drop)) {
            log::warn!("call: {e}");
        }
    }

    fn test_audio(&mut self) {
        let Some(t) = &mut self.test else { return };
        while Instant::now() >= t.next {
            t.next += Duration::from_millis(10);
            let mut heard = Box::new([0.0; BLOCK]);
            audio::lock(&self.mixer).render(&mut heard);
            t.heard.extend_from_slice(&heard[..]);
            if t.heard.len() >= RATE as usize {
                let rms = (t.heard.iter().map(|s| s * s).sum::<f32>() / t.heard.len() as f32).sqrt();
                t.heard.clear();
                let _ = self.tx.try_send(CallUpdate::Heard(rms));
            }
            // Syllables: the noise suppressor takes a steady tone for noise.
            let mic = std::array::from_fn(|i| {
                let at = (t.n + i as u64) as f32 / RATE as f32;
                let envelope = (at * std::f32::consts::TAU * 3.0).sin().max(0.0);
                (at * t.hz * std::f32::consts::TAU).sin() * 0.3 * envelope
            });
            t.n += BLOCK as u64;
            let _ = self.mic_tx.try_send(Box::new(mic));
        }
    }
}

impl Tcp {
    /// `false` = the connection is broken.
    fn flush(&mut self) -> bool {
        while !self.outbox.is_empty() {
            match self.stream.write(&self.outbox) {
                Ok(0) => return false,
                Ok(n) => drop(self.outbox.drain(..n)),
                Err(e) => return matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
            }
        }
        true
    }
}

/// The address this computer uses to reach `to`. Connecting a UDP socket sends nothing, it only
/// looks up the route.
fn route(to: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect(to).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
}

/// The address this computer uses to reach the chat server.
fn local_ip(server_url: &str) -> IpAddr {
    let host = server_url.split("://").last().unwrap_or("").split('/').next().unwrap_or("");
    let addrs = if host.contains(':') { host.to_socket_addrs() } else { (host, 443).to_socket_addrs() };
    addrs
        .into_iter()
        .flatten()
        .find(|a| a.is_ipv4())
        .and_then(route)
        .or_else(|| route(SocketAddr::from(([1, 1, 1, 1], 443))))
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// Server errors come as "user limit reached": make them look like ours.
fn sentence(s: &str) -> String {
    let mut c = s.trim().trim_end_matches('.').chars();
    match c.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), c.as_str()),
        None => "The server refused the call.".into(),
    }
}
