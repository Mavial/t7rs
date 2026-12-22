//! Microphone cleanup, 10 ms at a time, before encoding:
//!
//! 1. High-pass filter and echo cancellation (WebRTC AEC3): removes what the
//!    speakers play from what the microphone hears.
//! 2. `RNNoise`: a small neural network that removes background noise (fans,
//!    hum, traffic) and reports how likely the frame is speech.
//! 3. Adaptive gain (WebRTC AGC2): brings quiet microphones up to a normal level.
//!
//! The order matches WebRTC's own pipeline, with `RNNoise` in place of WebRTC's
//! noise suppressor: in an offline comparison it removed ~20 dB more fan noise
//! while distorting speech less. The whole chain costs ~0.1 ms per 10 ms on a desktop CPU.

use nnnoiseless::DenoiseState;
use serde::{Deserialize, Serialize};
use sonora::config::{AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter};
use sonora::{AudioProcessing, Config, StreamConfig};

/// Samples per processing frame: 10 ms at 48 kHz.
pub const FRAME: usize = 480;

/// `RNNoise` works on 16-bit-scaled samples.
const I16_SCALE: f32 = 32768.0;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Cleanup {
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self { noise_suppression: true, echo_cancellation: true, auto_gain: true }
    }
}

pub struct Processor {
    cleanup: Cleanup,
    /// High-pass filter, plus echo cancellation when enabled.
    front: AudioProcessing,
    denoise: Box<DenoiseState<'static>>,
    gain: Option<AudioProcessing>,
    scratch: [f32; FRAME],
}

impl Processor {
    pub fn new(cleanup: Cleanup) -> Self {
        let front = Config {
            high_pass_filter: Some(HighPassFilter::default()),
            echo_canceller: cleanup.echo_cancellation.then(EchoCanceller::default),
            ..Default::default()
        };
        let gain = Config {
            gain_controller2: Some(GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..Default::default()
            }),
            ..Default::default()
        };
        Self {
            cleanup,
            front: build(front),
            denoise: DenoiseState::new(),
            gain: cleanup.auto_gain.then(|| build(gain)),
            scratch: [0.0; FRAME],
        }
    }

    pub fn cleanup(&self) -> Cleanup {
        self.cleanup
    }

    /// Feeds 10 ms of what the speakers are playing (the echo reference).
    pub fn render(&mut self, frame: &[f32; FRAME]) {
        if self.cleanup.echo_cancellation {
            let _ = self.front.process_render_f32(&[frame], &mut [&mut self.scratch]);
        }
    }

    /// Cleans 10 ms of microphone audio in place. Returns the probability
    /// (0..1) that the frame contains speech.
    pub fn capture(&mut self, frame: &mut [f32; FRAME]) -> f32 {
        // Fixed 10 ms mono frames match the configured stream, so processing
        // can't fail; on error `frame` would simply stay unprocessed.
        self.scratch.copy_from_slice(frame);
        let _ = self.front.process_capture_f32(&[&self.scratch], &mut [frame]);

        // RNNoise always runs: its speech probability drives voice activation
        // even when its denoised output isn't used.
        for (s, v) in self.scratch.iter_mut().zip(frame.iter()) {
            *s = v * I16_SCALE;
        }
        let mut denoised = [0f32; FRAME];
        let speech = self.denoise.process_frame(&mut denoised, &self.scratch);
        if self.cleanup.noise_suppression {
            for (v, d) in frame.iter_mut().zip(denoised) {
                *v = d / I16_SCALE;
            }
        }

        if let Some(gain) = &mut self.gain {
            self.scratch.copy_from_slice(frame);
            let _ = gain.process_capture_f32(&[&self.scratch], &mut [frame]);
        }
        speech
    }
}

fn build(config: Config) -> AudioProcessing {
    AudioProcessing::builder()
        .config(config)
        .capture_config(StreamConfig::new(48_000, 1))
        .render_config(StreamConfig::new(48_000, 1))
        .build()
}
