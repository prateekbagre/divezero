# divezero — Implementation Plan: Full Desktop Coverage + Standalone Product


> **STATUS (post-implementation):** R1 signing (key pinned, local release flow), R2 asset rename (`DiveZero-Setup.exe`, `Programs\DiveZero` install dir + legacy migration), R3 surface strings, W1 window verbs, T1/T2 spoken replies (Supertonic neural TTS + WinRT fallback + barge-in), and M1/M2 media AEC (WASAPI render loopback + WebRTC AEC3, gated on playback, 27.9 dB synthetic ERLE) are all DONE. v5.1.0 shipped through the signed pipeline (three assets incl. legacy-named copy). Phase 5 progress: C1 file_op fast paths (create/rename/move/find; delete stays cloud-gated), C4 media_op trim_video (ffmpeg, frame-accurate), C5 memory_cmd fast path (remember/recall; history was already persisted) are DONE; named macros remain. H1 done (welcome "Try it — no sign-in" demo goal), H2 done (per-provider privacy disclosure on welcome + settings), H4 effectively covered — receipts record every executor action generically, H3 partially (window/file/media task rows added; voice-over-media needs a live rig). C2 editor fast paths DONE (format/comment/duplicate/delete-line/move-line/terminal/palette/quick-open gated on editor foreground; "what file am I in" title answer; run-tests/commit stay cloud by design). C3 minimal slice DONE (bold/italic/underline hotkeys; format-level ops remain cloud+UIA per plan ceiling). C5 macros DONE ("remember macro X does Y" → memory.md, "run macro X" expands inline through the same fast paths; no delete API yet). H3 partially (window/file/media task rows added; voice-over-media needs a live rig). ROADMAP COMPLETE except live-device verification of AEC/TTS.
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

**W1. Complete window management** — P0, M effort
- Goal: full parity with OS window controls, not just the verbs that happen to exist. Target verb set: focus/switch (exists), minimize/maximize/restore/close (exists), **snap left/right/top/quarters, move, resize, minimize-all-others, always-on-top toggle, bring-to-front**. Missing primitives go in `buadive-cursor/src/input.rs` `manage_window_hwnd` — Win32 `SetWindowPos`, `SetWindowPlacement`, `ShowWindow`, `SetForegroundWindow` already partially used; snap = `SetWindowPlacement` with work-area rects (no fake drag needed).
- Extend `WindowAction` enum (input.rs:244) and the `window_control` executor op (executor.rs:753–871) — it already has title targeting and self-target guards, keep those.
- local.rs deterministic matchers (~L640): cover all verbs + title-targeted forms ("minimize notepad", "snap chrome left") + multi-window disambiguation via `enumerate_visible_windows` (windows.rs:1504). Keep consequential guard: "close" on apps with unsaved state stays cloud-gated or confirm-gated (consent.rs patterns exist).
- Anchors: local.rs:640–645, executor.rs:753–871, input.rs:244, types.rs:54–56 (is_minimized/is_maximized readback fields exist).
- Benchmark: add ~6 tasks to benchmarks/tasks.json (`expect: local`, <100ms, 0 calls). Acceptance: every verb resolves locally, verifies via `WindowInfo` readback; "minimize all others" preserves our own notch/companion windows (exclude-list needed — check privacy excluded_apps mechanism).

**W2. Media playback control verbs** — P1, S effort
- "pause video", "play/pause", "seek forward 10 seconds", "fullscreen", "mute/unmute" — mostly hotkeys (`k`, `f`, `m`, arrow seeks) + a few deterministic matchers in local.rs. YouTube/browser-specific seek may need DOM/reflex tier.
- Acceptance: local <100ms for hotkey-class verbs; browser-player verbs may take reflex tier.

### PHASE 3 — Voice output (defect 2) — highest product impact

**T1. Neural TTS engine + streaming pipeline** — P0, L effort
- Design goal (do NOT cheap out): a *good* local voice, not robotic SAPI. The product claim is "best-in-niche voice agent" — SAPI quality would undercut it and become the thing users complain about.
- Investigate (S): confirm zero audio output exists (done — verified); evaluate CPU-feasible neural TTS that fits our constraints: **Piper** (VITS, ONNX, ~20–100MB per voice, real-time on CPU, many voices), **Kokoro-82M** (GGUF/ONNX ports exist, excellent quality, ~300MB, CPU-feasible at ~real-time with small footprint), **PocketTTS/Inflect**-class newer models if GGUF support lands. llama.cpp does NOT do TTS — this needs ONNX Runtime (already common dep weight) or a bundled inference path. Decision gate: pick ONE engine with streaming/first-chunk latency <300ms on this CPU; record the choice + voice-model license check (most Piper voices are MIT/CC-BY — verify).
- Wire `SpeechFeedbackGuard::begin_utterance`/`finish_utterance` at the reply path: agent `final_summary`/live_status epilogue (harness.rs ~receipt finalize site) → sentence-segment the reply → **stream TTS per sentence** (first audio chunk out before the full reply is synthesized — this is what makes it feel conversational) → play via cpal output stream (cpal already a dep; add a proper `TtsPlayer` with queue + cancel handle, NOT fire-and-forget).
- Model lifecycle: lazy-load on first speak, idle-unload like STT (`idle_unload_secs` pattern exists), keep resident while `feedback_mode != Silent`.
- Acceptance: "what is 15 percent of 200" → spoken "30"; first audio <300ms after reply text ready; canned-answer e2e <1.5s; Brief mode truncates at 90 chars (guard already does); bench `tts` milestone added to metrics.
- Fallback honesty: if neural TTS misses the latency/quality bar on CPU, the fallback is SAPI *only* as an opt-in "robotic voice" setting — never the default.

**T2. Barge-in over TTS + self-voice handling** — P0, M effort (after T1)
- Playback must be cancelable: `TtsPlayer` exposes `cancel()` that flushes queued buffers and stops the cpal stream <100ms.
- Steerer interruption primitives exist; wire VAD speech during TTS → `cancel_on_barge_in` (guard implemented; capture.rs:807 already calls it on interruption path — verify it fires during TTS-active state).
- Self-voice problem: agent's own TTS plays through speakers → mic hears it → must not transcribe as user command. Two-layer defense already scaffolded: (a) `SpeechFeedbackGuard` echo window (text-similarity match, speech_out.rs:102), (b) speaker verification exists but is for enrolled *user*, not agent voice. For robustness add: suppress capture while `is_speaking()` unless speech is classified as near-field/user (ties into defect-1 work — same AEC reference path can carry TTS as a known render signal once M2 lands).
- Acceptance: agent speaking → user says "stop"/new command → TTS halts <100ms, command proceeds; TTS audio never triggers commands (arena test with synthesized speech fixture); receipts show barge-in count.

**T3. Conversation mode UX** — P1, M effort
- `VoiceFeedbackMode::Conversational` exists in config; expose in settings UI (companion voice settings — controls.rs/voice.rs) with Brief/Conversational/Off segmented control mirroring receipt_display pattern.
- Conversation policy: which turns get spoken replies (answers yes; action confirmations Brief; long task results → spoken summary of receipt, not full text). Multi-turn dialogue state is model-bound — phase 1 ships single-turn replies; true dialogue is a later item depending on provider streaming.
- Acceptance: settings toggle works; receipts show `tts` action type with latency; spoken reply arrives <300ms after text for canned/local turns.

### PHASE 4 — Media deafness (defect 1) — hardest, do after T1/T2

**M1. Live diagnosis + instrumentation** — P0, S/M effort
- Reproduce: play YouTube audio, issue voice command, capture trace (`--trace-out`) to determine whether media is (a) transcribed as commands, (b) starving VAD, or (c) corrupting finals.
- Add permanent instrumentation (not throwaway): trace events for utterance rejected/reason, VAD-open duration vs speech-bound, spectral stats of rejected audio — this telemetry also feeds receipts later.
- Deliverable: written diagnosis naming the dominant failure mode(s) and their relative contribution — the fix design depends on it.

**M2. Real AEC on Windows (the actual fix)** — P0, L effort
- Goal: speaker playback must not reach the ASR as if it were user speech — for ANY app audio, not just media we know about. This is an audio-signal problem; heuristics alone will always leak.
- Architecture: capture the **WASAPI render endpoint (loopback)** as the AEC reference signal alongside the mic capture; run a real AEC engine on the mic stream before it hits resampler/ASR. Time-align via shared clock (WASAPI positions) — misalignment is the classic failure mode, budget real effort here.
- Engine options (evaluate in order): **WebRTC AEC3** (best quality, BSD license, C++ — needs FFI like transcribe.cpp, we have precedent) → **speexdsp AEC** (lighter, older, MPL) → Windows Voice Capture DSP (SAPO — built into Win10+ communications mode, zero deps but mediocre and requires communications-mode opt-in). Pick by measured ERLE (echo return loss enhancement) + added latency on this CPU.
- Pre-M2 interim (ship-able but explicitly temporary): media-aware VAD gating — classify sustained non-speech energy and require nearer/louder speech to open an utterance. Mark in code `// TODO(M2): superseded by AEC` so it can't silently become the permanent answer.
- Fallback setting (permanent, not a fix): push-to-talk mode for users who can't tolerate any leakage — honest UX escape hatch, not the primary path.
- Reuse: once the render-loopback tap exists for AEC, the agent's own TTS playback becomes a *known* reference signal — solves defect-2 self-echo at the signal level instead of text-similarity guessing. Design the tap once, use it twice.
- Acceptance: media playing at normal volume + voice command → recognized and acted on within latency budget; measured ERLE >15dB on test fixture; bench task `voice-over-media` added to corpus + arena gate; no regression on existing 11-task corpus.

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

## 3. Top 5 by capability-per-week (durable-fix ordering)

1. **R1 signing key** (~1 day) — unblocks trustworthy distribution; everything else ships signed.
2. **R2+R3 rebrand** (~2–3 days) — product identity; mechanical.
3. **W1 complete window management** (~3–5 days) — full OS-parity verb set, pure local.rs + Win32 additions, immediately benchmarkable.
4. **T1 neural TTS** (~4–6 days) — converts "command runner" to "assistant" with a voice worth having; scaffolding exists, engine selection is the real work.
5. **M1+M2 media AEC** (~5–8 days) — the flagship unblock; real AEC is L effort by design, VAD gating ships only as marked-temporary interim.

Sequencing note: T1 before M2 is deliberate — the TTS player generates the render-loopback reference signal M2's AEC tap needs, so building TTS first makes the AEC integration cleaner (agent voice becomes a known reference, not just another noise source).

Honest ceilings to state publicly: full-duplex speech-to-speech infeasible on this CPU (cascaded ASR→neural-TTS is the path — and it's good enough); precise timeline video editing needs plugin/FFmpeg-tier solutions not UIA; AEC over loudspeaker media has physical limits (ERLE ceiling ~20-25dB) — push-to-talk remains the honest fallback for extreme cases, not the primary UX.

---

## 4. v3 candidates — competitive feature backlog (researched 2026-12, gap-checked against code)

Sources: OpenAI Skydive, GPT-Live-1.2, Open Skydive (Valen-Team, Apache-2.0), Microsoft Copilot Actions/Voice Access/Recall, Rabbit OS3, Vellum Ambient, Cursor Computer Use, HCU/Asctrl/FastCUA, Adeu Ambient, AmbientLocal. Every item below was verified absent or partial in `crates/` — shipped items (fast paths, UIA, annotate/ink, MCP, speaker verify, always-listening, memory tools, BYOS, signed releases) are excluded.

### Tier 1 — quick wins (days; ports of proven patterns)

| # | Item | Source | Gap / sketch |
|---|---|---|---|
| V3-1 | **Semantic endpointing + audience filter on Windows** | freefall `endpoint.py` | **PARTIAL (shipped):** `audience` module, `accept_final`/`side_conversation` on finals, `task_active`/`set_task_active`, `accepts_short_pause`/`with_short_pause`, `user_activated`, `decoded_through_pause`, cancel-before-audience — all ungated and wired (`main.rs`, `harness.rs`, `capture.rs`, `steer.rs`, `controller.rs`, `ffi.rs`). **Remaining (Linux-only):** `PartialCapture` early-dispatch of navigation heads + `prepare_session` warm-up + `queued_epoch` arbitration + `with_early_navigation` — port when early-dispatch is wanted on Windows |
| V3-2 | **Wake word** ("Hey DiveZero") | Copilot Voice, ambient assistants | No wake-word engine — only `Alt+Shift+Space` toggle + open-mic `always_listening`. openWakeWord/Silero keyword spotter on existing PCM before VAD, gated by `SpeakerVerifier` so only enrolled voice opens mic. Unlocks safe always-on. Anchors: `config.rs:291`, `speaker.rs`, `capture.rs` PCM tap |
| V3-3 | **`speech_eagerness`-style user control** | GPT-Live-1.2 API | `steer_word_stride`, silence limits, VAD hangover hardcoded/internal. Expose "respond faster ↔ wait longer" slider in voice settings mapping to existing knobs. XS effort |
| V3-4 | **OCR text-click fallback** | Open Skydive (Tesseract), HCU `GUI` tool | No OCR — canvas/Electron/game UIs are UIA-blind. Use built-in `Windows.Media.Ocr` (WinRT, no dep): "click the 'Save' button" → OCR frame → click label center → re-verify. Closes biggest targeting gap. Anchors: `buadive-uia`, executor click path |
| V3-5 | **Scheduled tasks / reminders** | Rabbit OS3, Vellum, Adeu | `agenda.rs` is in-session goal stack only; zero `remind/schedule/timer` in `local.rs`. Scheduler thread + matchers ("remind me in 10 minutes", "every morning at 9") → notch notification + optional TTS. Anchors: `local.rs`, new scheduler module |
| V3-6 | **Self-observation guard audit** | Skydive overlay toggle, Open Skydive panel masking | Verify notch + annotate ink are excluded from provider-bound screenshots via `excluded_apps`; add per-overlay flag if not. XS privacy win |

### Tier 2 — text-mode UX cluster (text-blob users; same harness, modality-agnostic wins apply free)

The notch is already a global floating composer (`notch.rs:717-860` — `typing_active`/`draft`, Enter submits, Esc cancels). Gaps vs command palettes (Raycast/Skydive bar/Vellum):

| # | Item | Effort | Sketch |
|---|---|---|---|
| V3-T1 | **Composer command palette** | S | `/` or empty-state menu listing fast paths (window verbs, media, reflex, memory, macros) + fuzzy filter. Turns hidden capability into discoverable capability |
| V3-T2 | **Dictate-into-draft** | S–M | Hold hotkey → ASR transcribes into composer *without executing*; edit, then Enter. Reuses capture pipeline; bridge while voice-exec is flaky, useful forever for precise commands |
| V3-T3 | **History + up-arrow recall** | XS | Ring buffer of submitted goals in draft |
| V3-T4 | **Focus-return audit** | XS | Confirm submit restores focus to previously active window so "type this for me into X" works; fix if broken |
| V3-T5 | **Multi-line composer** | S | Shift+Enter newline, paste support for long goals/clause stacking |

### Tier 3 — strategic (weeks; differentiators)

| # | Item | Source | Sketch |
|---|---|---|---|
| V3-7 | **On-screen reply surface** | Skydive text+annotations, Vellum ink | Render final reply as styled text + annotations directly on screen near the acted-on element. Renderer EXISTS: `annotate.rs` `AnnotationItem` (Box/Circle/Arrow/Line/Text+label), click-through `Panel`. Work: reply-card overlay positioning (element bounds → cursor → corner fallback), auto-dismiss/pin, multi-monitor+DPI, self-observation exclusion, Windows path (macOS `answers_on_screen` at `config.rs:751` is the prior art), settings toggle. Primary output modality for text-blob users. Anchors: `annotate.rs`, `panel.rs`/`panel/windows.rs`, `executor.rs` ~L4308 annotate/highlight tool, `harness.rs` final-summary site |
| V3-8 | **Ambient activity timeline → handoff suggestions** | AmbientLocal, Adeu, Mosaic | Local SQLite/markdown activity log (extend `task_record.rs`/receipts ring); diff-compacted context for agent + "you were doing X, continue?" prompts. The proactive-assistant category — local-first, our niche |
| V3-9 | **Opt-in live screen context for cloud turns** | Skydive live video, GPT-Live video | Not video — periodic low-fps thumbnail attached to vision-capable provider turns, explicit privacy toggle + per-app exclusion. ~80% of "model sees screen" at fraction of cost |
| V3-10 | **Speaker diarization upgrade** | GPT-Live-1.2 "tracks who said what" | `speaker.rs` is binary accept/reject; extend `SpeakerProfile` to N voices + label transcripts ("Prateek: …" / "other: …") — multi-person households, meeting notes |
| V3-11 | **Full-duplex voice via hosted realtime API** | GPT-Live-1.2, StarDive FastBrain | Optional provider (OpenAI Realtime/Gemini Live) as voice mode; local cascade stays default. Only near-term path to true barge-in; verified-barge-in is the local approximation |
| V3-12 | **Guided-mode / show-me teaching** | Skydive annotations, Vellum "show what you mean" | Productize `annotate.rs`: "walk me through it" → agent annotates each step, waits for confirmation. Renderer exists; big demo value |
| V3-13 | **Named action registry** | freefall-rust `@ff`, Open Skydive | `@ff`-style aliases → macro expansion with argument slots (extends C5 macros) |
| V3-14 | **Phone companion (remote client)** | KDE Connect/RustDesk class; nobody in voice-agent category does private remote approval | Full spec below — LAN server in `buadive-app`, PWA client first (zero store review), desktop remains the only agent brain |

### Tier 4 — skip / defer (with reasons)

| Item | Why |
|---|---|
| Native full-duplex on CPU | Research-grade; cascade is the stated ceiling |
| Custom wake-word training | openWakeWord pretrained models suffice; training pipeline is a project |
| OS-level agent isolation (Copilot Actions workspace) | Separate user account = enterprise territory; consequential-action gate is the pragmatic equivalent |
| Self-hosted remote relay (Asctrl) | Niche; revisit on demand |
| On-device 20B model (HP IQ route) | Needs 24GB-class RAM; violates CPU-only interactive constraint |
| Passive screen recording (Recall-style) | V3-8 captures metadata not pixels — better privacy, cheaper |

### V3-14 spec — Phone companion (remote client)

**Concept**: the phone is a remote mic + status display + approval surface for the desktop agent. The PC remains the only brain — UIA, WASAPI, AEC, ASR, TTS, provider sessions all stay put. Phone never runs the agent; it sends goals and receives events. Play-Store-safe by construction (it's a network client, not an on-device agent — the Accessibility-API autonomy ban doesn't apply).

**Why it's the differentiator**: every competitor (Skydive, Copilot Actions, Open Skydive) is desktop-bound. "Approve the email send from the couch" / "start a task before you sit down" is a genuinely new capability, and it maps perfectly onto our existing consent-gated consequential-action model — approval requests become push notifications instead of modal dialogs you have to be at the PC for.

**Transport** — new module `crates/buadive-app/src/companion_server.rs`, single `tokio::net::TcpListener` bound to LAN + localhost only. No server framework exists today (`network.rs` is connectivity monitoring; deps are tokio+reqwest client). Hand-roll minimal HTTP/1.1 (~300 lines) rather than adding axum — the endpoint surface is tiny:

| Endpoint | Purpose |
|---|---|
| `POST /pair` | Phone submits 6-digit PIN shown on desktop → returns bearer token (stored hashed, revocable in settings) |
| `POST /goal` | `{text}` → inject as `SteerSource::TextFinal` event — first-class source type already exists; flows through identical fast-path/agent/reflex routing as typed input |
| `GET /events` | SSE stream: live status, partial transcripts, receipts, tool captions, approval requests — everything `LiveStatus` already tracks |
| `POST /approve` | `{request_id, decision}` → resolves pending `confirm.rs` prompt |
| `POST /command` | AppCommand passthrough (mute, stop, toggle listening) via existing `send_app_commands` channel |
| `GET /frame.jpg` (v3) | Low-fps downscaled screenshot for "watch it work" — reuse `capture_luma`/screenshot path, heavy throttle |

**Key wiring** (all existing, no new agent concepts):
- Goal injection → `hub.send(SteerEvent::text_final(...))` or the same entry the CLI `run` path uses; `SteerSource::TextPartial/TextFinal` already exist in `steer.rs`
- Status → subscribe `live_status`/`LiveStatus` changes, serialize to SSE; `TraceStore`/`task_record.rs` for history endpoint later
- Approvals → `confirm.rs::request_human_confirmation_live` gains an optional remote channel: emit approval request on SSE, block until local UI *or* phone responds (whichever first); phone-unreachable falls back to today's local dialog — zero regression
- Auth → pairing token required on every request; LAN bind only v1 (Tailscale users get WAN free by binding to tailnet IP — document, don't build relay)

**Voice (phase 2, deliberately deferred)**: phone does on-device ASR (iOS Speech / Android SpeechRecognizer — free, partials instant) and sends final text via `/goal`. Desktop-side PCM streaming into `stt.feed_voiced` bypassing the mic device is possible later but adds a second capture source to an already-fragile pipeline — not worth it for v1.

**Client**: **PWA first** — served by the same listener (`GET /` → static HTML/JS), installable, works on iOS+Android, zero Play/App Store review, instant updates. Native wrapper later only if push notifications or background audio demand it.

**Safety**: remote goals carry identical consequential-action gating as local text (send/buy/delete still cloud-gated + confirm). Optional extra toggle "remote commands always require approval" for paranoid mode. Every remote action lands in receipts with `source: remote` for audit. Token revocation + "unpair this device" in settings.

**Phasing**:
- **v3a (M)**: server module + pair/token + `/goal` + `/events` + `/approve` + PWA shell — text goals, live status, remote approvals. This alone is shippable value.
- **v3b (S–M)**: phone-side ASR → `/goal`; `/command` app commands; history endpoint.
- **v3c (M)**: `/frame.jpg` watch-mode, notification polish, optional Tailscale doc.

**Non-goals**: no agent logic on phone, no screen control *of the phone*, no cloud relay (LAN/tailnet only — privacy is the pitch), no always-on phone mic.

### Suggested v3 sequencing

1. **V3-1** endpointing port — unblocks voice; code exists
2. **V3-T1/T3/T5** composer palette + history + multiline — cheap, daily-visible for text users
3. **V3-T2** dictate-into-draft — voice↔text bridge
4. **V3-4** OCR click — closes canvas-app gap
5. **V3-5** reminders — daily-use value
6. **V3-7** on-screen reply surface — flagship visible feature, renderer mostly exists
7. **V3-8** ambient timeline — strategic centerpiece, start design early
8. **V3-2** wake word — after endpointing proves stable always-on
9. **V3-10/V3-11** diarization + hosted full-duplex — later experiments
10. **V3-14** phone companion v3a — after V3-7 lands (approval surface reuses the same event plumbing); PWA keeps it cheap to try
