//! Voice audio: microphone capture → gate (voice activation / push-to-talk)
//! → Opus encode, and per-speaker decode → jitter buffer → mix → speakers.
//!
//! Threads:
//! - cpal's input callback only converts to mono and hands chunks to a
//!   worker thread, which resamples to 48 kHz, gates and encodes.
//! - The network thread decodes received frames into [`Playback`].
//! - cpal's output callback mixes from [`Playback`] and resamples to the device.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::{Deserialize, Serialize};
use t7_proto::ClientId;
use t7_proto::voice::{FRAME_SAMPLES, MAX_OPUS_PAYLOAD, SAMPLE_RATE};

use crate::Wake;
use crate::dsp::{self, Cleanup, Processor};
use crate::resample::Resampler;
use crate::sounds::{Effects, Sound};

/// Voice activation stays open for this many 20 ms frames after the level
/// drops, so word endings and short pauses aren't clipped.
const VA_HOLD: u32 = 20;
/// Start playing a speaker once this much audio is buffered (absorbs jitter).
const JITTER_PRIME: usize = FRAME_SAMPLES * 3;
/// Beyond this backlog, drop old audio to keep latency low.
const MAX_BACKLOG: usize = FRAME_SAMPLES * 12;
/// Gaps up to this many frames are concealed; longer ones start a new talk spurt.
const MAX_CONCEAL: u32 = 4;
const SPEAKING_FOR: Duration = Duration::from_millis(250);
/// The level of no sound at all, in dBFS.
const SILENT_DB: f32 = -100.0;
/// Speaker audio kept for the echo canceller if capture falls behind (0.5 s).
const ECHO_REFERENCE_MAX: usize = SAMPLE_RATE as usize / 2;
/// Frames sent ahead of a voice-activation onset, so first syllables aren't clipped.
const PRE_ROLL: usize = 2;
/// Speech probability (`RNNoise`) above which a frame counts as talking.
const SPEECH: f32 = 0.5;
const BITRATE: std::num::NonZeroU32 = std::num::NonZeroU32::new(32_000).unwrap();

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TxMode {
    #[default]
    VoiceActivation,
    PushToTalk,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct AudioSettings {
    /// Device names; `None` follows the system default.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub mode: TxMode,
    /// Voice activation opens above this input level, in dBFS.
    pub threshold_db: f32,
    pub ptt_key: Option<PttKey>,
    pub input_gain_db: f32,
    /// Linear, 1.0 = unchanged.
    pub output_volume: f32,
    pub cleanup: Cleanup,
    pub sounds: bool,
    /// Linear, 1.0 = full.
    pub sounds_volume: f32,
    /// Folder of a sound pack; `None` uses the built-in chimes.
    pub sound_pack: Option<std::path::PathBuf>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            mode: TxMode::VoiceActivation,
            threshold_db: -45.0,
            ptt_key: None,
            input_gain_db: 0.0,
            output_volume: 1.0,
            cleanup: Cleanup::default(),
            sounds: true,
            sounds_volume: 0.6,
            sound_pack: None,
        }
    }
}

/// A push-to-talk key, stored as a Windows virtual-key code.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PttKey {
    pub vk: u16,
}

/// State shared between the UI, the capture worker and the audio callbacks.
pub struct Shared {
    settings: Mutex<AudioSettings>,
    output_volume: AtomicU32,
    level_db: AtomicU32,
    transmitting: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    /// Push-to-talk key held while our window has focus (non-Windows fallback).
    ptt_local: AtomicBool,
    ptt_capturing: AtomicBool,
    ptt_rearm: AtomicBool,
    error: Mutex<Option<String>>,
    /// What the speakers just played (48 kHz), for the echo canceller.
    echo_reference: Mutex<VecDeque<f32>>,
}

impl Shared {
    pub fn new(settings: AudioSettings) -> Arc<Self> {
        let s = Arc::new(Self {
            settings: Mutex::new(AudioSettings::default()),
            output_volume: AtomicU32::new(1.0f32.to_bits()),
            level_db: AtomicU32::new(SILENT_DB.to_bits()),
            transmitting: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            ptt_local: AtomicBool::new(false),
            ptt_capturing: AtomicBool::new(false),
            ptt_rearm: AtomicBool::new(false),
            error: Mutex::new(None),
            echo_reference: Mutex::new(VecDeque::with_capacity(ECHO_REFERENCE_MAX)),
        });
        s.set_settings(&settings);
        s
    }

    pub fn set_settings(&self, settings: &AudioSettings) {
        self.output_volume.store(settings.output_volume.to_bits(), Ordering::Relaxed);
        *self.settings.lock().unwrap() = settings.clone();
    }

    pub fn set_status(&self, muted: bool, deafened: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        self.deafened.store(deafened, Ordering::Relaxed);
    }

    pub fn set_ptt_local(&self, down: bool) {
        self.ptt_local.store(down, Ordering::Relaxed);
    }

    pub fn start_binding_capture(&self) {
        self.ptt_capturing.store(true, Ordering::Release);
        self.ptt_rearm.store(true, Ordering::Relaxed);
        self.set_ptt_local(false);
    }

    pub fn finish_binding_capture(&self) {
        self.ptt_capturing.store(false, Ordering::Release);
    }

    fn ptt_pressed(&self, key: Option<PttKey>) -> bool {
        if self.ptt_capturing.load(Ordering::Acquire) {
            return false;
        }
        let down = key.is_some_and(|k| key_down_global(k.vk) || self.ptt_local.load(Ordering::Relaxed));
        if down {
            !self.ptt_rearm.load(Ordering::Relaxed)
        } else {
            self.ptt_rearm.store(false, Ordering::Relaxed);
            false
        }
    }

    /// Latest microphone level in dBFS (after gain).
    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level_db.load(Ordering::Relaxed))
    }

    pub fn transmitting(&self) -> bool {
        self.transmitting.load(Ordering::Relaxed)
    }

    pub fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }

    fn report(&self, repaint: &Wake, msg: String) {
        tracing::warn!("{msg}");
        *self.error.lock().unwrap() = Some(msg);
        repaint();
    }
}

struct Speaker {
    decoder: opus1::OpusDecoder,
    queue: VecDeque<f32>,
    primed: bool,
    next_seq: Option<u32>,
    last_heard: Instant,
    /// How loud their last frame was, in dBFS.
    level_db: f32,
}

/// Received voice, per speaker, waiting to be mixed into the output.
pub struct Playback {
    speakers: Mutex<HashMap<ClientId, Speaker>>,
    /// Per-person volume set by the listener (1.0 when absent).
    volumes: Mutex<HashMap<ClientId, f32>>,
    effects: Mutex<Effects>,
    repaint: Wake,
}

impl Playback {
    pub fn new(repaint: Wake) -> Arc<Self> {
        Arc::new(Self { speakers: Mutex::default(), volumes: Mutex::default(), effects: Mutex::default(), repaint })
    }

    /// Decodes one received frame (called on the network thread).
    pub fn push(&self, from: ClientId, seq: u32, payload: &[u8]) {
        let mut speakers = self.speakers.lock().unwrap();
        let now = Instant::now();
        let speaker = match speakers.entry(from) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let Ok(decoder) = opus1::OpusDecoder::new(opus1::SampleRate::Hz48000, opus1::Channels::Mono) else {
                    return;
                };
                e.insert(Speaker {
                    decoder,
                    queue: VecDeque::with_capacity(MAX_BACKLOG + FRAME_SAMPLES),
                    primed: false,
                    next_seq: None,
                    last_heard: now.checked_sub(SPEAKING_FOR * 4).unwrap(),
                    level_db: SILENT_DB,
                })
            }
        };

        let mut lost = 0;
        if let Some(next) = speaker.next_seq {
            let gap = seq.wrapping_sub(next);
            if gap as i32 <= -1 {
                return; // late or duplicate
            }
            if gap <= MAX_CONCEAL {
                lost = gap;
            }
        }
        let mut pcm = [0f32; FRAME_SAMPLES];
        for i in 0..lost {
            // The frame right before this packet is rebuilt from the copy the
            // packet carries (in-band FEC); older gaps are concealed.
            let res = if i + 1 == lost {
                speaker.decoder.decode_fec(payload, FRAME_SAMPLES, &mut pcm)
            } else {
                speaker.decoder.decode(&[], FRAME_SAMPLES, &mut pcm)
            };
            if let Ok(n) = res {
                speaker.queue.extend(&pcm[..n]);
            }
        }
        match speaker.decoder.decode(payload, FRAME_SAMPLES, &mut pcm) {
            Ok(n) => {
                speaker.queue.extend(&pcm[..n]);
                speaker.level_db = level_db(&pcm[..n]);
            }
            Err(_) => return, // garbage; ignore
        }
        speaker.next_seq = Some(seq.wrapping_add(1));
        if speaker.queue.len() > MAX_BACKLOG {
            let excess = speaker.queue.len() - JITTER_PRIME;
            speaker.queue.drain(..excess);
        }

        let was_silent = now.duration_since(speaker.last_heard) > SPEAKING_FOR;
        speaker.last_heard = now;
        if was_silent {
            (self.repaint)(); // talking indicator on
        }
    }

    /// Adds every speaker's next `out.len()` samples (48 kHz) into `out`.
    /// Adds the next `out.len()` samples (48 kHz) of everyone talking, scaled
    /// by `voice_gain` and each person's own volume, plus notification sounds
    /// at their own volume.
    pub fn mix(&self, out: &mut [f32], voice_gain: f32) {
        let mut speakers = self.speakers.lock().unwrap();
        let volumes = self.volumes.lock().unwrap();
        for (id, s) in speakers.iter_mut() {
            let gain = voice_gain * volumes.get(id).copied().unwrap_or(1.0);
            if !s.primed {
                if s.queue.len() < JITTER_PRIME {
                    continue;
                }
                s.primed = true;
            }
            let n = out.len().min(s.queue.len());
            for (o, v) in out.iter_mut().zip(s.queue.drain(..n)) {
                *o += v * gain;
            }
            if s.queue.is_empty() {
                s.primed = false;
            }
        }
        drop(volumes);
        drop(speakers);
        self.effects.lock().unwrap().mix(out);
    }

    /// Clients heard in the last moment, each with how loud they are in dBFS,
    /// as they sent it: the listener's volumes don't count.
    pub fn speaking(&self) -> HashMap<ClientId, f32> {
        let now = Instant::now();
        let speakers = self.speakers.lock().unwrap();
        let heard = speakers.iter().filter(|(_, s)| now.duration_since(s.last_heard) < SPEAKING_FOR);
        heard.map(|(&id, s)| (id, s.level_db)).collect()
    }

    pub fn clear(&self) {
        self.speakers.lock().unwrap().clear();
        self.volumes.lock().unwrap().clear();
    }

    pub fn set_user_volume(&self, id: ClientId, volume: f32) {
        let mut volumes = self.volumes.lock().unwrap();
        if volume == 1.0 {
            volumes.remove(&id);
        } else {
            volumes.insert(id, volume);
        }
    }

    pub fn play_chime(&self, sound: Sound, volume: f32) {
        self.effects.lock().unwrap().play_chime(sound, volume);
    }

    pub fn play_samples(&self, samples: Arc<[f32]>, volume: f32) {
        self.effects.lock().unwrap().play_samples(samples, volume);
    }

    pub fn effects_active(&self) -> bool {
        self.effects.lock().unwrap().active()
    }

    pub fn clear_effects(&self) {
        self.effects.lock().unwrap().clear();
    }
}

/// Receives each encoded frame and its sequence number.
pub type VoiceSink = Arc<dyn Fn(u32, &[u8]) + Send + Sync>;

/// Running audio devices. Dropping it stops capture and playback.
pub struct Engine {
    _input: Option<cpal::Stream>,
    _output: Option<cpal::Stream>,
}

impl Engine {
    pub fn start(shared: &Arc<Shared>, playback: &Arc<Playback>, sink: VoiceSink, repaint: &Wake) -> Self {
        let settings = shared.settings.lock().unwrap().clone();
        let host = cpal::default_host();
        let input = open_input(&host, settings.input_device.as_deref(), shared, sink, repaint)
            .map_err(|e| shared.report(repaint, format!("Microphone unavailable: {e}")))
            .ok();
        let output = open_output(&host, settings.output_device.as_deref(), shared, playback, repaint)
            .map_err(|e| shared.report(repaint, format!("Speakers unavailable: {e}")))
            .ok();
        Self { _input: input, _output: output }
    }
}

/// Names of the available (input, output) devices.
pub fn device_names() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let inputs = host.input_devices().map(|it| it.filter_map(|d| device_name(&d)).collect());
    let outputs = host.output_devices().map(|it| it.filter_map(|d| device_name(&d)).collect());
    (inputs.unwrap_or_default(), outputs.unwrap_or_default())
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_owned())
}

fn find_device(
    devices: Result<impl Iterator<Item = cpal::Device>, cpal::Error>,
    default: Option<cpal::Device>,
    wanted: Option<&str>,
) -> Result<cpal::Device, String> {
    if let Some(name) = wanted
        && let Some(d) = devices.ok().and_then(|mut it| it.find(|d| device_name(d).as_deref() == Some(name)))
    {
        return Ok(d);
    }
    default.ok_or_else(|| "no device found".to_owned())
}

fn open_input(
    host: &cpal::Host,
    wanted: Option<&str>,
    shared: &Arc<Shared>,
    sink: VoiceSink,
    repaint: &Wake,
) -> Result<cpal::Stream, String> {
    let device = find_device(host.input_devices(), host.default_input_device(), wanted)?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let channels = config.channels as usize;
    let (tx, rx) = mpsc::channel::<Vec<f32>>();

    let err_shared = shared.clone();
    let err_repaint = repaint.clone();
    let on_error = move |e: cpal::Error| report_stream_error(&err_shared, &err_repaint, "Microphone", &e);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_input::<f32>(&device, &config, channels, tx, on_error),
        SampleFormat::I16 => build_input::<i16>(&device, &config, channels, tx, on_error),
        SampleFormat::U16 => build_input::<u16>(&device, &config, channels, tx, on_error),
        SampleFormat::I32 => build_input::<i32>(&device, &config, channels, tx, on_error),
        f => return Err(format!("unsupported sample format {f}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;

    let shared = shared.clone();
    let repaint = repaint.clone();
    let rate = config.sample_rate;
    std::thread::Builder::new()
        .name("t7-capture".into())
        .spawn(move || capture_worker(rx, rate, &shared, &sink, &repaint))
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

fn build_input<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    tx: mpsc::Sender<Vec<f32>>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            *config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono: Vec<f32> = data
                    .chunks_exact(channels)
                    .map(|frame| frame.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / channels as f32)
                    .collect();
                let _ = tx.send(mono);
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())
}

/// Resamples captured audio to 48 kHz, cleans it up (echo, noise, gain),
/// gates it and encodes 20 ms frames. Ends when the input stream (and with it
/// the sender) is dropped.
fn capture_worker(rx: mpsc::Receiver<Vec<f32>>, rate: u32, shared: &Shared, sink: &VoiceSink, repaint: &Wake) {
    let mut encoder =
        match opus1::OpusEncoder::new(opus1::SampleRate::Hz48000, opus1::Channels::Mono, opus1::Application::Voip) {
            Ok(e) => e,
            Err(e) => return shared.report(repaint, format!("Voice encoder failed: {e:?}")),
        };
    encoder.set_bitrate(opus1::Bitrate::BitsPerSecond(BITRATE));
    encoder.set_signal(opus1::Signal::Voice);
    // Each packet also carries a low-bitrate copy of the previous frame, so a
    // single lost packet is rebuilt instead of guessed.
    encoder.set_inband_fec(opus1::InbandFec::On);
    let _ = encoder.set_packet_loss_perc(10);

    let mut processor = Processor::new(shared.settings.lock().unwrap().cleanup);
    let mut resampler = Resampler::new(rate, SAMPLE_RATE);
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 4);
    let mut packet = [0u8; MAX_OPUS_PAYLOAD];
    // Recent cleaned-up audio, encoded only if speech starts right after it.
    let mut pre_roll: VecDeque<(u32, [f32; FRAME_SAMPLES])> = VecDeque::with_capacity(PRE_ROLL + 1);
    let mut seq = 0u32;
    // Counted in frames, not by the clock: a computer that falls behind
    // doesn't cut words short.
    let mut hold = 0;
    let (mut cleanup_time, mut cleanup_frames) = (Duration::ZERO, 0u32);

    while let Ok(chunk) = rx.recv() {
        resampler.push(&chunk, &mut pending);
        while pending.len() >= FRAME_SAMPLES {
            let (mode, threshold, gain_db, ptt, cleanup) = {
                let s = shared.settings.lock().unwrap();
                (s.mode, s.threshold_db, s.input_gain_db, s.ptt_key, s.cleanup)
            };
            if cleanup != processor.cleanup() {
                processor = Processor::new(cleanup);
            }

            // Two 10 ms cleanup steps make one 20 ms codec frame.
            let gain = 10f32.powf(gain_db / 20.0);
            let mut frame = [0f32; FRAME_SAMPLES];
            let mut speech = 0f32;
            for half in frame.as_chunks_mut::<{ dsp::FRAME }>().0 {
                for (v, &s) in half.iter_mut().zip(&pending[..dsp::FRAME]) {
                    *v = s * gain;
                }
                pending.drain(..dsp::FRAME);
                let started = Instant::now();
                feed_echo_reference(shared, &mut processor);
                speech = speech.max(processor.capture(half));
                cleanup_time += started.elapsed();
                cleanup_frames += 1;
            }
            // Every 10 s, at debug level: what sound cleanup costs on this machine.
            if cleanup_frames == 1000 {
                tracing::debug!(us_per_10ms = cleanup_time.as_micros() / 1000, "sound cleanup");
                (cleanup_time, cleanup_frames) = (Duration::ZERO, 0);
            }

            let level = level_db(&frame);
            shared.level_db.store(level.to_bits(), Ordering::Relaxed);

            let wants = match mode {
                TxMode::VoiceActivation => {
                    // Loud enough *and* speech: keyboard clicks and fans don't open the mic.
                    let talking = level > threshold && speech > SPEECH;
                    hold = if talking { VA_HOLD } else { hold.saturating_sub(1) };
                    hold > 0
                }
                TxMode::PushToTalk => {
                    hold = 0;
                    shared.ptt_pressed(ptt)
                }
            };
            let open = wants && !shared.muted.load(Ordering::Relaxed) && !shared.deafened.load(Ordering::Relaxed);
            let was_open = shared.transmitting.swap(open, Ordering::Relaxed);
            if was_open != open {
                repaint();
            }

            if open {
                let onset = if was_open { None } else { Some(pre_roll.drain(..)) };
                for (s, pcm) in onset.into_iter().flatten().chain([(seq, frame)]) {
                    if let Ok(n) = encoder.encode(&pcm, FRAME_SAMPLES, &mut packet) {
                        sink(s, &packet[..n]);
                    }
                }
            } else {
                if pre_roll.len() == PRE_ROLL {
                    pre_roll.pop_front();
                }
                pre_roll.push_back((seq, frame));
            }
            // Counts silent frames too, so receivers can tell a new talk spurt from loss.
            seq = seq.wrapping_add(1);
        }
    }
    shared.transmitting.store(false, Ordering::Relaxed);
    repaint();
}

/// How loud a stretch of sound is, in dBFS.
fn level_db(pcm: &[f32]) -> f32 {
    let energy: f32 = pcm.iter().map(|v| v * v).sum();
    (10.0 * (energy / pcm.len() as f32).log10()).max(SILENT_DB)
}

/// Hands the canceller everything the speakers played since the last call.
fn feed_echo_reference(shared: &Shared, processor: &mut Processor) {
    let mut reference = shared.echo_reference.lock().unwrap();
    while reference.len() >= dsp::FRAME {
        let mut frame = [0f32; dsp::FRAME];
        for (v, r) in frame.iter_mut().zip(reference.drain(..dsp::FRAME)) {
            *v = r;
        }
        processor.render(&frame);
    }
}

fn open_output(
    host: &cpal::Host,
    wanted: Option<&str>,
    shared: &Arc<Shared>,
    playback: &Arc<Playback>,
    repaint: &Wake,
) -> Result<cpal::Stream, String> {
    let device = find_device(host.output_devices(), host.default_output_device(), wanted)?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let err_shared = shared.clone();
    let err_repaint = repaint.clone();
    let on_error = move |e: cpal::Error| report_stream_error(&err_shared, &err_repaint, "Speaker", &e);
    let args = (&device, &config, shared.clone(), playback.clone());
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_output::<f32>(args, on_error),
        SampleFormat::I16 => build_output::<i16>(args, on_error),
        SampleFormat::U16 => build_output::<u16>(args, on_error),
        SampleFormat::I32 => build_output::<i32>(args, on_error),
        f => return Err(format!("unsupported sample format {f}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn build_output<T>(
    (device, config, shared, playback): (&cpal::Device, &cpal::StreamConfig, Arc<Shared>, Arc<Playback>),
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(SAMPLE_RATE, config.sample_rate);
    let mut mixed: Vec<f32> = Vec::new();
    let mut mono: Vec<f32> = Vec::new();
    let rate = config.sample_rate as usize;
    let (mut meter_energy, mut meter_frames) = (0f64, 0usize);
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                mixed.clear();
                mixed.resize(resampler.input_needed(frames), 0.0);
                // Sound off silences the other people, not our own notification sounds.
                let voice_gain = if shared.deafened.load(Ordering::Relaxed) {
                    0.0
                } else {
                    f32::from_bits(shared.output_volume.load(Ordering::Relaxed))
                };
                playback.mix(&mut mixed, voice_gain);
                mono.clear();
                resampler.pull(&mixed, frames, &mut mono);
                if let Ok(mut reference) = shared.echo_reference.try_lock() {
                    reference.extend(&mixed);
                    let excess = reference.len().saturating_sub(ECHO_REFERENCE_MAX);
                    reference.drain(..excess);
                }
                for (frame, &v) in data.chunks_exact_mut(channels).zip(&mono) {
                    let out = v.clamp(-1.0, 1.0);
                    meter_energy += f64::from(out * out);
                    frame.fill(T::from_sample(out));
                }
                // Once a second, at debug level: the level actually handed to the device.
                meter_frames += frames;
                if meter_frames >= rate {
                    let db = 10.0 * (meter_energy / meter_frames as f64).max(1e-12).log10();
                    tracing::debug!(level_db = format_args!("{db:.1}"), "playback");
                    (meter_energy, meter_frames) = (0.0, 0);
                }
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())
}

/// A glitch (buffer under/overrun) recovers by itself, typically once as a
/// stream starts; only real failures, like an unplugged device, reach the user.
fn report_stream_error(shared: &Shared, repaint: &Wake, what: &str, e: &cpal::Error) {
    if e.kind() == cpal::ErrorKind::Xrun {
        tracing::debug!("{what} glitch: {e}");
    } else {
        shared.report(repaint, format!("{what} error: {e}"));
    }
}

#[cfg(windows)]
fn key_down_global(vk: u16) -> bool {
    // Works while another window (e.g. a game) has focus.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000 != 0 }
}

/// A middle or side mouse button, wherever the pointer is. Rune reports these
/// buttons' presses in the window but not their releases. Keys are left to the
/// window on a Mac, as they always were.
#[cfg(target_os = "macos")]
fn key_down_global(vk: u16) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }
    const COMBINED_SESSION_STATE: i32 = 0;
    let button = match vk {
        0x04 => 2,
        0x05 => 3,
        0x06 => 4,
        _ => return false,
    };
    // SAFETY: a read of the session's button state, with no pointers.
    unsafe { CGEventSourceButtonState(COMBINED_SESSION_STATE, button) }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn key_down_global(_vk: u16) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;
    use std::sync::mpsc::SyncSender;

    use super::*;

    // ---- sounds ---------------------------------------------------------------

    fn tone(hz: f32, level: f32, rate: u32, samples: usize) -> Vec<f32> {
        (0..samples).map(|i| (TAU * hz * i as f32 / rate as f32).sin() * level).collect()
    }

    /// Something a speech detector takes for talking: a voice's harmonics
    /// through two vowels' formants, four syllables a second.
    fn speech(samples: usize) -> Vec<f32> {
        let mut phase = 0.0;
        (0..samples)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                let pitch = 120.0 + 20.0 * (TAU * 1.3 * t).sin();
                phase += pitch / SAMPLE_RATE as f32;
                let open = 0.5 + 0.5 * (TAU * 0.9 * t).sin();
                let formants = [400.0 + 350.0 * open, 1900.0 - 700.0 * open, 2600.0];
                let voiced: f32 = (1..30)
                    .map(|n| {
                        let hz = pitch * n as f32;
                        let heard: f32 = formants.iter().map(|f| (-((hz - f) / 130.0).powi(2)).exp()).sum();
                        (heard + 0.02) / n as f32 * (TAU * phase * n as f32).sin()
                    })
                    .sum();
                voiced * 0.6 * (TAU * 4.0 * t).sin().max(0.0).sqrt()
            })
            .collect()
    }

    fn white(samples: usize, level: f32, seed: u64) -> Vec<f32> {
        let mut rng = fastrand::Rng::with_seed(seed);
        (0..samples).map(|_| (rng.f32() * 2.0 - 1.0) * level).collect()
    }

    /// A fan in the room: most of it low and middle.
    fn fan(samples: usize) -> Vec<f32> {
        let (mut low, mut middle) = (0.0, 0.0);
        let soften = |v: f32| {
            low += 0.05 * (v - low);
            middle += 0.2 * (v - middle);
            (low * 3.0 + middle) * 0.03
        };
        white(samples, 1.0, 2).into_iter().map(soften).collect()
    }

    fn db(sound: &[f32]) -> f32 {
        10.0 * (sound.iter().map(|v| v * v).sum::<f32>() / sound.len() as f32).max(1e-12).log10()
    }

    /// How often it swings, for a tone.
    fn pitch(sound: &[f32]) -> f32 {
        let crossings = sound.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        crossings as f32 / 2.0 / (sound.len() as f32 / SAMPLE_RATE as f32)
    }

    // ---- the two ends -----------------------------------------------------------

    const KEY: PttKey = PttKey { vk: 0x56 };
    const FRAME: Duration = Duration::from_millis(20);

    /// A microphone, with the whole of the capture side behind it.
    struct Mic {
        shared: Arc<Shared>,
        sound: SyncSender<Vec<f32>>,
        packets: mpsc::Receiver<(u32, Vec<u8>)>,
        wakes: Arc<AtomicU32>,
    }

    impl Mic {
        fn open(rate: u32, settings: AudioSettings) -> Self {
            let shared = Shared::new(settings);
            // Nothing waits in the channel, so sending says the last sound was dealt with.
            let (sound, heard) = mpsc::sync_channel(0);
            let (sent, packets) = mpsc::channel();
            let wakes = Arc::new(AtomicU32::new(0));
            let sink: VoiceSink = Arc::new(move |seq, packet: &[u8]| sent.send((seq, packet.to_vec())).unwrap());
            let (worker, woken) = (shared.clone(), wakes.clone());
            let wake: Wake = Arc::new(move || _ = woken.fetch_add(1, Ordering::Relaxed));
            std::thread::spawn(move || capture_worker(heard, rate, &worker, &sink, &wake));
            Self { shared, sound, packets, wakes }
        }

        /// Push-to-talk with the key held, and no cleanup of the sound.
        fn held_open(rate: u32) -> Self {
            let off = Cleanup { noise_suppression: false, echo_cancellation: false, auto_gain: false };
            let mode = TxMode::PushToTalk;
            let mic = Self::open(rate, AudioSettings { mode, ptt_key: Some(KEY), cleanup: off, ..Default::default() });
            mic.shared.set_ptt_local(true);
            mic
        }

        /// Hears `sound` to the end, and says what it sent.
        fn hear(&self, sound: &[f32]) -> Vec<(u32, Vec<u8>)> {
            for chunk in sound.chunks(441) {
                self.sound.send(chunk.to_vec()).unwrap();
            }
            self.sound.send(Vec::new()).unwrap();
            self.packets.try_iter().collect()
        }
    }

    fn speakers() -> Arc<Playback> {
        Playback::new(Arc::new(|| {}))
    }

    fn play(from: &Playback, samples: usize, gain: f32) -> Vec<f32> {
        let mut out = vec![0.0; samples];
        from.mix(&mut out, gain);
        out
    }

    // ---- the microphone ---------------------------------------------------------

    /// People hold and let go of the push-to-talk key, mute, turn sound off and
    /// record a new key, in any order. The microphone sends exactly while the
    /// key is held, wasn't already held when a recording began, and nothing
    /// silences it; each time it opens it adds the moment before, so the first
    /// syllable isn't cut; and the window is told of each change.
    #[test]
    fn the_microphone_sends_while_the_key_is_held_and_nothing_silences_it() {
        for seed in 0..2 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let mic = Mic::held_open(SAMPLE_RATE);
            mic.shared.set_ptt_local(false);
            let frame = tone(300.0, 0.3, SAMPLE_RATE, FRAME_SAMPLES);
            let (mut held, mut muted, mut deafened, mut recording) = (false, false, false, false);
            let (mut held_since_recording, mut was_open, mut changes) = (false, false, 0);
            let mut before: VecDeque<u32> = VecDeque::new();
            for seq in 0..300 {
                match rng.u8(..12) {
                    0..4 => {
                        held = !held;
                        mic.shared.set_ptt_local(held);
                    }
                    4 => muted = !muted,
                    5 => deafened = !deafened,
                    6 if !recording => {
                        // The key being recorded is often the one held down.
                        recording = true;
                        mic.shared.start_binding_capture();
                        held = rng.bool();
                        mic.shared.set_ptt_local(held);
                        held_since_recording = true;
                    }
                    7..10 if recording => {
                        recording = false;
                        mic.shared.finish_binding_capture();
                    }
                    _ => {}
                }
                mic.shared.set_status(muted, deafened);
                held_since_recording &= held || recording;
                let open = held && !recording && !held_since_recording && !muted && !deafened;
                let sent: Vec<u32> = mic.hear(&frame).into_iter().map(|(seq, _)| seq).collect();
                let case = format!(
                    "seed {seed}, frame {seq}: held {held}, muted {muted}, deafened {deafened}, recording {recording}"
                );
                if open {
                    let expected: Vec<u32> = before.drain(..).chain([seq]).collect();
                    assert_eq!(sent, expected, "{case}");
                } else {
                    assert_eq!(sent, [0; 0], "{case}");
                    before.push_back(seq);
                    if before.len() > PRE_ROLL {
                        before.pop_front();
                    }
                }
                assert_eq!(mic.shared.transmitting(), open, "{case}");
                let level = mic.shared.level_db();
                assert!(seq < 5 || (level - db(&frame)).abs() < 1.0, "{case}: the meter shows {level} dB");
                changes += u32::from(was_open != open);
                assert_eq!(mic.wakes.load(Ordering::Relaxed), changes, "{case}");
                was_open = open;
            }
            assert!(changes > 15, "seed {seed}: {changes} changes");
        }
    }

    /// With voice activation, talking opens the microphone and a fan doesn't,
    /// nor does talking below the level chosen. It stays open through a short
    /// pause and closes after.
    #[test]
    fn talking_opens_the_microphone_and_noise_does_not() {
        let second = SAMPLE_RATE as usize;
        let mic = Mic::open(SAMPLE_RATE, AudioSettings::default());
        assert_eq!(mic.hear(&fan(4 * second)), [], "a fan");
        assert!(!mic.shared.transmitting());
        let sent = mic.hear(&speech(second));
        assert!(sent.len() > 25, "{} frames of a second of talking were sent", sent.len());
        assert!(sent.windows(2).all(|w| w[1].0 == w[0].0 + 1), "a pause between syllables closed it");
        let after = mic.hear(&vec![0.0; second / 2]).len();
        assert!((10..=22).contains(&after), "it stayed open for {after} frames after the talking");
        assert!(!mic.shared.transmitting());

        let deaf = Mic::open(SAMPLE_RATE, AudioSettings { threshold_db: 0.0, ..Default::default() });
        assert_eq!(deaf.hear(&speech(second)), [], "talking below the level chosen");
    }

    // ---- from one to the other ----------------------------------------------------

    /// What someone says comes out of the other person's speakers as they said
    /// it, whatever rate their microphone runs at, over a network that loses,
    /// repeats and swaps packets: nothing before enough has come to play
    /// smoothly, then the same sound at the same pace, gaps filled in.
    #[test]
    fn what_one_says_the_other_hears() {
        for (seed, rate) in [44_100, 16_000, 96_000, 48_000].into_iter().enumerate() {
            let mut rng = fastrand::Rng::with_seed(seed as u64);
            let sent = Mic::held_open(rate).hear(&tone(440.0, 0.4, rate, rate as usize * 3 / 2));
            assert!((74..=75).contains(&sent.len()), "{} frames in a second and a half at {rate} Hz", sent.len());

            let speakers = speakers();
            let mut heard = Vec::new();
            let mut network: Vec<&(u32, Vec<u8>)> = Vec::new();
            let clean = seed < 2;
            for packet in &sent {
                if clean || rng.u8(..) > 20 {
                    network.push(packet);
                }
                if !clean && rng.u8(..) < 20 {
                    network.push(rng.choice(&sent[..=packet.0 as usize]).unwrap());
                }
                // One in ten waits for the next and arrives after it.
                if clean || rng.u8(..) > 25 {
                    if !clean && rng.u8(..) < 25 {
                        network.reverse();
                    }
                    for (seq, packet) in network.drain(..) {
                        speakers.push(7, *seq, packet);
                    }
                }
                let out = play(&speakers, FRAME_SAMPLES, 1.0);
                assert!(packet.0 >= 2 || out.iter().all(|&v| v == 0.0), "played before enough had come");
                heard.extend(out);
            }
            let said = speakers.speaking();
            let heard = &heard[SAMPLE_RATE as usize / 2..];
            let (hz, level) = (pitch(heard), db(heard));
            assert!((hz - 440.0).abs() < if clean { 2.0 } else { 25.0 }, "{hz} Hz from {rate} Hz, seed {seed}");
            let meant = db(&tone(440.0, 0.4, SAMPLE_RATE, SAMPLE_RATE as usize));
            assert!((level - meant).abs() < if clean { 1.0 } else { 3.0 }, "{level} dB for {meant}, seed {seed}");
            assert_eq!(said.keys().collect::<Vec<_>>(), [&7]);
            assert!((said[&7] - meant).abs() < 3.0, "shown at {} dB for {meant}, seed {seed}", said[&7]);
        }
    }

    /// The far end's sound comes out of the speakers and back into the
    /// microphone, later and quieter: it isn't sent back to them. The room's
    /// noise isn't sent either.
    #[test]
    fn neither_the_speakers_nor_the_room_are_sent() {
        let seconds = |n: usize| SAMPLE_RATE as usize * n;
        let cleaned = |cleanup, mic_hears: &[f32], speakers_play: Option<&[f32]>| {
            let mic = Mic::held_open(SAMPLE_RATE);
            let settings =
                AudioSettings { mode: TxMode::PushToTalk, ptt_key: Some(KEY), cleanup, ..Default::default() };
            mic.shared.set_settings(&settings);
            let speakers = speakers();
            let mut sent = Vec::new();
            for (i, chunk) in mic_hears.chunks(FRAME_SAMPLES).enumerate() {
                if let Some(played) = speakers_play {
                    let now = &played[i * FRAME_SAMPLES..][..FRAME_SAMPLES];
                    mic.shared.echo_reference.lock().unwrap().extend(now);
                }
                for (seq, packet) in mic.hear(chunk) {
                    speakers.push(1, seq, &packet);
                }
                sent.extend(play(&speakers, FRAME_SAMPLES, 1.0));
            }
            sent
        };
        let none = Cleanup { noise_suppression: false, echo_cancellation: false, auto_gain: false };

        let far = white(seconds(6), 0.1, 1);
        let delay = SAMPLE_RATE as usize * 60 / 1000;
        let echo: Vec<f32> =
            std::iter::repeat_n(0.0, delay).chain(far.iter().map(|v| v * 0.5)).take(far.len()).collect();
        let sent = cleaned(Cleanup { echo_cancellation: true, ..none }, &echo, Some(&far));
        // Once the canceller has learnt the room.
        let removed = db(&echo[seconds(4)..]) - db(&sent[seconds(4)..]);
        assert!(removed > 20.0, "only {removed:.1} dB of the echo was removed");

        let room = fan(seconds(3));
        let sent = cleaned(Cleanup { noise_suppression: true, ..none }, &room, None);
        let removed = db(&room[seconds(1)..]) - db(&sent[seconds(1)..]);
        assert!(removed > 25.0, "only {removed:.1} dB of the noise was removed");
    }

    /// Everyone talking is added up, each at the volume the listener gave them,
    /// all at the output's; our own notifications play at theirs, also with
    /// the sound of others off. Nonsense from one person silences no one else.
    #[test]
    fn everyone_is_heard_at_their_own_volume() {
        let voices: Vec<Vec<(u32, Vec<u8>)>> = [300.0, 440.0, 700.0]
            .map(|hz| Mic::held_open(SAMPLE_RATE).hear(&tone(hz, 0.3, SAMPLE_RATE, FRAME_SAMPLES * 10)))
            .into();
        let samples = FRAME_SAMPLES * 5;
        let say = |to: &Playback, who: usize| {
            for (seq, packet) in &voices[who] {
                to.push(who as ClientId, *seq, packet);
            }
        };
        let alone: Vec<Vec<f32>> = (0..voices.len())
            .map(|who| {
                let speakers = speakers();
                say(&speakers, who);
                play(&speakers, samples, 1.0)
            })
            .collect();
        let chime = speakers();
        chime.play_chime(Sound::Poke, 1.0);
        let chime = play(&chime, samples, 1.0);
        assert!(alone.iter().chain([&chime]).all(|sound| db(sound) > -30.0), "each can be heard");

        let mut rng = fastrand::Rng::with_seed(1);
        for case in 0..40 {
            let speakers = speakers();
            let volumes: Vec<f32> = voices.iter().map(|_| [0.0, 0.5, 1.0, 2.0][rng.usize(..4)]).collect();
            let output = [0.0, 0.4, 1.0][rng.usize(..3)];
            for (who, &volume) in volumes.iter().enumerate() {
                say(&speakers, who);
                speakers.set_user_volume(who as ClientId, 0.3);
                speakers.set_user_volume(who as ClientId, volume);
            }
            speakers.push(9, 0, &[0xff; 3]);
            speakers.play_chime(Sound::Poke, 1.0);
            for (i, got) in play(&speakers, samples, output).into_iter().enumerate() {
                let voices: f32 = volumes.iter().zip(&alone).map(|(volume, voice)| volume * voice[i]).sum();
                let want = output * voices + chime[i];
                assert!((got - want).abs() < 1e-4, "case {case}: {got}, not {want}, with {volumes:?} at {output}");
            }
            // Whoever left is no longer heard, and comes back at full volume.
            speakers.clear();
            assert_eq!(speakers.speaking().len(), 0);
            speakers.clear_effects();
            say(&speakers, 0);
            assert_eq!(play(&speakers, samples, 1.0), alone[0], "case {case}");
        }
    }

    /// Sound that piles up, say while the computer sleeps, is skipped rather
    /// than heard late.
    #[test]
    fn a_backlog_is_skipped() {
        let sent = Mic::held_open(SAMPLE_RATE).hear(&tone(440.0, 0.4, SAMPLE_RATE, FRAME_SAMPLES * 100));
        let speakers = speakers();
        for (seq, packet) in &sent {
            speakers.push(1, *seq, packet);
        }
        let heard = play(&speakers, FRAME_SAMPLES * 100, 1.0).iter().rposition(|&v| v != 0.0).unwrap();
        let late = FRAME * (heard / FRAME_SAMPLES) as u32;
        assert!(late <= Duration::from_millis(250), "{late:?} behind");
    }
}
