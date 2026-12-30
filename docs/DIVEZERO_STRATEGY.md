# divezero — Competitive Analysis & Product Strategy

*Prepared 2026-12-30. Baseline: `benchmarks/results/suite-v4-codex.*` (release build, Codex `gpt-5.6-luna`, `--ultra-fast`).*

## 1. Reference repo analysis

| Repo | Stars | License | Lang | Activity | What it is |
|---|---:|---|---|---|---|
| `walidboulanouar/freefall` | **47,043** | MIT | Python brain + native clients | Very active (pushed 2026-12-29) | The category leader. "OpenAI Skydive alternative" — voice+screen agent, macOS-first (Win/Linux preview), v0.4.0 |
| `starixs/StarDive` | 1,429 | **PolyForm NC + MIT** | Python (freefall fork) + Swift/Rust apps | Active (2026-12-30) | Freefall fork adding native macOS (Swift 6) & Windows (Rust+Tauri) apps, Mandarin, on-device ASR |
| `EricTechPro/jarvis` | 698 | **AGPL-3.0** | JS/TS (Tauri) | Active-ish (2026-12-13) | Voice companion on Gemini Live; "second brain" notes-as-memory; pointing/drawing |
| `colonelpanic8/freefall` | 451 | MIT | Rust | Active (2026-12-30) | Unofficial Rust client for OpenAI Skydive's WebRTC protocol; Linux/Hyprland + Android focus |

**Category context:** "OpenAI Skydive" (closed beta, macOS) is the demand generator — 3 of 4 repos exist to fill its gaps. The window for an independent player is real but narrowing.

### walidboulanouar/freefall — the one to beat

Architecture: Python "brain" (`src/freefall/`) + thin native clients (Swift macOS app, Rust/Qt-ish clients dir). MIT.

Latency-relevant techniques worth stealing:

- **`instant.py` (719 lines)** — a small English grammar matched *before any model call*: `open <app>`, `scroll up|down [N]`, `page down`, tab/zoom/find/back/forward/reload/new-tab/undo hotkeys, `press <chord>`, `click at pointer`, `type <text>`, `again`/`a little more` scroll-repeat within 15 s, `press <name>` for uniquely-named controls. Matches become ordinary command lines pushed **through the same safety gate** as model output. Rejects task-y phrases (`_TASKY` regex: and/then/in/to/with…). **Direct equivalent of our `local.rs` — validates the approach; their grammar is broader (page-scroll amounts, repeat-window, named press).**
- **`decide/`** — typed fast judgments (`addressed_to_agent`, `target`, `step_done`, `risk`, `needs_replan`) answered by pluggable backends: OpenAI Decisions API, Gemini Decisions API, structured output, Jev, Nemotron, or an offline `local` heuristic. Fails closed on malformed decisions. **Our `reflex_guard` is rules-only; their decider is a typed model layer — the upgrade path for our 0.6B reflex tails.**
- **`audio/endpoint.py`** — semantic end-of-speech: after VAD hangover, the transcript decides if the utterance is finished (lead-in words "and/the/to", open punctuation `,;:` `…`, per-language lists). Prevents premature finalization AND premature dispatch. **Better than our word-count/partial heuristics — adopt.**
- **`bench_speed.py` + `BENCHMARKS.md`** — simulator methodology: stub STT (300 ms) + stub model (fixed 1200 ms TTFT) + stub safety decider, measuring *framework overhead only* with named clocks (endpoint → feedback → pointer → action → answer → done). Their scroll instant-command: action p50 **875 ms end-of-speech→action including 300 ms STT stub** ⇒ ~330 ms framework overhead. **We should adopt this methodology — it isolates our plumbing from provider latency, which our current bench can't do.**
- **Planner model shootout with safety scoring** — 10 fixture tasks × 3 runs, success + safety + median time + $/task (`model_picks.json`). gpt-6-luna and claude-haiku-5.5 both 87% success/100% safety; gemini-flash-lite 67%/66% (deleted without asking — disqualified). **We have the harness; they have the fixture-suite-with-safety-gates rigor.**
- **Productization bar:** one-line installer with SHA-256 check, `SHA256SUMS` + SPDX SBOM + build-provenance attestations per release, onboarding with "See it work first" dry-run (no model/key/permissions), Demo mode (scripted model, no key), explicit "what leaves your computer" consent, Keychain-stored keys, privacy page, SECURITY.md, agent-install instructions.

Where they're worse: Python brain (we're Rust — faster, single binary, no runtime), macOS-only focus (we're Windows-first), no deterministic UIA invoke fast-path equivalent visible at this depth, cloud-model-dependent for anything non-instant.

### starixs/StarDive — freefall fork, non-commercial license

Same `src/freefall` tree (fork confirmed) + native apps. **PolyForm NC = cannot copy code; techniques only.**

What they add (the frontier):

- **FastBrain** = `qwen3.8-omni-flash-realtime` hosted full-duplex audio→text session: native VAD (`semantic_vad_ec`), `input_audio_transcription` for safety rechecks, `turn_detection: None` for multi-step, 20 ms PCM16 framing end-to-end, `0..1000` normalized coordinate contract, `frame_ts`/`epoch` arbitration against stale interrupts, `readonly_mode` hard-reject of mutating actions.
- **Voiceprint speaker verification** — ERes2NetV2 + Silero v5, per-mic UID templates in Keychain, adaptive thresholds, ~22 ms embedding on Apple Silicon. Solves "TV/other people triggering the agent."
- **Mic calibration** — per-device noise-floor profiles, near/far-field gates, shadow-eval logging.
- **`decide/` extra backends** — `jev`, `local`, `nemotron`, `gemini_decisions`, `openai_decisions`, `structured`.

Lesson: the next latency frontier isn't STT→LLM→act — it's **full-duplex audio-native sessions** (no transcript round-trip at all) plus **speaker verification** for always-on use. Both are hosted-model-dependent today; CPU-feasible versions are research-grade.

### EricTechPro/jarvis — different architecture, AGPL

Tauri/JS app on **Gemini Live** (audio-native speech-to-speech model): hold-to-talk, agent sees screen + points/draws/clicks, "second brain" = user's notes folder as persistent memory (`AGENTS.md` + `_context/` + `_raw/`). AGPL-3.0 — code can't be reused in an MIT fork anyway.

Lessons: (a) **memory/knowledge grounding** — divezero has `memory_save/search/read` tools but no "notes-as-brain" onboarding concept; (b) audio-native models eliminate the STT/LLM boundary entirely — validates the FastBrain direction; (c) their polish (orb UI, onboarding) is a UX reference, not a tech one.

### colonelpanic8/freefall — Skydive WebRTC client, MIT, Rust

Unofficial client for OpenAI Skydive's undocumented WebRTC protocol — streams screen video + voice directly to OpenAI's service. Linux/Hyprland-first, standalone Kotlin Android app, click-through "ink" overlay (draws answers/arrows over any app), `@ff` allowlisted local actions whose output feeds back to the model, floating pill UI with live settings, named-action demos.

Lessons: (a) **click-through overlay ink** — divezero has `annotate_screen`/`highlight`; packaging it as a first-class "answer drawn on screen" feature is a UX differentiator; (b) `@ff`-style **named local actions** — user-defined shortcuts the agent can invoke mid-task (we have hotkey/window_control; a user-extensible command registry is cheap); (c) evidence that Rust+WebRTC streaming is viable — relevant if divezero ever wants a hosted realtime backend.

## 2. Competitive matrix

| | divezero | freefall (walid) | StarDive | OpenAI Skydive | Anthropic computer-use |
|---|---|---|---|---|---|
| Platform | Win/macOS/Linux | macOS (Win/Linux preview) | macOS+Win+Linux CLI | macOS (closed beta) | API only |
| Stack | Rust, single binary | Python brain + native clients | Python + Swift/Rust | Closed | Cloud API |
| Local instant commands | ✅ 13ms–1s, 0 calls | ✅ `instant.py` | ✅ (inherited) | ? | ❌ |
| Local models | 0.6B reflex + 0.8B vision (CPU) | Parakeet/Canary/Whisper ASR (ONNX) | + Qwen3-ASR/SenseVoice, voiceprints | ? | ❌ |
| Voice UX | push-to-talk + 3-word partials | push-to-talk + semantic endpointing | **full-duplex** (FastBrain) | full-duplex (native) | ❌ |
| Providers | **8 BYOS CLI/API** | several APIs + local | BYOK/Ollama/vLLM/Codex | OpenAI only | Anthropic only |
| Benchmark rigor | bench-suite corpus + snapshots | simulator speed tests + planner shootout w/ safety | inherits freefall | n/a | n/a |
| License | MIT (fork of MIT upstream) | MIT | PolyForm NC | proprietary | proprietary |
| Stars/momentum | new fork | **47k, category leader** | 1.4k | vendor-backed | vendor-backed |

## 3. Latency roadmap (ranked by impact × feasibility)

| # | Item | Expected savings | Effort | Proof |
|---|---|---|---|---|
| 1 | **Adopt simulator bench methodology** (stub STT/model/decider, named clocks endpoint→action) — isolates our plumbing from provider latency; enables credible "framework overhead" claims | n/a (measurement) | 1–2 days | `benchmarks/speed-*.json` equivalent |
| 2 | **Semantic end-of-speech** (port `endpoint.py` idea): transcript lead-in detection before treating partial as final — fewer premature dispatches AND fewer wasted cloud turns on unfinished utterances | ~200–500 ms/voice turn + fewer misfires | 2–3 days | bench-suite voice-partial trials; endpointing log |
| 3 | **Typed decider layer for reflex tails** — replace/augment rule guard with 0.6B/0.8B typed judgments (`step_done`, `risk`, `needs_replan`, `target`) validated by existing grounding gate; directly attacks the `fresh_tail_goal` coverage ceiling | converts ~1–3 s cloud tails → ~100–300 ms local | 3–5 days | `local_reflex_served/attempts` ratio in suite-v5 |
| 4 | **Expand `instant.py`-equivalent grammar**: page-scroll amounts, `again`/`a little more` repeat window, `press <name>` unique-control, folder opens, `type` length caps — all already-proven patterns | each pattern ≈ one cloud turn saved (~2.4–4 s) | incremental, per-pattern | per-task bench rows |
| 5 | **Parakeet TDT 0.6B v3 ASR eval** (upstream already lists Parakeet selectable; freefall defaults to it) — better WER than Moonshine tiny at similar footprint | indirect: fewer ASR-error retries | 1 day eval | `test-stt` WER sample + partial cadence |
| 6 | **Speaker verification** (voiceprint gate before acting) — enables always-on listening safely; StarDive proves demand | n/a (safety/enabler) | 1–2 weeks | false-accept rate on bench corpus |
| 7 | **Full-duplex voice** (FastBrain-class) — research-grade on CPU; only via hosted realtime API near-term | eliminates STT+LLM boundary (~1–2 s) | months / hosted dependency | end-to-end voice bench |

Explicitly **not achievable** on this hardware: sub-100 ms cloud turns (provider floor ~2.4 s), Earlybird-grade 80 ms partial ASR (PyTorch-only), local 7B+ reasoning models at interactive speed.

## 4. Productization gap analysis — "impressive fork" → "real product"

| Area | divezero today | freefall bar | Gap |
|---|---|---|---|
| Installer | `package.ps1` → renamed exe; **unsigned** (SmartScreen warning) | one-line curl installer + SHA256SUMS + SBOM + attestations | Signing cert (~$200–400/yr) or accept warning + document; add SHA256SUMS/SBOM to releases (cheap, CI-only) |
| Auto-update | fork-aware updater, needs first GitHub release | same model + attestation sigs | Run `windows-release.yml` once; optionally add Ed25519 release signing (`release-keygen` exists) |
| Onboarding | `welcome.rs` exists | dry-run demo (no key/model), permission walkthrough, "what leaves your computer" consent, Demo mode | Add a **demo mode** (scripted local actions, zero provider) — huge trust builder, cheap |
| Provider auth | 8 providers, CLI-login reuse | key paste → Keychain | Already strong; document per-provider quirks |
| Crash reporting | none | ? | Opt-in panic hook → local log + "send report" (privacy-first, no telemetry by default) |
| Benchmarks | suite-v4 snapshots, honest numbers | simulator + safety-scored shootout | Adopt #1 above; publish numbers in README (done) |
| Distribution | source + portable exe | DMG/MSI/AppImage + Homebrew pending | GitHub Releases first; winget/scoop manifest later |
| Pricing | free, BYOS | free, BYOK | Optional: hosted decider/relay API, premium support — don't gate core features |

## 5. Moat analysis

**Ownable:**
- **Deterministic routing corpus + bench harness** — reproducible p50/p95 numbers nobody else publishes; becomes the citation everyone uses ("X ms local, 0 calls").
- **BYOS breadth** — 8 providers vs freefall's API-keys-only and Skydive's OpenAI-only. Users with existing subscriptions pay $0.
- **Rust single-binary + CPU-only local stack** — freefall needs Python+Node-ish runtime weight; we install as one exe.
- **Safety-gated deterministic layer** — instant commands through the same consequential-action gate as model output (freefall does this too — it's table stakes, not a moat, but we match it).

**Not ownable:**
- Base model quality/latency (provider-bound), OS accessibility APIs (same for everyone), full-duplex audio models (hosted vendors own this near-term), brand/distribution (47k★ leader).

**Strategic read:** divezero's realistic niche is **"the private, BYOS, CPU-friendly agent"** — not the shiniest demo. The wedge: users who can't/won't send screen+voice to OpenAI, already pay for Codex/Claude subs, and want measured latency. Freefall owns polish; we own honesty + numbers + provider freedom.

## 6. Risks

- **Legal:** upstream BUADive is MIT → fork can relicense or stay MIT (recommended: stay MIT, preserves upstream merge-ability). Model licenses to verify per voice model (Moonshine MIT, Cohere Transcribe terms, Parakeet CC-BY-4.0 — attribution needed). StarDive is PolyForm NC — techniques only, no code. Jarvis AGPL — no code.
- **Provider ToS:** driving Codex/Claude *subscription* CLIs programmatically is gray-area for some vendors; BYOK API keys are clean. Document the distinction.
- **Technical:** 0.6B reflex ceiling (typed decider is the mitigation), Chromium UIA flakiness (partially mitigated by CV verification), provider session decay over long suites.
- **Market:** OpenAI Skydive native + Windows Copilot+ agentic + Apple Intelligence — platform gravity is real. Mitigation: own the BYOS/privacy/CPU niche before platforms commoditize it; the benchmark corpus is the credibility asset.

## 7. Recommended sequence

1. **Now:** simulator bench (#1) + semantic endpointing (#2) — credibility + voice-turn wins.
2. **Next:** typed decider for reflex tails (#3) — the biggest remaining local-coverage lever.
3. **Then:** productization cheap wins — demo mode, SHA256SUMS/SBOM, first GitHub release via workflow.
4. **Later:** Parakeet eval (#5), speaker verification (#6) if always-on listening is wanted; full-duplex only via hosted API.
