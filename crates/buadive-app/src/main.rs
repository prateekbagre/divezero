mod app_control;
mod dependencies;
mod updates;
mod package;
mod art;
mod confirm;
mod connect;
mod install;
mod companion;
mod instance;
mod mcp;
mod notch;
mod startup;
#[cfg(target_os = "linux")]
mod voice_route;

use anyhow::Result;
use buadive_agent::{
    run_dive_arena, run_sandbox_deterministic_tests, run_sandbox_window_process, run_test_case,
    AgentHarness, TestMode, ToolExecutor,
};
use buadive_core::{
    AppConfig, NetworkMonitor, ProviderKind, ReasoningEffort, SteerEvent, SteerSignal, SteeringHub,
    TraceStore,
};
use buadive_cursor::{AppCatalog, CursorAnimator};
use buadive_providers::{probe_all_providers, ProviderEngine};
use buadive_uia::{UiaEngine, UiaEventWatcher};
use buadive_voice::{TranscribeEngine, VoiceEngine};
use clap::{Parser, Subcommand};
use parking_lot::RwLock;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "buadive",
    version,
    about = "DiveZero: Ultra-fast pure-Rust computer-use agent"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Control the running companion from a Linux desktop shortcut
    #[cfg(target_os = "linux")]
    Control {
        #[arg(value_parser = ["toggle-mic", "lens", "stop"])]
        action: String,
    },
    /// Launch Dynamic Notch + Full Companion Observability App (default)
    Gui {
        /// Start silently in the system tray with Dynamic Notch active (used for login startup)
        #[arg(long)]
        background: bool,
    },
    /// Run a live desktop task and print the full observability trace + timings
    Run {
        goal: String,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Request Codex Fast mode for this run. May use more credits.
        #[arg(long)]
        fast: bool,
        /// Enable Dive 5 Real-time mode (0 ms cursor glide, steps-first streaming, Effort=Off if unset).
        #[arg(long)]
        realtime: bool,
        /// Enable the Ultra-Fast preset: local reflex first, no readiness probe, minimal requests.
        #[arg(long)]
        ultra_fast: bool,
        /// Enable Tier 0.5 Local Reflex (`Dive-Reflex-0.6B` CPU) before cloud LLM calls.
        #[arg(long)]
        local_reflex: bool,
        #[arg(long)]
        no_cursor: bool,
        /// Simulate a mid-flight 3-word voice steer after N milliseconds
        #[arg(long)]
        steer_after: Option<String>,
        #[arg(long, default_value_t = 1200)]
        steer_delay_ms: u64,
        #[arg(long)]
        trace_out: Option<String>,
        /// Also write the full RunTrace as pretty JSON to this path
        #[arg(long)]
        trace_out_json: Option<String>,
    },
    /// Run a live desktop task N times on one warm session and report latency percentiles
    Bench {
        goal: String,
        /// Number of measured trials
        #[arg(long, default_value_t = 5)]
        trials: usize,
        /// Unmeasured warm-up trials run first (provider session + prompt caches)
        #[arg(long, default_value_t = 1)]
        warmup: usize,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Request Codex Fast mode for this run. May use more credits.
        #[arg(long)]
        fast: bool,
        /// Enable Dive 5 Real-time mode (0 ms cursor glide, steps-first streaming, Effort=Off if unset).
        #[arg(long)]
        realtime: bool,
        /// Enable the Ultra-Fast preset: local reflex first, no readiness probe, minimal requests.
        #[arg(long)]
        ultra_fast: bool,
        /// Enable Tier 0.5 Local Reflex (`Dive-Reflex-0.6B` CPU) before cloud LLM calls.
        #[arg(long)]
        local_reflex: bool,
        #[arg(long)]
        no_cursor: bool,
        /// Pause between trials (ms) so the desktop settles
        #[arg(long, default_value_t = 500)]
        settle_ms: u64,
        /// Write per-trial metrics + aggregate stats as JSON to this path
        #[arg(long)]
        json_out: Option<String>,
    },
    /// Run a corpus of benchmark tasks (JSON file) on one warm session; reports per-task + suite percentiles
    BenchSuite {
        /// Path to the tasks JSON file
        #[arg(long, default_value = "benchmarks/tasks.json")]
        tasks: String,
        /// Number of measured trials per task
        #[arg(long, default_value_t = 5)]
        trials: usize,
        /// Unmeasured warm-up trials per task run first
        #[arg(long, default_value_t = 1)]
        warmup: usize,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Request Codex Fast mode for this run. May use more credits.
        #[arg(long)]
        fast: bool,
        /// Enable Dive 5 Real-time mode (0 ms cursor glide, steps-first streaming, Effort=Off if unset).
        #[arg(long)]
        realtime: bool,
        /// Enable the Ultra-Fast preset: local reflex first, no readiness probe, minimal requests.
        #[arg(long)]
        ultra_fast: bool,
        /// Enable Tier 0.5 Local Reflex (`Dive-Reflex-0.6B` CPU) before cloud LLM calls.
        #[arg(long)]
        local_reflex: bool,
        #[arg(long)]
        no_cursor: bool,
        /// Pause between trials (ms) so the desktop settles
        #[arg(long, default_value_t = 500)]
        settle_ms: u64,
        /// Write full per-task results as JSON to this path
        #[arg(long)]
        json_out: Option<String>,
        /// Write a markdown summary table to this path
        #[arg(long)]
        md_out: Option<String>,
    },
    /// Inspect foreground window accessibility DOM + estimated token count
    UiaDump {
        #[arg(long, default_value_t = 60)]
        max_nodes: usize,
    },
    /// Probe all BYOS subscription CLIs and models
    Providers {
        #[arg(long)]
        discover: bool,
    },
    /// Verify local streaming STT (transcribe.cpp + Moonshine Medium / Nemotron GGUF, optional --wav real speech test)
    TestStt {
        #[arg(long)]
        wav: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Benchmark local sub-1B CPU reflex model (`Dive-Reflex-0.6B`) against the live foreground window
    TestReflex {
        goal: String,
        /// Simulate mid-sentence partial speech instead of a final utterance
        #[arg(long)]
        partial: bool,
    },
    /// Install or benchmark local offline `OneJev-0.8B` multimodal judge (voice aside/nav + visual verification)
    TestOnejev {
        #[arg(default_value = "open youtube and search mrbeast")]
        goal: String,
        /// Download & SHA-256 verify the pinned 751 MB OneJev-0.8B pack if not already installed
        #[arg(long)]
        install: bool,
        /// Run a live 640x360 screenshot verification (`done` / `loading` / `blocker`) in addition to text tests
        #[arg(long)]
        vision: bool,
    },
    /// Probe the default microphone + 16 kHz resampler + VAD levels
    TestMic {
        #[arg(long, default_value_t = 1500)]
        ms: u64,
    },
    /// Run built-in Sandbox & Live Computer benchmark suite
    TestSuite {
        #[arg(long, default_value = "sandbox")]
        mode: String,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Request Codex Fast mode for this run. May use more credits.
        #[arg(long)]
        fast: bool,
    },
    /// Run deterministic Dive Arena replay benchmark suite and optional local Win32 sandbox fixture check
    #[cfg_attr(target_os = "linux", command(about = "Run deterministic Dive Arena replay benchmark suite and optional local desktop sandbox fixture check"))]
    Arena {
        #[arg(long, default_value_t = 15)]
        trials: usize,
        /// Also run the real out-of-process Win32 accessible sandbox fixture suite
        #[cfg_attr(target_os = "linux", arg(help = "Also run the real out-of-process accessible sandbox fixture suite"))]
        #[arg(long)]
        live: bool,
    },
    /// Probe internet reachability & latency to distinguish weak Wi-Fi from slow AI providers
    NetCheck,
    /// Internal: run the out-of-process UIA helper bound to a supervisor job
    UiaHelper,
    /// Internal: run the out-of-process accessible sandbox target window
    SandboxWindow {
        #[arg(long)]
        state_file: String,
    },
    /// Run built-in MCP server (stdio by default, or `--http 127.0.0.1:8787` Streamable HTTP)
    Mcp {
        /// Optional Streamable HTTP bind address (e.g. `127.0.0.1:8787`); omits for stdio
        #[arg(long, num_args = 0..=1, default_missing_value = "127.0.0.1:8787")]
        http: Option<String>,
    },
    /// Register DiveZero MCP server in Claude Code, Codex, Antigravity, Cursor, or OpenCode
    Connect {
        /// Target client: claude, codex, antigravity, cursor, opencode, or all
        #[arg(default_value = "all")]
        client: String,
        /// Print config updates without writing to disk
        #[arg(long)]
        dry_run: bool,
    },
    /// Generate an offline Ed25519 release signing keypair (keep the private key OFF GitHub!)
    ReleaseKeygen {
        /// Destination file for the PKCS#8 Ed25519 private key (outside the repo)
        #[arg(long)]
        out: String,
    },
    /// Sign a built Windows installer offline with your Ed25519 key to produce `DiveZero-Setup.exe.sig`
    SignRelease {
        /// Path to the offline PKCS#8 Ed25519 private key file
        #[arg(long)]
        key: String,
        /// Exact GitHub release tag (e.g. `v3.0.0`)
        #[arg(long)]
        tag: String,
        /// Path to the built installer (`target/release/DiveZero-Setup.exe`)
        #[arg(long)]
        file: String,
        /// Optional output path for the `.sig` file (defaults to `<file>.sig`)
        #[arg(long)]
        out: Option<String>,
    },
    /// Render the Rune UI headlessly to a PNG screenshot for visual inspection
    Snap {
        #[arg(long, default_value = "buadive-ui.png")]
        out: String,
        #[arg(long, default_value = "timeline")]
        tab: String,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,winit=warn,eframe=warn,egui_glow=warn".into()),
        )
        .init();

    // Ensure DPI awareness on Windows so UIA rects, BitBlt screenshots, and cursor overlay align 1:1!
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    let cli = Cli::parse();
    #[cfg(windows)]
    if cli.command.is_none() {
        let path = std::env::current_exe()?;
        if package::is_setup(&path) {
            let result = package::setup(&path, true);
            if let Err(e) = &result { package::report_error(e); }
            return result;
        }
    }
    #[cfg(windows)]
    if matches!(&cli.command, None | Some(Commands::Gui { .. })) {
        // Explorer creates a private console for console-subsystem executables.
        // Keep CLI output and any terminal the user actually launched from.
        use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        unsafe {
            if GetConsoleProcessList(&mut [0; 2]) == 1 { let _ = FreeConsole(); }
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match cli.command.unwrap_or(Commands::Gui { background: false }) {
        #[cfg(target_os = "linux")]
        Commands::Control { action } => notch::control(&action),
        Commands::Gui { background } => run_gui(rt, background),
        Commands::Run {
            goal,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            steer_after,
            steer_delay_ms,
            trace_out,
            trace_out_json,
        } => run_desktop_task(&rt, run_cli_task(
            goal,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            steer_after,
            steer_delay_ms,
            trace_out,
            trace_out_json,
        )),
        Commands::Bench {
            goal,
            trials,
            warmup,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            settle_ms,
            json_out,
        } => run_desktop_task(&rt, run_bench(
            goal,
            trials,
            warmup,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            settle_ms,
            json_out,
        )),
        Commands::BenchSuite {
            tasks,
            trials,
            warmup,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            settle_ms,
            json_out,
            md_out,
        } => run_desktop_task(&rt, run_bench_suite(
            tasks,
            trials,
            warmup,
            provider,
            model,
            effort,
            fast,
            realtime,
            ultra_fast,
            local_reflex,
            no_cursor,
            settle_ms,
            json_out,
            md_out,
        )),
        Commands::UiaDump { max_nodes } => rt.block_on(run_uia_dump(max_nodes)),
        Commands::Providers { discover } => rt.block_on(run_providers_probe(discover)),
        Commands::TestStt { wav, model } => run_test_stt(wav, model),
        Commands::TestReflex { goal, partial } => rt.block_on(run_test_reflex(goal, partial)),
        Commands::TestOnejev { goal, install, vision } => {
            rt.block_on(run_test_onejev(goal, install, vision))
        }
        Commands::TestMic { ms } => {
            println!("{}", buadive_voice::probe_microphone(ms)?);
            Ok(())
        }
        Commands::TestSuite {
            mode,
            provider,
            model,
            effort,
            fast,
        } => run_desktop_task(&rt, run_test_suite(
            mode,
            provider,
            model,
            effort,
            fast,
        )),
        Commands::Arena { trials, live } => {
            let report = run_dive_arena(trials);
            println!("{}", report.to_markdown());
            anyhow::ensure!(report.all_gates_passed, "One or more Dive Arena gates failed");
            if live {
                println!("\n## Dive Arena Live {} Sandbox Fixtures\n", if cfg!(target_os = "linux") { "Desktop" } else { "Win32" });
                let uia = UiaEngine::start()?;
                let apps = AppCatalog::new_indexed();
                let exec = ToolExecutor::new(uia, None, apps);
                let harness = AgentHarness::new(
                    ProviderEngine::new(),
                    exec,
                    TraceStore::new(),
                    SteeringHub::new(),
                );
                let cfg = AppConfig::load();
                let results = rt.block_on(run_sandbox_deterministic_tests(&harness, &cfg));
                let mut all_ok = true;
                for r in &results {
                    println!(
                        "- **[{}]** {} ({}ms) — {}",
                        if r.passed { "PASS" } else { "FAIL" },
                        r.name,
                        r.duration_ms,
                        r.details
                    );
                    if !r.passed {
                        all_ok = false;
                    }
                }
                anyhow::ensure!(
                    all_ok,
                    "One or more live {} sandbox fixture tests failed",
                    if cfg!(target_os = "linux") { "desktop" } else { "Win32" }
                );
            }
            Ok(())
        }
        Commands::NetCheck => rt.block_on(async {
            let mon = NetworkMonitor::new();
            let snap = mon.probe(true).await;
            println!("Network status: {:?}", snap.status);
            if let Some(badge) = snap.notch_badge() {
                println!("Notch badge:    {}", badge);
            }
            if let Some(prompt) = snap.user_prompt() {
                println!("User prompt:    {}", prompt);
            }
            Ok(())
        }),
        Commands::UiaHelper => rt.block_on(buadive_uia::run_uia_helper_stdio()),
        Commands::SandboxWindow { state_file } => run_sandbox_window_process(Path::new(&state_file)),
        Commands::Mcp { http } => match http {
            Some(addr) => rt.block_on(mcp::run_http_server(&addr)),
            None => rt.block_on(mcp::run_stdio_server()),
        },
        Commands::Connect { client, dry_run } => connect::run_connect(&client, dry_run),
        Commands::ReleaseKeygen { out } => {
            let pub_hex = updates::generate_signing_keypair(Path::new(&out))?;
            println!("Saved offline Ed25519 private key to {out}");
            println!("Keep that private key OFF GitHub. Embed this public key in builds:");
            println!("BUADIVE_RELEASE_PUBKEY={pub_hex}");
            Ok(())
        }
        Commands::SignRelease { key, tag, file, out } => {
            let (sig_path, sha) = updates::sign_release_file(
                Path::new(&key),
                &tag,
                Path::new(&file),
                out.as_deref().map(Path::new),
            )?;
            println!("Signed {} (sha256: {}) -> {}", file, sha, sig_path.display());
            Ok(())
        }
        Commands::Snap { out, tab } => {
            if tab == "notch" { return notch::preview(&out); }
            if tab == "annotations" { return buadive_cursor::annotate::preview(&out); }
            let t = match tab.to_ascii_lowercase().as_str() {
                "models" => companion::ActiveTab::Models,
                "tests" => companion::ActiveTab::Tests,
                _ => companion::ActiveTab::Timeline,
            };
            companion::render_headless_snap(&out, t, &tab)?;
            println!("Rendered Rune UI snapshot to {}", out);
            Ok(())
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn run_desktop_task(rt: &tokio::runtime::Runtime, task: impl Future<Output = Result<()>>) -> Result<()> {
    rt.block_on(task)
}

/// The main thread draws the overlays, so it has to run its loop while the task works.
#[cfg(target_os = "macos")]
fn run_desktop_task(
    rt: &tokio::runtime::Runtime,
    task: impl Future<Output = Result<()>> + Send + 'static,
) -> Result<()> {
    use objc2_core_foundation::CFRunLoop;
    anyhow::ensure!(buadive_uia::ax::request_access(), "{}", buadive_uia::ax::ACCESS_HELP);
    if !buadive_cursor::screenshot::request_screen_recording() {
        tracing::warn!("Screen Recording is off, so screenshots will fail. Enable it in System Settings > Privacy & Security.");
    }
    let mtm = objc2::MainThreadMarker::new().expect("called from main");
    objc2_app_kit::NSApplication::sharedApplication(mtm)
        .setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Accessory);
    let task = rt.spawn(task);
    let waiter = rt.spawn(async move {
        let result = task.await;
        buadive_cursor::panel::on_main(|_| {
            if let Some(main) = CFRunLoop::main() { main.stop(); }
        });
        result
    });
    CFRunLoop::run();
    rt.block_on(waiter)??
}

fn run_gui(rt: tokio::runtime::Runtime, start_in_background: bool) -> Result<()> {
    let Some(instance) = instance::claim(&AppConfig::config_path()).map(Arc::new) else {
        return Ok(());
    };
    updates::cleanup_stale();
    // Both calls show the system prompt once. The timeline reports a missing permission.
    #[cfg(target_os = "macos")]
    {
        buadive_uia::ax::request_access();
        buadive_cursor::screenshot::request_screen_recording();
    }
    let cfg = Arc::new(RwLock::new(AppConfig::load()));
    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let uia = UiaEngine::start()?;
    let apps = AppCatalog::new_indexed();
    let cursor = CursorAnimator::start(hub.clone(), cfg.read().human_override_enabled).ok();
    let providers = ProviderEngine::new();
    providers.set_startup_notify(|| notch::wake());
    let watcher = UiaEventWatcher::start(
        uia.clone(),
        hub.clone(),
        cfg.read().dom_debounce_ms,
        rt.handle().clone(),
    )
    .ok();
    let mut executor = ToolExecutor::new(uia.clone(), cursor, apps.clone());
    if let Some(ref w) = watcher {
        executor = executor.with_uia_signal(w.change_signal());
    }
    let voice_hub = hub.clone();
    #[cfg(target_os = "linux")]
    let voice_hub = voice_hub
        .with_short_pause(buadive_agent::controller::short_navigation_request)
        .with_early_navigation(buadive_agent::controller::early_navigation_request);
    #[cfg(not(target_os = "linux"))]
    let voice_hub = voice_hub
        .with_short_pause(buadive_agent::controller::short_navigation_request);
    let voice = VoiceEngine::start(cfg.read().voice.clone(), voice_hub);
    let confirm_cfg = Arc::clone(&cfg);
    let confirm_voice = voice.clone();
    let confirm_hub = hub.clone();
    let mut harness = AgentHarness::new(providers.clone(), executor, traces, hub.clone())
        .with_confirm_handler(move |action, target, detail| {
            // Respect live config toggle even if flipped mid-run via "Bypass all"
            if !confirm_cfg.read().confirm_dialog_enabled {
                return true;
            }
            match confirm::request_human_confirmation_live(
                &confirm::ConfirmRequest {
                    action: action.to_string(),
                    target: target.to_string(),
                    detail: detail.to_string(),
                },
                Some(confirm_voice.clone()),
                Some(confirm_hub.clone()),
            ) {
                confirm::ConfirmOutcome::Approved => true,
                confirm::ConfirmOutcome::BypassAll => {
                    let mut c = confirm_cfg.write();
                    c.confirm_dialog_enabled = false;
                    let _ = c.save();
                    true
                }
                confirm::ConfirmOutcome::Denied => false,
            }
        });
    if let Some(ref w) = watcher {
        harness = harness.with_dom_watch_flag(w.active_flag());
        let _guard = rt.enter();
        harness.observer.spawn_event_refresher(uia.clone(), w.change_signal());
    }
    let installed_names: Vec<String> = apps
        .search(None, 200)
        .into_iter()
        .map(|a| a.name)
        .collect();
    voice.corrector().set_installed_apps(installed_names);
    let speech_corrector = voice.corrector().clone();
    harness = harness.with_context_sync(move |title, labels| {
        speech_corrector.set_visible_labels(title, labels);
    });

    // Pre-warm active ACP provider + standby configured session in background for 0ms first-turn setup!
    let warm_cfg = cfg.read().clone();
    let reflex_warm = harness.local_reflex.clone();
    if warm_cfg.local_reflex_enabled && buadive_providers::discover_local_reflex().is_ready() {
        rt.spawn(async move {
            if let Err(e) = reflex_warm.warm_up().await {
                tracing::debug!("Local Reflex background warm-up skipped: {e:#}");
            } else {
                tracing::info!("Local Reflex (Dive-Reflex-0.6B) warm and KV-pinned");
            }
        });
    }
    let providers_warm = providers
        .for_account(warm_cfg.account_id(&warm_cfg.provider))
        .with_cli_isolation(warm_cfg.cli_isolation_enabled());
    rt.spawn(async move {
        let prompt = buadive_agent::harness::standby_system_prompt(&warm_cfg);
        if let Err(e) = providers_warm
            .warm_up_session(
                warm_cfg.provider.clone(),
                &warm_cfg.model,
                warm_cfg.reasoning_effort,
                &prompt,
            )
            .await
        {
            tracing::warn!("Background warm-up for {:?} skipped: {e:#}", warm_cfg.provider);
        } else {
            tracing::info!(
                "Persistent warm session ready for {:?} ({})",
                warm_cfg.provider,
                warm_cfg.model
            );
        }
    });

    // Quiet background network health probe (every 30s when enabled) so weak/offline internet
    // surfaces proactively in Dynamic Notch and Companion App and clears automatically on recovery.
    let net_harness = harness.clone();
    let net_cfg = Arc::clone(&cfg);
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut last_badge: Option<String> = None;
        loop {
            let mut interval = 30;
            let snapshot_cfg = net_cfg.read().clone();
            if snapshot_cfg.network_health_monitoring {
                let snap = net_harness.refresh_network_status(&snapshot_cfg, false).await;
                if snap.is_offline() { interval = 5; }
                let badge = snap.notch_badge();
                if badge != last_badge {
                    last_badge = badge;
                    notch::wake();
                }
            }
            tokio::time::sleep(Duration::from_secs(interval)).await;
        }
    });

    // Spoken replies (TTS): the Speaker shares the mic pipeline's feedback
    // guard, so its echo window suppresses self-triggering ASR and the
    // existing barge-in hook (first voiced mic frame) flushes audio.
    let speaker = buadive_voice::default_engine().and_then(|engine| {
        buadive_voice::PcmPlayer::open().map(|player| {
            buadive_voice::Speaker::new(voice.speech_guard().clone(), engine, player)
        })
    });
    if let Some(sp) = speaker.clone() {
        let speak_harness = harness.clone();
        rt.spawn(async move {
            let mut last_at: Option<std::time::Instant> = None;
            loop {
                tokio::time::sleep(Duration::from_millis(120)).await;
                if sp.guard().mode() == buadive_core::VoiceFeedbackMode::Silent {
                    continue;
                }
                let live = speak_harness.status();
                let at = live.output_updated_at;
                let text = live.output_text.trim();
                if !text.is_empty() && !live.output_quiet && at.is_some() && at != last_at {
                    last_at = at;
                    let text = text.to_string();
                    sp.speak(&text);
                }
            }
        });
    }

    // One receiver owns both dispatch and steering. Always stay in ONE single continuous session
    // across mute/unmute, Stop/Cancel, >90s idle gaps, or model switches so context is NEVER lost
    // and Recent never splits one session into multiple chats (unless user clicks "New").
    let mut events = hub.subscribe();
    // Speech Stop must release held keys/buttons even if the task is waiting
    // inside a tool and its event receiver is temporarily busy.
    #[cfg(target_os = "linux")]
    {
        let mut stops = hub.subscribe();
        let stop_hub = hub.clone();
        rt.spawn(async move {
            loop {
                match stops.recv().await {
                    Ok(ev) if ev.signal == SteerSignal::Stop && stop_hub.is_cancelled() => {
                        let _ = buadive_cursor::emergency_release_all_inputs();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
    }
    let runner = harness.clone();
    let settings = Arc::clone(&cfg);
    let new_session_signal = Arc::new(AtomicBool::new(false));
    let new_session_bg = Arc::clone(&new_session_signal);
    rt.spawn(async move {
        let mut active_session: Option<buadive_agent::AgentRunOutcome> = None;
        loop {
            let ev = match events.recv().await {
                #[cfg(target_os = "linux")]
                Ok(ev) if ev.queued_epoch.is_some_and(|epoch| epoch != runner.hub.cancel_epoch()) => continue,
                Ok(ev) if ev.signal == SteerSignal::PrepareSession => {
                    if !runner.status().running {
                        let prep_runner = runner.clone();
                        let prep_cfg = settings.read().clone();
                        tokio::spawn(async move {
                            prep_runner.prepare_for_activation(&prep_cfg).await;
                        });
                    }
                    continue;
                }
                Ok(ev) if ev.signal == SteerSignal::UtteranceEnd || !ev.text_changed => continue,
                Ok(ev) if ev.is_user_intent() => ev,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                _ => continue,
            };
            if runner.status().running { continue; }
            #[cfg(target_os = "linux")]
            {
                let enabled = settings.read().jev_voice_filter;
                if voice_route::skip(&ev, &runner.hub, enabled, buadive_providers::jev::is_aside(&ev.text)).await {
                    continue;
                }
            }
            if new_session_bg.swap(false, std::sync::atomic::Ordering::SeqCst) {
                active_session = None;
            }
            notch::wake();
            let config = settings.read().clone();
            match runner.run_with_events(ev, config, None, active_session.as_ref(), &mut events).await {
                Ok(outcome) => {
                    active_session = Some(outcome);
                    notch::wake();
                }
                Err(e) => {
                    runner.set_status_text(format!("Error: {e:#}"));
                    notch::wake();
                }
            }
        }
    });

    let open_companion = Arc::new(AtomicBool::new(false));
    let quit = Arc::new(AtomicBool::new(false));
    let notch_shared = Arc::new(notch::NotchShared {
        harness: harness.clone(),
        voice: voice.clone(),
        hub: hub.clone(),
        config: Arc::clone(&cfg),
        open_companion: Arc::clone(&open_companion),
        quit: Arc::clone(&quit),
    });
    app_control::spawn(&rt, &hub, voice.clone(), Arc::clone(&cfg), Arc::clone(&open_companion));
    notch::spawn_dynamic_notch(notch_shared)?;

    let harness_shutdown = harness.clone();
    let deps = Arc::new(companion::AppDeps {
        harness,
        voice: voice.clone(),
        hub,
        config: cfg,
        runtime: rt.handle().clone(),
        open_companion_signal: open_companion,
        quit_signal: quit,
        instance: Arc::clone(&instance),
        new_session_signal,
        start_in_background,
    });

    companion::run_rune_companion(deps);
    tracing::info!("Companion exited cleanly; running shutdown and pending update finish");

    notch::release_shortcut();
    instance.release();
    voice.shutdown();
    let _ = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            harness_shutdown.shutdown_local_reflex().await;
            buadive_providers::jev::shutdown_local().await;
            providers.shutdown_all().await;
        })
        .await
    });
    rt.shutdown_timeout(Duration::from_secs(1));
    let result = updates::finish();
    if let Err(e) = &result {
        tracing::error!("Update finish failed: {e:#}");
        package::report_error(e);
    }
    result
}

fn enable_codex_fast(cfg: &mut AppConfig) -> Result<()> {
    anyhow::ensure!(cfg.provider == ProviderKind::Codex, "--fast requires the Codex provider");
    cfg.codex_fast = true;
    Ok(())
}

async fn run_test_onejev(goal: String, do_install: bool, vision: bool) -> Result<()> {
    let mut status = buadive_providers::discover_onejev();
    println!("OneJev-0.8B status: {}", status.summary());
    if do_install && !status.is_installed() {
        println!(
            "Downloading pinned OneJev-0.8B pack ({} MB) with SHA-256 verification...",
            crate::install::onejev_download_mb()
        );
        let dir = crate::install::download_onejev(|p| {
            if p % 10 == 0 {
                println!("  OneJev-0.8B install: {p}%");
            }
        })
        .await?;
        println!("Installed OneJev-0.8B into {}", dir.display());
        status = buadive_providers::discover_onejev();
    }
    anyhow::ensure!(
        status.is_ready(),
        "OneJev-0.8B not ready: {} (run with --install or click Install OneJev-0.8B in Settings -> Model)",
        status.summary()
    );
    let t0 = std::time::Instant::now();
    let aside = buadive_providers::jev::is_aside(&goal).await;
    println!(
        "[Text Aside]  {} ms | \"{goal}\" -> is_aside={aside}",
        t0.elapsed().as_millis()
    );
    let t1 = std::time::Instant::now();
    let nav = buadive_providers::jev::navigation(&goal).await;
    println!(
        "[Text Nav]    {} ms | \"{goal}\" -> nav={nav:?}",
        t1.elapsed().as_millis()
    );
    if vision {
        let shot = buadive_cursor::screenshot::capture_screenshot(
            buadive_cursor::screenshot::ScreenResolution::P360,
            buadive_cursor::screenshot::ScreenshotScope::Window,
            &[],
        )?;
        let res = buadive_providers::onejev::shared_onejev()
            .verify_visual_outcome(&goal, "captured live window", &shot.base64_data)
            .await?;
        println!(
            "[Vision P360] {} ms | done={:.2} loading={:.2} blocker={} (conf={:.2})",
            res.elapsed_ms, res.done_prob, res.loading_prob, res.blocker, res.blocker_confidence
        );
    }
    buadive_providers::jev::shutdown_local().await;
    Ok(())
}

async fn run_test_reflex(goal: String, partial: bool) -> Result<()> {
    let status = buadive_providers::discover_local_reflex();
    println!("Local Reflex status: {}", status.summary());
    anyhow::ensure!(
        status.is_ready(),
        "Local Reflex not ready: {}",
        status.summary()
    );
    let uia = UiaEngine::start()?;
    let snap = uia.snapshot_foreground(60).await?;
    let dom = snap.to_compact_prompt(40);
    let client = buadive_providers::LocalReflexClient::new();
    // Warm call #1 (loads model + populates system KV cache)
    let r1 = client.infer(&goal, !partial, &[], &dom).await?;
    println!("[Cold/Load]  {} ms | {} -> {:?}", r1.elapsed_ms, r1.raw_ril, r1.decision);
    // Warm call #2 (measures true pinned-KV CPU turn latency!)
    let r2 = client.infer(&goal, !partial, &[], &dom).await?;
    println!("[Warm CPU]   {} ms | {} -> {:?}", r2.elapsed_ms, r2.raw_ril, r2.decision);
    client.shutdown().await;
    // Unified vision runs on the process-global shared server — kill it explicitly on exit.
    buadive_providers::shared_onejev().shutdown().await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_cli_task(
    goal: String,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: bool,
    realtime: bool,
    ultra_fast: bool,
    local_reflex: bool,
    no_cursor: bool,
    steer_after: Option<String>,
    steer_delay_ms: u64,
    trace_out: Option<String>,
    trace_out_json: Option<String>,
) -> Result<()> {
    let mut cfg = AppConfig::load();
    apply_cli_run_overrides(
        &mut cfg, provider, model, effort, fast, realtime, ultra_fast, local_reflex, no_cursor,
    )?;

    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let ctx = build_desktop_context(&cfg, &hub, &traces)?;
    let providers = ctx.providers.clone();
    let harness = &ctx.harness;

    let mut events = hub.subscribe();
    let initial_event = if let Some(extra_steer) = steer_after {
        let hub_s = hub.clone();
        let initial_goal = goal.clone();
        let session = 1u64;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(steer_delay_ms)).await;
            let full = if extra_steer
                .trim()
                .to_ascii_lowercase()
                .starts_with(&initial_goal.trim().to_ascii_lowercase())
            {
                extra_steer.trim().to_string()
            } else {
                format!("{} {}", initial_goal.trim(), extra_steer.trim())
            };
            let words = full.split_whitespace().count();
            println!(">>> [SIMULATED 3-WORD MID-FLIGHT STEER @ {}ms]: \"{}\"", steer_delay_ms, full);
            hub_s.send(SteerEvent::voice_final(full, words).in_session(session).in_utterance(1));
        });
        let wc = goal.split_whitespace().count();
        SteerEvent::voice_partial(&goal, &goal, wc).in_session(1).in_utterance(1)
    } else {
        let wc = goal.split_whitespace().count();
        SteerEvent::text_final(&goal, wc)
    };

    println!(
        "=== DiveZero Run ===\nProvider: {} | Model: {} ({})\nGoal: {}\n",
        cfg.provider.display_name(),
        cfg.model,
        cfg.reasoning_effort.label(),
        goal
    );

    let outcome = harness
        .run_with_events(initial_event, cfg, None, None, &mut events)
        .await?;
    drop(ctx.watcher);

    if let Some(run) = traces.get_run(&outcome.run_id) {
        let md = run.to_markdown();
        println!("{}", md);
        if let Some(path) = trace_out {
            std::fs::write(&path, &md)?;
            println!("Saved trace to {}", path);
        }
        if let Some(path) = trace_out_json {
            std::fs::write(&path, run.to_json_pretty())?;
            println!("Saved JSON trace to {}", path);
        }
    }

    // The reflex registry is per-process: exiting here would kill any running
    // reflex loop. Stay alive until Ctrl+C so `run "play dino"` actually plays.
    if !buadive_agent::reflex::list_local().is_empty() {
        println!("Reflex loop active — playing autonomously. Press Ctrl+C to stop.");
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    providers.shutdown_all().await;
    // The shared local vision/reflex llama-server lives in a 'static and survives runtime
    // teardown — shut it down explicitly so CLI runs don't orphan the process.
    harness.local_reflex.shutdown().await;
    buadive_providers::shared_onejev().shutdown().await;
    anyhow::ensure!(outcome.success, "{}", outcome.summary);
    Ok(())
}

fn apply_cli_run_overrides(
    cfg: &mut AppConfig,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: bool,
    realtime: bool,
    ultra_fast: bool,
    local_reflex: bool,
    no_cursor: bool,
) -> Result<()> {
    if let Some(p) = provider.and_then(|s| ProviderKind::from_id(&s)) {
        cfg.provider = p;
    }
    if fast {
        enable_codex_fast(cfg)?;
    }
    if ultra_fast {
        cfg.set_ultra_fast_mode(true);
    }
    if realtime {
        cfg.realtime_mode = true;
        cfg.cursor_glide_ms = 0;
        if effort.is_none() {
            cfg.reasoning_effort = ReasoningEffort::None;
        }
    }
    if local_reflex {
        cfg.local_reflex_enabled = true;
    }
    if let Some(m) = model {
        cfg.model = m;
    }
    if let Some(e) = effort.and_then(|s| ReasoningEffort::from_str_loose(&s)) {
        cfg.reasoning_effort = e;
    }
    if no_cursor {
        cfg.animate_cursor = false;
    }
    Ok(())
}

struct DesktopRunContext {
    providers: ProviderEngine,
    harness: AgentHarness,
    watcher: Option<UiaEventWatcher>,
}

fn build_desktop_context(
    cfg: &AppConfig,
    hub: &SteeringHub,
    traces: &TraceStore,
) -> Result<DesktopRunContext> {
    let uia = UiaEngine::start()?;
    let apps = AppCatalog::new_indexed();
    let cursor = if cfg.animate_cursor {
        CursorAnimator::start(hub.clone(), cfg.human_override_enabled).ok()
    } else {
        None
    };
    // Match the GUI path: honor the configured provider account and CLI isolation so the
    // warm session below lands on the same credentials the harness will use.
    let providers = ProviderEngine::new()
        .for_account(cfg.account_id(&cfg.provider))
        .with_cli_isolation(cfg.cli_isolation_enabled());
    // Pre-warm the provider CLI + standby session immediately so the readiness probe and the
    // first real turn reuse it instead of paying `agy acp` cold-start serially (~8s saved).
    {
        let warm = providers.clone();
        let warm_kind = cfg.provider.clone();
        let warm_model = cfg.model.clone();
        let warm_effort = cfg.reasoning_effort;
        let warm_prompt = buadive_agent::harness::standby_system_prompt(cfg);
        tokio::spawn(async move {
            if let Err(e) = warm
                .warm_up_session(warm_kind, &warm_model, warm_effort, &warm_prompt)
                .await
            {
                tracing::debug!("CLI background provider warm-up skipped: {e:#}");
            }
        });
    }
    let mut executor = ToolExecutor::new(uia.clone(), cursor, apps);
    let watcher = UiaEventWatcher::start(
        uia,
        hub.clone(),
        cfg.dom_debounce_ms,
        tokio::runtime::Handle::current(),
    )
    .ok();
    if let Some(ref w) = watcher {
        executor = executor.with_uia_signal(w.change_signal());
        w.set_task_active(true);
    }
    let harness = AgentHarness::new(providers.clone(), executor, traces.clone(), hub.clone());

    // Continuous background observation (GUI parity): keep the ring's read-only snapshot
    // fresh on UIA change events while a task is active — Notify/watch driven, 0% idle CPU.
    if let Some(ref w) = watcher {
        harness
            .observer
            .spawn_event_refresher(harness.executor.uia.clone(), w.change_signal());
    }

    // Warm the local reflex/vision server in the background so the first reflex-eligible turn
    // doesn't pay the llama-server spawn + GGUF load inside the critical path.
    if cfg.local_reflex_enabled && buadive_providers::discover_local_reflex().is_ready() {
        let reflex = harness.local_reflex.clone();
        tokio::spawn(async move {
            if let Err(e) = reflex.warm_up().await {
                tracing::debug!("CLI local reflex warm-up skipped: {e:#}");
            }
        });
    }
    Ok(DesktopRunContext {
        providers,
        harness,
        watcher,
    })
}

struct BenchTrial {
    success: bool,
    total_ms: Option<u64>,
    metrics: Option<buadive_core::RunMetrics>,
    summary: String,
}

fn bench_stat(label: &str, samples: &[u64]) -> String {
    match buadive_core::LatencyStats::from_samples(samples) {
        Some(s) => format!(
            "{:<20} n={:<3} min={:<6} p50={:<6} p95={:<6} max={}",
            label, s.count, s.min_ms, s.p50_ms, s.p95_ms, s.max_ms
        ),
        None => format!("{:<20} n=0", label),
    }
}

async fn run_bench(
    goal: String,
    trials: usize,
    warmup: usize,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: bool,
    realtime: bool,
    ultra_fast: bool,
    local_reflex: bool,
    no_cursor: bool,
    settle_ms: u64,
    json_out: Option<String>,
) -> Result<()> {
    anyhow::ensure!(trials > 0, "--trials must be greater than 0");
    let mut cfg = AppConfig::load();
    apply_cli_run_overrides(
        &mut cfg, provider, model, effort, fast, realtime, ultra_fast, local_reflex, no_cursor,
    )?;

    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let ctx = build_desktop_context(&cfg, &hub, &traces)?;
    let mut events = hub.subscribe();

    println!(
        "=== DiveZero Bench ===\nProvider: {} | Model: {} ({})\nGoal: {}\nTrials: {} measured + {} warm-up\n",
        cfg.provider.display_name(),
        cfg.model,
        cfg.reasoning_effort.label(),
        goal,
        trials,
        warmup
    );

    let results = bench_goal_trials(
        &ctx, &cfg, &traces, &mut events, &goal, trials, warmup, settle_ms,
    )
    .await;

    drop(ctx.watcher);
    ctx.providers.shutdown_all().await;
    ctx.harness.local_reflex.shutdown().await;
    buadive_providers::shared_onejev().shutdown().await;

    let succeeded = results.iter().filter(|r| r.success).count();
    println!(
        "\n=== Results: {}/{} succeeded ===",
        succeeded,
        results.len()
    );

    let totals: Vec<u64> = results.iter().filter_map(|r| r.total_ms).collect();
    println!("{}", bench_stat("total_ms", &totals));
    let metric_rows: &[(&str, fn(&buadive_core::RunMetrics) -> Option<u64>)] = &[
        ("readiness_ms", |m| m.readiness_ms),
        ("first_output_ms", |m| m.first_output_ms),
        ("first_dispatch_ms", |m| m.first_dispatch_ms),
        ("first_effect_ms", |m| m.first_effect_ms),
        ("execution_ms", |m| m.execution_ms),
        ("verification_ms", |m| m.verification_ms),
        ("cancel_ack_ms", |m| m.cancel_ack_ms),
    ];
    for (label, get) in metric_rows {
        let samples: Vec<u64> = results
            .iter()
            .filter_map(|r| r.metrics.as_ref().and_then(|m| get(m)))
            .collect();
        println!("{}", bench_stat(label, &samples));
    }
    let calls: Vec<u64> = results
        .iter()
        .filter_map(|r| r.metrics.as_ref().map(|m| m.model_calls as u64))
        .collect();
    if !calls.is_empty() {
        let avg = calls.iter().sum::<u64>() / calls.len() as u64;
        println!("{:<20} avg={}", "model_calls", avg);
    }

    if let Some(path) = json_out {
        let payload = serde_json::json!({
            "goal": goal,
            "provider": cfg.provider.display_name(),
            "model": cfg.model,
            "reasoning_effort": cfg.reasoning_effort.label(),
            "trials": results.len(),
            "succeeded": succeeded,
            "runs": results.iter().map(|r| serde_json::json!({
                "success": r.success,
                "total_ms": r.total_ms,
                "summary": r.summary,
                "metrics": r.metrics,
            })).collect::<Vec<_>>(),
        });
        std::fs::write(&path, serde_json::to_string_pretty(&payload)?)?;
        println!("Saved bench JSON to {}", path);
    }
    Ok(())
}

/// Runs `warmup + trials` iterations of one goal on the shared warm context and returns the
/// measured trials. Used by both `bench` (single goal) and `bench-suite` (task corpus).
async fn bench_goal_trials(
    ctx: &DesktopRunContext,
    cfg: &AppConfig,
    traces: &TraceStore,
    events: &mut tokio::sync::broadcast::Receiver<SteerEvent>,
    goal: &str,
    trials: usize,
    warmup: usize,
    settle_ms: u64,
) -> Vec<BenchTrial> {
    let word_count = goal.split_whitespace().count();
    let total_runs = warmup + trials;
    let mut results = Vec::new();
    for i in 0..total_runs {
        let measured = i >= warmup;
        let tag = if measured { "measured" } else { "warm-up " };
        println!("--- Trial {}/{} [{}] ---", i + 1, total_runs, tag);
        let event = SteerEvent::text_final(goal, word_count);
        let trial = match ctx
            .harness
            .run_with_events(event, cfg.clone(), None, None, events)
            .await
        {
            Ok(outcome) => {
                let run = traces.get_run(&outcome.run_id);
                BenchTrial {
                    success: outcome.success,
                    total_ms: run.as_ref().and_then(|r| r.total_ms),
                    metrics: run.map(|r| r.metrics),
                    summary: outcome.summary,
                }
            }
            Err(e) => BenchTrial {
                success: false,
                total_ms: None,
                metrics: None,
                summary: format!("{e:#}"),
            },
        };
        let status = if trial.success { "OK" } else { "FAIL" };
        println!(
            "    -> {} | total={}ms | {}",
            status,
            trial.total_ms.unwrap_or(0),
            trial.summary.lines().next().unwrap_or("")
        );
        if measured {
            results.push(trial);
        }
        if i + 1 < total_runs && settle_ms > 0 {
            tokio::time::sleep(Duration::from_millis(settle_ms)).await;
        }
    }
    results
}

#[derive(Debug, serde::Deserialize)]
struct BenchTaskFile {
    #[allow(dead_code)]
    #[serde(default)]
    version: u32,
    tasks: Vec<BenchTask>,
}

#[derive(Debug, serde::Deserialize)]
struct BenchTask {
    name: String,
    goal: String,
    #[serde(default)]
    tier: String,
    /// "local" marks tasks the sub-1B reflex stack should serve without a cloud call.
    #[serde(default)]
    expect: String,
}

struct BenchTaskResult {
    task: BenchTask,
    trials: Vec<BenchTrial>,
}

fn bench_task_stats(trials: &[BenchTrial]) -> serde_json::Value {
    let totals: Vec<u64> = trials.iter().filter_map(|t| t.total_ms).collect();
    let first_effect: Vec<u64> = trials
        .iter()
        .filter_map(|t| t.metrics.as_ref().and_then(|m| m.first_effect_ms))
        .collect();
    let calls: Vec<u64> = trials
        .iter()
        .filter_map(|t| t.metrics.as_ref().map(|m| m.model_calls as u64))
        .collect();
    let reflex_attempts: u64 = trials
        .iter()
        .filter_map(|t| t.metrics.as_ref().map(|m| m.local_reflex_attempts as u64))
        .sum();
    let reflex_served: u64 = trials
        .iter()
        .filter_map(|t| t.metrics.as_ref().map(|m| m.local_reflex_served as u64))
        .sum();
    let stat = |samples: &[u64]| match buadive_core::LatencyStats::from_samples(samples) {
        Some(s) => serde_json::json!({
            "n": s.count, "min_ms": s.min_ms, "p50_ms": s.p50_ms,
            "p95_ms": s.p95_ms, "max_ms": s.max_ms,
        }),
        None => serde_json::json!({ "n": 0 }),
    };
    serde_json::json!({
        "total_ms": stat(&totals),
        "first_effect_ms": stat(&first_effect),
        "model_calls_avg": if calls.is_empty() { serde_json::Value::Null } else {
            serde_json::json!(calls.iter().sum::<u64>() as f64 / calls.len() as f64)
        },
        "local_reflex_attempts": reflex_attempts,
        "local_reflex_served": reflex_served,
    })
}

async fn run_bench_suite(
    tasks_path: String,
    trials: usize,
    warmup: usize,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: bool,
    realtime: bool,
    ultra_fast: bool,
    local_reflex: bool,
    no_cursor: bool,
    settle_ms: u64,
    json_out: Option<String>,
    md_out: Option<String>,
) -> Result<()> {
    anyhow::ensure!(trials > 0, "--trials must be greater than 0");
    let raw = std::fs::read_to_string(&tasks_path)
        .map_err(|e| anyhow::anyhow!("cannot read tasks file {tasks_path}: {e}"))?;
    let file: BenchTaskFile = serde_json::from_str(&raw)
        .map_err(|e| anyhow::anyhow!("invalid tasks file {tasks_path}: {e}"))?;
    anyhow::ensure!(!file.tasks.is_empty(), "tasks file has no tasks");

    let mut cfg = AppConfig::load();
    apply_cli_run_overrides(
        &mut cfg, provider, model, effort, fast, realtime, ultra_fast, local_reflex, no_cursor,
    )?;

    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let ctx = build_desktop_context(&cfg, &hub, &traces)?;
    let mut events = hub.subscribe();

    println!(
        "=== DiveZero Bench Suite ===\nProvider: {} | Model: {} ({})\nTasks: {} | Trials: {} measured + {} warm-up each\n",
        cfg.provider.display_name(),
        cfg.model,
        cfg.reasoning_effort.label(),
        file.tasks.len(),
        trials,
        warmup
    );

    let mut results: Vec<BenchTaskResult> = Vec::new();
    for task in &file.tasks {
        println!("\n### Task: {} ({}) goal=\"{}\"", task.name, task.tier, task.goal);
        let task_trials = bench_goal_trials(
            &ctx, &cfg, &traces, &mut events, &task.goal, trials, warmup, settle_ms,
        )
        .await;
        let succeeded = task_trials.iter().filter(|t| t.success).count();
        let totals: Vec<u64> = task_trials.iter().filter_map(|t| t.total_ms).collect();
        println!(
            "    => {}/{} ok | {}",
            succeeded,
            task_trials.len(),
            bench_stat("total_ms", &totals)
        );
        results.push(BenchTaskResult {
            task: BenchTask {
                name: task.name.clone(),
                goal: task.goal.clone(),
                tier: task.tier.clone(),
                expect: task.expect.clone(),
            },
            trials: task_trials,
        });
        if settle_ms > 0 {
            tokio::time::sleep(Duration::from_millis(settle_ms)).await;
        }
    }

    drop(ctx.watcher);
    ctx.providers.shutdown_all().await;
    ctx.harness.local_reflex.shutdown().await;
    buadive_providers::shared_onejev().shutdown().await;

    // Aggregate across the whole suite.
    let all_trials: Vec<&BenchTrial> = results.iter().flat_map(|r| r.trials.iter()).collect();
    let all_totals: Vec<u64> = all_trials.iter().filter_map(|t| t.total_ms).collect();
    let all_ok = all_trials.iter().filter(|t| t.success).count();
    println!("\n=== Suite Results: {}/{} trials succeeded ===", all_ok, all_trials.len());
    println!("{}", bench_stat("total_ms", &all_totals));

    if let Some(path) = &md_out {
        let mut md = String::from(
            "| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |\n\
             |---|---|---|---|---|---|---|---|---|\n",
        );
        for r in &results {
            let stats = bench_task_stats(&r.trials);
            let p50 = stats["total_ms"]["p50_ms"].as_u64().unwrap_or(0);
            let p95 = stats["total_ms"]["p95_ms"].as_u64().unwrap_or(0);
            let fe = stats["first_effect_ms"]["p50_ms"].as_u64().unwrap_or(0);
            let calls = stats["model_calls_avg"].as_f64().unwrap_or(0.0);
            let rs = stats["local_reflex_served"].as_u64().unwrap_or(0);
            let ra = stats["local_reflex_attempts"].as_u64().unwrap_or(0);
            let ok = r.trials.iter().filter(|t| t.success).count();
            md.push_str(&format!(
                "| {} | {} | {} | {}/{} | {}ms | {}ms | {}ms | {:.1} | {}/{} |\n",
                r.task.name, r.task.tier, r.task.expect, ok, r.trials.len(), p50, p95, fe, calls, rs, ra
            ));
        }
        std::fs::write(path, md)?;
        println!("Saved markdown report to {}", path);
    }

    if let Some(path) = json_out {
        let payload = serde_json::json!({
            "provider": cfg.provider.display_name(),
            "model": cfg.model,
            "reasoning_effort": cfg.reasoning_effort.label(),
            "tasks_file": tasks_path,
            "trials_per_task": trials,
            "warmup_per_task": warmup,
            "tasks": results.iter().map(|r| serde_json::json!({
                "name": r.task.name,
                "tier": r.task.tier,
                "expect": r.task.expect,
                "goal": r.task.goal,
                "succeeded": r.trials.iter().filter(|t| t.success).count(),
                "trials": r.trials.len(),
                "stats": bench_task_stats(&r.trials),
                "runs": r.trials.iter().map(|t| serde_json::json!({
                    "success": t.success,
                    "total_ms": t.total_ms,
                    "summary": t.summary,
                    "metrics": t.metrics,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        std::fs::write(&path, serde_json::to_string_pretty(&payload)?)?;
        println!("Saved suite JSON to {}", path);
    }
    Ok(())
}

async fn run_uia_dump(max_nodes: usize) -> Result<()> {
    let uia = UiaEngine::start()?;
    let snap = uia.snapshot_foreground(max_nodes).await?;
    let compact = snap.to_compact_prompt(max_nodes);
    let est_tokens = (compact.len() as f32 / 4.0).ceil() as usize;
    println!("{}", compact);
    println!(
        "--- Summary: {} chars (~{} tokens), {} nodes, captured in {}ms ---",
        compact.len(),
        est_tokens,
        snap.nodes.len(),
        snap.captured_ms
    );
    Ok(())
}

async fn run_providers_probe(discover: bool) -> Result<()> {
    println!("Probing BYOS subscription CLIs (live_discover={})...", discover);
    let list = probe_all_providers(discover, &[]).await;
    for p in list {
        println!(
            "- {:22} | installed={:<5} | signed_in={:?} | protocol={:<18} | models={:<2} ({}) | {}",
            p.label,
            p.installed,
            p.signed_in,
            p.protocol,
            p.models.len(),
            p.source,
            p.executable_path.as_deref().unwrap_or(&p.login_command)
        );
        if let Some(old) = p.needs_update() {
            println!("    {}", old.message(p.kind.short_name()));
        }
        if discover && p.installed {
            let preview: Vec<&str> = p.models.iter().take(6).map(|m| m.id.as_str()).collect();
            println!("    sample models: {}", preview.join(", "));
        }
    }
    Ok(())
}

fn run_test_stt(wav_path: Option<String>, model_override: Option<String>) -> Result<()> {
    let mut cfg = AppConfig::load();
    if let Some(m) = model_override {
        cfg.voice.stt_model_path = m;
    }
    println!("Loading transcribe.cpp: {}", cfg.voice.transcribe_dll_path);
    println!("Loading STT model:      {}", cfg.voice.stt_model_path);
    let started = std::time::Instant::now();
    let mut eng = TranscribeEngine::load_for_voice(&cfg.voice)?;
    println!(
        "Loaded {} (transcribe.cpp {}) in {}ms! ABI verified OK.",
        eng.model_label(),
        eng.version(),
        started.elapsed().as_millis()
    );

    if let Some(path) = wav_path {
        let (samples_16k, orig_rate, channels) = load_pcm16_wav_resampled(&path)?;
        println!(
            "Streaming WAV '{}' ({}Hz {}ch -> {} samples @ 16kHz, {:.2}s) in 32ms (512-sample) chunks...",
            path,
            orig_rate,
            channels,
            samples_16k.len(),
            samples_16k.len() as f32 / 16000.0
        );
        let mut steerer = buadive_voice::IncrementalWordSteerer::new(cfg.voice.steer_word_stride);
        let mut vad = buadive_voice::VadEngine::load_or_fallback(
            Path::new(&cfg.voice.vad_model_path),
            cfg.voice.vad_silence_ms,
            32,
        );
        println!("VAD engine: {}", vad.label());
        let mut stream_started = false;
        let mut pre_speech: std::collections::VecDeque<Vec<f32>> = std::collections::VecDeque::new();
        let t0 = std::time::Instant::now();
        let mut last = String::new();
        for (idx, chunk) in samples_16k.chunks(512).enumerate() {
            if chunk.len() < 512 {
                break;
            }
            let (voiced, _rms, prob, ended) = vad.process(chunk);
            if !stream_started {
                if voiced {
                    println!("  [@{:>4}ms audio] Silero VAD onset (prob={:.3})", (idx + 1) * 32, prob);
                    eng.begin_stream()?;
                    stream_started = true;
                    let mut lead = Vec::new();
                    while let Some(f) = pre_speech.pop_front() {
                        lead.extend_from_slice(&f);
                    }
                    if !lead.is_empty() {
                        let _ = eng.feed_voiced(&lead, true);
                    }
                } else {
                    if pre_speech.len() >= 12 {
                        pre_speech.pop_front();
                    }
                    pre_speech.push_back(chunk.to_vec());
                    continue;
                }
            }
            let text = eng.feed_voiced(chunk, voiced)?;
            if !text.is_empty() && text != last {
                let audio_ms = (idx + 1) * 32;
                println!("  [@{:>4}ms audio] partial: \"{}\"", audio_ms, text);
                while let buadive_voice::SteerDecision::EmitPartial {
                    full,
                    delta,
                    word_count,
                    is_initial,
                } = steerer.on_partial(&text, false)
                {
                    println!(
                        "  >>> [3-WORD STEER {} | {} words]: full=\"{}\" | new=\"{}\"",
                        if is_initial { "START" } else { "UPDATE" },
                        word_count,
                        full,
                        delta
                    );
                }
                last = text;
            }
            if ended {
                println!("  [@{:>4}ms audio] Silero VAD end-of-speech!", (idx + 1) * 32);
                break;
            }
        }
        let final_txt = if stream_started {
            eng.finalize()?
        } else {
            String::new()
        };
        let chosen = if final_txt.trim().is_empty() {
            last
        } else {
            final_txt
        };
        let dec = steerer.on_final(&chosen);
        println!(
            "Finalized in {}ms wall-clock | FINAL: \"{}\" | STEER: {:?}",
            t0.elapsed().as_millis(),
            chosen,
            dec
        );
        return Ok(());
    }

    eng.begin_stream()?;
    let silence = vec![0.0f32; 1600]; // 100ms @ 16kHz
    let t1 = std::time::Instant::now();
    let partial = eng.feed(&silence)?;
    let feed_ms = t1.elapsed().as_millis();
    let final_txt = eng.finalize()?;
    println!(
        "Streaming feed(100ms PCM) succeeded in {}ms | partial={:?} | final={:?}",
        feed_ms, partial, final_txt
    );
    Ok(())
}

/// Minimal RIFF/WAVE PCM16 loader piped through our exact `Resampler16k` (simulating 10ms WASAPI callbacks).
fn load_pcm16_wav_resampled(path: &str) -> Result<(Vec<f32>, u32, usize)> {
    let data = std::fs::read(path)?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        anyhow::bail!("not a valid RIFF/WAVE file: {}", path);
    }
    let mut pos = 12usize;
    let mut sample_rate = 16000u32;
    let mut channels = 1usize;
    let mut bits_per_sample = 16u16;
    let mut pcm_bytes: &[u8] = &[];
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into()?) as usize;
        pos += 8;
        if pos + size > data.len() {
            break;
        }
        if id == b"fmt " && size >= 16 {
            channels = u16::from_le_bytes(data[pos + 2..pos + 4].try_into()?) as usize;
            sample_rate = u32::from_le_bytes(data[pos + 4..pos + 8].try_into()?);
            bits_per_sample = u16::from_le_bytes(data[pos + 14..pos + 16].try_into()?);
        } else if id == b"data" {
            pcm_bytes = &data[pos..pos + size];
            break;
        }
        pos += size + (size % 2);
    }
    if bits_per_sample != 16 || pcm_bytes.is_empty() {
        anyhow::bail!("expected 16-bit PCM WAV (got {} bits)", bits_per_sample);
    }
    let floats: Vec<f32> = pcm_bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect();
    let mut resampler = buadive_voice::Resampler16k::new(sample_rate, channels);
    let callback_elems = ((sample_rate as usize / 100) * channels).max(channels);
    let mut out = Vec::new();
    for chunk in floats.chunks(callback_elems) {
        out.extend(resampler.push_interleaved(chunk));
    }
    Ok((out, sample_rate, channels))
}

async fn run_test_suite(
    mode: String,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: bool,
) -> Result<()> {
    let mut cfg = AppConfig::load();
    if let Some(p) = provider.and_then(|s| ProviderKind::from_id(&s)) {
        cfg.provider = p;
    }
    if fast {
        enable_codex_fast(&mut cfg)?;
    }
    if let Some(m) = model {
        cfg.model = m;
    }
    if let Some(e) = effort.and_then(|s| ReasoningEffort::from_str_loose(&s)) {
        cfg.reasoning_effort = e;
    }
    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let uia = UiaEngine::start()?;
    let apps = AppCatalog::new_indexed();
    let cursor = CursorAnimator::start(hub.clone(), false).ok();
    let providers = ProviderEngine::new();
    let executor = ToolExecutor::new(uia, cursor, apps);
    let harness = AgentHarness::new(providers.clone(), executor, traces, hub);

    let mut results = Vec::new();
    if matches!(mode.as_str(), "native" | "sandbox" | "all") {
        results.extend(run_sandbox_deterministic_tests(&harness, &cfg).await);
    }
    if mode == "sandbox" || mode == "all" {
        results.push(
            run_test_case(
                &harness,
                &cfg,
                "Sandbox Agent End-to-End",
                "In the DiveZero Sandbox Target window, type 'BUADive' into the edit box, click Submit Query, toggle Enable Turbo, and click Increment Counter, then call done.",
                TestMode::Sandbox,
            )
            .await,
        );
    }
    if mode == "live" || mode == "all" {
        results.push(
            run_test_case(
                &harness,
                &cfg,
                "Live Calculator 12 + 34",
                "Open Calculator and compute 12 + 34, then report the result.",
                TestMode::Live,
            )
            .await,
        );
    }

    println!("\n=== DiveZero Test Suite Report ({}) ===", cfg.model);
    let mut all_ok = true;
    for r in &results {
        if !r.passed {
            all_ok = false;
        }
        println!(
            "[{}] {} | {:?} | {} steps | {} ms | {}",
            if r.passed { "PASS" } else { "FAIL" },
            r.name,
            r.mode,
            r.steps,
            r.duration_ms,
            r.details
        );
    }
    providers.shutdown_all().await;
    if !all_ok {
        anyhow::bail!("One or more test suite cases failed");
    }
    Ok(())
}
