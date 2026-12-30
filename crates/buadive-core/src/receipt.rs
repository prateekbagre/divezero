//! Action receipts: a per-turn, user-visible summary of how a command was served
//! (deterministic local path, local reflex, or cloud provider), how long it took,
//! and whether the result was verified. Receipts are rendered live in the notch and
//! exported into run traces; every field is derived from the same telemetry that
//! `bench-suite` reports, so the UI can never disagree with the benchmarks.

use serde::{Deserialize, Serialize};

use crate::trace::VerificationState;

/// Which execution route served (part of) a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptRoute {
    /// Route not yet decided — shown only while a turn is running.
    #[default]
    Pending,
    /// `local.rs` deterministic fast path or canned Q&A — zero model calls.
    Local,
    /// Dive-Reflex local model served the turn (served, not merely attempted).
    Reflex,
    /// A cloud/provider turn planned and executed the request.
    Cloud,
    /// Both routes contributed: local head + cloud tail, or reflex escalation.
    Mixed,
}

impl ReceiptRoute {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "…",
            Self::Local => "local",
            Self::Reflex => "reflex",
            Self::Cloud => "cloud",
            Self::Mixed => "mixed",
        }
    }
}

/// Terminal (or in-flight) state of a turn, mapped from the planning loop's exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptOutcome {
    #[default]
    Running,
    Done,
    /// `VerificationState::Verified` at completion.
    Verified,
    /// Executed but not independently verified.
    Executed,
    /// Turn ended asking the user to clarify or choose.
    NeedsInput,
    /// Blocked on consequential-action confirmation.
    AwaitingConfirm,
    Cancelled,
    Failed,
}

impl ReceiptOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Verified => "verified",
            Self::Executed => "executed",
            Self::NeedsInput => "needs input",
            Self::AwaitingConfirm => "awaiting confirm",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// Which layer executed a single action inside a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    /// `local.rs` deterministic dispatch (open_app, scroll, type_text, ...).
    #[default]
    Local,
    /// Local reflex model decision executed through the normal executor.
    Reflex,
    /// Cloud provider-planned tool call.
    Cloud,
}

impl ActionSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Reflex => "reflex",
            Self::Cloud => "cloud",
        }
    }
}

/// One committed action inside a turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptAction {
    pub tool: String,
    /// One-line summary safe for display — never contains typed payloads,
    /// credentials, or tokens (enforced by `sanitize_receipt_summary`).
    pub summary: String,
    pub duration_ms: u64,
    #[serde(default)]
    pub source: ActionSource,
    #[serde(default)]
    pub verification: VerificationState,
}

/// Per-turn receipt published to `LiveStatus` while running and kept in a short
/// ring after completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnReceipt {
    /// First ~60 chars of the user's goal, truncated with an ellipsis.
    pub goal_excerpt: String,
    pub route: ReceiptRoute,
    /// e.g. "codex · gpt-5.6-luna" — populated for Cloud/Mixed routes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    pub actions: Vec<ReceiptAction>,
    pub action_count: usize,
    pub model_calls: usize,
    pub local_actions: usize,
    /// Headline latency: `first_effect_ms` for voice turns (speech→effect),
    /// turn wall time otherwise. `None` while `Running`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline_ms: Option<u64>,
    /// Turn wall time from dispatch to completion. `None` while `Running`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_ms: Option<u64>,
    /// Dimmed suffix while running, e.g. "provider stalled · retrying".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub outcome: ReceiptOutcome,
    /// RFC3339 timestamps for history/export.
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Monotonic start for live elapsed display — not serialized.
    #[serde(skip)]
    pub started_instant: Option<std::time::Instant>,
    /// Monotonic finish for freshness checks — not serialized.
    #[serde(skip)]
    pub finished_instant: Option<std::time::Instant>,
}

impl TurnReceipt {
    pub fn new(goal: &str) -> Self {
        let excerpt: String = goal.trim().chars().take(60).collect();
        let excerpt = if goal.trim().chars().count() > 60 {
            format!("{}…", excerpt.trim_end())
        } else {
            excerpt
        };
        Self {
            goal_excerpt: excerpt,
            route: ReceiptRoute::default(),
            provider_label: None,
            actions: Vec::new(),
            action_count: 0,
            model_calls: 0,
            local_actions: 0,
            headline_ms: None,
            total_ms: None,
            note: None,
            outcome: ReceiptOutcome::Running,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
            started_instant: Some(std::time::Instant::now()),
            finished_instant: None,
        }
    }

    /// Mark the receipt finished: stamps `finished_at`/`finished_instant` and sets the outcome.
    pub fn finish(&mut self, outcome: ReceiptOutcome) {
        self.outcome = outcome;
        self.finished_at = Some(chrono::Utc::now().to_rfc3339());
        self.finished_instant = Some(std::time::Instant::now());
    }

    /// Route classification from run counters — the single source of truth so
    /// the UI label can never disagree with `bench-suite` metrics.
    pub fn classify_route(model_calls: usize, local_actions: usize, local_reflex_served: usize) -> ReceiptRoute {
        let local = local_actions > 0 || (model_calls == 0 && local_reflex_served == 0);
        let cloud = model_calls > 0;
        let reflex = local_reflex_served > 0;
        if cloud {
            return if local || reflex { ReceiptRoute::Mixed } else { ReceiptRoute::Cloud };
        }
        if reflex {
            return ReceiptRoute::Reflex;
        }
        ReceiptRoute::Local
    }
}

/// Defense-in-depth sanitizer for receipt-bound summary strings. Action
/// summaries are produced by executor code and *should* already be payload-free;
/// this strips anything that looks like an email, a long token/hex run, or a
/// `key=value` credential pair before display or export.
pub fn sanitize_receipt_summary(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for word in input.split_inclusive(char::is_whitespace) {
        let core = word.trim_end();
        let trail = &word[core.len()..];
        let suspicious = core.contains('@')
            || (core.len() >= 24 && core.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            || core.split('=').count() == 2 && core.len() > 40;
        if suspicious {
            out.push_str("[redacted]");
        } else {
            out.push_str(core);
        }
        out.push_str(trail);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_route_covers_all_combinations() {
        assert_eq!(TurnReceipt::classify_route(0, 1, 0), ReceiptRoute::Local);
        assert_eq!(TurnReceipt::classify_route(0, 0, 0), ReceiptRoute::Local); // canned/Q&A
        assert_eq!(TurnReceipt::classify_route(0, 0, 1), ReceiptRoute::Reflex);
        assert_eq!(TurnReceipt::classify_route(3, 0, 0), ReceiptRoute::Cloud);
        assert_eq!(TurnReceipt::classify_route(2, 1, 0), ReceiptRoute::Mixed);
        assert_eq!(TurnReceipt::classify_route(2, 0, 1), ReceiptRoute::Mixed);
        assert_eq!(TurnReceipt::classify_route(0, 2, 1), ReceiptRoute::Reflex);
    }

    #[test]
    fn goal_excerpt_truncates_at_sixty_chars() {
        let r = TurnReceipt::new(&"a".repeat(80));
        assert!(r.goal_excerpt.ends_with('…'));
        assert!(r.goal_excerpt.chars().count() <= 61);
        let short = TurnReceipt::new("open notepad");
        assert_eq!(short.goal_excerpt, "open notepad");
    }

    #[test]
    fn sanitizer_redacts_tokens_and_emails() {
        assert!(sanitize_receipt_summary("typed sk-abc123…").contains("typed"));
        assert_eq!(sanitize_receipt_summary("mail a@b.com now"), "mail [redacted] now");
        let long = "x".repeat(30);
        assert_eq!(sanitize_receipt_summary(&format!("key {long} end")), "key [redacted] end");
        assert_eq!(sanitize_receipt_summary("opened Notepad in 84ms"), "opened Notepad in 84ms");
    }
}
