//! Voice calls with the Mattermost Calls plugin. No GPUI.
//!
//! `join` starts one thread per call that owns everything the call needs: its own WebSocket for
//! signaling, the WebRTC connection to the server (which forwards everybody's audio) and the audio
//! devices. Nothing here runs outside a call, except a `Ringer` while a call comes in or goes out.
//! Written from the plugin's observable protocol; see `README.md`.

mod audio;
mod call;
mod codec;
mod mixer;
mod permission;
mod resample;
mod stun;
mod tones;

pub use audio::{Device, devices};
pub use call::{CallConfig, CallHandle, CallUpdate, join};
pub use tones::{Cue, Ring, Ringer};

/// Sample rate of everything between the devices and the codec (mono).
pub(crate) const RATE: u32 = 48_000;
/// Samples in 10 ms: the block size of the mixer and the echo canceller.
pub(crate) const BLOCK: usize = 480;
/// Samples in one 20 ms Opus frame.
pub(crate) const FRAME: usize = 960;
