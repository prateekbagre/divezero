---
name: divezero
description: Work on divezero (BUADive fork) — a latency-focused voice/agent desktop app in Rust. Use when a task touches crates/buadive-agent (harness.rs, local.rs, reflex_guard.rs, executor.rs), crates/buadive-voice (tts.rs, aec.rs, loopback.rs, supertonic.rs), crates/buadive-app (updates.rs, install.rs, package/), benchmarks/ (tasks.json, bench/bench-suite), AGENTS.md commands (*.bat wrappers), or anything involving the local fast paths, reflex guard, scroll verification, TTS/AEC, or the release/signing flow.
---

# divezero

Latency-focused fork of BUADive. Rust workspace; binary crate `buadive-app` → `buadive.exe`. Windows-first; CPU-only local inference. Always-on baseline lives in `AGENTS.md` — this skill is the deeper layer. Read `references/traps.md` before editing agent/voice code, and `references/benchmarks.md` before claiming any speedup.

## Build / test (Windows)

Cargo is NOT on PATH in Git Bash — use the wrappers:

| Do | Command |
|---|---|
| Check one crate | `./check.bat check -p <crate>` |
| Test one crate | `./test.bat -p <crate> [filter]` |
| Debug binary | `./check.bat build -p buadive-app` → `target/debug/buadive.exe` |
| Release binary | `./build.bat` → `target/release/buadive.exe` (~5 min) |

Crates: `buadive-core`, `buadive-uia`, `buadive-cursor`, `buadive-providers`, `buadive-voice`, `buadive-agent`, `buadive-app`.

## Benchmarking — mandatory before claiming speedups

```bat
buadive bench "<goal>" --provider codex --model gpt-5.6-luna --ultra-fast [--local-reflex]
buadive bench-suite --tasks benchmarks/tasks.json --provider codex --model gpt-5.6-luna --ultra-fast --local-reflex --trials 3 --json-out target/x.json --md-out target/x.md
buadive run "<goal>" --trace-out target/x.md
```

Baselines and corpus details: `references/benchmarks.md`. Snapshot convention: `benchmarks/results/`.

## Write this / not this

| Write | Not |
|---|---|
| Deterministic fast paths in `crates/buadive-agent/src/local.rs` (`early_launch`, `instant_scroll`, `type_text`, `click_visible_button`, `playback`, `trailing_clause_action`, `clause_tail`, `press_tail`, `canned_answer`) | Routing everything through the cloud agent loop |
| Cloud-gated consequential actions (send/buy/delete/credentials) | Local execution of protected fields — never typed locally |
| `should_attempt_local_reflex` in `reflex_guard.rs` as the gate | Bypassing the reflex guard for new fast paths |
| Moonshine Tiny Streaming Q8_0 for ASR | Native `stream_feed` (0.4x realtime on this CPU — do not use) |
| Supertonic ONNX TTS via `LazyEngine`, WinRT fallback | Phonemizer-dependent TTS paths (Supertonic has none, by design) |
| Asset name `BUA-Dive-Setup.exe` everywhere | Renaming the updater asset without the dual-name transition (plan R2) |
| `REPO = "prateekbagre/divezero"` in `updates.rs` | Pointing the updater at upstream BUADive |
| Trailer-free commits to `origin/main` | Commits with Devin/AI trailers, pushing to upstream |

## Architecture anchors

- Fast-path wiring: `harness.rs` `direct` chain ~L1461, clause-chaining hook ~L2085, canned Q&A ~L2185, reflex bridge ~L2760 (line numbers drift — grep for the symbol).
- Scroll verification: `track_scroll` ~L8380 in `harness.rs`; untargeted scrolls fall back to center wheel when UIA snapshot times out.
- Voice: `buadive-voice` — `transcribe.dll` windowed ASR; `tts.rs` `Speaker`+`PcmPlayer`+`TtsEngine`; `loopback.rs`+`aec.rs` echo cancellation (AEC3, engages only while render RMS is loud — silent rooms keep raw path).
- Releases: Ed25519 key at `~/.divezero/release-key.pkcs8` — NEVER commit or upload. Flow in AGENTS.md; plan details in `docs/DIVEZERO_IMPLEMENTATION_PLAN.md`.

## References

- `references/traps.md` — known-bad approaches and why (read before touching agent/voice/release code)
- `references/benchmarks.md` — corpus, commands, baseline numbers, how to read `--trace-out`
- `AGENTS.md` — always-on project notes
- `docs/` — `DIVEZERO_IMPLEMENTATION_PLAN.md`, `DIVEZERO_STRATEGY.md`, `DIVE5_LOCAL_MODEL.md`, `RECEIPT_UI_SPEC.md`
