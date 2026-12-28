# rustymatter-calls

Voice calls with Mattermost's Calls plugin (`com.mattermost.calls`, version 1). `join` starts one
thread per call; dropping the `CallHandle` leaves the call. The app side (who is in which call,
ringing, the views) is in `src/calls`.

| File | What |
|---|---|
| `call.rs` | The call thread: signaling, WebRTC, sending and receiving audio |
| `audio.rs` | Microphone and speakers (`cpal`), 10 ms blocks of 48 kHz mono on our side |
| `mixer.rs` | A jitter buffer per participant, mixed for the speakers |
| `codec.rs` | Opus (`opus-rs`), concealment of lost packets |
| `stun.rs` | Finding our public address |
| `resample.rs` | Devices that don't run at 48 kHz |
| `permission.rs` | Asking for the microphone (macOS) |
| `tones.rs` | The ringtone, the tone while calling someone, and the sounds for joining and leaving |

## How a call works

1. A WebSocket of its own (`mm_api::ws`) connects to the server. Its connection id becomes my
   session id in the call. Everything below goes over it as actions and events with the prefix
   `custom_com.mattermost.calls_`.
2. `join` (channel id) starts the channel's call or joins it; the server answers `join` or `error`.
   When answering a ringing call, `expectedPostID` keeps the server from starting a new one if the
   caller just gave up.
3. We send an SDP offer with a data channel named `calls-dc` and one audio line. SDP is
   zlib-compressed JSON in a MessagePack frame. The server's answer and ICE candidates come back in
   `signal` events. The server adds nobody's audio before the data channel is open.
   We also ask the STUN servers from the plugin's configuration for our public address and send it
   in an `ice` message. A server behind NAT, or with its port closed, can only be reached once it has
   sent something to that address itself.
4. Whenever somebody's audio is added or removed, the server sends an offer and we answer. We never
   offer again ourselves, so offers can't cross and the plugin's signaling lock isn't needed.
5. `mute` / `unmute` tell the others; while muted no audio is sent. The audio level in each packet
   is what the server detects speech with (`user_voice_on` / `off`).
6. If the WebSocket drops, `reconnect` with the first connection id picks up the same session. The
   media connection runs on meanwhile.

Media goes to the server over UDP, or over TCP when UDP is blocked (both port 8443 by default). It
is encrypted between each client and the server (DTLS-SRTP), as WebRTC always is, but not end to
end: the server forwards it and could listen.

Shared screens are accepted and thrown away: refusing the video line leaves the server unable to
add any further audio to the connection.

Not supported: video, screen sharing, recordings, TURN servers, IPv6-only servers.

## Testing

`cargo test -p rustymatter-calls` needs no devices. `examples/tone.rs` joins a call on a real server
without devices, sends a tone and prints how loud the others are; two of them with different users
test a whole call:

```sh
RUSTYMATTER_DEV_TOKEN=… cargo run -p rustymatter-calls --example tone -- http://127.0.0.1:8065 <channel id> 440
```

A plain Mattermost container (`mattermost/mattermost-preview`) will do, without publishing the media
port: it reaches this computer's network address by itself. Turn on "Test mode: off" for the plugin,
or call as a system admin. Debug builds of the app
send a tone instead of using the devices with `RUSTYMATTER_CALL_TONE=440`, and
`RUSTYMATTER_CALL_TCP=1` makes them ignore the server's UDP address.

The code was written from the plugin's observable behaviour and message formats; no code of the
plugin (AGPL) is used.
