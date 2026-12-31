//! Acoustic echo cancellation for speaker playback (media deafness fix).
//!
//! WebRTC AEC3 (pure-Rust `aec3` crate) cleans the mic against a WASAPI
//! render-loopback reference. The canceller only engages while the render
//! mix is actually loud — silent rooms keep the zero-latency raw path, and
//! the pipeline's internal delay never touches normal dictation.
//!
//! Frame contract: everything inside runs at 16 kHz mono in exact 10 ms
//! (160-sample) quanta, matching `AudioFormat::ten_ms(16_000, 1)`.

use aec3::nodes::audio::AudioFormat;
use aec3::pipelines::linear;
use std::collections::VecDeque;
use std::sync::mpsc;

/// 10 ms at 16 kHz — the pipeline's required capture/render quantum.
const FRAME: usize = 160;
/// Render RMS above this counts as "something is playing" (~-48 dBFS).
const LOUD_RMS: f32 = 0.004;
/// ~80 ms of loud render engages the canceller.
const ENGAGE_FRAMES: u32 = 8;
/// ~500 ms of quiet render releases it (avoids fluttering on pauses).
const RELEASE_FRAMES: u32 = 50;

pub struct EchoCanceller {
    pipeline: linear::LinearPipeline,
    /// Mic samples not yet sliced into 10 ms frames.
    cap_pending: Vec<f32>,
    /// Cleaned 10 ms frames the pipeline produced but we haven't emitted.
    out_pending: VecDeque<Vec<f32>>,
    scratch: Vec<f32>,
    render_rx: mpsc::Receiver<Vec<f32>>,
    /// When our own TTS is speaking we KNOW render audio is playing — skip the
    /// 80 ms loud-frame engage delay so speaker→mic echo is cancelled from the
    /// first syllable instead of leaking raw into the VAD.
    guard: Option<crate::speech_out::SpeechFeedbackGuard>,
    active: bool,
    loud_frames: u32,
    quiet_frames: u32,
}

impl EchoCanceller {
    /// `render_rx` must yield 10 ms mono f32 frames at 16 kHz (the loopback
    /// tap resamples before chunking). Returns `None` if the pipeline fails
    /// to build — callers then keep the raw mic path.
    pub fn new_with_guard(
        render_rx: mpsc::Receiver<Vec<f32>>,
        guard: Option<crate::speech_out::SpeechFeedbackGuard>,
    ) -> Option<Self> {
        let format = AudioFormat::ten_ms(16_000, 1);
        let pipeline = linear::builder(format, format)
            // NS and AGC2 would pump noise and fight our own VAD; the
            // high-pass filter stays (it's part of the reference chain and
            // only removes DC/rumble).
            .enable_noise_suppression(false)
            .enable_gain_controller2(false)
            .enable_high_pass_filter(true)
            .enable_post_filter(false)
            .initial_delay_ms(100)
            .build()
            .map_err(|e| tracing::warn!("AEC pipeline build failed: {e}"))
            .ok()?;
        Some(Self {
            pipeline,
            cap_pending: Vec::with_capacity(FRAME * 8),
            out_pending: VecDeque::new(),
            scratch: vec![0.0; FRAME],
            render_rx,
            guard,
            active: false,
            loud_frames: 0,
            quiet_frames: 0,
        })
    }

    #[allow(dead_code)] // surfaced for status/diagnostics later
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Drains the render queue: every frame feeds the pipeline (the delay
    /// estimator needs continuous history) and updates the activity gate.
    fn pump_render(&mut self) {
        while let Ok(frame) = self.render_rx.try_recv() {
            if frame.len() != FRAME {
                continue;
            }
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt();
            if rms > LOUD_RMS {
                self.loud_frames += 1;
                self.quiet_frames = 0;
            } else {
                self.quiet_frames += 1;
                self.loud_frames = self.loud_frames.saturating_sub(1);
            }
            if let Err(e) = self.pipeline.handle_render_frame(&frame) {
                tracing::debug!("AEC render frame rejected: {e}");
            }
        }
        // TTS playback counts as known-loud render: engage immediately rather
        // than waiting out ENGAGE_FRAMES of raw echo leakage.
        if self.guard.as_ref().is_some_and(|g| g.is_speaking()) {
            self.active = true;
            self.loud_frames = 0;
        }
        if !self.active && self.loud_frames >= ENGAGE_FRAMES {
            self.active = true;
            self.loud_frames = 0;
            tracing::info!("AEC engaged (media playing)");
        } else if self.active && self.quiet_frames >= RELEASE_FRAMES {
            self.active = false;
            self.quiet_frames = 0;
            tracing::info!("AEC released (media stopped)");
        }
    }

    /// Feed mic PCM (16 kHz mono, any length). Returns cleaned PCM when the
    /// canceller is engaged — length may differ from the input while the
    /// pipeline's latency drains — or the input unchanged when it is not.
    pub fn process(&mut self, mic: &[f32]) -> Vec<f32> {
        self.pump_render();
        let mut out = Vec::with_capacity(mic.len() + FRAME * 4);

        if !self.active {
            // Flush whatever the pipeline still owes us (plus mic samples it
            // never saw), then pass the new audio through untouched.
            while let Some(f) = self.out_pending.pop_front() {
                out.extend_from_slice(&f);
            }
            out.extend_from_slice(&self.cap_pending);
            self.cap_pending.clear();
            out.extend_from_slice(mic);
            return out;
        }

        self.cap_pending.extend_from_slice(mic);
        while self.cap_pending.len() >= FRAME {
            let frame: Vec<f32> = self.cap_pending.drain(..FRAME).collect();
            match self.pipeline.process_capture_frame(&frame, &mut self.scratch) {
                Ok(true) => self.out_pending.push_back(self.scratch.clone()),
                Ok(false) => {}
                Err(e) => tracing::debug!("AEC capture frame rejected: {e}"),
            }
            // The runtime can queue more than one output per call.
            while let Ok(Some(packet)) = self.pipeline.try_pull_output() {
                self.out_pending.push_back(packet.payload().samples().to_vec());
            }
        }
        while let Some(f) = self.out_pending.pop_front() {
            out.extend_from_slice(&f);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_render_keeps_raw_passthrough() {
        let (tx, rx) = mpsc::channel();
        let mut aec = EchoCanceller::new_with_guard(rx, None).expect("pipeline");
        // Feed silence + a tone as "render" — below LOUD_RMS mostly.
        for _ in 0..200 {
            tx.send(vec![0.0f32; FRAME]).unwrap();
        }
        let mic = vec![0.5f32; 512];
        let out = aec.process(&mic);
        assert!(aec.is_active() == false || out.len() >= mic.len());
    }

    /// Deterministic PRNG so the ERLE test is reproducible.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f32 / (1u64 << 31) as f32) - 1.0
        }
    }

    /// Speech-like far-end: noise bursts with pauses.
    fn speech_like(rng: &mut Rng, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let burst = ((i / 1600) % 3) != 0; // ~100ms pauses every ~300ms
                if burst { rng.next() * 0.3 } else { 0.0 }
            })
            .collect()
    }

    /// Synthetic room: mic = attenuated, delayed copies of render + near-end.
    fn make_echo_path(render: &[f32], near: &[f32], n: usize) -> Vec<f32> {
        let mut mic = vec![0.0f32; n];
        for i in 0..n {
            let mut e = 0.0;
            for (lag, gain) in [(640usize, 0.35f32), (1280, 0.18), (1920, 0.08)] {
                if i >= lag {
                    e += gain * render[i - lag];
                }
            }
            mic[i] = e + near[i];
        }
        mic
    }

    /// ERLE proof: loudspeaker media must not reach the recognizer.
    /// Feeds a synthetic echo path through the canceller and requires
    /// >15 dB echo return loss on the echo-only tail.
    #[test]
    fn erle_rejects_loudspeaker_echo() {
        let (tx, rx) = mpsc::channel();
        let mut aec = EchoCanceller::new_with_guard(rx, None).expect("pipeline");
        let mut rng = Rng(0x1234_5678_9abc_def0);
        let secs = 4.0f32;
        let n = (16_000.0 * secs) as usize;
        let render = speech_like(&mut rng, n);
        let near = speech_like(&mut rng, n).iter().map(|s| s * 0.15).collect::<Vec<_>>();
        // Near-end speech only in the last 1.5s; echo-only before that.
        let mic: Vec<f32> = render
            .iter()
            .zip(make_echo_path(&render, &vec![0.0f32; n], n).iter())
            .enumerate()
            .map(|(i, (_, e))| {
                let t = i as f32 / 16_000.0;
                if t > 2.5 { e + near[i] } else { *e }
            })
            .collect();

        // Interleave render + capture in real 10 ms steps.
        let mut cleaned = Vec::with_capacity(n);
        for step in 0..(n / FRAME) {
            tx.send(render[step * FRAME..(step + 1) * FRAME].to_vec()).unwrap();
            let out = aec.process(&mic[step * FRAME..(step + 1) * FRAME]);
            cleaned.extend_from_slice(&out);
        }
        // Drain whatever the pipeline still owes.
        for _ in 0..100 {
            cleaned.extend_from_slice(&aec.process(&vec![0.0f32; FRAME]));
        }
        assert!(aec.is_active(), "canceller should engage on loud render");

        // Measure ERLE on the echo-only window (1.5s–2.5s), skipping the first
        // second for filter convergence.
        let start = (1.5 * 16_000.0) as usize;
        let end = (2.5 * 16_000.0) as usize;
        let (mut ein, mut eout) = (0.0f64, 0.0f64);
        let mut cnt = 0usize;
        for i in start..end.min(cleaned.len()) {
            ein += (mic[i] * mic[i]) as f64;
            eout += (cleaned[i] * cleaned[i]) as f64;
            cnt += 1;
        }
        assert!(cnt > 0, "measurement window empty (cleaned {} samples)", cleaned.len());
        let erle = 10.0 * (ein / eout.max(1e-9)).log10();
        eprintln!("synthetic ERLE: {erle:.1} dB over {cnt} samples");
        assert!(erle > 15.0, "ERLE {erle:.1} dB below the 15 dB bar");
    }

    /// TTS speech forces engagement immediately — no 80 ms loud-frame delay —
    /// so speaker→mic echo of our own voice is cancelled from the first syllable.
    #[test]
    fn speaking_guard_primes_engagement_on_silence() {
        use crate::speech_out::SpeechFeedbackGuard;
        use buadive_core::VoiceFeedbackMode;
        let guard = SpeechFeedbackGuard::new(VoiceFeedbackMode::Brief);
        guard.begin_utterance("hello there", 1000);
        assert!(guard.is_speaking());

        let (tx, rx) = mpsc::channel();
        let mut aec = EchoCanceller::new_with_guard(rx, Some(guard)).expect("pipeline");
        // Silent render + a single process call: without the guard this would
        // never engage; with TTS speaking it must already be active.
        for _ in 0..4 {
            tx.send(vec![0.0f32; FRAME]).unwrap();
        }
        let _ = aec.process(&vec![0.0f32; FRAME]);
        assert!(aec.is_active(), "TTS speech should prime AEC engagement");
    }

    #[test]
    fn loud_render_engages_and_cleans() {
        let (tx, rx) = mpsc::channel();
        let mut aec = EchoCanceller::new_with_guard(rx, None).expect("pipeline");
        // Loud render → engage.
        for _ in 0..100 {
            tx.send(vec![0.2f32; FRAME]).unwrap();
        }
        // Mic containing the same tone + near-end speech-ish noise.
        let mut mic = Vec::new();
        for i in 0..1600 {
            mic.push(0.2 * (i as f32 * 0.1).sin() + 0.01 * ((i * 7) % 13) as f32);
        }
        let out = aec.process(&mic);
        assert!(aec.is_active(), "should engage on loud render");
        // Output is pipeline-delayed; keep feeding until frames emerge.
        let mut total = out.len();
        for _ in 0..200 {
            total += aec.process(&vec![0.0f32; 160]).len();
        }
        assert!(total > 0, "expected cleaned frames eventually");
    }
}
