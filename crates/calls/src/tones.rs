//! The sounds of calls, generated: ringing, and short tones when someone joins or leaves.

use crate::audio::{self, Output};
use crate::mixer::Mixer;
use crate::RATE;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// Appends a note with a soft attack and a decaying tail.
fn note(out: &mut Vec<f32>, hz: f32, ms: usize, gain: f32) {
    let n = ms * RATE as usize / 1000;
    out.extend((0..n).map(|i| {
        let t = i as f32 / RATE as f32;
        let env = (i as f32 / 240.0).min(1.0) * (1.0 - i as f32 / n as f32).powi(2);
        let phase = std::f32::consts::TAU * hz * t;
        (phase.sin() + 0.25 * (2.0 * phase).sin()) * env * gain
    }));
}

pub fn joined() -> Vec<f32> {
    let mut v = Vec::new();
    note(&mut v, 523.25, 90, 0.12);
    note(&mut v, 783.99, 160, 0.12);
    v
}

pub fn left() -> Vec<f32> {
    let mut v = Vec::new();
    note(&mut v, 783.99, 90, 0.12);
    note(&mut v, 523.25, 160, 0.12);
    v
}

fn ring() -> Vec<f32> {
    let mut v = Vec::new();
    for hz in [659.25, 783.99, 1046.5, 783.99] {
        note(&mut v, hz, 180, 0.2);
    }
    v
}

/// Plays the ringtone until dropped, for half a minute at most.
pub struct Ringer {
    _stop: mpsc::Sender<()>,
}

impl Ringer {
    /// `device`: an output `Device::id`, `None` = the system default.
    pub fn start(device: Option<String>) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let run = move || {
            let mixer = Arc::new(Mutex::new(Mixer::default()));
            let (errors, _errors) = mpsc::channel();
            let _output = match Output::open(device.as_deref(), mixer.clone(), None, errors) {
                Ok(o) => o,
                Err(e) => return log::warn!("ringtone: {e}"),
            };
            for _ in 0..12 {
                audio::lock(&mixer).play(&ring());
                // The sender never sends: anything but a timeout means the ringer was dropped.
                if !matches!(stopped.recv_timeout(Duration::from_millis(2500)), Err(mpsc::RecvTimeoutError::Timeout)) {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("ringtone".into()).spawn(run) {
            log::warn!("ringtone: {e}");
        }
        Self { _stop: stop }
    }
}
