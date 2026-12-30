# Action Receipt UI — Spec

*Status: proposal. Goal: make "the agent that shows its work" the product's visual identity — every command resolves with a visible receipt of *how* it was served and *how fast*.*

## 1. Concept

Every user turn produces one **receipt**: what was asked, which route served it (deterministic local / reflex / cloud / canned), how many actions ran, how long it took, and whether the result was verified. The receipt is rendered live in the notch while the turn runs and persists as the last-result strip after completion.

Design rules:

- **Truthful or absent.** Every number on the receipt comes from `RunMetrics`/`AttemptSpan`/`LiveStatus` — the same telemetry `bench-suite` reports. Never estimated, never rounded for looks.
- **Route is the hero.** `local · 84ms` vs `cloud · 2.4s · gpt-5.6-luna` is the product's pitch rendered per-command. If a turn mixed routes, say `mixed`.
- **Quiet by default.** One line in compact mode; details only on expand/click. No badges, no confetti.
- **Privacy-safe.** Summaries only — never typed text, URLs with tokens, or args. Enforced at the data layer (see §7).

## 2. Data model

New types in `crates/buadive-core/src/trace.rs` (or a sibling `receipt.rs`), `Serialize`/`Deserialize` so receipts also export into trace JSON:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptRoute {
    /// local.rs deterministic fast path or canned_answer — zero model calls.
    Local,
    /// Dive-Reflex served the turn (local_reflex_served > 0, model_calls == 0).
    Reflex,
    /// Provider turn (model_calls > 0).
    Cloud,
    /// Both: local head + cloud tail, or reflex escalation mid-turn.
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptOutcome {
    Running,
    Done,
    Verified,          // VerificationState::Verified at completion
    Executed,          // Executed but unverified
    NeedsInput,        // clarify/ambiguous — turn ended asking user
    AwaitingConfirm,   // blocked on consequential-action approval
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptAction {
    pub tool: String,               // "open_app", "scroll", "type_text", ...
    pub summary: String,            // sanitized one-line summary (no typed payloads)
    pub duration_ms: u64,
    pub source: ActionSource,       // Local | Reflex | Cloud
    pub verification: VerificationState, // reuse existing enum
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnReceipt {
    pub goal_excerpt: String,       // first ~60 chars of user goal, ellipsis-truncated
    pub route: ReceiptRoute,
    pub provider_label: Option<String>, // "codex · gpt-5.6-luna" — cloud/mixed only
    pub actions: Vec<ReceiptAction>,
    pub action_count: usize,
    pub model_calls: usize,
    pub local_actions: usize,
    /// Headline latency: for voice turns prefer first_effect_ms (speech→effect);
    /// fall back to turn wall time. None while Running.
    pub headline_ms: Option<u64>,
    /// Turn wall time dispatch→completion.
    pub total_ms: Option<u64>,
    pub outcome: ReceiptOutcome,
    pub started_at: String,         // RFC3339 for history/export
    pub finished_at: Option<String>,
}
```

`LiveStatus` gains:

```rust
/// In-flight receipt — populated as soon as the route is known.
pub live_receipt: Option<TurnReceipt>,
/// Last completed receipts, newest first, capped at 8 (drawer history).
pub receipts: VecDeque<TurnReceipt>,
```

## 3. Telemetry mapping

| Receipt field | Source | Notes |
|---|---|---|
| `route` | `RunMetrics.model_calls`, `.local_actions`, `.local_reflex_served` at completion | `model_calls==0 && local_actions>0` → Local; `local_reflex_served>0 && model_calls==0` → Reflex; `model_calls>0 && local_actions>0` → Mixed; `model_calls>0` only → Cloud; canned path sets Local explicitly |
| `provider_label` | `config.provider` + resolved model id at turn start | Only when route is Cloud/Mixed |
| `actions[]` | `TaskRecord.completed_effects` (`CommittedEffect`) **+ add `duration_ms` field** (serde `default` for backward compat); local paths at `harness.rs:1815`/`2136` already know `exec.duration_ms`/`action.duration_ms` | `source` per action: Local for `local ·` paths, Cloud for executor path |
| `headline_ms` | `RunMetrics.first_effect_ms` (voice: `speech_onset_ms`→effect already embedded) else `started.elapsed()` at completion | This is the honest end-to-end number |
| `total_ms` | `started.elapsed()` at `RunCompleted` — same value already passed to `TraceEvent::new(...).with_duration(...)` at `harness.rs:2151` | |
| `model_calls`, `local_actions`, `local_reflex_*` | `RunMetrics` directly | |
| `outcome` | completion site: `RunCompleted`→Done/Verified (from `verification_state`), clarify→NeedsInput, confirm gate→AwaitingConfirm, cancel paths→Cancelled, `TraceEventKind::Error`→Failed | |
| `goal_excerpt` | `input.text` truncated to 60 chars at turn start | |

**Instrumentation delta needed:**
1. `CommittedEffect.duration_ms: u64` (`#[serde(default)]`) — populated at the two `record_effect` call sites (`harness.rs:1921`, `2132`) and the cloud executor path.
2. Per-turn `ReceiptAction.source` — `record_effect` callers know whether the action came from `local.rs` dispatch or the cloud executor; add a param or a parallel `local_effects` list. Simplest: `CommittedEffect` gains `source: ActionSource` with `#[serde(default)]` = Cloud.
3. `LiveStatus.live_receipt`/`receipts` + publish calls at each completion/cancel/fail exit of the planning loop.
4. Route detection for `canned_answer` and pure-local early exits — set `route=Local` explicitly where `final_summary`/`break` happens without entering the executor path.

## 4. Placement in the notch

The notch already has 4 rows (speech / thinking / tools / output) with click-to-expand drawers (`expanded_detail_lines`, `target_extra_height`). The receipt does **not** become a 5th row — it becomes a persistent **footer strip** inside the expanded panel plus a **compact chip**.

### 4a. Compact mode (342×36 running strip)

Right-aligned, after the status text, a small rounded chip (~64–110px):

- **Running:** `● 1.2s` — animated dot in the activity color (reuse `Activity` tint), elapsed counting at ~10Hz. Once route is known the dot gains a letter: `L` local / `R` reflex / `C` cloud.
- **Done:** `local · 84ms` / `cloud · 2.4s` — static chip, holds with `OUTPUT_HOLD_SECS` (14s) alongside the output text, then fades.

Compact chip hides entirely when `receipt_display == Off` or when the row is too narrow (truncate status text first — receipts outrank `tool_text` but not `output_text`).

### 4b. Expanded mode (492px panel)

New **footer strip** below the 4 rows, inside `EXP_BASE_H` (+~20px):

```
┌──────────────────────────────────────────────┐
│ ▸ what you said                               │  row 0 speech
│ ▸ thinking…                                   │  row 1 thinking
│ ▸ tools                                       │  row 2 tools
│ ▸ answer text                                 │  row 3 output
├──────────────────────────────────────────────┤
│ ⌁ opened Notepad · local · 84ms · verified ✓  │  ← receipt footer
└──────────────────────────────────────────────┘
```

- Left: route glyph (⌁ local / ◈ reflex / ☁ cloud / ⊕ mixed — pick from existing icon font or draw 3 tiny vector paths in tiny-skia, no emoji).
- Middle: `headline_ms` + `action_count` + outcome mark (`✓` verified, `·` executed, `?` needs input, `Ⅱ` awaiting confirm, `✕` failed, `⊘` cancelled).
- Right: provider label for cloud turns (`gpt-5.6-luna`), dimmed.
- **Click the footer** → reuses the existing drawer mechanism (`expanded_row = 4`, extend `expanded_detail_lines` match arm) to reveal the per-action list:

```
  open_app "notepad"      local   412ms   verified
  type_text "hello"       local    88ms   executed
  ─────────────────────────────────────────────
  total 1.1s · 0 model calls · route: mixed
```

- **History:** the drawer's bottom section lists the last ≤8 `receipts` (newest first) as collapsed one-liners — this is the "ledger" feel. Click a history entry to expand its actions inline (max one expanded at a time, same as rows).

### 4c. During the turn (live receipt)

`live_receipt` populates the moment the route is decided:

- Local dispatch fires → footer appears immediately with `local` chip and `0 actions` growing as actions land (each `record_effect` pushes a `ReceiptAction` into `live_receipt.actions`).
- First cloud model call → chip flips to `cloud` + provider label fades in.
- Mixed turn → chip shows `mixed` once both sources have acted.
- Awaiting confirmation → footer pulses once (single 300ms opacity breath, no loop) and shows `Ⅱ awaiting confirm — press ⏎ to allow`.

## 5. States & animation

All motion reuses the existing `Spring`/`NotchMotion` system — no new animation primitives.

| State | Visual |
|---|---|
| Running | Chip dot pulses at activity cadence (reuse `wave`/`speaking` cadence logic); elapsed text updates at 10Hz (throttle — don't re-render path every frame for a number) |
| Done | Chip does a one-shot 180ms "settle": opacity 0→1 + 2px rise, same ease-out cubic as row reveals (`reveal()`/`EaseOutCubic` already imported) |
| Verified | `✓` draws in (tiny-skia path, ~120ms stroke animation) — the only "reward" animation in the product, kept rare |
| AwaitingConfirm | Single opacity breath; static thereafter |
| Failed/Cancelled | Chip desaturates (grey), no red — errors already have their own surface; receipt stays factual |

Text rendering: reuse `draw_text`/`char_advance` + Inter font already loaded (`font_bold`/`font_reg`). Chip is a rounded rect (`RoundRect` via `PathBuilder`, r=6px) with 8% white fill on dark, or the theme accent at 12% — match whatever the existing compact badges (`network_badge`, `cli_startup`) do; copy that style exactly.

## 6. Edge cases

- **Multi-clause turns** ("open Notepad and press enter"): one receipt, actions `[open_app local, press_tail local]`, route Local, headline = first_effect_ms (~90ms for the press). The clause-chain is *one* receipt — that's the flex.
- **Interrupt/cancel mid-turn**: receipt closes with `outcome=Cancelled`, partial `actions[]` preserved, `headline_ms=None`, `total_ms`=cancel time.
- **Provider stall → watchdog retry**: keep `Running` but add `note: "provider stalled · retrying"` dimmed suffix on the chip (data already in `AttemptSpan.note`/`thinking_stall`).
- **Needs-input clarify** ("Which of the matching controls?"): `NeedsInput` outcome, chip shows `? needs input`, no ms (nothing executed).
- **Session with many turns**: receipts ring capped at 8; compact chip always shows *latest* only.
- **Voice vs text**: identical receipt; `headline_ms` prefers `first_effect_ms` when `speech_onset_ms` exists (true end-of-speech→effect), else dispatch→done.
- **Demo/dry-run mode** (future): scripted receipts flow through the same `LiveStatus` path — the onboarding demo *is* a receipt demo.

## 7. Privacy & sanitization

- `goal_excerpt`: truncate at 60 chars; strip anything after `·`/`|` separators? No — plain truncate is fine, goals are user-visible anyway in row 0.
- `ReceiptAction.summary`: reuse existing `exec.summary`/`action.summary` strings **but audit each producer** — `type_text`/`write_file`/`open_url` summaries must render counts/targets, never payloads ("typed 42 chars", not the text). Add a `sanitize_receipt_summary()` helper that redacts emails/tokens/long base64-ish runs as defense-in-depth; unit-test it.
- `provider_label`: provider + model id only — never API keys, never account emails.
- Receipts stay local; trace export includes them (consistent with existing trace behavior — no new egress).
- Setting `receipt_display`: `Full` (default) / `Compact` (chip only, no drawer history) / `Off`. Off still records receipts to trace — display-only toggle.

## 8. Implementation plan

Order matters — data first, pixels last:

1. **`buadive-core`**: `TurnReceipt`/`ReceiptRoute`/`ReceiptAction`/`ReceiptOutcome` types + serde. (~100 lines + tests)
2. **`task_record.rs`**: `CommittedEffect.duration_ms` + `source` fields (serde defaults). Update `record_effect` signature; fix 3 call sites.
3. **`harness.rs`**: build `TurnReceipt` at each planning-loop exit (completed / cancelled / clarify / confirm-pending / error). Publish `live_receipt` at route-decision points, move to `receipts` ring on finish. (~150 lines across exit sites — the exits are enumerable: `break 'planning` sites + cancel handlers.)
4. **`notch.rs`**: compact chip in `resolve_compact_phase`/`NotchRows` (+1 field), footer strip in expanded render, `expanded_row=4` drawer arm, history list, 10Hz elapsed ticker (extend `tick_notch_animation` throttle), settle/checkmark micro-animations. (~300 lines, all inside existing render path)
5. **`config.rs`**: `receipt_display` setting + companion settings row.
6. **Tests**: unit tests for route classification (feed synthetic metrics), summary sanitizer, receipt ring cap; a `bench` run asserting receipt fields match suite metrics (consistency check — the receipt *is* the benchmark, live).
7. **Docs**: README feature bullet + screenshot; strategy doc cross-ref.

Estimated effort: **2–3 days** for v1 (items 1–5), half-day tests/docs.

## 9. Why this and not alternatives

- vs. **orb/avatar** (jarvis): no new rendering surface, reuses proven notch physics; truthful data is the differentiator, not decoration.
- vs. **freefall's silent notch**: they show *what* happened; we show *how fast and through what* — the only agent whose receipts can say "0 model calls" truthfully.
- vs. **companion timeline only**: receipts must be ambient (compact chip) to be seen 100×/day; timeline is the archive, notch is the habit.

## 10. v2 candidates (not in scope)

- Companion "Receipts" tab: full ledger with sparklines of headline_ms per turn (the benchmark, lived).
- Receipt sharing: "copy receipt" → markdown block for bug reports (feeds crash-report flow later).
- Per-provider cost estimate on cloud receipts (token counts already in traces).
- Demo-mode scripted receipts for onboarding.
