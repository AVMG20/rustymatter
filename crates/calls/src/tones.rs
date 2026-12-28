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

/// Short sounds that tell what happened in the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Joined,
    Left,
    Muted,
    Unmuted,
    /// The call is over for me.
    Ended,
}

impl Cue {
    pub(crate) fn samples(self) -> Vec<f32> {
        // Up = something starts, down = something stops.
        let notes: &[(f32, usize, f32)] = match self {
            Cue::Joined => &[(523.25, 90, 0.12), (783.99, 160, 0.12)],
            Cue::Left => &[(783.99, 90, 0.12), (523.25, 160, 0.12)],
            Cue::Muted => &[(392.0, 90, 0.08)],
            Cue::Unmuted => &[(587.33, 90, 0.08)],
            Cue::Ended => &[(523.25, 120, 0.12), (392.0, 120, 0.12), (261.63, 260, 0.12)],
        };
        let mut v = Vec::new();
        for (hz, ms, gain) in notes {
            note(&mut v, *hz, *ms, *gain);
        }
        v
    }

    /// Plays it outside a call, on the speakers with this `Device::id` (`None` = the default).
    pub fn play(self, device: Option<String>) {
        let run = move || {
            let mixer = Arc::new(Mutex::new(Mixer::default()));
            let samples = self.samples();
            let length = Duration::from_millis(samples.len() as u64 * 1000 / RATE as u64);
            audio::lock(&mixer).play(&samples);
            let (errors, _errors) = mpsc::channel();
            match Output::open(device.as_deref(), mixer, None, errors) {
                // The rest is what the device still has in its buffers.
                Ok(_output) => std::thread::sleep(length + Duration::from_millis(300)),
                Err(e) => log::warn!("{self:?} sound: {e}"),
            }
        };
        if let Err(e) = std::thread::Builder::new().name("call-sound".into()).spawn(run) {
            log::warn!("{self:?} sound: {e}");
        }
    }
}

fn ring() -> Vec<f32> {
    let mut v = Vec::new();
    for hz in [659.25, 783.99, 1046.5, 783.99] {
        note(&mut v, hz, 180, 0.2);
    }
    v
}

/// What the caller hears while the other side rings: like a phone, a long low tone and a pause.
fn ringback() -> Vec<f32> {
    let n = RATE as usize;
    // 20 ms fades, so the tone doesn't click.
    let fade = RATE as f32 / 50.0;
    (0..n)
        .map(|i| {
            let edge = (i.min(n - 1 - i) as f32 / fade).min(1.0);
            (std::f32::consts::TAU * 425.0 * i as f32 / RATE as f32).sin() * edge * 0.08
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ring {
    /// Someone calls me.
    Incoming,
    /// I'm calling someone who hasn't answered yet.
    Outgoing,
}

/// Rings until dropped, for 40 seconds at most.
pub struct Ringer {
    _stop: mpsc::Sender<()>,
}

impl Ringer {
    /// `device`: an output `Device::id`, `None` = the system default.
    pub fn start(kind: Ring, device: Option<String>) -> Self {
        let (tone, every) = match kind {
            Ring::Incoming => (ring(), Duration::from_millis(2500)),
            Ring::Outgoing => (ringback(), Duration::from_millis(4000)),
        };
        let (stop, stopped) = mpsc::channel::<()>();
        let run = move || {
            let mixer = Arc::new(Mutex::new(Mixer::default()));
            let (errors, _errors) = mpsc::channel();
            let _output = match Output::open(device.as_deref(), mixer.clone(), None, errors) {
                Ok(o) => o,
                Err(e) => return log::warn!("ringtone: {e}"),
            };
            for _ in 0..40_000 / every.as_millis() {
                audio::lock(&mixer).play(&tone);
                // The sender never sends: anything but a timeout means the ringer was dropped.
                if !matches!(stopped.recv_timeout(every), Err(mpsc::RecvTimeoutError::Timeout)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_are_soft_and_do_not_click() {
        let cues = [Cue::Joined, Cue::Left, Cue::Muted, Cue::Unmuted, Cue::Ended].map(Cue::samples);
        for tone in cues.into_iter().chain([ring(), ringback()]) {
            assert!(tone.iter().all(|s| s.abs() < 0.3));
            assert!(tone[0].abs() < 0.01 && tone[tone.len() - 1].abs() < 0.01);
            assert!(tone.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05));
        }
    }
}
