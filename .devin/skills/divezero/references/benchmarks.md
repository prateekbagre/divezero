# divezero benchmarking

Rule from AGENTS.md: **always measure before claiming speedups.** This file is the how.

## Commands

```bat
:: Single goal, with trace
buadive bench "<goal>" --provider codex --model gpt-5.6-luna --ultra-fast [--local-reflex]
buadive run "<goal>" --trace-out target/x.md

:: Full suite (the one that counts)
buadive bench-suite --tasks benchmarks/tasks.json --provider codex --model gpt-5.6-luna --ultra-fast --local-reflex --trials 3 --json-out target/x.json --md-out target/x.md
```

- Corpus: `benchmarks/tasks.json` — 11 tasks, each tagged `expect: local|cloud`. `benchmarks/tasks-cloud.json` is the cloud variant.
- Snapshots live in `benchmarks/results/` — compare new runs against the latest snapshot, don't eyeball single runs.
- `--trials 3` minimum; latency distributions are noisy on a desktop under load.

## Baseline (suite-v4, release build)

| Class | Latency | Model calls |
|---|---|---|
| Local tasks | 13–120 ms | 0 |
| Conversational | ~158 ms | 0 |
| Cloud tasks | ~2.4–3.2 s (Codex luna) | yes |

Codex `gpt-5.6-luna` is the reference provider (~2.4–3.2s cloud); helium measured ~4.4s — provider choice alone is a ~1.5x swing on cloud tasks, so always record which provider/model produced a number.

## Reading results

- Local tasks should stay at 0 model calls — a local task that suddenly calls the cloud is a reflex-guard regression, not a perf regression.
- `--trace-out target/x.md` gives per-step traces: use it to see *where* time went (which fast path fired, whether it fell through to cloud).
- Only release-build numbers count. `./build.bat` → `target/release/buadive.exe`.

## When adding a fast path

1. Add/extend a task in `benchmarks/tasks.json` that exercises the new path (tag `expect: local` if it should never hit cloud).
2. Run the suite before and after; snapshot the "before" run.
3. The win is real only if local-task latency drops or cloud-call count goes to 0 — without a benchmark delta, the change is unproven.
