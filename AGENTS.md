# divezero — agent notes

Latency-focused fork of BUADive. Rust workspace; binary crate `buadive-app` → `buadive.exe`.

## Build / test (Windows, cargo not on PATH in Git Bash)

- `./check.bat check -p <crate>` — cargo check
- `./test.bat -p <crate> [filter]` — tests
- `./check.bat build -p buadive-app` — debug binary → `target/debug/buadive.exe`
- `./dbg.bat` — debug build + `editbin /STACK:33554432` (debug builds overflow the 1 MiB main-thread stack in Rune UI init; plain `check build` output will crash on launch — always use dbg.bat for runnable debug binaries)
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
- Real-time CV reflex loop: `crates/buadive-agent/src/reflex.rs` — dedicated thread, `capture_cv_region` at 15-90fps on 96x54 luma, profile detectors (dino), `reflex` executor tool (start/stop/stop_all/status/profiles), local phrases via `local::reflex_cmd`. Actions only fire while target hwnd stays foreground; `dry_run` arg counts triggers without sending keys. Live FPS test: `cargo test -p buadive-agent reflex_live_fps_smoke -- --ignored --nocapture`
- Reflex guard: `reflex_guard.rs` `should_attempt_local_reflex` (bans multi-clause/conversational/dictation; `fresh_tail_goal` lets rewritten tails through once)
- Scroll verification: `track_scroll` ~L8380 (browser hosts verify via settled CV change; untargeted scrolls fall back to center wheel when UIA snapshot times out)
- Voice: `transcribe.dll` windowed ASR; Moonshine Tiny Streaming Q8_0 selectable (48MB, ~6.7x realtime). Native `stream_feed` is 0.4x realtime on this CPU — do not use. Earlybird-29M is PyTorch-only, not GGUF.
- Spoken replies (T1): `buadive-voice/src/tts.rs` — `Speaker`+`PcmPlayer`+`TtsEngine`; engines: `supertonic.rs` (ONNX, 4 models, unicode-indexed, no phonemizer) preferred via `LazyEngine`, WinRT `SpeechSynthesizer` fallback. Pack: `tts-pack/` pinned in install.rs (`download_tts`).
- Echo cancellation (M2, Windows): `loopback.rs` (WASAPI render tap → 16k/10ms frames) + `aec.rs` (aec3 crate, AEC3-only linear pipeline, engages only while render RMS is loud — silent rooms keep raw path). Synthetic ERLE 27.9 dB.
- Updater: `crates/buadive-app/src/updates.rs` `REPO = "prateekbagre/divezero"` — keep pointed at the fork.

## Releases (signed, local-only key)

- Ed25519 release keypair lives at `~/.divezero/release-key.pkcs8` — NEVER commit, never upload to GitHub/CI. Public key is pinned in `updates.rs` `PINNED_RELEASE_PUBKEY_HEX`; clients reject unsigned releases (fail-closed).
- Release flow: bump version in workspace `Cargo.toml` → push → run **Publish divezero for Windows** workflow (builds + tests + uploads `windows-setup` artifact; does NOT publish) → download artifact → `pwsh scripts/release-local.ps1 -ExePath <downloaded BUA-Dive-Setup.exe>` → signs + creates GitHub release (needs `gh` auth, else prints manual upload steps).
- Manual signing primitive: `buadive sign-release --key <key> --tag vX.Y.Z --file <installer>`; keygen: `buadive release-keygen --out <path>`.
- Asset name `BUA-Dive-Setup.exe` is the updater contract (`package/windows.rs` ASSET + `updates.rs` SIG_ASSET) — rename only with dual-name transition (see docs/DIVEZERO_IMPLEMENTATION_PLAN.md R2).

## Conventions

- Commits: trailer-free, push to `origin/main` (origin = divezero fork, upstream = BUADive)
- Safety: consequential actions (send/buy/delete/credentials) must stay cloud-gated; protected fields never typed locally
- CPU-only for local inference
