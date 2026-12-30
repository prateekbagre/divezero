# divezero — Implementation Plan: Full Desktop Coverage + Standalone Product

Status: planning document. Every item cites real code anchors. Benchmarks referenced are in `benchmarks/results/` (suite-v4 baseline).

---

## 0. Inventory findings (verified against code, not assumed)

### Defect 1 — Media playback deafness: ROOT CAUSE FOUND
- `crates/buadive-voice/src/echo.rs` is **macOS-only** (CoreAudio voice processing / AEC). On Windows there is **no acoustic echo cancellation at all** — the mic captures raw WASAPI and whatever plays through speakers goes straight into the ASR.
- `SpeechFeedbackGuard::is_likely_self_echo` (speech_out.rs:102) only suppresses transcripts matching *our own just-spoken text* — and since no TTS exists (defect 2), it suppresses nothing. It cannot help with media audio.
- `speaker.rs` is speaker *verification* (voiceprint), off by default — not echo handling.
- Likely dominant failure mode on Windows: continuous media audio keeps VAD/steerer fed with non-speech or speech-like audio → either garbage partials or the utterance never finalizes cleanly, and genuine commands are buried. Needs live diagnosis to confirm which of (a) media transcribed as command, (b) VAD starvation, (c) echo — but (c) in the AEC sense is confirmed absent.

### Defect 2 — No voice output: CONFIRMED, but scaffolding exists
- `SpeechFeedbackGuard` (speech_out.rs) implements mode selection (Silent/Brief/Conversational), echo-suppression windows, and barge-in cancel — **but `begin_utterance`/`finish_utterance` are never called anywhere outside the module**. The guard is dead code waiting for a TTS engine.
- `VoiceConfig.feedback_mode` exists in config.rs:323, default `Silent`.
- **Zero audio output**: no rodio, no cpal output stream, no SAPI/PowerShell invocation anywhere in the workspace. `speaking` in notch.rs refers to *user* mic activity.
- Barge-in primitives exist in the steerer for interrupting agent turns; they just have no TTS playback to interrupt yet.

### Defect 3 — Window management: PARTIAL, not absent (correcting the premise)
- `WindowAction {Focus, Minimize, Maximize, Restore, Close}` exists in `buadive-cursor/src/input.rs:244`, executed via `manage_window_hwnd` (used throughout executor.rs:529–3102).
- `window_control` tool op exists (executor.rs:753+) with title targeting and self-target guards.
- `local.rs` already has deterministic matchers: bare "minimize"/"maximize" (local.rs:640–645), `switch_target_action` for focus/switch-app (~L343), browser focus (~L241,436).
- **Real gaps**: no snap-left/right, no move/resize, no "minimize all others", no "restore", thin phrasing coverage ("minimize notepad" with a title only works if the target-resolution path handles it — verify), no window-management verbs in other languages. So the user's experience "can't control windows" = coverage gap, not missing infrastructure. Cheaper than feared.

### Rebrand workstream — verified anchors
- Signing: `buadive release-keygen` + `buadive sign-release` CLI commands exist (main.rs:504–520); `updates.rs` has `PINNED_RELEASE_PUBKEY_HEX` compile-time pin, canonical manifest `(tag, asset, size, sha256)`, fail-closed `.sig` verification. **Missing**: no keypair generated, `BUADIVE_RELEASE_PUBKEY` not set at build time, `windows-release.yml` does not sign or upload `.sig`.
- Asset rename: `package/windows.rs:16` `ASSET = "BUA-Dive-Setup.exe"`; workflow references the name 3× (windows-release.yml:22,30,50); updater verifies by asset name → rename must be coordinated.
- UI strings: ~124 "BUA Dive"/"BUADive" occurrences in buadive-app user-facing strings (welcome.rs:55 hero title, shell.rs:108, model.rs:51, confirm dialogs "BUA Dive — Confirm", dependencies.rs, mcp.rs descriptions, main.rs CLI help). All are string literals — mechanical but broad.

---

## 1. Task matrix

| Task class | Status | Evidence / gap |
|---|---|---|
| System control (volume, media keys, hotkeys) | WORKS | local.rs:600–639 deterministic hotkeys |
| App launch / open URL | WORKS | `early_launch`, `open_app`/`open_url` fast paths, 13–120ms |
| Calculation / canned Q&A | WORKS | `canned_answer` local.rs, 130–240ms 0 calls |
| Scroll / page nav | WORKS | `instant_scroll`, browser CV verification |
| Multi-clause goals | PARTIAL | clause chaining + tail rewrite shipped; coverage bounded by reflex guard |
| Window management | PARTIAL | focus/min/max/close exist; missing snap/move/resize/minimize-others/restore + phrasing breadth |
| Voice commands during media playback | **MISSING (defect 1)** | no Windows AEC; media bleeds into ASR |
| Conversation / spoken replies | **MISSING (defect 2)** | no TTS engine; guard scaffolding dead code |
| Video watching + summarization | MISSING | blocked by defect 1; also needs audio-extraction→LLM pipeline |
| Video editing | MISSING | no timeline-op surface; likely plugin/API-bound (see ceilings) |
| Photo editing | PARTIAL→MISSING | basic launch/click exists; real edits need app-specific flows or plugin |
| Code tasks (edit, run, debug) | PARTIAL | open_app/type_text/hotkeys work; no editor-aware diff/review loop |
| File management (organize, rename, search) | PARTIAL | explorer-navigate flaky on cloud; no deterministic file ops |
| Document editing (docs/sheets) | PARTIAL | type/paste/hotkey primitives exist; format-level ops are model-bound |
| Browser research / form fill | PARTIAL | DOM layer + reflex; consequential fields correctly gated |
| Communication (email/chat send) | PARTIAL | draft + gated send exists; voice-over-media blocked by defect 1 |
| Shopping / booking | MISSING→PARTIAL | consequential-gated; no dedicated flows |
| Memory / preferences / macros | MISSING | no cross-session task memory |
| Multi-app workflows | PARTIAL | clause chaining covers 2–3 clauses; no durable plan state |

---

## 2. Phased implementation list

Ordering rationale: signing → rebrand first (cheap, unblocks distribution, everything after ships under the final name), then defect 3 (window mgmt — cheapest P0, pure local.rs + small executor additions), then defect 2 (TTS — highest product impact), then defect 1 (media deafness — hardest, needs AEC decision), then task-class coverage, then hardening.

### PHASE 1 — Distribution foundation (do first)

**R1. Release signing key ceremony** — P0, S effort, no deps
- Run `buadive release-keygen --out <secure-path>` locally; store private key in password manager/hardware token (never repo/CI/GitHub).
- Anchors: `main.rs:504` (ReleaseKeygen), `updates.rs:37` (`PINNED_RELEASE_PUBKEY_HEX`), `updates.rs:39` `pinned_release_pubkey()`.
- Set `BUADIVE_RELEASE_PUBKEY=<64hex>` as a GitHub Actions secret/variable; update `windows-release.yml` to pass it at build time.
- Extend workflow: after `package.ps1`, run `buadive sign-release --key $env:BUADIVE_RELEASE_PRIVATE_KEY --tag $tag --file target/release/BUA-Dive-Setup.exe` producing `.sig`; `gh release create` uploads both assets. Private key lives only as a repo *secret* used ephemerally in the sign step (or sign locally and upload — prefer local signing, key never touches CI).
- Acceptance: release without `.sig` is rejected by clients (fail-closed already implemented — add a test proving it); legit release installs.
- Test: `updates.rs` already has sign/verify tests (~L584); add workflow-level verification step.

**R2. Asset rename + installer metadata** — P0, S/M effort, depends R1 ordering decision
- Decision (recommended): rename asset **before** first signed release so v5.0.0 stays `BUA-Dive-Setup.exe` and `DiveZero-Setup.exe` debuts signed at v5.1.0 — one clean break, no dual-name updater window.
- Anchors: `package/windows.rs:16` ASSET, `windows-release.yml:22,30,50`, `package/windows.rs:103` asset matcher (accepts `bua-dive-setup (` prefix — add divezero equivalent for backward compat with already-downloaded installers), `updates.rs` SIG_ASSET/asset lookup.
- Updater compat: installs on v5.0.0 check releases by tag+asset name; since `REPO` is the fork and old versions look for `BUA-Dive-Setup.exe`, **keep publishing that asset name as an alias OR bump minimum supported version**. Simplest: publish `DiveZero-Setup.exe` + keep `BUA-Dive-Setup.exe` as a copy for one transition release, then drop it.
- Installer metadata: Add/Remove Programs display name, icon, VERSIONINFO — `scripts/package.ps1`, `package/windows.rs`.
- Acceptance: fresh install shows DiveZero in Apps & Features; v5.0.0 install can still update to v5.1.0.

**R3. Surface string rebrand** — P1, M effort (mechanical, ~124 sites), no deps
- Replace user-visible "BUA Dive"/"BUADive" → "DiveZero" in: welcome.rs:55, shell.rs:108, model.rs:51/55, voice.rs:177, confirm.rs dialogs (760,837,1042), dependencies.rs:170/183/260, connect.rs:123, mcp.rs:37/54/497, main.rs CLI help (252,966,1758), app_control.rs docs.
- DO NOT rename: crate names, `buadive.exe`, `%APPDATA%\BUADive-Computer`, provider IDs, trace formats, MCP protocol strings that external tools parse (audit mcp.rs carefully — Claude Code etc. may match on them).
- Add "formerly BUADive" lineage note in README + welcome screen (MIT attribution requirement).
- Acceptance: `grep -rn "BUA Dive" crates/buadive-app/src` returns only compat/protocol hits; fresh install shows DiveZero everywhere.

### PHASE 2 — Cheap capability wins (local.rs fast paths)

**W1. Window management completion** — P0, S/M effort
- Extend `WindowAction` usage: add `Restore`/`Close` phrasing coverage in local.rs matchers (~L640); add "snap left/right", "minimize all others", "move window", "resize" — evaluate feasibility: snap/move/resize need new Win32 calls (`SetWindowPos`, `ShowWindow(SW_MAXIMIZE)`+`SetWindowPlacement` for snap) in `buadive-cursor/src/input.rs` `manage_window_hwnd`.
- Add title-targeted local matchers: "minimize notepad", "close chrome" → `window_control {action, title}` (executor already resolves titles).
- Anchors: local.rs:640–645, executor.rs:753–871, input.rs:244.
- Benchmark: add 3–4 tasks to benchmarks/tasks.json (`expect: local`, <100ms, 0 calls). Acceptance: each verb resolves locally and verifies via `WindowInfo` readback (`is_minimized`/`is_maximized` fields already exist, types.rs:54–56).

**W2. Media playback control verbs** — P1, S effort
- "pause video", "play/pause", "seek forward 10 seconds", "fullscreen", "mute/unmute" — mostly hotkeys (`k`, `f`, `m`, arrow seeks) + a few deterministic matchers in local.rs. YouTube/browser-specific seek may need DOM/reflex tier.
- Acceptance: local <100ms for hotkey-class verbs; browser-player verbs may take reflex tier.

### PHASE 3 — Voice output (defect 2) — highest product impact

**T1. TTS engine selection + minimal pipeline** — P0, M/L effort
- Investigate first (S): confirm zero audio output exists (done — verified); check `transcribe.cpp` bundle for any TTS, check whether Piper/Kokoro GGUF/ONNX runs under existing llama.cpp or needs ONNX runtime dep.
- Recommended tier: **SAPI via WinRT/PowerShell or `windows` crate SpeechSynthesizer** — zero new deps, CPU-trivial, robotic but functional for Brief mode; OR Piper ONNX (~50–100MB voice model, CPU-real-time) for Conversational quality. Decision point: ship SAPI first (1–2 days), Piper as upgrade.
- Wire `SpeechFeedbackGuard::begin_utterance`/`finish_utterance` at the reply path: agent `final_summary`/live_status epilogue (harness.rs ~receipt finalize site) → format per `feedback_mode` → synthesize → play via cpal output stream (cpal already a dep).
- Acceptance: "what is 15 percent of 200" → spoken "30"; e2e <1.5s for canned answers; Brief mode truncates at 90 chars (guard already does).

**T2. Barge-in over TTS** — P0, S effort (after T1)
- Steerer interruption primitives exist; verify they cancel in-flight TTS playback (need playback handle with cancel — cpal stream drop or buffer flush).
- `cancel_on_barge_in` already implemented in guard; ensure VAD speech during TTS triggers it (capture.rs:807 already calls it on interruption path — verify coverage for TTS-active state).
- Acceptance: agent speaking → user says "stop"/new command → TTS halts <100ms, command proceeds; self-echo never triggers commands (guard handles, add arena test).

**T3. Conversation mode UX** — P1, M effort
- `VoiceFeedbackMode::Conversational` exists in config; expose in settings UI (companion voice settings — controls.rs/voice.rs) with Brief/Conversational/Off segmented control mirroring receipt_display pattern.
- Decide conversation policy: which turns get spoken replies (answers yes; action confirmations maybe Brief; long task results → summary).
- Acceptance: settings toggle works; receipts show `tts` as action type with latency.

### PHASE 4 — Media deafness (defect 1) — hardest, do after T1/T2

**M1. Live diagnosis** — P0, S effort
- Reproduce: play YouTube audio, issue voice command, capture trace (`--trace-out`) to determine whether media is (a) transcribed as commands, (b) starving VAD, or (c) corrupting finals. Add trace event for "utterance rejected: non-speech/media-like" once instrumentation exists.

**M2. Fix tier selection** — P0, M/L effort
- Option A (cheapest, try first): **media-aware VAD gating** — energy/pitch heuristics or a tiny "speech vs media" classifier on the 16kHz stream; duck capture sensitivity while non-speech audio dominates, require closer-talk speech to open utterance. No new deps.
- Option B: **WASAPI loopback reference + AEC** — capture render stream as echo reference, run speexdsp AEC or WebRTC AEC3 (C lib, needs FFI — we already FFI transcribe.cpp, precedent exists). M/L effort, real fix for speaker playback.
- Option C: **push-to-talk fallback** — hotkey/toggle that gates capture; zero signal-processing risk, honest UX tradeoff.
- Option D: **per-app ducking** — drop media app volume during listening (aggressive, probably reject).
- Recommendation: M1 → Option A if it suffices → Option B if not → Option C as always-available fallback setting.
- Acceptance: media playing + voice command recognized and acted on within latency budget; bench task `voice-over-media` added to corpus + arena gate.

### PHASE 5 — Task-class coverage (post-foundation)

**C1. File management fast paths** — P1, M effort
- Deterministic parsers: "create folder X", "rename X to Y", "move X to Y", "find files named Z", "delete X" (delete stays cloud-gated — consequential). Explorer ops via UIA or PowerShell-free Shell API; evaluate `explorer.exe` COM vs direct filesystem ops (faster, no UI needed for non-destructive ops).
- Anchors: local.rs pattern, executor.rs file ops if any.

**C2. Code-task loop** — P1, L effort
- Editor-aware context: detect VS Code/Cursor foreground → expose open file/tab/diff via UIA or editor CLI (`code --status`?); deterministic "run tests", "format file", "commit with message" → terminal hotkeys + type_text; diff-review loop is model-bound (cloud tier acceptable).

**C3. Document/spreadsheet ops** — P2, M effort
- Beyond type/paste: "bold this", "insert row", "sum column A" — mostly model+UIA tier; deterministic only for ubiquitous hotkeys (already covered). Honest ceiling: format-level ops stay cloud.

**C4. Video/photo editing** — P2, L effort, likely plugin-bound
- Honest assessment: timeline trimming, color grading, etc. are not reachable via generic UIA at acceptable reliability. Realistic path: (a) deterministic launches + cloud-driven UIA for simple ops (trim via FFmpeg CLI! — "cut video X from 1:00 to 2:00" → `ffmpeg` subprocess is deterministic and reliable), (b) photo ops via PowerShell/CLI tools where they exist. FFmpeg-based video ops are the standout cheap win — check if ffmpeg is already a dep or bundle guidance.
- Acceptance per-op benchmarks; mark unsupported ops honestly in docs.

**C5. Memory/macros** — P2, M effort
- User prefs ("always use Brave"), task history (receipts ring already in LiveStatus — persist to disk), named macros ("morning routine" → clause sequence replay). Anchors: config.rs, task_record.rs, traces store.

### PHASE 6 — Product hardening

**H1.** Onboarding: dry-run mode (scripted local actions, zero provider needed) — freefall's "see it work first" pattern; welcome.rs exists, add interactive first-command tour.
**H2.** Consent/privacy screen: per-provider "what leaves your computer" disclosure.
**H3.** Bench corpus expansion: add tasks for every matrix row (window verbs, media control, voice-over-media, file ops); arena replay gates for new paths.
**H4.** Receipts coverage: TTS latency, window ops, media-control as `ReceiptAction` types.
**H5.** v5.1.0 release through signed pipeline — the proving run for R1+R2.

---

## 3. Top 5 by capability-per-week

1. **R1 signing key** (~1 day) — unblocks trustworthy distribution; everything else ships signed.
2. **R2+R3 rebrand** (~2–3 days) — product identity; mechanical.
3. **W1 window management** (~2–4 days) — huge perceived-capability jump, pure local.rs + small Win32 additions, immediately benchmarkable.
4. **T1 SAPI TTS** (~2–3 days) — converts "command runner" to "assistant"; scaffolding already exists.
5. **M1+M2a media diagnosis + VAD gating** (~3–5 days) — unblocks flagship voice-over-video scenario.

Honest ceilings to state publicly: full-duplex speech-to-speech infeasible on this CPU (cascaded ASR→LLM→TTS is the path); precise timeline video editing needs plugin/FFmpeg-tier solutions not UIA; clean ASR over loud media may require AEC (Option B) or push-to-talk.
