//! The Opus encoder and decoder as calls use them: 48 kHz mono, 20 ms frames.

use crate::{FRAME, RATE};
use opus_rs::{Application, OpusDecoder, OpusEncoder};

const MAX_PACKET: usize = 1275;
/// Longest packet Opus allows: 120 ms.
const MAX_SAMPLES: usize = 5760;
const BITRATE: i32 = 40_000;

pub struct Encoder(OpusEncoder);

impl Encoder {
    pub fn new() -> Result<Self, String> {
        let mut enc = OpusEncoder::new(RATE as i32, 1, Application::Voip)?;
        enc.bitrate_bps = BITRATE;
        // Packets carry a small copy of the previous one, to repair a lost packet.
        enc.use_inband_fec = true;
        enc.packet_loss_perc = 8;
        Ok(Self(enc))
    }

    pub fn encode(&mut self, pcm: &[f32; FRAME]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; MAX_PACKET];
        match self.0.encode(pcm, FRAME, &mut out) {
            Ok(n) if n > 0 => {
                out.truncate(n);
                Some(out)
            }
            Ok(_) => None,
            Err(e) => {
                log::warn!("opus: {e}");
                None
            }
        }
    }
}

pub struct Decoder {
    dec: OpusDecoder,
    /// Samples in the last decoded packet: the length to conceal for a lost one.
    last: usize,
}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        Ok(Self { dec: OpusDecoder::new(RATE as i32, 1)?, last: FRAME })
    }

    /// Decodes `packet`, appending to `out`. `lost` = packets missing right before it: they are
    /// concealed, the last one from the copy `packet` carries.
    pub fn decode(&mut self, packet: &[u8], lost: u64, out: &mut Vec<f32>) {
        if (1..=5).contains(&lost) {
            for _ in 1..lost {
                append(out, self.last, |pcm| self.dec.decode(&[], pcm.len(), pcm));
            }
            append(out, self.last, |pcm| self.dec.decode_fec(packet, pcm.len(), pcm));
        }
        let n = append(out, MAX_SAMPLES, |pcm| self.dec.decode(packet, pcm.len(), pcm));
        if n > 0 && packet.len() > 1 {
            self.last = n;
        }
    }
}

/// Lets `decode` write up to `room` samples behind `out`; keeps what it wrote.
fn append(out: &mut Vec<f32>, room: usize, decode: impl FnOnce(&mut [f32]) -> Result<usize, &'static str>) -> usize {
    let start = out.len();
    out.resize(start + room, 0.0);
    let n = decode(&mut out[start..]).unwrap_or_else(|e| {
        log::debug!("opus: {e}");
        0
    });
    out.truncate(start + n);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something like a voice: a gliding pitch with harmonics, in syllables.
    fn voice(i: usize) -> f32 {
        let t = i as f32 / RATE as f32 * std::f32::consts::TAU;
        let pitch = 120.0 * t + 3.0 * (2.0 * t).sin();
        (1..20).map(|h| (pitch * h as f32).sin() / h as f32).sum::<f32>() * 0.2 * (0.6 + 0.4 * (4.0 * t).sin())
    }

    fn power(pcm: &[f32]) -> f32 {
        pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32
    }

    #[test]
    fn round_trip_with_loss() {
        let (mut enc, mut dec) = (Encoder::new().unwrap(), Decoder::new().unwrap());
        let mut out = Vec::new();
        let mut lost = 0;
        for f in 0..100 {
            let packet = enc.encode(&std::array::from_fn(|i| voice(f * FRAME + i))).unwrap();
            assert!(packet.len() < 200, "{} bytes", packet.len());
            if f % 10 == 5 || f % 10 == 6 {
                lost += 1;
                continue;
            }
            dec.decode(&packet, std::mem::take(&mut lost), &mut out);
        }
        // Lost packets were concealed, so nothing shifts in time, and nothing blares.
        assert_eq!(out.len(), 100 * FRAME);
        let original: Vec<f32> = (0..out.len()).map(voice).collect();
        let (got, want) = (power(&out), power(&original));
        assert!((0.6..1.2).contains(&(got / want)), "{got} {want}");
        assert!(out.iter().all(|s| s.abs() < 1.0));
    }

    /// The packets come from other people's clients: broken ones must not take the app down.
    #[test]
    fn survives_garbage() {
        let (mut enc, mut dec) = (Encoder::new().unwrap(), Decoder::new().unwrap());
        let mut seed = 1u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for f in 0..3000 {
            let mut packet = match f % 3 {
                0 => (0..random() % 200).map(|_| random() as u8).collect(),
                _ => enc.encode(&std::array::from_fn(|i| voice(f * FRAME + i))).unwrap(),
            };
            for _ in 0..random() % 4 {
                if !packet.is_empty() {
                    let at = random() % packet.len();
                    packet[at] = random() as u8;
                }
            }
            if f % 7 == 0 {
                packet.truncate(random() % (packet.len() + 1));
            }
            let mut out = Vec::new();
            dec.decode(&packet, (random() % 8) as u64, &mut out);
            assert!(out.iter().all(|s| s.is_finite()));
        }
    }
}
