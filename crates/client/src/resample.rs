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

    /// Between any two rates, and however the sound is cut up, each sample out
    /// is what a straight line between its two neighbours says at its time.
    /// The first comes one sample late: a line needs its other end.
    #[test]
    fn the_sound_is_the_same_however_it_is_cut_up() {
        const RATES: [u32; 6] = [16_000, 24_000, 44_100, 48_000, 96_000, 192_000];
        for seed in 0..40 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let (from, to) = (rng.choice(RATES).unwrap(), rng.choice(RATES).unwrap());
            let sound: Vec<f32> = (0..4000).map(|_| rng.f32() - 0.5).collect();
            let (mut pushed, mut pulled) = (Vec::new(), Vec::new());

            let mut resampler = Resampler::new(from, to);
            let mut rest = &sound[..];
            while !rest.is_empty() {
                let (chunk, after) = rest.split_at(rng.usize(..500).min(rest.len()));
                resampler.push(chunk, &mut pushed);
                rest = after;
            }
            let mut resampler = Resampler::new(from, to);
            let mut rest = &sound[..];
            loop {
                let frames = rng.usize(..500);
                let Some((chunk, after)) = rest.split_at_checked(resampler.input_needed(frames)) else { break };
                let before = pulled.len();
                resampler.pull(chunk, frames, &mut pulled);
                assert_eq!(pulled.len() - before, frames);
                rest = after;
            }

            let late: Vec<f32> = [0.0].into_iter().chain(sound).collect();
            let step = f64::from(from) / f64::from(to);
            assert!((pushed.len() as f64 - 4000.0 / step).abs() <= 1.0, "{from} to {to}: {}", pushed.len());
            assert!(pulled.len() as f64 > 3000.0 / step - 500.0, "{from} to {to}: {}", pulled.len());
            for out in [pushed, pulled] {
                for (i, got) in out.into_iter().enumerate() {
                    let at = i as f64 * step;
                    let (one, part) = (at.floor() as usize, at.fract() as f32);
                    let want = late[one] * (1.0 - part) + late.get(one + 1).copied().unwrap_or_default() * part;
                    assert!((got - want).abs() < 1e-3, "{from} to {to}, sample {i}: {got}, not {want}");
                }
            }
        }
    }
}
