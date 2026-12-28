//! Mixes the participants' audio for the output device, with a jitter buffer for each of them.

use crate::BLOCK;
use std::collections::{HashMap, VecDeque};

const MS: usize = 48;
/// Audio to collect before (re)starting playback of someone, and how far that may grow on a
/// connection that keeps running dry.
const START: usize = 60 * MS;
const MAX_START: usize = 200 * MS;
/// More than this on top of the start level is latency nobody needs: skip ahead.
const SLACK: usize = 100 * MS;

struct Source {
    pcm: VecDeque<f32>,
    playing: bool,
    start: usize,
    /// Blocks of silence since the buffer ran dry.
    dry: u32,
}

#[derive(Default)]
pub struct Mixer {
    sources: HashMap<u64, Source>,
    /// Short sounds of the app itself (someone joined or left).
    tone: VecDeque<f32>,
}

impl Mixer {
    pub fn push(&mut self, id: u64, pcm: &[f32]) {
        let s = self.sources.entry(id).or_insert_with(|| Source {
            pcm: VecDeque::new(),
            playing: false,
            start: START,
            dry: 0,
        });
        // Dry for a moment only: the packets were late, so keep more in hand from now on. After a
        // longer silence the person simply wasn't talking.
        if s.dry > 0 && s.dry < 15 && s.pcm.is_empty() {
            s.start = (s.start + 20 * MS).min(MAX_START);
        }
        s.dry = 0;
        s.pcm.extend(pcm);
        if s.pcm.len() > s.start + SLACK {
            let skip = s.pcm.len() - s.start;
            s.pcm.drain(..skip);
        }
    }

    /// Queues a sound, unless some are waiting already: ten people joining at once is one or two
    /// sounds, not ten in a row.
    pub fn play(&mut self, tone: &[f32]) {
        if self.tone.len() < 200 * MS {
            self.tone.extend(tone);
        }
    }

    /// The next 10 ms.
    pub fn render(&mut self, out: &mut [f32; BLOCK]) {
        out.fill(0.0);
        for s in self.sources.values_mut() {
            if !s.playing && s.pcm.len() >= s.start {
                s.playing = true;
            }
            if s.playing {
                let n = s.pcm.len().min(BLOCK);
                for (o, v) in out.iter_mut().zip(s.pcm.drain(..n)) {
                    *o += v;
                }
                if n < BLOCK {
                    s.playing = false;
                    s.dry = 1;
                }
            } else if s.dry > 0 {
                s.dry = s.dry.saturating_add(1);
            }
        }
        let n = self.tone.len().min(BLOCK);
        for (o, v) in out.iter_mut().zip(self.tone.drain(..n)) {
            *o += v;
        }
        for o in out.iter_mut() {
            // Transparent up to 0.7, then bends towards 1 instead of clipping when people talk at once.
            let a = o.abs();
            if a > 0.7 {
                *o = o.signum() * (0.7 + 0.3 * ((a - 0.7) / 0.3).tanh());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(m: &mut Mixer) -> f32 {
        let mut out = [0.0; BLOCK];
        m.render(&mut out);
        out[BLOCK - 1]
    }

    #[test]
    fn buffers_mixes_and_limits() {
        let mut m = Mixer::default();
        m.push(1, &[0.1; 960]);
        assert_eq!(block(&mut m), 0.0, "waits for the start level");
        m.push(1, &[0.1; 1920]);
        assert!((block(&mut m) - 0.1).abs() < 1e-6);
        m.push(2, &[0.2; 2880]);
        assert!((block(&mut m) - 0.3).abs() < 1e-6);
        m.push(3, &[0.9; 2880]);
        let loud = block(&mut m);
        assert!(loud > 0.8 && loud < 1.0, "{loud}");
    }

    #[test]
    fn many_sounds_at_once_do_not_pile_up() {
        let mut m = Mixer::default();
        for _ in 0..10 {
            m.play(&[0.1; 250 * MS]);
        }
        assert_eq!(m.tone.len(), 250 * MS);
    }

    #[test]
    fn keeps_latency_bounded_and_adapts() {
        let mut m = Mixer::default();
        for _ in 0..50 {
            m.push(1, &[0.1; 960]);
        }
        assert!(m.sources[&1].pcm.len() <= START + SLACK);
        while m.sources[&1].dry == 0 {
            block(&mut m);
        }
        m.push(1, &[0.1; 960]);
        assert_eq!(m.sources[&1].start, START + 20 * MS, "late packets raise the start level");
        while m.sources[&1].dry == 0 {
            m.push(1, &[0.1; 2880]);
            for _ in 0..40 {
                block(&mut m);
            }
        }
        m.push(1, &[0.1; 960]);
        assert_eq!(m.sources[&1].start, START + 20 * MS, "a pause in talking doesn't");
    }
}
