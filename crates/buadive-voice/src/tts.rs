//! Spoken replies (T1): a shared PCM output player, pluggable TTS engines,
//! and the `Speaker` facade that drives `SpeechFeedbackGuard`.
//!
//! Pipeline: `Speaker::speak(text)` → `guard.begin_utterance` (echo window +
//! mode truncation) → utterance thread splits sentences → each engine
//! synthesizes one sentence to mono f32 PCM → `PcmPlayer` resamples to the
//! device rate and queues it → cpal stream plays. Barge-in: the mic path
//! calls `guard.cancel_on_barge_in()` which fires the registered hook →
//! `Speaker::cancel()` bumps the epoch, clears the queue, and the utterance
//! thread exits before the next sentence.

use crate::speech_out::SpeechFeedbackGuard;
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// A TTS backend. `speak_sentence` runs on the Speaker's utterance thread and
/// pushes mono f32 PCM (at `sample_rate()`) into the player; it must return
/// promptly when `cancelled()` flips so barge-in stays <50ms.
pub trait TtsEngine: Send + Sync {
    fn name(&self) -> &'static str;
    /// Mono output sample rate pushed into the player.
    fn sample_rate(&self) -> u32;
    /// Synthesize one sentence to PCM and queue it. `cancelled` polls the
    /// Speaker epoch — check it between blocking steps.
    fn speak_sentence(
        &self,
        text: &str,
        player: &PcmPlayer,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()>;
}

/// Default-output-device PCM sink. Engines push mono f32 at their own rate;
/// the player resamples linearly to the device rate and interleaves channels.
pub struct PcmPlayer {
    inner: Arc<PcmInner>,
}

struct PcmInner {
    queue: Arc<Mutex<VecDeque<f32>>>,
    rate: u32,
    channels: u16,
}

impl PcmPlayer {
    /// Opens the default output device. `None` when no device/config exists.
    pub fn open() -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let def = device.default_output_config().ok()?;
        let fmt = def.sample_format();
        let stream_cfg: cpal::StreamConfig = def.into();
        let rate = stream_cfg.sample_rate.0;
        let channels = stream_cfg.channels.max(1);
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let q = Arc::clone(&queue);
        let err_fn = |err| tracing::warn!("tts output stream error: {err}");
        let stream = match fmt {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &stream_cfg,
                move |data: &mut [f32], _| drain_f32(&q, data),
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                &stream_cfg,
                move |data: &mut [i16], _| {
                    let mut tmp = vec![0f32; data.len()];
                    drain_f32(&q, &mut tmp);
                    for (d, s) in data.iter_mut().zip(tmp.iter()) {
                        *d = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_output_stream(
                &stream_cfg,
                move |data: &mut [u16], _| {
                    let mut tmp = vec![0f32; data.len()];
                    drain_f32(&q, &mut tmp);
                    for (d, s) in data.iter_mut().zip(tmp.iter()) {
                        *d = ((s.clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16;
                    }
                },
                err_fn,
                None,
            ),
            other => {
                tracing::warn!("unsupported output sample format {other:?} for TTS");
                return None;
            }
        }
        .ok()?;
        stream.play().ok()?;
        // cpal::Stream is !Send/!Sync; the player is app-lifetime so leaking the
        // stream handle keeps the device open without wrapping unsafe sync.
        std::mem::forget(stream);
        tracing::info!("TTS output: {}Hz {}ch {:?}", rate, channels, fmt);
        Some(Self {
            inner: Arc::new(PcmInner {
                queue,
                rate,
                channels,
            }),
        })
    }

    /// Queue mono f32 PCM at `src_rate` for playback (resampled + interleaved).
    pub fn push(&self, pcm: &[f32], src_rate: u32) {
        if pcm.is_empty() {
            return;
        }
        let dst = self.inner.rate;
        let resampled = if src_rate == dst {
            pcm.to_vec()
        } else {
            resample_linear(pcm, src_rate, dst)
        };
        let ch = self.inner.channels as usize;
        let mut q = self.inner.queue.lock();
        if ch <= 1 {
            q.extend(resampled);
        } else {
            for s in resampled {
                for _ in 0..ch {
                    q.push_back(s);
                }
            }
        }
    }

    /// Drop everything queued (barge-in / new utterance).
    pub fn clear(&self) {
        self.inner.queue.lock().clear();
    }

    /// Approximate seconds of audio still queued — engines use it to pace
    /// sentence streaming so the queue never runs far ahead of the speakers.
    pub fn queued_secs(&self) -> f32 {
        let frames = self.inner.queue.lock().len() / self.inner.channels as usize;
        frames as f32 / self.inner.rate as f32
    }
}

fn drain_f32(queue: &Mutex<VecDeque<f32>>, out: &mut [f32]) {
    let mut q = queue.lock();
    for s in out.iter_mut() {
        *s = q.pop_front().unwrap_or(0.0);
    }
}

/// Linear-interpolation resampler — fine for speech at these ratios.
fn resample_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == dst_rate {
        return input.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input[idx.min(input.len() - 1)];
        let b = input[(idx + 1).min(input.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// Split reply text into speakable sentences, stripping markdown noise.
fn sentences(text: &str) -> Vec<String> {
    let cleaned = text
        .lines()
        .map(|l| l.trim().trim_start_matches(|c: char| c == '#' || c == '-' || c == ' '))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // Markdown emphasis/code markers are never spoken — drop them entirely.
    let cleaned: String = cleaned
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '~'))
        .collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in cleaned.chars() {
        cur.push(ch);
        if matches!(ch, '.' | '!' | '?' | ';' | '\n') && cur.trim().len() > 2 {
            let s = cur.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        }
    }
    let tail = cur.trim().to_string();
    if !tail.is_empty() {
        out.push(tail);
    }
    out.truncate(24); // cap very long replies; guard already truncates per mode
    out
}

/// Spoken-reply facade shared between the mic pipeline (guard) and the app.
#[derive(Clone)]
pub struct Speaker {
    inner: Arc<SpeakerInner>,
}

struct SpeakerInner {
    guard: SpeechFeedbackGuard,
    engine: Arc<dyn TtsEngine>,
    player: PcmPlayer,
    epoch: AtomicU64,
    cancelled: AtomicBool,
    speaking: AtomicBool,
}

impl Speaker {
    /// Build a speaker on the shared feedback guard. `engine` is the active TTS
    /// backend; pass `None`-equivalent via `available()` check before use.
    pub fn new(guard: SpeechFeedbackGuard, engine: Arc<dyn TtsEngine>, player: PcmPlayer) -> Self {
        let inner = Arc::new(SpeakerInner {
            guard: guard.clone(),
            engine,
            player,
            epoch: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            speaking: AtomicBool::new(false),
        });
        let speaker = Self {
            inner: Arc::clone(&inner),
        };
        // Barge-in (first voiced mic frame) flushes queued audio immediately.
        let weak = Arc::downgrade(&inner);
        guard.set_cancel_hook(Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.cancelled.store(true, Ordering::SeqCst);
                inner.epoch.fetch_add(1, Ordering::SeqCst);
                inner.player.clear();
            }
        }));
        speaker
    }

    pub fn guard(&self) -> &SpeechFeedbackGuard {
        &self.inner.guard
    }

    pub fn engine_name(&self) -> &'static str {
        self.inner.engine.name()
    }

    pub fn is_speaking(&self) -> bool {
        self.inner.speaking.load(Ordering::Relaxed)
    }

    /// Speak a reply. No-op when feedback mode is Silent or text is empty —
    /// `begin_utterance` decides truncation per mode.
    pub fn speak(&self, text: &str) {
        let estimated_ms = (text.chars().count() as u64 * 55).clamp(300, 15_000);
        let Some(spoken) = self.inner.guard.begin_utterance(text, estimated_ms) else {
            return;
        };
        // A new utterance supersedes whatever is playing.
        self.inner.cancelled.store(false, Ordering::SeqCst);
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        let epoch = self.inner.epoch.load(Ordering::SeqCst);
        self.inner.player.clear();
        self.inner.speaking.store(true, Ordering::SeqCst);

        let inner = Arc::clone(&self.inner);
        std::thread::Builder::new()
            .name("buadive-tts".into())
            .spawn(move || {
                let stop = || {
                    inner.cancelled.load(Ordering::SeqCst)
                        || inner.epoch.load(Ordering::SeqCst) != epoch
                };
                let parts = sentences(&spoken);
                for part in &parts {
                    if stop() {
                        break;
                    }
                    // Keep the queue near the speakers: synthesize the next
                    // sentence only once <0.6s of audio remains buffered.
                    while inner.player.queued_secs() > 0.6 {
                        if stop() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    if stop() {
                        break;
                    }
                    if let Err(e) = inner
                        .engine
                        .speak_sentence(part, &inner.player, &stop)
                    {
                        tracing::warn!("tts engine '{}' failed on sentence: {e:#}", inner.engine.name());
                        break;
                    }
                }
                inner.speaking.store(false, Ordering::SeqCst);
                inner.guard.finish_utterance();
            })
            .ok();
    }

    /// Immediate stop (also fired by the guard's barge-in hook).
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        self.inner.player.clear();
        self.inner.speaking.store(false, Ordering::SeqCst);
    }
}

/// Pick the best available engine: Supertonic neural TTS when its pinned
/// pack is installed. Otherwise a lazy resolver — it re-checks for the pack
/// on each utterance, so installing the neural voice mid-session activates
/// on the next reply, then falls back to the platform synthesizer.
pub fn default_engine() -> Option<Arc<dyn TtsEngine>> {
    if let Some(e) = crate::supertonic::load() {
        return Some(e);
    }
    Some(Arc::new(LazyEngine::new()))
}

/// Resolves the real engine on first use and caches the choice. Stays lazy
/// (re-resolving once per utterance until something is found) so a TTS pack
/// downloaded after startup is picked up without an app restart.
struct LazyEngine {
    resolved: Mutex<Option<Arc<dyn TtsEngine>>>,
    warned_unavailable: AtomicBool,
}

impl LazyEngine {
    fn new() -> Self {
        Self {
            resolved: Mutex::new(None),
            warned_unavailable: AtomicBool::new(false),
        }
    }

    fn resolve(&self) -> Option<Arc<dyn TtsEngine>> {
        if let Some(e) = self.resolved.lock().clone() {
            return Some(e);
        }
        let e = crate::supertonic::load().or_else(platform_engine);
        *self.resolved.lock() = e.clone();
        e
    }
}

impl TtsEngine for LazyEngine {
    fn name(&self) -> &'static str {
        "auto"
    }

    fn sample_rate(&self) -> u32 {
        self.resolve().map(|e| e.sample_rate()).unwrap_or(44_100)
    }

    fn speak_sentence(
        &self,
        text: &str,
        player: &PcmPlayer,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        match self.resolve() {
            Some(e) => e.speak_sentence(text, player, cancelled),
            None => {
                if !self.warned_unavailable.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "no TTS engine available — install the neural voice pack in Settings"
                    );
                }
                Ok(())
            }
        }
    }
}

#[cfg(windows)]
fn platform_engine() -> Option<Arc<dyn TtsEngine>> {
    Some(Arc::new(windows_engine::WinRtEngine::new()))
}

#[cfg(not(windows))]
fn platform_engine() -> Option<Arc<dyn TtsEngine>> {
    None
}

#[cfg(windows)]
mod windows_engine {
    use super::*;
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::{Buffer, InputStreamOptions};
    use windows::Win32::System::WinRT::IBufferByteAccess;
    use windows_core::Interface;

    /// Windows.Media.SpeechSynthesis → PCM. Output is 16-bit mono; the
    /// documented rate is 16 kHz (verified against Narrator-quality voices).
    pub struct WinRtEngine {
        voice_id: Option<String>,
    }

    /// SpeechSynthesizer PCM output rate. If a voice ever reports otherwise
    /// this const is the single place to fix playback pitch.
    const RATE: u32 = 16_000;

    impl WinRtEngine {
        pub fn new() -> Self {
            Self { voice_id: None }
        }
    }

    impl TtsEngine for WinRtEngine {
        fn name(&self) -> &'static str {
            "windows-speech"
        }

        fn sample_rate(&self) -> u32 {
            RATE
        }

        fn speak_sentence(
            &self,
            text: &str,
            player: &PcmPlayer,
            cancelled: &dyn Fn() -> bool,
        ) -> Result<()> {
            if cancelled() {
                return Ok(());
            }
            let synth = SpeechSynthesizer::new()
                .map_err(|e| anyhow!("SpeechSynthesizer::new: {e}"))?;
            // Natural neural voices when present, otherwise the system default.
            if let Some(id) = &self.voice_id {
                if let Ok(voices) = SpeechSynthesizer::AllVoices() {
                    for v in voices {
                        if v.Id().ok().is_some_and(|h| h.to_string() == *id) {
                            let _ = synth.SetVoice(&v);
                            break;
                        }
                    }
                }
            }
            let op = synth
                .SynthesizeTextToStreamAsync(&HSTRING::from(text))
                .map_err(|e| anyhow!("SynthesizeTextToStreamAsync: {e}"))?;
            let stream = op
                .get()
                .map_err(|e| anyhow!("synthesize '{text}': {e}"))?;
            if cancelled() {
                return Ok(());
            }
            let size = stream.Size().unwrap_or(0) as usize;
            if size < 4 {
                return Ok(());
            }
            let buf = Buffer::Create(size as u32)
                .map_err(|e| anyhow!("Buffer::Create: {e}"))?;
            let filled = stream
                .ReadAsync(&buf, size as u32, InputStreamOptions::None)
                .and_then(|op| op.get())
                .map_err(|e| anyhow!("stream read: {e}"))?;
            let access: IBufferByteAccess = filled
                .cast()
                .map_err(|e| anyhow!("IBufferByteAccess: {e}"))?;
            let ptr = unsafe { access.Buffer() }
                .map_err(|e| anyhow!("IBufferByteAccess::Buffer: {e}"))?;
            if ptr.is_null() {
                return Ok(());
            }
            // 16-bit little-endian mono PCM.
            let samples = size / 2;
            let mut pcm = Vec::with_capacity(samples);
            for i in 0..samples {
                let v = unsafe { (ptr.add(i * 2) as *const i16).read_unaligned() };
                pcm.push(v as f32 / 32768.0);
            }
            player.push(&pcm, RATE);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_split_and_strip_markdown() {
        let parts = sentences("Done! **Opened** YouTube. Ready?");
        assert_eq!(parts.len(), 3);
        assert!(parts[0].contains("Done"));
        assert!(!parts[1].contains('*'));
    }

    #[test]
    fn resample_linear_preserves_length_ratio() {
        let src = vec![0.0f32; 16000];
        let out = resample_linear(&src, 16000, 48000);
        assert_eq!(out.len(), 48000);
    }
}
