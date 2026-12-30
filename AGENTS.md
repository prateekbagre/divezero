# divezero — agent notes

Latency-focused fork of BUADive. Rust workspace; binary crate `buadive-app` → `buadive.exe`.

## Build / test (Windows, cargo not on PATH in Git Bash)

- `./check.bat check -p <crate>` — cargo check
- `./test.bat -p <crate> [filter]` — tests
- `./check.bat build -p buadive-app` — debug binary → `target/debug/buadive.exe`
- `./build.bat` — release binary → `target/release/buadive.exe` (~5 min)

## Benchmarking (always measure before claiming speedups)

- `buadive bench "<goal>" --provider codex --model gpt-5.6-luna --ultra-fast [--local-reflex]`
- `buadive bench-suite --tasks benchmarks/tasks.json --provider codex --model gpt-5.6-luna --ultra-fast --local-reflex --trials 3 --json-out target/x.json --md-out target/x.md`
- Corpus: `benchmarks/tasks.json` (11 tasks, `expect: local|cloud`); snapshots in `benchmarks/results/`
- Baseline (suite-v4, release): local tasks 13–120ms @ 0 calls; conversational 158ms; cloud ~2.4–3.2s on Codex luna vs ~4.4s helium
- `run "<goal>" --trace-out target/x.md` for per-step traces

## Architecture anchors

- Deterministic fast paths: `crates/buadive-agent/src/local.rs` (`early_launch`, `instant_scroll`, `type_text`, `click_visible_button`, `playback`, `trailing_clause_action`, `clause_tail`, `press_tail`, `canned_answer`)
- Wiring: `harness.rs` `direct` chain ~L1461, clause-chaining hook ~L2085, canned Q&A ~L2185, reflex bridge ~L2760
- Reflex guard: `reflex_guard.rs` `should_attempt_local_reflex` (bans multi-clause/conversational/dictation; `fresh_tail_goal` lets rewritten tails through once)
- Scroll verification: `track_scroll` ~L8380 (browser hosts verify via settled CV change; untargeted scrolls fall back to center wheel when UIA snapshot times out)
- Voice: `transcribe.dll` windowed ASR; Moonshine Tiny Streaming Q8_0 selectable (48MB, ~6.7x realtime). Native `stream_feed` is 0.4x realtime on this CPU — do not use. Earlybird-29M is PyTorch-only, not GGUF.
- Updater: `crates/buadive-app/src/updates.rs` `REPO = "prateekbagre/divezero"` — keep pointed at the fork.

## Conventions

- Commits: trailer-free, push to `origin/main` (origin = divezero fork, upstream = BUADive)
- Safety: consequential actions (send/buy/delete/credentials) must stay cloud-gated; protected fields never typed locally
- CPU-only for local inference
