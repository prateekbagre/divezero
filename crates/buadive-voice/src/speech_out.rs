use buadive_core::VoiceFeedbackMode;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
struct FeedbackState {
    mode: VoiceFeedbackMode,
    speaking: bool,
    last_spoken_text: String,
    echo_suppress_until: Option<Instant>,
    cancel_count: u64,
}

/// Controls optional spoken feedback (DIVE2.md §Voice / AmphionLive).
///
/// Defaults strictly to `Silent`. When `Brief` or `Conversational` is explicitly enabled,
/// tracks an echo-suppression window to prevent self-triggering and immediately cancels
/// speech output on user barge-in without delaying desktop execution or listening.
#[derive(Clone)]
pub struct SpeechFeedbackGuard {
    state: Arc<Mutex<FeedbackState>>,
    /// Invoked (synchronously, must be cheap) when user speech barges in — the TTS
    /// speaker registers here to flush its audio queue.
    cancel_hook: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
}

impl Default for SpeechFeedbackGuard {
    fn default() -> Self {
        Self::new(VoiceFeedbackMode::Silent)
    }
}

impl SpeechFeedbackGuard {
    pub fn new(mode: VoiceFeedbackMode) -> Self {
        Self {
            state: Arc::new(Mutex::new(FeedbackState {
                mode,
                speaking: false,
                last_spoken_text: String::new(),
                echo_suppress_until: None,
                cancel_count: 0,
            })),
            cancel_hook: Arc::new(Mutex::new(None)),
        }
    }

    /// Register the audio-flush callback fired on barge-in. Called once by `Speaker`.
    pub fn set_cancel_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.cancel_hook.lock() = Some(hook);
    }

    pub fn mode(&self) -> VoiceFeedbackMode {
        self.state.lock().mode
    }

    pub fn set_mode(&self, mode: VoiceFeedbackMode) {
        let mut g = self.state.lock();
        g.mode = mode;
        if mode == VoiceFeedbackMode::Silent {
            g.speaking = false;
            g.echo_suppress_until = None;
        }
    }

    /// Formats a status/reply according to the active feedback mode (`None` when Silent).
    pub fn begin_utterance(&self, text: &str, estimated_duration_ms: u64) -> Option<String> {
        let mut g = self.state.lock();
        let clean = text.trim();
        if clean.is_empty() || g.mode == VoiceFeedbackMode::Silent {
            return None;
        }
        let spoken = match g.mode {
            VoiceFeedbackMode::Silent => return None,
            VoiceFeedbackMode::Brief => clean.chars().take(90).collect::<String>(),
            VoiceFeedbackMode::Conversational => clean.chars().take(280).collect::<String>(),
        };
        g.speaking = true;
        g.last_spoken_text = spoken.clone();
        // Hold a short 350ms post-playback echo tail so room reverb never self-triggers commands
        g.echo_suppress_until = Some(
            Instant::now() + Duration::from_millis(estimated_duration_ms.clamp(200, 12_000) + 350),
        );
        Some(spoken)
    }

    pub fn finish_utterance(&self) {
        let mut g = self.state.lock();
        g.speaking = false;
        g.echo_suppress_until = Some(Instant::now() + Duration::from_millis(260));
    }

    /// Immediately cancels spoken output when the user interrupts / barges in.
    pub fn cancel_on_barge_in(&self) -> bool {
        let was_speaking;
        {
            let mut g = self.state.lock();
            was_speaking = g.speaking;
            g.speaking = false;
            if was_speaking {
                // Only clear the echo tail when playback actually stops — a
                // voiced onset during the tail (room reverb) must not open a
                // hole that lets trailing echo through as user speech.
                g.echo_suppress_until = None;
                g.cancel_count += 1;
            }
        }
        if was_speaking {
            if let Some(hook) = self.cancel_hook.lock().as_ref() {
                hook();
            }
        }
        was_speaking
    }

    pub fn is_speaking(&self) -> bool {
        self.state.lock().speaking
    }

    /// Returns true if a heard transcript is likely echo of our own just-spoken output
    /// (never suppresses Stop / Cancel commands!).
    pub fn is_likely_self_echo(&self, heard: &str, is_stop_command: bool) -> bool {
        if is_stop_command {
            return false;
        }
        let g = self.state.lock();
        let active_window = g.speaking
            || g.echo_suppress_until
                .is_some_and(|until| Instant::now() <= until);
        if !active_window || g.last_spoken_text.is_empty() {
            return false;
        }
        let h = heard.trim().to_ascii_lowercase();
        let s = g.last_spoken_text.trim().to_ascii_lowercase();
        if h.len() < 4 {
            return false;
        }
        if s.contains(&h) || h.contains(&s) {
            return true;
        }
        // ASR on synthetic speech mangles enough words to break substring
        // matching ("opening you tube" vs "opening your file"). Fall back to
        // word overlap: ≥half the heard words appearing in the spoken text
        // still counts as echo. Requires ≥3 heard words so short genuine
        // interjections can't be swallowed.
        let hw: std::collections::HashSet<&str> = h.split_whitespace().collect();
        if hw.len() >= 3 {
            let sw: std::collections::HashSet<&str> = s.split_whitespace().collect();
            if hw.intersection(&sw).count() * 2 >= hw.len() {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_silent_suppresses_self_echo_and_cancels_on_barge_in() {
        let guard = SpeechFeedbackGuard::default();
        assert_eq!(guard.mode(), VoiceFeedbackMode::Silent);
        assert!(guard.begin_utterance("Draft ready", 800).is_none());

        guard.set_mode(VoiceFeedbackMode::Brief);
        assert_eq!(
            guard.begin_utterance("Opened YouTube and found Popular", 800).as_deref(),
            Some("Opened YouTube and found Popular")
        );
        assert!(guard.is_speaking());
        assert!(guard.is_likely_self_echo("opened youtube", false));
        // Stop is NEVER suppressed as self-echo!
        assert!(!guard.is_likely_self_echo("stop", true));

        assert!(guard.cancel_on_barge_in());
        assert!(!guard.is_speaking());
        assert!(!guard.is_likely_self_echo("opened youtube", false));
    }

    #[test]
    fn word_overlap_catches_asr_mangled_echo() {
        let guard = SpeechFeedbackGuard::new(VoiceFeedbackMode::Brief);
        guard.begin_utterance("Opening your downloads folder now", 2000);
        // Substring fails ("you" vs "your") but ≥half the words overlap.
        assert!(guard.is_likely_self_echo("opening you downloads folder", false));
        // Genuine short user speech is never swallowed.
        assert!(!guard.is_likely_self_echo("open spotify", false));
    }

    #[test]
    fn voiced_onset_during_echo_tail_preserves_suppression() {
        let guard = SpeechFeedbackGuard::new(VoiceFeedbackMode::Brief);
        guard.begin_utterance("Opening your downloads folder now", 2000);
        guard.finish_utterance();
        assert!(!guard.is_speaking());
        // A voiced onset (room reverb) calls cancel_on_barge_in while NOT
        // speaking — it must not clear the echo-suppression tail.
        assert!(!guard.cancel_on_barge_in());
        assert!(guard.is_likely_self_echo("opening your downloads", false));
    }
}
