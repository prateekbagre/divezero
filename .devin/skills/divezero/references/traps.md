# divezero traps

Things that look right but aren't. Each entry: the trap, why it fails, what to do instead. Add entries when an agent (or human) makes a mistake that cost real time — this file only earns its keep if it stays curated, not exhaustive.

## Voice / ASR

- **Native `stream_feed` for transcription.** Runs at ~0.4x realtime on the target CPU — audio piles up faster than it's consumed and latency explodes. Use the `transcribe.dll` windowed ASR path; Moonshine Tiny Streaming Q8_0 is the fast selectable model (~48MB, ~6.7x realtime).
- **Earlybird-29M.** PyTorch-only, no GGUF — can't run in the CPU-only local inference stack. Don't plan around it.
- **Phonemizer-dependent TTS.** Supertonic (`buadive-voice/src/supertonic.rs`, ONNX, 4 models) is preferred via `LazyEngine` precisely because it needs no phonemizer and is unicode-indexed. WinRT `SpeechSynthesizer` is the fallback, not the primary.

## Echo cancellation

- **Always-on AEC.** `aec.rs` (aec3 crate, AEC3-only linear pipeline) deliberately engages only while render RMS is loud. In silent rooms the raw mic path is kept because AEC adds latency and can degrade quality. Don't "fix" it to always engage.
- **Synthetic ERLE 27.9 dB** is the measured number — if a change drops it materially, the AEC path regressed even if tests pass.

## Agent fast paths

- **Routing new intents through the cloud loop.** Deterministic actions belong in `local.rs` (`early_launch`, `instant_scroll`, `type_text`, `click_visible_button`, `playback`, `trailing_clause_action`, `clause_tail`, `press_tail`, `canned_answer`). A fast path that skips the model is the whole point of the fork.
- **Multi-clause / conversational / dictation goals in the reflex guard.** `reflex_guard.rs` `should_attempt_local_reflex` bans these on purpose; `fresh_tail_goal` exists so a *rewritten tail* gets one attempt. Don't widen the ban list without a benchmark showing the failure mode.
- **UIA snapshot waits on untargeted scrolls.** `track_scroll` (~L8380 in `harness.rs`) falls back to center wheel when the snapshot times out. Adding synchronous UIA waits reintroduces the latency the fallback exists to avoid.
- **Typing locally into protected fields.** Send/buy/delete/credential fields must stay cloud-gated — the safety convention is load-bearing, not a TODO.

## Benchmarks

- **Claiming a speedup without numbers.** The suite exists (`benchmarks/tasks.json`, 11 tasks) precisely because local-path changes regress invisibly. Run `bench-suite --trials 3` and compare against `benchmarks/results/` snapshots.
- **`--ultra-fast` / `--local-reflex` omitted.** Benchmarks without these flags measure a different configuration than the shipped defaults — numbers won't be comparable.
- **Debug-build timings.** Release is ~5 min via `./build.bat`; only `target/release/buadive.exe` numbers count for claims.

## Release / updater

- **The Ed25519 release key.** `~/.divezero/release-key.pkcs8` must never be committed, uploaded, or referenced by CI. Clients reject unsigned releases (fail-closed) and `PINNED_RELEASE_PUBKEY_HEX` in `updates.rs` is the trust root — rotating it is a client-breaking change.
- **Renaming `BUA-Dive-Setup.exe`.** It's the updater contract (`package/windows.rs` ASSET + `updates.rs` SIG_ASSET). Renames need the dual-name transition from plan R2 or installed clients can't update.
- **Pointing `REPO` at upstream.** `updates.rs` `REPO = "prateekbagre/divezero"` — upstream is BUADive; releases must come from the fork.

## Environment

- **`cargo` directly in Git Bash.** Not on PATH — `check: command not found` means use `./check.bat` / `./test.bat` / `./build.bat`.
- **Committing with AI trailers.** Convention is trailer-free commits pushed to `origin/main` (the fork), never upstream.
