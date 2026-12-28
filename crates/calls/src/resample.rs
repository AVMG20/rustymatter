//! Streaming mono resampler: polyphase windowed sinc for any rational ratio.

pub struct Resampler {
    /// Upsampling / downsampling factor of the reduced ratio.
    up: usize,
    down: usize,
    /// `up` filters of `len` taps each.
    taps: Vec<f32>,
    len: usize,
    input: Vec<f32>,
    pos: usize,
    phase: usize,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let g = gcd(from, to);
        let (up, down) = ((to / g) as usize, (from / g) as usize);
        if up == down {
            return Self { up, down, taps: Vec::new(), len: 0, input: Vec::new(), pos: 0, phase: 0 };
        }
        // Cut off just below the lower of the two Nyquist frequencies.
        let cutoff = (to as f64 / from as f64).min(1.0) * 0.94;
        let len = ((32.0 / cutoff).ceil() as usize).next_multiple_of(2);
        let half = len as f64 / 2.0;
        let mut taps = Vec::with_capacity(up * len);
        for phase in 0..up {
            let start = taps.len();
            for k in 0..len {
                let t = k as f64 - (half - 1.0) - phase as f64 / up as f64;
                let x = std::f64::consts::PI * t * cutoff;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                let w = std::f64::consts::PI * (t / half).clamp(-1.0, 1.0);
                let blackman = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
                taps.push((cutoff * sinc * blackman) as f32);
            }
            // Unity gain at DC for every phase, so there is no ripple at the phase rate.
            let sum: f32 = taps[start..].iter().sum();
            taps[start..].iter_mut().for_each(|t| *t /= sum);
        }
        Self { up, down, taps, len, input: vec![0.0; len], pos: 0, phase: 0 }
    }

    /// Appends the resampled `input` to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.len == 0 {
            out.extend_from_slice(input);
            return;
        }
        self.input.extend_from_slice(input);
        while self.pos + self.len <= self.input.len() {
            let taps = &self.taps[self.phase * self.len..][..self.len];
            out.push(self.input[self.pos..][..self.len].iter().zip(taps).map(|(a, b)| a * b).sum());
            self.phase += self.down;
            self.pos += self.phase / self.up;
            self.phase %= self.up;
        }
        let used = self.pos.min(self.input.len());
        self.input.drain(..used);
        self.pos -= used;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() as f32).collect()
    }

    /// Resamples a sine in odd chunks and compares the power with an ideal sine's (0.5).
    fn power(from: u32, to: u32, hz: f64) -> f32 {
        let mut r = Resampler::new(from, to);
        let mut out = Vec::new();
        for chunk in sine(from, hz, from as usize).chunks(441) {
            r.process(chunk, &mut out);
        }
        assert!((out.len() as i64 - to as i64).abs() < 100, "{from}->{to}: {} samples", out.len());
        let body = &out[200..out.len() - 200];
        body.iter().map(|s| s * s).sum::<f32>() / body.len() as f32
    }

    #[test]
    fn keeps_speech_and_drops_aliases() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (16_000, 48_000), (96_000, 48_000), (48_000, 48_000), (24_000, 48_000)] {
            let p = power(from, to, 1000.0);
            assert!((p - 0.5).abs() < 0.01, "{from}->{to}: {p}");
        }
        // 30 kHz can't exist at 48 kHz: it has to be filtered out, not folded to 18 kHz.
        assert!(power(96_000, 48_000, 30_000.0) < 1e-4);
    }
}
