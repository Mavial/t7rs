//! Streaming linear-interpolation resampler for mono `f32` audio.
//!
//! Plenty for voice: the codec band-limits to ~8-12 kHz anyway. State carries
//! across calls, so chunk boundaries are seamless.

pub struct Resampler {
    /// Input samples advanced per output sample.
    step: f64,
    /// Position of the next output, relative to the newest of `last`. Going to
    /// a higher rate it may lie before it, so both ends of its line are kept.
    pos: f64,
    /// The last two input samples of the chunks before.
    last: [f32; 2],
}

impl Resampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        Self { step: f64::from(from_hz) / f64::from(to_hz), pos: 0.0, last: [0.0; 2] }
    }

    /// Converts as much of `input` as possible, appending to `out` (push style:
    /// any chunk size in, whatever it yields out).
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.run(input, usize::MAX, out);
    }

    /// Input samples needed to produce exactly `frames` outputs via [`Self::pull`].
    pub fn input_needed(&self, frames: usize) -> usize {
        if frames == 0 {
            return 0;
        }
        (self.position(frames - 1).floor() + 1.0) as usize
    }

    /// Where the `n`th output from here lies. Not a running sum, which could
    /// round differently from what [`Self::input_needed`] asked for.
    fn position(&self, n: usize) -> f64 {
        self.pos + n as f64 * self.step
    }

    /// Produces exactly `frames` outputs from `input`, which must hold
    /// [`Self::input_needed`]`(frames)` samples (pull style, for playback).
    pub fn pull(&mut self, input: &[f32], frames: usize, out: &mut Vec<f32>) {
        debug_assert_eq!(input.len(), self.input_needed(frames));
        self.run(input, frames, out);
    }

    fn run(&mut self, input: &[f32], max_out: usize, out: &mut Vec<f32>) {
        // Sample `i` of the stream: 0 is the last one before `input`.
        let at = |i: isize| if i <= 0 { self.last[(i + 1) as usize] } else { input[i as usize - 1] };
        let len = input.len() as isize;
        let mut produced = 0;
        while produced < max_out {
            let pos = self.position(produced);
            let i = pos.floor() as isize;
            if i + 1 > len {
                break;
            }
            let frac = (pos - i as f64) as f32;
            out.push(at(i) + (at(i + 1) - at(i)) * frac);
            produced += 1;
        }
        self.last = [at(len - 1), at(len)];
        self.pos = self.position(produced) - len as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, rate: u32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect()
    }

    /// Zero crossings per second ≈ 2 × frequency.
    fn crossings(x: &[f32], rate: u32) -> f32 {
        let c = x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        c as f32 / (x.len() as f32 / rate as f32) / 2.0
    }

    #[test]
    fn push_converts_length_and_keeps_pitch() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (48_000, 48_000), (16_000, 48_000)] {
            let input = tone(440.0, from, from as usize); // 1 s
            let mut rs = Resampler::new(from, to);
            let mut out = Vec::new();
            for chunk in input.chunks(441) {
                rs.push(chunk, &mut out);
            }
            let expected = to as f32;
            assert!((out.len() as f32 - expected).abs() <= 2.0, "{from}->{to}: {} samples", out.len());
            let hz = crossings(&out, to);
            assert!((hz - 440.0).abs() < 2.0, "{from}->{to}: {hz} Hz");
        }
    }

    #[test]
    fn pull_produces_exact_counts_and_constant_stays_constant() {
        for (from, to) in [(48_000, 44_100), (48_000, 96_000), (48_000, 48_000)] {
            let mut rs = Resampler::new(from, to);
            let mut out = Vec::new();
            let mut total_in = 0;
            for frames in [1, 7, 441, 480, 512, 1024] {
                let need = rs.input_needed(frames);
                total_in += need;
                let before = out.len();
                rs.pull(&vec![0.5; need], frames, &mut out);
                assert_eq!(out.len() - before, frames);
            }
            // After the first sample (which blends with the initial zero), output is the constant.
            assert!(out[2..].iter().all(|&v| (v - 0.5).abs() < 1e-6));
            let ratio = total_in as f64 / out.len() as f64;
            assert!((ratio - f64::from(from) / f64::from(to)).abs() < 0.01, "{from}->{to}: {ratio}");
        }
    }
}
