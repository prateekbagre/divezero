use anyhow::{anyhow, Result};
use buadive_agent::{AgentHarness, harness::{Activity, LiveStatus}};
use buadive_core::{AppConfig, NotchMode, ReceiptDisplay, ReceiptOutcome, ReceiptRoute, SteeringHub, TurnReceipt};
use buadive_voice::VoiceEngine;
use fontdue::Font;
use buadive_cursor::typography::{inter, char_advance, draw_text};
use keyframe::ease;
use keyframe::functions::{EaseInOutCubic, EaseInOutQuart, EaseInOutQuad, EaseOutCubic};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Stroke, Transform,
};
#[cfg(windows)]
#[path = "notch/windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "notch/macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "notch/linux.rs"]
mod platform;

#[cfg(unix)]
pub use platform::attach;
#[cfg(target_os = "linux")]
pub use platform::control;
pub use platform::{rebind, registered, release_shortcut, wake};
use platform::{ensure_timer, escape_down, hide, present, run_notch_window, Window};

/// Sleek, compact MacBook-Pro–style Dynamic Notch dimensions (logical px, DPI-scaled cleanly).
const IDLE_W: i32 = 60;
const FLOATING_GAP: f32 = 10.0;
const IDLE_H: i32 = 30;
const COMPACT_W: i32 = 342;
const COMPACT_H: i32 = 36;
const COMPACT_OUT_PAD_TOP: f32 = 8.0;
const COMPACT_OUT_LINE_H: f32 = 16.0;
const COMPACT_OUT_PAD_BOT: f32 = 11.0;
const COMPACT_OUT_MAX_LINES: usize = 5;
const EXP_W: i32 = 492;
/// +20px over the original 114: the bottom strip is the action-receipt footer.
const EXP_BASE_H: i32 = 134;
const ROW1_Y0: f32 = 6.0;
const ROW1_H: f32 = 28.0;
const ROW_H: f32 = 24.0;
const EXPAND_PAD_TOP: f32 = 4.0;
const EXPAND_LINE_H: f32 = 15.5;
const EXPAND_PAD_BOT: f32 = 10.0;
const MAX_EXPAND_LINES: usize = 7;

/// Keep notch gently visible for 14s after BUADive finishes answering so the user can read Output!
const OUTPUT_HOLD_SECS: u64 = 14;

static LENS_REV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Whether the tray icon is up. Without it, a window hidden to the tray could not be reopened.
static TRAY_READY: AtomicBool = AtomicBool::new(false);

pub fn tray_ready() -> bool {
    TRAY_READY.load(Ordering::Acquire)
}

pub struct NotchShared {
    pub harness: AgentHarness,
    pub voice: VoiceEngine,
    pub hub: SteeringHub,
    pub config: Arc<RwLock<AppConfig>>,
    pub open_companion: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TrayCommand {
    Open,
    Quit,
}

impl TrayCommand {
    /// Menu item identifier. Windows reports 0 when the menu is dismissed.
    fn id(self) -> usize {
        match self {
            TrayCommand::Open => 1,
            TrayCommand::Quit => 2,
        }
    }

    fn from_id(id: usize) -> Option<Self> {
        [TrayCommand::Open, TrayCommand::Quit].into_iter().find(|c| c.id() == id)
    }

    /// Hands the request to the companion, which owns the app window and the exit path.
    fn signal(self, open_companion: &AtomicBool, quit: &AtomicBool) {
        match self {
            TrayCommand::Open => open_companion.store(true, Ordering::SeqCst),
            TrayCommand::Quit => quit.store(true, Ordering::SeqCst),
        }
    }
}

struct NotchRows<'a> {
    flash: Option<(&'a str, f32)>,
    activity: Activity,
    clock: &'a str,
    seconds: f32,
    speech: &'a str,
    partial: &'a str,
    thinking: &'a str,
    tools: &'a str,
    tool_history: &'a [String],
    output: &'a str,
    show_compact_output: bool,
    network_badge: Option<&'a str>,
    cli_startup: Option<&'a str>,
    speaking: bool,
    compact: bool,
    running: bool,
    listening: bool,
    typing_active: bool,
    draft: &'a str,
    /// Latest action receipt (in-flight or just finished) for the route chip/footer.
    receipt: Option<&'a TurnReceipt>,
    receipt_mode: ReceiptDisplay,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NotchHit {
    Idle,
    None,
    Stop,
    Mic,
    TypeBox,
    HideOutput,
    ToggleMode,
}

#[derive(Clone, Copy, Default)]
struct RowGeometry {
    row_y: [(f32, f32); 4],
    detail_y: (f32, f32),
    total_h: f32,
}

#[derive(Clone, Copy, Default)]
struct Spring {
    value: f32,
    velocity: f32,
}

impl Spring {
    // Exact critically damped solution. Retarget without resetting the current velocity.
    fn advance(&mut self, target: f32, dt: f32, reduced: bool) -> bool {
        let rate = std::f32::consts::TAU / 0.31;
        let decay = (-rate * dt).exp();
        let offset = self.value - target;
        let slope = self.velocity + rate * offset;
        self.value = target + (offset + slope * dt) * decay;
        self.velocity = (self.velocity - rate * slope * dt) * decay;
        if reduced || ((self.value - target).abs() < 0.0005 && self.velocity.abs() < 0.01) {
            self.value = target;
            self.velocity = 0.;
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Default)]
struct NotchMotion {
    open: Spring,
    detail: Spring,
    drawer: Spring,
    lift: Spring,
    pressed: bool,
}

impl NotchMotion {
    fn new(floating: bool) -> Self {
        let lift = Spring { value: if floating { 1. } else { 0. }, velocity: 0. };
        Self { lift, ..Self::default() }
    }

    fn advance(&mut self, expanded: bool, compact: bool, extra: f32, dt: f32, reduced: bool) -> bool {
        // A held idle notch grows by about 22 x 3 points, below the content reveal.
        // Release retargets these same springs so even a quick tap carries its velocity.
        let (open_target, detail_target) = match (expanded, compact, self.pressed) {
            (false, _, true) => (0.062, 0.033),
            (false, _, false) => (0., 0.),
            (true, true, true) => (1., 0.06),
            (true, true, false) => (1., 0.),
            (true, false, _) => (1., 1.),
        };
        let open = self.open.advance(open_target, dt, reduced);
        let detail = self.detail.advance(detail_target, dt, reduced);
        let drawer = self.drawer.advance(extra, dt, reduced);
        open && detail && drawer
    }

    // Detailed mode extends the compact shell. Both contributions decay on collapse.
    fn width(self) -> f32 {
        IDLE_W as f32 + (COMPACT_W - IDLE_W) as f32 * self.open.value
            + (EXP_W - COMPACT_W) as f32 * self.detail.value
    }

    fn height(self) -> f32 {
        IDLE_H as f32 + (COMPACT_H - IDLE_H) as f32 * self.open.value
            + (EXP_BASE_H - COMPACT_H) as f32 * self.detail.value + self.drawer.value
    }

    #[cfg(any(target_os = "macos", test))]
    fn moving(self) -> bool {
        self.open.velocity != 0. || self.detail.velocity != 0. || self.drawer.velocity != 0.
            || self.lift.velocity != 0.
    }
}

struct NotchWindowState {
    shared: Arc<NotchShared>,
    font_bold: Option<&'static Font>,
    font_reg: Option<&'static Font>,
    expanded: bool,
    motion: NotchMotion,
    press_origin: Option<NotchHit>,
    expanded_row: Option<usize>,
    hovered_row: Option<usize>,
    hovered_stop: bool,
    hovered_hide: bool,
    tracking_mouse: bool,
    dismissed_output_at: Option<Instant>,
    animation_origin: Instant,
    mic_until: Option<Instant>,
    last_tick: Instant,
    scale: f32,
    wave: [f32; 16],
    timer_running: bool,
    stop_flash_until: Option<Instant>,
    typing_active: bool,
    draft: String,
    /// Submitted goals, newest last (cap 50). Up/Down recalls them.
    history: Vec<String>,
    /// Steps back from newest while recalling; `None` = editing fresh input.
    history_pos: Option<usize>,
    text_session: u64,
    /// When the reply last written on the screen was published.
    #[cfg(unix)]
    caption: Option<Instant>,
    /// How much of an unfinished answer has been sent to the screen.
    #[cfg(unix)]
    drafted: usize,
}

static NOTCH_STATE: OnceLock<Arc<parking_lot::Mutex<Option<NotchWindowState>>>> = OnceLock::new();

fn state_slot() -> &'static Arc<parking_lot::Mutex<Option<NotchWindowState>>> {
    NOTCH_STATE.get_or_init(|| Arc::new(parking_lot::Mutex::new(None)))
}

fn bua_logo_pixmap() -> &'static Pixmap {
    static LOGO: OnceLock<Pixmap> = OnceLock::new();
    LOGO.get_or_init(|| {
        let raw = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rgba"));
        let mut pix = Pixmap::new(256, 256).expect("256x256 logo pixmap");
        let dst = pix.data_mut();
        // Convert straight RGBA (from build.rs) -> premultiplied RGBA (required by tiny_skia!)
        for (s, d) in raw.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
            d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
            d[3] = s[3];
        }
        pix
    })
}

/// Spawns the native MacBook Pro–style Dynamic Notch overlay on a dedicated UI thread.
/// Uses zero idle CPU/GPU when collapsed and idle.
pub fn spawn_dynamic_notch(shared: Arc<NotchShared>) -> Result<()> {
    *state_slot().lock() = Some(NotchWindowState {
        shared: Arc::clone(&shared),
        font_bold: inter(true),
        font_reg: inter(false),
        expanded: false,
        motion: NotchMotion::new(shared.config.read().floating_notch),
        press_origin: None,
        expanded_row: None,
        hovered_row: None,
        hovered_stop: false,
        hovered_hide: false,
        tracking_mouse: false,
        dismissed_output_at: None,
        animation_origin: Instant::now(),
        mic_until: None,
        last_tick: Instant::now(),
        scale: 1.0,
        wave: [0.0; 16],
        timer_running: false,
        stop_flash_until: None,
        typing_active: false,
        draft: String::new(),
        history: Vec::new(),
        history_pos: None,
        text_session: buadive_voice::next_session(),
        #[cfg(unix)]
        caption: None,
        #[cfg(unix)]
        drafted: 0,
    });

    std::thread::Builder::new()
        .name("buadive-dynamic-notch".into())
        .spawn(move || {
            if let Err(e) = run_notch_window(shared) {
                tracing::warn!("Dynamic Notch thread exited: {e:#}");
            }
        })?;
    Ok(())
}

fn start_animation(hwnd: Window, st: &mut NotchWindowState) {
    if !st.timer_running {
        st.last_tick = Instant::now();
        ensure_timer(hwnd, st, true);
    }
}

fn toggle_mic(hwnd: Window) {
    if let Some(st) = state_slot().lock().as_mut() {
        let on = st.shared.voice.toggle_listening();
        st.mic_until = Some(Instant::now() + Duration::from_millis(1400));
        if on {
            // DIVE2 §1: Trigger concurrent UIA, readiness, and network preparation on mic activation!
            st.shared.hub.send(buadive_core::SteerEvent::prepare_session(""));
        } else {
            st.expanded_row = None;
        }
        start_animation(hwnd, st);
    }
}

fn trigger_dive_lens_point(hwnd: Window) {
    let Some((x, y)) = buadive_cursor::cursor_pos() else { return };
    if let Some(st) = state_slot().lock().as_mut() {
        let rev = LENS_REV.fetch_add(1, Ordering::Relaxed);
        let sel = st.shared.harness.lens.append_gesture(
            buadive_cursor::LensGesture::Point { x, y },
            buadive_cursor::LensMode::ShowMe,
            rev,
        );
        let _ = sel.show_preview();
        st.shared
            .harness
            .set_status_text("Dive Lens pinned · ask or act (Esc to clear)");
        st.shared
            .hub
            .send(buadive_core::SteerEvent::prepare_session(""));
        if !st.shared.voice.is_listening() && st.shared.voice.ui_state().ready {
            st.shared.voice.start_listening();
        }
        start_animation(hwnd, st);
    }
}

fn toggle_notch_mode(hwnd: Window) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    let next_mode = {
        let mut cfg = st.shared.config.write();
        cfg.notch_mode = cfg.notch_mode.toggled();
        let _ = cfg.save();
        cfg.notch_mode
    };
    if next_mode == NotchMode::Compact {
        st.expanded_row = None;
    }
    start_animation(hwnd, st);
    drop(guard);
    render_and_present(hwnd);
}

fn is_effective_compact(st: &NotchWindowState, running: bool, listening: bool, output_fresh: bool, cli_booting: bool) -> bool {
    let pref_compact = st.shared.config.read().notch_mode == NotchMode::Compact;
    // Always use the sleek compact pill for passive background CLI cold-starts when idle!
    st.typing_active || !st.draft.is_empty() || pref_compact || (cli_booting && !running && !listening && !output_fresh)
}

/// The agent's status as the notch shows it. A reply written on the screen doesn't hold the notch open.
fn live_status(st: &NotchWindowState) -> LiveStatus {
    let mut live = st.shared.harness.status();
    if st.shared.config.read().shows_answers_on_screen() {
        live.output_updated_at = None;
    }
    live
}

/// Writes each reply on the screen as it arrives, and clears it when the next task starts.
#[cfg(unix)]
fn update_caption(st: &mut NotchWindowState) {
    let live = st.shared.harness.status();
    let on = st.shared.config.read().shows_answers_on_screen();
    let draft = live.draft_text.trim();
    if on && !draft.is_empty() {
        if draft.len() != st.drafted {
            st.drafted = draft.len();
            buadive_cursor::stream_caption(draft);
        }
        return;
    }
    let text = live.output_text.trim();
    let latest = live.output_updated_at.filter(|_| on && !text.is_empty() && !live.output_quiet);
    if latest == st.caption && st.drafted == 0 {
        return;
    }
    // A draft that ends without a new reply was withdrawn, so it is cleared.
    let new = latest.filter(|_| latest != st.caption);
    (st.caption, st.drafted) = (latest, 0);
    match new {
        Some(_) => buadive_cursor::show_caption(text, buadive_cursor::reading_time(text)),
        None => buadive_cursor::clear_caption(),
    }
}

/// Returns whether the agent's latest output should be shown in the compact output drawer.
/// Stays visible once emitted until the user clicks Hide (or Stop); any newer output automatically
/// replaces an unhidden one or re-expands the notch height when previously hidden.
/// Never pops open for user-triggered cancel notices (`"Cancelled by user."`).
fn is_compact_output_visible(
    output_text: &str,
    output_updated_at: Option<Instant>,
    dismissed_output_at: Option<Instant>,
) -> bool {
    let trimmed = output_text.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("Cancelled by user.")
        || trimmed.eq_ignore_ascii_case("Stopped by user.")
    {
        return false;
    }
    output_updated_at.is_some_and(|at| dismissed_output_at != Some(at))
}

fn compact_output_lines(output: &str, font: Option<&Font>, scale: f32) -> Vec<String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let max_w = (COMPACT_W as f32 - 74.0) * scale;
    let px = 11.8 * scale;
    wrap_text_lines(trimmed, font, px, max_w, COMPACT_OUT_MAX_LINES)
}

fn compact_output_target_h(output: &str, show: bool, font: Option<&Font>, scale: f32) -> f32 {
    if !show {
        return 0.0;
    }
    let lines = compact_output_lines(output, font, scale);
    if lines.is_empty() {
        return 0.0;
    }
    let n = lines.len().clamp(1, COMPACT_OUT_MAX_LINES) as f32;
    (COMPACT_OUT_PAD_TOP + n * COMPACT_OUT_LINE_H + COMPACT_OUT_PAD_BOT).max(34.0)
}

fn compact_hide_button_bounds(lw: f32) -> (f32, f32, f32, f32) {
    // Clean subtle monochrome "Hide" pill tucked on top-right of the compact output drawer
    let x1 = lw - 10.0;
    let x0 = x1 - 42.0;
    let y0 = COMPACT_H as f32 + 5.0;
    let y1 = y0 + 20.0;
    (x0, y0, x1, y1)
}

fn stop_icon_bounds(motion: NotchMotion, compact: bool) -> (f32, f32, f32, f32) {
    let w = motion.width();
    if compact {
        let cx = w - 20.0;
        let cy = (motion.height() - motion.drawer.value) * 0.5;
        return (cx - 17.0, cy - 17.0, cx + 17.0, cy + 17.0);
    }
    // Compact 24x24 circular stop icon button on top-right (Row 1), with generous click target
    let cx = w - 22.0;
    let cy = ROW1_Y0 + ROW1_H * 0.5;
    (cx - 20.0, cy - 17.0, cx + 20.0, cy + 17.0)
}

/// Receipt footer strip geometry inside the expanded notch (bottom-anchored).
const RECEIPT_STRIP_H: f32 = 20.0;
const RECEIPT_STRIP_BOTTOM_PAD: f32 = 4.0;

fn receipt_strip_y() -> (f32, f32) {
    let y1 = EXP_BASE_H as f32 - RECEIPT_STRIP_BOTTOM_PAD;
    (y1 - RECEIPT_STRIP_H, y1)
}

fn fmt_receipt_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f32 / 1000.0)
    }
}

/// Route accent color — the only chromatic element in an otherwise monochrome UI.
fn route_rgb(route: ReceiptRoute) -> (u8, u8, u8) {
    match route {
        ReceiptRoute::Pending => (140, 140, 148),
        ReceiptRoute::Local => (148, 222, 160),
        ReceiptRoute::Reflex => (140, 200, 250),
        ReceiptRoute::Cloud => (240, 205, 130),
        ReceiptRoute::Mixed => (205, 205, 215),
    }
}

/// One-line footer text: `<lead> · <route> · <latency> · <outcome>`.
fn receipt_line(rc: &TurnReceipt, f: &Font, scale: f32, max_w: f32) -> String {
    let lead = rc
        .actions
        .first()
        .map(|a| a.summary.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(rc.goal_excerpt.as_str());
    let lead = truncate_head(lead.trim(), f, 11.2 * scale, max_w * 0.4);
    let latency = if rc.outcome == ReceiptOutcome::Running {
        rc.started_instant
            .map(|t| fmt_receipt_ms(t.elapsed().as_millis() as u64))
            .unwrap_or_else(|| "…".into())
    } else {
        fmt_receipt_ms(rc.headline_ms.or(rc.total_ms).unwrap_or(0))
    };
    let mark = match rc.outcome {
        ReceiptOutcome::Running | ReceiptOutcome::Done | ReceiptOutcome::Executed => "",
        ReceiptOutcome::Verified => " ✓",
        ReceiptOutcome::NeedsInput => " ?",
        ReceiptOutcome::AwaitingConfirm => " ⏸",
        ReceiptOutcome::Cancelled => " –",
        ReceiptOutcome::Failed => " ×",
    };
    let provider = rc.provider_label.as_deref().map(|p| format!(" · {p}")).unwrap_or_default();
    let route_seg = if rc.route == ReceiptRoute::Pending {
        String::new()
    } else {
        format!(" · {}", rc.route.label())
    };
    format!("{lead}{route_seg} · {latency}{provider}{mark}")
}

/// Compact-bar chip text, or None when the chip should be hidden.
fn receipt_chip_text(rc: &TurnReceipt) -> Option<String> {
    if rc.outcome == ReceiptOutcome::Running {
        let elapsed = rc
            .started_instant
            .map(|t| fmt_receipt_ms(t.elapsed().as_millis() as u64))
            .unwrap_or_else(|| "…".into());
        if rc.route == ReceiptRoute::Pending {
            Some(elapsed)
        } else {
            Some(format!("{}·{elapsed}", rc.route.label()))
        }
    } else {
        let fresh = rc
            .finished_instant
            .is_some_and(|t| t.elapsed() < Duration::from_secs(OUTPUT_HOLD_SECS));
        fresh
            .then(|| {
                format!(
                    "{}·{}",
                    rc.route.label(),
                    fmt_receipt_ms(rc.headline_ms.or(rc.total_ms).unwrap_or(0))
                )
            })
            .filter(|_| rc.route != ReceiptRoute::Pending)
    }
}

fn compute_row_geometry(expanded_row: Option<usize>, extra_h: f32) -> RowGeometry {
    let mut g = RowGeometry::default();
    let mut y = ROW1_Y0;
    for r in 0..4 {
        let rh = if r == 0 { ROW1_H } else { ROW_H };
        g.row_y[r] = (y, y + rh);
        y += rh;
        if expanded_row == Some(r) && extra_h > 1.0 {
            g.detail_y = (y, y + extra_h);
            y += extra_h;
        }
    }
    g.total_h = (EXP_BASE_H as f32) + extra_h;
    g
}

fn hit_test_expanded(st: &NotchWindowState, client_x: i32, client_y: i32) -> NotchHit {
    if st.motion.open.value < 0.75 {
        return NotchHit::None;
    }
    let live = live_status(st);
    let listening = st.shared.voice.is_listening();
    let active_provider = st.shared.config.read().provider.clone();
    let cli_booting = st
        .shared
        .harness
        .providers
        .startup_status_for(&active_provider)
        .is_some()
        || live.activity == Activity::StartingCli;
    let compact_out = is_compact_output_visible(
        &live.output_text,
        live.output_updated_at,
        st.dismissed_output_at,
    );
    let detailed_out = live.output_updated_at.is_some_and(|at| {
        st.dismissed_output_at != Some(at)
            && !live.output_text.trim().is_empty()
            && at.elapsed() < Duration::from_secs(OUTPUT_HOLD_SECS)
    });
    let compact = is_effective_compact(
        st,
        live.running,
        listening,
        compact_out || detailed_out,
        cli_booting,
    );
    let lx = client_x as f32 / st.scale.max(0.5);
    let ly = client_y as f32 / st.scale.max(0.5);
    // Always show / hit-test the Stop kill-switch button whenever a task is running OR mic is listening!
    if live.running || listening {
        let (sx0, sy0, sx1, sy1) = stop_icon_bounds(st.motion, compact);
        if lx >= sx0 && lx <= sx1 && ly >= sy0 && ly <= sy1 {
            return NotchHit::Stop;
        }
    }
    if compact {
        let lw = st.motion.width();
        let total_h = st.motion.height();
        if compact_out && st.motion.drawer.value > 12.0 {
            let (hx0, hy0, hx1, hy1) = compact_hide_button_bounds(lw);
            if lx >= hx0 - 4.0 && lx <= hx1 + 4.0 && ly >= hy0 - 3.0 && ly <= hy1 + 4.0 {
                return NotchHit::HideOutput;
            }
        }
        if lx >= 0.0 && lx <= lw && ly >= 0.0 && ly <= total_h {
            if ly <= COMPACT_H as f32 {
                let stop_active = live.running || listening;
                let mic_cx = if stop_active { lw - 46.0 } else { lw - 22.0 };
                if (lx - mic_cx).abs() <= 13.0 {
                    return NotchHit::Mic;
                }
                return if cfg!(windows) { NotchHit::TypeBox } else { NotchHit::ToggleMode };
            }
            return NotchHit::ToggleMode;
        }
        return NotchHit::None;
    }
    let g = compute_row_geometry(st.expanded_row, st.motion.drawer.value);
    if lx >= 0.0 && lx <= EXP_W as f32 && ly >= 0.0 && ly <= g.total_h {
        return NotchHit::ToggleMode;
    }
    NotchHit::None
}

fn update_hover(st: &mut NotchWindowState, client_x: i32, client_y: i32) {
    if !st.expanded {
        st.hovered_row = None;
        st.hovered_stop = false;
        st.hovered_hide = false;
        return;
    }
    let hit = hit_test_expanded(st, client_x, client_y);
    st.hovered_stop = hit == NotchHit::Stop;
    st.hovered_hide = hit == NotchHit::HideOutput;
    st.hovered_row = (hit == NotchHit::ToggleMode).then_some(0);
}

fn inside_notch(st: &NotchWindowState, x: i32, y: i32) -> bool {
    x >= 0 && y >= 0 && x < (st.motion.width() * st.scale).round() as i32
        && y < (st.motion.height() * st.scale).round() as i32
}

fn drag_preview(hwnd: Window, st: &mut NotchWindowState, inside: bool) {
    if st.press_origin.is_some() && st.motion.pressed != inside {
        st.motion.pressed = inside;
        start_animation(hwnd, st);
    }
}

#[derive(Clone, Copy)]
enum ButtonPhase { Down, Up, Cancel }

// Stop and Hide act immediately. A release can only activate the original target.
fn press_action(origin: &mut Option<NotchHit>, phase: ButtonPhase, hit: NotchHit) -> NotchHit {
    match phase {
        ButtonPhase::Down => {
            *origin = matches!(hit, NotchHit::Idle | NotchHit::ToggleMode).then_some(hit);
            if origin.is_some() { NotchHit::None } else { hit }
        }
        ButtonPhase::Up => origin.take().filter(|old| *old == hit).unwrap_or(NotchHit::None),
        ButtonPhase::Cancel => {
            *origin = None;
            NotchHit::None
        }
    }
}

fn notch_button(hwnd: Window, phase: ButtonPhase, x: i32, y: i32) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    let hit = if matches!(phase, ButtonPhase::Cancel) || !inside_notch(st, x, y) {
        NotchHit::None
    } else if st.expanded {
        hit_test_expanded(st, x, y)
    } else {
        NotchHit::Idle
    };
    let action = press_action(&mut st.press_origin, phase, hit);
    if st.motion.pressed != st.press_origin.is_some() {
        st.motion.pressed = st.press_origin.is_some();
        start_animation(hwnd, st);
    }
    match action {
        NotchHit::Idle => {
            if cfg!(windows) {
                st.typing_active = true;
                st.expanded = true;
                start_animation(hwnd, st);
                drop(guard);
                #[cfg(windows)]
                platform::activate_focus(hwnd);
                render_and_present(hwnd);
            } else {
                drop(guard);
                toggle_mic(hwnd);
            }
        }
        NotchHit::Mic => {
            drop(guard);
            toggle_mic(hwnd);
        }
        NotchHit::TypeBox => {
            st.typing_active = true;
            st.expanded = true;
            start_animation(hwnd, st);
            drop(guard);
            #[cfg(windows)]
            platform::activate_focus(hwnd);
            render_and_present(hwnd);
        }
        NotchHit::Stop => {
            let live = live_status(st);
            let _ = buadive_cursor::emergency_release_all_inputs();
            st.shared.hub.request_cancel();
            st.shared.voice.stop_listening();
            st.shared.harness.lens.clear();
            st.expanded_row = None;
            st.hovered_stop = false;
            st.dismissed_output_at = live.output_updated_at;
            if live.running {
                st.shared.harness.set_status_text("Stopping…");
            }
            st.stop_flash_until = Some(Instant::now() + Duration::from_millis(240));
            start_animation(hwnd, st);
            drop(guard);
            render_and_present(hwnd);
        }
        NotchHit::HideOutput => {
            let live = live_status(st);
            st.dismissed_output_at = live.output_updated_at;
            st.hovered_hide = false;
            start_animation(hwnd, st);
            drop(guard);
            render_and_present(hwnd);
        }
        NotchHit::ToggleMode => {
            let live = live_status(st);
            let listening = st.shared.voice.is_listening();
            let has_out = is_compact_output_visible(
                &live.output_text,
                live.output_updated_at,
                st.dismissed_output_at,
            );
            // If only passively showing first-time CLI boot while idle, clicking starts mic
            if !live.running && !listening && !has_out {
                drop(guard);
                toggle_mic(hwnd);
                return;
            }
            // Click toggles cleanly between Compact and Full Original Detailed Notch!
            {
                let mut cfg = st.shared.config.write();
                cfg.notch_mode = cfg.notch_mode.toggled();
                let _ = cfg.save();
            }
            st.expanded_row = None;
            st.hovered_hide = false;
            start_animation(hwnd, st);
            drop(guard);
            render_and_present(hwnd);
        }
        NotchHit::None => {}
    }
}

#[cfg(windows)]
pub(super) fn handle_notch_char(hwnd: Window, ch: char) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    if !st.typing_active {
        return;
    }
    match ch {
        '\r' | '\n' => {
            let text = st.draft.trim().to_string();
            st.draft.clear();
            st.history_pos = None;
            if !text.is_empty() && st.history.last() != Some(&text) {
                st.history.push(text.clone());
                if st.history.len() > 50 {
                    st.history.remove(0);
                }
            }
            st.typing_active = false;
            let hub = st.shared.hub.clone();
            let session = st.text_session;
            st.text_session = buadive_voice::next_session();
            start_animation(hwnd, st);
            drop(guard);
            platform::deactivate_focus(hwnd);
            if !text.is_empty() {
                if let Some(commands) = buadive_core::app_command::parse(&text) {
                    hub.send_app_commands(&commands);
                } else {
                    let words = text.split_whitespace().count();
                    hub.send(buadive_core::SteerEvent::text_final(text, words).in_session(session));
                }
            }
            render_and_present(hwnd);
        }
        '\x08' => {
            st.draft.pop();
            st.last_tick = Instant::now();
            drop(guard);
            render_and_present(hwnd);
        }
        '\x1b' => {
            if !st.draft.is_empty() {
                st.draft.clear();
            } else {
                st.typing_active = false;
                start_animation(hwnd, st);
                drop(guard);
                platform::deactivate_focus(hwnd);
                render_and_present(hwnd);
                return;
            }
            st.last_tick = Instant::now();
            drop(guard);
            render_and_present(hwnd);
        }
        c if !c.is_control() => {
            st.draft.push(c);
            st.history_pos = None;
            st.last_tick = Instant::now();
            drop(guard);
            render_and_present(hwnd);
        }
        _ => {}
    }
}

/// Arrow-key history recall for the composer (Up = older, Down = newer).
/// Returns true when the key was consumed.
#[cfg(windows)]
pub(super) fn handle_notch_key(hwnd: Window, vk: u32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_UP};
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return false };
    if !st.typing_active || st.history.is_empty() {
        return false;
    }
    let len = st.history.len();
    match vk {
        v if v == VK_UP.0 as u32 => {
            let pos = st.history_pos.map(|p| (p + 1).min(len - 1)).unwrap_or(0);
            st.history_pos = Some(pos);
            st.draft = st.history[len - 1 - pos].clone();
        }
        v if v == VK_DOWN.0 as u32 => match st.history_pos {
            Some(0) | None => {
                st.history_pos = None;
                st.draft.clear();
            }
            Some(p) => {
                let pos = p - 1;
                st.history_pos = Some(pos);
                st.draft = st.history[len - 1 - pos].clone();
            }
        },
        _ => return false,
    }
    st.last_tick = Instant::now();
    drop(guard);
    render_and_present(hwnd);
    true
}

#[cfg(windows)]
pub(super) fn handle_notch_kill_focus(hwnd: Window) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    if st.typing_active {
        st.typing_active = false;
        start_animation(hwnd, st);
        drop(guard);
        render_and_present(hwnd);
    }
}

#[test]
fn release_requires_a_matching_press_and_controls_fire_once() {
    use ButtonPhase::*;
    use NotchHit::{Idle, ToggleMode, Stop, HideOutput};
    let mut origin = None;
    for target in [Idle, ToggleMode] {
        assert_eq!(press_action(&mut origin, Down, target), NotchHit::None);
        assert_eq!(origin, Some(target));
        assert_eq!(press_action(&mut origin, Up, target), target);
        assert_eq!(press_action(&mut origin, Up, target), NotchHit::None);
        for other in [NotchHit::None, Stop, HideOutput] {
            press_action(&mut origin, Down, target);
            assert_eq!(press_action(&mut origin, Up, other), NotchHit::None);
        }
        press_action(&mut origin, Down, target);
        press_action(&mut origin, Cancel, target);
        assert_eq!(press_action(&mut origin, Up, target), NotchHit::None);
    }
    for control in [Stop, HideOutput] {
        assert_eq!(press_action(&mut origin, Down, control), control);
        assert_eq!(press_action(&mut origin, Up, control), NotchHit::None);
    }
}

fn expanded_detail_lines(
    row_idx: usize,
    rows: &NotchRows<'_>,
    font: Option<&Font>,
    scale: f32,
) -> Vec<String> {
    let max_w = (EXP_W as f32 - 36.0) * scale;
    let font_px = 11.5 * scale;
    let source = match row_idx {
        0 => rows.speech.to_string(),
        1 => rows.thinking.to_string(),
        2 => {
            if rows.tool_history.is_empty() {
                rows.tools.to_string()
            } else {
                rows.tool_history
                    .iter()
                    .rev()
                    .take(MAX_EXPAND_LINES)
                    .rev()
                    .map(|item| format!("· {}", item))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        _ => rows.output.to_string(),
    };
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return vec!["(empty)".to_string()];
    }
    wrap_text_lines(trimmed, font, font_px, max_w, MAX_EXPAND_LINES)
}

fn target_extra_height(
    expanded_row: Option<usize>,
    rows: &NotchRows<'_>,
    font: Option<&Font>,
    scale: f32,
) -> f32 {
    let Some(r) = expanded_row else {
        return 0.0;
    };
    let lines = expanded_detail_lines(r, rows, font, scale);
    let n = lines.len().clamp(1, MAX_EXPAND_LINES) as f32;
    EXPAND_PAD_TOP + n * EXPAND_LINE_H + EXPAND_PAD_BOT
}

fn reveal(progress: f32, start: f32) -> f32 {
    let t = ((progress - start) / (1. - start)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn tick_notch_animation(hwnd: Window) {
    {
        let mut guard = state_slot().lock();
        let Some(st) = guard.as_mut() else { return };
        let dt = st.last_tick.elapsed().as_secs_f32().min(0.05);
        st.last_tick = Instant::now();
        let voice = st.shared.voice.ui_state();
        #[cfg(unix)]
        update_caption(st);
        let live = live_status(st);
        if live.running
            && !buadive_cursor::is_synthetic_escape_active()
            && escape_down()
        {
            let _ = buadive_cursor::emergency_release_all_inputs();
            st.shared.harness.lens.clear();
            st.shared.hub.request_cancel();
        }
        let listening = st.shared.voice.is_listening();
        let active_provider = st.shared.config.read().provider.clone();
        let cli_startup = st
            .shared
            .harness
            .providers
            .startup_status_for(&active_provider);
        let cli_booting = cli_startup.is_some() || live.activity == Activity::StartingCli;
        let compact_output_visible = is_compact_output_visible(
            &live.output_text,
            live.output_updated_at,
            st.dismissed_output_at,
        );
        let detailed_output_fresh = live.output_updated_at.is_some_and(|at| {
            st.dismissed_output_at != Some(at)
                && !live.output_text.trim().is_empty()
                && at.elapsed() < Duration::from_secs(OUTPUT_HOLD_SECS)
        });
        let pref_compact = st.shared.config.read().notch_mode == NotchMode::Compact;
        let output_active = if pref_compact {
            compact_output_visible
        } else {
            detailed_output_fresh
        };
        let compact = is_effective_compact(st, live.running, listening, output_active, cli_booting);
        #[cfg(target_os = "linux")]
        let speaking = listening && voice.last_voice_frame.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        #[cfg(not(target_os = "linux"))]
        let speaking = listening
            && (!voice.partial_transcript.trim().is_empty()
                || voice.rms_level > 0.014
                || st.wave.iter().any(|&v| v > 0.18));
        let mic_feedback = st.mic_until.is_some_and(|end| Instant::now() < end);
        let typing = st.typing_active || !st.draft.is_empty();
        st.expanded = typing || mic_feedback || listening || live.running || output_active || cli_booting || st.expanded_row.is_some();
        let speech_str = resolve_speech_text(&voice, &live, st.stop_flash_until);
        let rows = NotchRows {
            speech: &speech_str,
            flash: None,
            activity: live.activity,
            clock: &live.output_clock,
            seconds: st.animation_origin.elapsed().as_secs_f32() % 60.0,
            thinking: &live.thinking_text,
            tools: &live.tool_text,
            tool_history: &live.tool_history,
            output: &live.output_text,
            show_compact_output: compact && compact_output_visible,
            partial: voice.partial_transcript.trim(),
            network_badge: live.offline_retry.as_deref().or(live.network_badge.as_deref()),
            cli_startup: cli_startup.as_deref(),
            speaking,
            compact,
            running: live.running,
            listening,
            typing_active: st.typing_active,
            draft: &st.draft,
            receipt: live.live_receipt.as_ref(),
            receipt_mode: st.shared.config.read().receipt_display,
        };
        let target_extra = if !st.expanded {
            0.0
        } else if compact {
            compact_output_target_h(&live.output_text, compact_output_visible, st.font_reg, st.scale)
        } else {
            target_extra_height(st.expanded_row, &rows, st.font_reg, st.scale)
        };
        #[cfg(target_os = "macos")]
        let reduced = platform::REDUCE_MOTION.load(Ordering::Relaxed);
        #[cfg(not(target_os = "macos"))]
        let reduced = false;
        let lift_target = if st.shared.config.read().floating_notch { 1. } else { 0. };
        let lift_settled = st.motion.lift.advance(lift_target, dt, reduced);
        let settled = st.motion.advance(st.expanded, compact, target_extra, dt, reduced);

        for (bar, level) in st.wave.iter_mut().zip(voice.waveform) {
            *bar += (level - *bar) * (1.0 - (-22.0 * dt).exp());
        }

        if settled && lift_settled {
            let keep_ticking = st.typing_active || mic_feedback || live.running
                || listening
                || cli_booting
                || st.stop_flash_until.is_some_and(|u| Instant::now() < u)
                || (!pref_compact && detailed_output_fresh);
            if !st.expanded || !keep_ticking {
                ensure_timer(hwnd, st, false);
            }
        }
    }
    render_and_present(hwnd);
}

fn resolve_speech_text(
    voice: &buadive_voice::VoiceUiState,
    live: &buadive_agent::LiveStatus,
    stop_flash_until: Option<Instant>,
) -> String {
    if stop_flash_until.is_some_and(|until| Instant::now() < until) {
        return "Stopped".to_string();
    }
    if !voice.partial_transcript.is_empty() {
        voice.partial_transcript.clone()
    } else if live.running && !live.goal.is_empty() {
        live.goal.clone()
    } else if !voice.last_heard.is_empty() {
        voice.last_heard.clone()
    } else if !live.goal.is_empty() {
        live.goal.clone()
    } else if voice.listening {
        "Listening…".to_string()
    } else {
        String::new()
    }
}

fn flash_strength(since_start: f32, since_last: f32) -> f32 {
    let t = (since_start / 0.18).min((1.95 - since_last) / 0.33).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn render_and_present(hwnd: Window) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    // Presenting would show the window again. The animation tick still runs while hidden,
    // because it is also what watches for Esc during a task.
    if st.shared.config.read().hide_notch {
        st.press_origin = None;
        st.motion.pressed = false;
        st.tracking_mouse = false;
        st.hovered_row = None;
        st.hovered_stop = false;
        st.hovered_hide = false;
        drop(guard);
        hide(hwnd);
        return;
    }
    let voice = st.shared.voice.ui_state();
    let live = live_status(st);
    let listening = st.shared.voice.is_listening();
    let active_provider = st.shared.config.read().provider.clone();
    let cli_startup = st
        .shared
        .harness
        .providers
        .startup_status_for(&active_provider)
        .or_else(|| voice.reloading.then(|| "Loading speech model…".to_string()));
    let cli_booting = cli_startup.is_some() || live.activity == Activity::StartingCli;
    let compact_output_visible = is_compact_output_visible(
        &live.output_text,
        live.output_updated_at,
        st.dismissed_output_at,
    );
    let detailed_output_fresh = live.output_updated_at.is_some_and(|at| {
        st.dismissed_output_at != Some(at)
            && !live.output_text.trim().is_empty()
            && at.elapsed() < Duration::from_secs(OUTPUT_HOLD_SECS)
    });
    let pref_compact = st.shared.config.read().notch_mode == NotchMode::Compact;
    let output_active = if pref_compact {
        compact_output_visible
    } else {
        detailed_output_fresh
    };
    // Keep the outgoing compact layout while a passive startup pill closes.
    let compact = if !st.expanded && st.motion.open.value > 0. {
        st.motion.detail.value < st.motion.open.value * 0.5
    } else {
        is_effective_compact(st, live.running, listening, output_active, cli_booting)
    };
    #[cfg(target_os = "linux")]
    let speaking = listening && voice.last_voice_frame.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
    #[cfg(not(target_os = "linux"))]
    let speaking = listening
        && (!voice.partial_transcript.trim().is_empty()
            || voice.rms_level > 0.014
            || st.wave.iter().any(|&v| v > 0.18));
    let speech = resolve_speech_text(&voice, &live, st.stop_flash_until);
    let (activity, tools) = if compact {
        live.compact_tool().unwrap_or((live.activity, ""))
    } else {
        (live.activity, live.tool_text.as_str())
    };
    let rows = NotchRows {
        speech: &speech,
        flash: live.action_flash.as_ref().and_then(|(start, last, label)| {
            let strength = flash_strength(start.elapsed().as_secs_f32(), last.elapsed().as_secs_f32());
            (strength > 0. && matches!(live.activity, Activity::Acting | Activity::Idle)
                && !st.tracking_mouse && st.expanded_row.is_none()
                && !st.shared.hub.is_cancelled()).then_some((label.as_str(), strength))
        }),
        activity,
        clock: &live.output_clock,
        seconds: st.animation_origin.elapsed().as_secs_f32() % 60.0,
        thinking: &live.thinking_text,
        tools,
        tool_history: &live.tool_history,
        output: &live.output_text,
        show_compact_output: compact && compact_output_visible,
        partial: voice.partial_transcript.trim(),
        network_badge: live.offline_retry.as_deref().or(live.network_badge.as_deref()),
        cli_startup: cli_startup.as_deref(),
        speaking,
        compact,
        running: live.running,
        listening,
        typing_active: st.typing_active,
        draft: &st.draft,
        receipt: live.live_receipt.as_ref(),
        receipt_mode: st.shared.config.read().receipt_display,
    };
    let flashing = st.stop_flash_until.is_some_and(|until| Instant::now() < until);
    if let Some(frame) = paint_notch(
        st.motion,
        st.scale,
        &st.wave,
        &rows,
        st.expanded_row,
        st.hovered_row,
        st.hovered_stop,
        st.hovered_hide,
        flashing,
        st.font_reg,
        st.font_bold,
    ) {
        present(hwnd, &frame, st.scale, if st.motion.open.value < 0.01 { 0.0 } else { st.motion.lift.value });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactPhase {
    StartingCli,
    NetworkAlert,
    Speaking,
    Listening,
    Thinking,
    Verifying,
    Acting,
    Reading,
    Watching,
    Done,
}

fn resolve_compact_phase<'a>(rows: &'a NotchRows<'a>) -> (CompactPhase, &'a str, String) {
    // Active execution (Thinking / Acting / Reading / Verifying / Watching) always takes priority
    // over any background warm-up so the user sees live progress immediately.
    if let Some(net) = rows.network_badge.filter(|s| s.starts_with("Offline - retrying")) {
        return (CompactPhase::NetworkAlert, net, String::new());
    }
    if rows.running {
        return match rows.activity {
            Activity::StartingCli => {
                let lbl = rows.cli_startup.unwrap_or_else(|| {
                    if rows.thinking.contains("agy") {
                        "Starting agy acp…"
                    } else if rows.thinking.contains("Codex") {
                        "Starting Codex CLI…"
                    } else if rows.thinking.contains("Claude") {
                        "Starting Claude CLI…"
                    } else {
                        "Starting CLI…"
                    }
                });
                (CompactPhase::StartingCli, lbl, "First start".into())
            }
            Activity::Thinking => {
                // Only the public, user-facing plan is published in LiveStatus.
                let plan = rows.thinking.lines().map(str::trim).find(|s| !s.is_empty())
                    .filter(|s| !s.starts_with("Planning the next step with ") && !s.starts_with("First-time CLI startup"));
                (CompactPhase::Thinking, plan.unwrap_or("Planning the next step"), String::new())
            }
            Activity::Verifying => (CompactPhase::Verifying, "Checking the result", String::new()),
            Activity::Acting | Activity::Reading | Activity::Watching => {
                let (phase, fallback) = match rows.activity {
                    Activity::Reading => (CompactPhase::Reading, "Reading the screen"),
                    Activity::Watching => (CompactPhase::Watching, "Watching for changes"),
                    _ => (CompactPhase::Acting, "Working"),
                };
                let label = rows.tools.trim().trim_end_matches('…');
                let label = if label.is_empty() { rows.flash.map_or(fallback, |(text, _)| text) } else { label };
                (phase, label, String::new())
            }
            Activity::Idle => (CompactPhase::Thinking, "Working", String::new()),
        };
    }
    if rows.speaking {
        #[cfg(target_os = "linux")]
        let sub = rows.partial.to_string();
        #[cfg(not(target_os = "linux"))]
        let sub = if !rows.speech.is_empty() && rows.speech != "Listening…" && rows.speech != "Stopped" {
            rows.speech.to_string()
        } else {
            String::new()
        };
        return (CompactPhase::Speaking, "Speaking", sub);
    }
    if let Some(cli) = rows.cli_startup {
        return (CompactPhase::StartingCli, cli, "First start".into());
    }
    if let Some(net) = rows.network_badge {
        return (CompactPhase::NetworkAlert, net, String::new());
    }
    if rows.listening {
        return (CompactPhase::Listening, "Listening", String::new());
    }
    if !rows.output.trim().is_empty() {
        return (CompactPhase::Done, "Done", rows.output.trim().replace('\n', " "));
    }
    (CompactPhase::Listening, "Muted", String::new())
}

/// Smooth ping-pong cycle in `[0.0, 1.0]` driven by `keyframe::ease`.
fn kf_ping_pong(t: f32) -> f32 {
    let p = t.rem_euclid(1.0);
    if p < 0.5 {
        p * 2.0
    } else {
        (1.0 - p) * 2.0
    }
}

/// Builds a smooth circular vector arc path centered at `(cx, cy)` with radius `r`.
fn arc_path(cx: f32, cy: f32, r: f32, start_rad: f32, sweep_rad: f32, segments: usize) -> Option<tiny_skia::Path> {
    let n = segments.max(4);
    let mut pb = PathBuilder::new();
    for i in 0..=n {
        let a = start_rad + sweep_rad * (i as f32 / n as f32);
        let x = cx + r * a.cos();
        let y = cy + r * a.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.finish()
}

fn draw_mic(frame: &mut Pixmap, x: f32, y: f32, scale: f32, alpha: u8, on: bool) {
    let mut paint = Paint::default();
    let shade = if on { 222 } else { 155 };
    paint.set_color(Color::from_rgba8(shade, shade, shade, alpha));
    let tr = Transform::from_scale(scale, scale);
    if let Some(body) = rounded_rect(x - 2.3, y - 7., 4.6, 8.5, 2.3) {
        frame.fill_path(&body, &paint, FillRule::Winding, tr, None);
    }
    let mut path = PathBuilder::new();
    path.move_to(x - 4.7, y - 1.);
    path.cubic_to(x - 4.7, y + 6., x + 4.7, y + 6., x + 4.7, y - 1.);
    path.move_to(x, y + 4.3);
    path.line_to(x, y + 7.);
    if !on {
        path.move_to(x - 6., y - 6.);
        path.line_to(x + 6., y + 6.);
    }
    if let Some(p) = path.finish() {
        let stroke = Stroke { width: 1.45, line_cap: LineCap::Round, ..Stroke::default() };
        frame.stroke_path(&p, &paint, &stroke, tr, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_compact_notch(
    motion: NotchMotion,
    scale: f32,
    wave: &[f32; 16],
    rows: &NotchRows<'_>,
    hovered_stop: bool,
    hovered_hide: bool,
    stop_flashing: bool,
    regular: Option<&Font>,
    bold: Option<&Font>,
) -> Option<Pixmap> {
    let t = motion.open.value;
    let extra_h = motion.drawer.value;
    let lw = motion.width();
    let lh = motion.height();
    let base_h = lh - extra_h;
    let w = (lw * scale).round().max(1.0);
    let h = (lh * scale).round().max(1.0);
    let mut frame = Pixmap::new(w as u32, h as u32)?;

    let bottom_r = (13.0 + t * 5.0 + (extra_h / 40.0).min(1.0) * 3.0) * scale;
    let body = notch_path(w, h, bottom_r, motion.lift.value)?;
    let mut paint = Paint::default();
    paint.set_color(Color::BLACK);
    paint.anti_alias = true;
    frame.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);

    let transform = Transform::from_scale(scale, scale);
    let cy = base_h * 0.5;
    let (phase, primary_label, sub_label) = resolve_compact_phase(rows);
    let sec = rows.seconds;

    // Crisp BUA logo on left — zero glow or ring behind logo!
    let logo_size = (15.0 + t * 3.0) * scale;
    let logo_cx = 20.0 + t * 2.0;
    let logo_scale = logo_size / 256.0;
    frame.draw_pixmap(
        0,
        0,
        bua_logo_pixmap().as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        Transform::from_row(
            logo_scale,
            0.0,
            0.0,
            logo_scale,
            logo_cx * scale - logo_size * 0.5,
            cy * scale - logo_size * 0.5,
        ),
        None,
    );

    let alpha_f = reveal(t, 0.48);
    if alpha_f < 1. {
        // Idle collapsed pill monochrome resting wave
        let bars = 16usize;
        let wave_x0 = (IDLE_W as f32 * 0.5 - 12.0) * (1.0 - t) + 40.0 * t;
        for i in 0..bars {
            let u = i as f32 / (bars - 1) as f32;
            let a = wave[i];
            let ease_w = (u * std::f32::consts::PI).sin();
            let active_amp = if rows.listening { a } else { a * 0.25 };
            let height = 2.2 + t * (2.0 + active_amp * 10.5) * ease_w;
            let bx = wave_x0 + i as f32 * 2.8;
            let by = cy - height * 0.5;
            let level = (108.0 + t * 78.0) as u8;
            paint.set_color(Color::from_rgba8(level, level, level, (240. * (1. - alpha_f)) as u8));
            if let Some(bar) = rounded_rect(bx, by, 1.5, height, 0.75) {
                frame.fill_path(&bar, &paint, FillRule::Winding, transform, None);
            }
        }
        if alpha_f == 0. { return Some(frame); }
    }
    let alpha = (alpha_f * 255.0) as u8;

    // Clean modern 100% monotone vector animations driven by the open-source `keyframe` crate!
    let gx0 = 38.0;
    let gcx = 52.0;
    let round_stroke = |width: f32| Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    if !rows.typing_active && rows.draft.is_empty() {
        match phase {
        CompactPhase::StartingCli => {
            // Skydive sky-blue variable-arc boot ring (`keyframe::EaseInOutCubic`)
            paint.set_color(Color::from_rgba8(42, 52, 68, (190.0 * alpha_f) as u8));
            if let Some(track) = PathBuilder::from_circle(gcx, cy, 6.2) {
                frame.stroke_path(&track, &paint, &round_stroke(1.6), transform, None);
            }
            let cycle = (sec * 0.78).rem_euclid(1.0);
            let rot = sec * 1.15 * std::f32::consts::TAU;
            let sweep = ease(EaseInOutCubic, 0.75, 4.1, kf_ping_pong(cycle));
            paint.set_color(Color::from_rgba8(56, 189, 248, alpha));
            if let Some(arc) = arc_path(gcx, cy, 6.2, rot, sweep, 18) {
                frame.stroke_path(&arc, &paint, &round_stroke(1.8), transform, None);
            }
        }
        CompactPhase::Speaking => {
            // Skydive 4-bar symmetric voice waveform (`Width="1.5"`, `CornerRadius="0.75"`, `Spacing="2.5"`)
            let n = 4usize;
            for i in 0..n {
                let u = i as f32 / (n - 1) as f32;
                let bell = 0.45 + 0.55 * (u * std::f32::consts::PI).sin();
                let sample = wave[(i * 15) / (n - 1)];
                let kf_p = kf_ping_pong(sec * 1.45 + i as f32 * 0.18);
                let organic = ease(EaseInOutQuad, 0.20, 0.62, kf_p);
                let level = (sample * 1.15).max(organic).min(1.0);
                let bh = 3.0 + bell * level * 13.0;
                let bx = gx0 + 7.0 + i as f32 * 4.0;
                let by = cy - bh * 0.5;
                let k = (level * bell).clamp(0.0, 1.0);
                let r = (99.0 + 56.0 * k) as u8;
                let g = (211.0 + 16.0 * k) as u8;
                let b = (251.0) as u8;
                paint.set_color(Color::from_rgba8(r, g, b, alpha));
                if let Some(bar) = rounded_rect(bx, by, 1.5, bh, 0.75) {
                    frame.fill_path(&bar, &paint, FillRule::Winding, transform, None);
                }
            }
        }
        CompactPhase::Listening => {
            // Skydive sky-blue breathing aperture
            let p = (sec * 0.65).rem_euclid(1.0);
            let ring_r = ease(EaseOutCubic, 3.0, 8.6, p);
            let ring_a = (ease(EaseOutCubic, 200.0, 0.0, p) * alpha_f) as u8;
            if ring_a > 4 {
                paint.set_color(Color::from_rgba8(56, 189, 248, ring_a));
                if let Some(ring) = PathBuilder::from_circle(gcx, cy, ring_r) {
                    frame.stroke_path(&ring, &paint, &round_stroke(1.2), transform, None);
                }
            }
            let core_r = ease(EaseInOutQuad, 2.3, 3.0, kf_ping_pong(sec * 0.65));
            paint.set_color(Color::from_rgba8(125, 211, 252, alpha));
            if let Some(core) = PathBuilder::from_circle(gcx, cy, core_r) {
                frame.fill_path(&core, &paint, FillRule::Winding, transform, None);
            }
        }
        CompactPhase::Thinking => {
            // Skydive ice-blue staggered 3-dot breathing wave
            for i in 0..3 {
                let p = kf_ping_pong(sec * 0.95 - i as f32 * 0.16);
                let r = ease(EaseInOutQuart, 1.45, 2.55, p);
                let dy = ease(EaseInOutQuart, 1.2, -1.6, p);
                let red = ease(EaseInOutQuart, 90.0, 155.0, p) as u8;
                let green = ease(EaseInOutQuart, 155.0, 227.0, p) as u8;
                let ox = gcx - 7.5 + i as f32 * 7.5;
                paint.set_color(Color::from_rgba8(red, green, 251, alpha));
                if let Some(dot) = PathBuilder::from_circle(ox, cy + dy, r) {
                    frame.fill_path(&dot, &paint, FillRule::Winding, transform, None);
                }
            }
        }
        CompactPhase::Verifying => {
            // Skydive energy-blue dual-arc opposing verification ring
            let base = sec * 0.95 * std::f32::consts::TAU;
            let sweep = ease(EaseInOutCubic, 1.1, 2.2, kf_ping_pong(sec * 0.6));
            paint.set_color(Color::from_rgba8(56, 189, 248, alpha));
            if let Some(a1) = arc_path(gcx, cy, 5.8, base, sweep, 14) {
                frame.stroke_path(&a1, &paint, &round_stroke(1.6), transform, None);
            }
            paint.set_color(Color::from_rgba8(122, 150, 194, alpha));
            if let Some(a2) = arc_path(gcx, cy, 5.8, base + std::f32::consts::PI, sweep, 14) {
                frame.stroke_path(&a2, &paint, &round_stroke(1.5), transform, None);
            }
        }
        CompactPhase::Acting => {
            // Skydive energy-blue 3-chevron kinetic glide
            for i in 0..3 {
                let p = kf_ping_pong(sec * 1.35 - i as f32 * 0.18);
                let red = ease(EaseInOutCubic, 55.0, 155.0, p) as u8;
                let green = ease(EaseInOutCubic, 130.0, 227.0, p) as u8;
                let shift = ease(EaseInOutCubic, -0.8, 1.2, p);
                let cx = gx0 + 5.5 + i as f32 * 6.8 + shift;
                paint.set_color(Color::from_rgba8(red, green, 251, alpha));
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 2.2, cy - 3.8);
                pb.line_to(cx + 1.8, cy);
                pb.line_to(cx - 2.2, cy + 3.8);
                if let Some(chev) = pb.finish() {
                    frame.stroke_path(&chev, &paint, &round_stroke(1.55), transform, None);
                }
            }
        }
        CompactPhase::Reading | CompactPhase::Watching => {
            // Skydive viewport outline + energy-blue scanner bar
            paint.set_color(Color::from_rgba8(63, 99, 139, (210.0 * alpha_f) as u8));
            if let Some(vp) = rounded_rect(gx0 + 3.0, cy - 5.5, 22.0, 11.0, 3.0) {
                frame.stroke_path(&vp, &paint, &round_stroke(1.15), transform, None);
            }
            let scan_x = ease(EaseInOutCubic, gx0 + 5.6, gx0 + 20.6, kf_ping_pong(sec * 0.72));
            paint.set_color(Color::from_rgba8(56, 189, 248, alpha));
            if let Some(beam) = rounded_rect(scan_x, cy - 3.8, 1.8, 7.6, 0.9) {
                frame.fill_path(&beam, &paint, FillRule::Winding, transform, None);
            }
        }
        CompactPhase::NetworkAlert => {
            // Skydive caution signal pulse
            for i in 0..3 {
                let bh = 4.2 + i as f32 * 3.0;
                let p = kf_ping_pong(sec * 0.9 - i as f32 * 0.18);
                let green = ease(EaseInOutQuad, 110.0, 180.0, p) as u8;
                paint.set_color(Color::from_rgba8(255, green, 135, alpha));
                if let Some(bar) = rounded_rect(gx0 + 6.5 + i as f32 * 4.8, cy + 5.2 - bh, 2.6, bh, 1.1) {
                    frame.fill_path(&bar, &paint, FillRule::Winding, transform, None);
                }
            }
        }
        CompactPhase::Done => {
            // Skydive checkmark inside slate-blue circle
            paint.set_color(Color::from_rgba8(63, 99, 139, alpha));
            if let Some(c) = PathBuilder::from_circle(gcx, cy, 7.0) {
                frame.fill_path(&c, &paint, FillRule::Winding, transform, None);
            }
            paint.set_color(Color::from_rgba8(227, 252, 255, alpha));
            let mut pb = PathBuilder::new();
            pb.move_to(gcx - 3.1, cy + 0.1);
            pb.line_to(gcx - 0.8, cy + 2.5);
            pb.line_to(gcx + 3.4, cy - 2.3);
            if let Some(chk) = pb.finish() {
                frame.stroke_path(&chk, &paint, &round_stroke(1.55), transform, None);
            }
        }
    }
    }

    // Skydive ComposerStopFill (#ECECEE) circular Stop button with ComposerStopGlyph (#202022)!
    let stop_active = rows.running || rows.listening || rows.speaking;
    let text_right = if stop_active {
        let stop_cx = lw - 20.0;
        let stop_cy = cy;
        if let Some(circle) = PathBuilder::from_circle(stop_cx, stop_cy, 10.0) {
            let circle_color = if stop_flashing {
                Color::from_rgba8(146, 199, 249, alpha)
            } else if hovered_stop {
                Color::from_rgba8(212, 212, 216, alpha)
            } else {
                Color::from_rgba8(236, 236, 238, alpha)
            };
            paint.set_color(circle_color);
            frame.fill_path(&circle, &paint, FillRule::Winding, transform, None);
        }
        let sq_color = Color::from_rgba8(32, 32, 34, alpha);
        paint.set_color(sq_color);
        if let Some(sq) = rounded_rect(stop_cx - 3.0, stop_cy - 3.0, 6.0, 6.0, 1.333) {
            frame.fill_path(&sq, &paint, FillRule::Winding, transform, None);
        }
        lw - 38.0
    } else {
        lw - 14.0
    };

    // Primary bold monochrome label + subtle inline context (or Skydive inline composer when typing!)
    draw_mic(&mut frame, text_right - 8., cy, scale, alpha, rows.listening);
    let text_right = text_right - 22.;
    let text_x = if rows.typing_active || !rows.draft.is_empty() { 40.0 } else { 74.0 };
    let max_text_w = (text_right - text_x).max(40.0) * scale;
    let face_bold = bold.or(regular);
    let face_reg = regular.or(bold);
    let primary_px = 12.6 * scale;
    let sub_px = 11.2 * scale;
    let baseline = ((cy + 4.3) * scale) as i32;

    // Action-receipt chip: route + latency, tucked left of the mic glyph.
    let chip_text = if rows.receipt_mode != ReceiptDisplay::Off
        && !rows.typing_active
        && rows.draft.is_empty()
    {
        rows.receipt.and_then(receipt_chip_text)
    } else {
        None
    };
    let chip_w = chip_text
        .as_deref()
        .map(|t| {
            (buadive_cursor::typography::measure_text(t, 10.2 * scale, face_reg) / scale + 18.0)
                .max(46.0)
        })
        .unwrap_or(0.0);
    if let (Some(ct), Some(rc), Some(fr)) = (chip_text.as_deref(), rows.receipt, face_reg) {
        let chip_right = text_right + 4.0;
        let chip_x0 = chip_right - chip_w;
        let (ry, gg, by) = route_rgb(rc.route);
        paint.set_color(Color::from_rgba8(255, 255, 255, (15.0 * alpha_f) as u8));
        if let Some(pill) = rounded_rect(chip_x0, cy - 9.0, chip_w, 18.0, 6.0) {
            frame.fill_path(&pill, &paint, FillRule::Winding, transform, None);
        }
        paint.set_color(Color::from_rgba8(ry, gg, by, alpha));
        if let Some(dot) = PathBuilder::from_circle(chip_x0 + 9.5, cy, 2.6) {
            frame.fill_path(&dot, &paint, FillRule::Winding, transform, None);
        }
        draw_text(
            &mut frame,
            fr,
            ct,
            10.2 * scale,
            ((chip_x0 + 16.0) * scale) as i32,
            ((cy + 3.4) * scale) as i32,
            scale_rgb((208, 212, 218), alpha_f),
        );
    }
    let max_text_w = (max_text_w - (chip_w + 5.0) * scale).max(40.0 * scale);

    if rows.typing_active || !rows.draft.is_empty() {
        if let Some(fr) = face_reg {
            let (shown, col) = if rows.draft.is_empty() {
                ("Control computer".to_string(), scale_rgb((146, 160, 182), alpha_f))
            } else {
                (truncate_tail(rows.draft, fr, primary_px, max_text_w - 4.0 * scale), scale_rgb((244, 246, 250), alpha_f))
            };
            draw_text(&mut frame, fr, &shown, primary_px, (text_x * scale) as i32, baseline, col);
            if rows.typing_active && ((rows.seconds * 2.0) as u32).is_multiple_of(2) {
                let caret_offset = if rows.draft.is_empty() {
                    0.0
                } else {
                    buadive_cursor::typography::measure_text(&shown, primary_px, Some(fr)) / scale
                };
                paint.set_color(Color::from_rgba8(146, 199, 249, alpha));
                if let Some(caret) = rounded_rect(text_x + caret_offset + 1.5, cy - 7.0, 1.5, 14.0, 0.75) {
                    frame.fill_path(&caret, &paint, FillRule::Winding, transform, None);
                }
            }
        }
    } else if let Some(fb) = face_bold {
        // Leave room for a live correction, even when the current plan is long.
        let transcribing = rows.listening && !rows.partial.is_empty();
        let limit = if transcribing { max_text_w * 0.45 } else { max_text_w };
        let shown_primary = truncate_head(primary_label, fb, primary_px, limit);
        draw_text(
            &mut frame,
            fb,
            &shown_primary,
            primary_px,
            (text_x * scale) as i32,
            baseline,
            scale_rgb((248, 248, 252), alpha_f),
        );

        let primary_w = buadive_cursor::typography::measure_text(&shown_primary, primary_px, Some(fb));
        let rem_w = max_text_w - primary_w - 8.0 * scale;
        let inline_sub = if transcribing {
            rows.partial
        } else if phase == CompactPhase::Done && rows.show_compact_output {
            rows.clock
        } else {
            sub_label.trim()
        };
        if !inline_sub.is_empty() && rem_w > 34.0 * scale {
            if let Some(fr) = face_reg {
                let dot_prefix = "· ";
                let dot_w = buadive_cursor::typography::measure_text(dot_prefix, sub_px, Some(fr));
                let body_max = (rem_w - dot_w).max(20.0 * scale);
                let shown_body = if transcribing || phase == CompactPhase::Speaking {
                    truncate_tail(inline_sub, fr, sub_px, body_max)
                } else {
                    truncate_head(inline_sub, fr, sub_px, body_max)
                };
                let shown_sub = format!("{dot_prefix}{shown_body}");
                draw_text(
                    &mut frame,
                    fr,
                    &shown_sub,
                    sub_px,
                    (text_x * scale + primary_w + 6.0 * scale) as i32,
                    baseline,
                    scale_rgb(if transcribing { (195,195,201) } else { (156,156,164) }, alpha_f),
                );
            }
        }
    }

    // Expandable & Hideable Agent Output Drawer right below the compact bar!
    if extra_h > 10.0 && rows.show_compact_output && !rows.output.trim().is_empty() {
        let out_alpha = ((extra_h - 10.0) / 18.0).clamp(0.0, 1.0) * alpha_f;
        let out_a_u8 = (out_alpha * 255.0) as u8;
        let top_y = COMPACT_H as f32;

        // Subtle monochrome hairline separating header bar and output drawer
        paint.set_color(Color::from_rgba8(255, 255, 255, (24.0 * out_alpha) as u8));
        if let Some(sep) = rounded_rect(14.0, top_y, lw - 28.0, 1.0, 0.5) {
            frame.fill_path(&sep, &paint, FillRule::Winding, transform, None);
        }

        // Subtle monochrome "Hide" button tucked top-right of the output drawer
        let (hx0, hy0, hx1, hy1) = compact_hide_button_bounds(lw);
        paint.set_color(Color::from_rgba8(
            if hovered_hide { 58 } else { 30 },
            if hovered_hide { 58 } else { 30 },
            if hovered_hide { 64 } else { 34 },
            out_a_u8,
        ));
        if let Some(pill) = rounded_rect(hx0, hy0, hx1 - hx0, hy1 - hy0, 6.0) {
            frame.fill_path(&pill, &paint, FillRule::Winding, transform, None);
        }
        if let Some(fb) = face_bold {
            let hide_px = 10.2 * scale;
            let hw = buadive_cursor::typography::measure_text("Hide", hide_px, Some(fb));
            let hx = ((hx0 + hx1) * 0.5 * scale - hw * 0.5) as i32;
            let hy = (((hy0 + hy1) * 0.5 + 3.4) * scale) as i32;
            let col = if hovered_hide {
                scale_rgb((250, 250, 252), out_alpha)
            } else {
                scale_rgb((186, 186, 194), out_alpha)
            };
            draw_text(&mut frame, fb, "Hide", hide_px, hx, hy, col);
        }

        // Wrapped monochrome agent reply text
        if let Some(fr) = face_reg {
            let lines = compact_output_lines(rows.output, Some(fr), scale);
            let px = 11.8 * scale;
            for (i, line) in lines.iter().enumerate() {
                let ly = top_y + COMPACT_OUT_PAD_TOP + 11.5 + (i as f32) * COMPACT_OUT_LINE_H;
                if ly + 4.0 > lh {
                    break;
                }
                draw_text(
                    &mut frame,
                    fr,
                    line,
                    px,
                    (16.0 * scale) as i32,
                    (ly * scale) as i32,
                    scale_rgb((236, 236, 240), out_alpha),
                );
            }
        }
    }

    Some(frame)
}

#[test]
fn idle_drop_has_a_transparent_silhouette_and_blue_mark() {
    let frame = paint_idle_drop(2.0).unwrap();
    assert_eq!((frame.width(), frame.height()), (IDLE_W as u32 * 2, IDLE_H as u32 * 2));
    assert_eq!(frame.pixel(0, 59).unwrap().alpha(), 0);
    assert_eq!(frame.pixel(60, 0).unwrap(), Color::BLACK.to_color_u8().premultiply());
    assert!(frame.pixels().iter().any(|p| p.blue() > 200 && p.red() < 120));
}

fn paint_idle_drop(scale: f32) -> Option<Pixmap> {
    let mut frame = Pixmap::new((IDLE_W as f32 * scale).round() as u32, (IDLE_H as f32 * scale).round() as u32)?;
    // Concave shoulders meet the display edge, then flow into a rounded chin.
    let mut path = PathBuilder::new();
    path.move_to(0.0, 0.0);
    path.line_to(60.0, 0.0);
    path.cubic_to(54.0, 0.0, 53.0, 3.0, 52.0, 9.0);
    path.cubic_to(50.0, 23.0, 44.0, 30.0, 30.0, 30.0);
    path.cubic_to(16.0, 30.0, 10.0, 23.0, 8.0, 9.0);
    path.cubic_to(7.0, 3.0, 6.0, 0.0, 0.0, 0.0);
    path.close();
    let mut paint = Paint::default();
    paint.set_color(Color::BLACK);
    frame.fill_path(&path.finish()?, &paint, FillRule::Winding, Transform::from_scale(scale, scale), None);

    static LOGO: OnceLock<Option<Pixmap>> = OnceLock::new();
    let logo = LOGO.get_or_init(|| Pixmap::decode_png(include_bytes!("../../../assets/cursor.png")).ok()).as_ref()?;
    let ratio = 17.0 * scale / logo.height() as f32;
    let tx = 29.0 * scale - logo.width() as f32 * ratio * 0.5;
    frame.draw_pixmap(0, 0, logo.as_ref(), &PixmapPaint {
        quality: FilterQuality::Bicubic, ..Default::default()
    }, Transform::from_row(ratio, 0.0, 0.0, ratio, tx, 5.0 * scale), None);
    Some(frame)
}

#[allow(clippy::too_many_arguments)]
fn paint_notch(
    motion: NotchMotion,
    scale: f32,
    wave: &[f32; 16],
    rows: &NotchRows<'_>,
    expanded_row: Option<usize>,
    hovered_row: Option<usize>,
    hovered_stop: bool,
    hovered_hide: bool,
    stop_flashing: bool,
    regular: Option<&Font>,
    bold: Option<&Font>,
) -> Option<Pixmap> {
    let t = motion.open.value;
    if t < 0.01 {
        return paint_idle_drop(scale);
    }
    if rows.compact {
        return paint_compact_notch(
            motion,
            scale,
            wave,
            rows,
            hovered_stop,
            hovered_hide,
            stop_flashing,
            regular,
            bold,
        );
    }
    let extra_h = motion.drawer.value;
    let lw = motion.width();
    let lh = motion.height();
    let w = (lw * scale).round().max(1.0);
    let h = (lh * scale).round().max(1.0);
    let mut frame = Pixmap::new(w as u32, h as u32)?;

    // Pure borderless obsidian MacBook notch — ZERO white outline!
    let body = notch_path(w, h, (13.0 + t * 9.0) * scale, motion.lift.value)?;
    let mut paint = Paint::default();
    paint.set_color(Color::BLACK);
    paint.anti_alias = true;
    frame.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);

    let transform = Transform::from_scale(scale, scale);

    // Crisp BUA PNG logo on the left (present in both idle pill and Row 1 of expanded notch!)
    let logo_size = (15.0 + t * 3.0) * scale;
    let logo_x = (14.0 + t * 1.0) * scale;
    let logo_y = ((IDLE_H as f32 * 0.5) * (1.0 - t) + (ROW1_Y0 + ROW1_H * 0.5) * t) * scale
        - logo_size * 0.5;
    let logo_scale = logo_size / 256.0;
    frame.draw_pixmap(
        0,
        0,
        bua_logo_pixmap().as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        Transform::from_row(logo_scale, 0.0, 0.0, logo_scale, logo_x, logo_y),
        None,
    );

    // Monochrome level meter.
    let bars = 16usize;
    let wave_x0 = (IDLE_W as f32 * 0.5 - 12.0) * (1.0 - t) + 40.0 * t;
    let wave_cy = (IDLE_H as f32 * 0.5) * (1.0 - t) + (ROW1_Y0 + ROW1_H * 0.5) * t;
    for i in 0..bars {
        let u = i as f32 / (bars - 1) as f32;
        let a = wave[i];
        let ease = (u * std::f32::consts::PI).sin();
        let active_amp = if rows.listening { a } else { a * 0.25 };
        let height = 2.2 + t * (2.2 + active_amp * 13.5) * ease;
        let bx = wave_x0 + i as f32 * (2.8 + t * 0.35);
        let by = wave_cy - height * 0.5;
        let level = (101. + t * (67. + 72. * active_amp.min(1.))) as u8;
        paint.set_color(Color::from_rgba8(level, level, level, 245));
        let bar = rounded_rect(bx, by, 1.5, height, 0.75)?;
        frame.fill_path(&bar, &paint, FillRule::Winding, transform, None);
    }

    if motion.detail.value <= 0.58 {
        return Some(frame);
    }

    let alpha_f = reveal(motion.detail.value, 0.58);
    let alpha = (alpha_f * 255.0) as u8;
    let g = compute_row_geometry(expanded_row, extra_h);

    // Subtle hover/expanded row pill background (NO hard borders or divider lines!)
    for r in 0..4 {
        let is_exp = expanded_row == Some(r);
        let is_hov = hovered_row == Some(r);
        if is_exp || is_hov {
            let (y0, y1) = g.row_y[r];
            let rx0 = if r == 0 { 92.0 } else { 10.0 };
            let rx1 = if r == 0 { lw - 42.0 } else { lw - 10.0 };
            let bg_a = ((if is_exp { 36.0 } else { 22.0 }) * alpha_f) as u8;
            paint.set_color(Color::from_rgba8(255, 255, 255, bg_a));
            if let Some(bg) = rounded_rect(rx0, y0 + 1.0, (rx1 - rx0).max(20.0), (y1 - y0 - 2.0).max(12.0), 7.0) {
                frame.fill_path(&bg, &paint, FillRule::Winding, transform, None);
            }
        }
    }

    // Always show monochrome Stop kill-switch button whenever active (running, listening, or speaking)!
    let stop_active = rows.running || rows.listening || rows.speaking;
    if stop_active {
        let stop_cx = lw - 22.0;
        let stop_cy = ROW1_Y0 + ROW1_H * 0.5;
        let stop_r = 10.5;
        if let Some(circle) = PathBuilder::from_circle(stop_cx, stop_cy, stop_r) {
            let circle_color = if stop_flashing {
                Color::from_rgba8(240, 240, 244, alpha)
            } else if hovered_stop {
                Color::from_rgba8(62, 62, 68, alpha)
            } else {
                Color::from_rgba8(32, 32, 36, alpha)
            };
            paint.set_color(circle_color);
            frame.fill_path(&circle, &paint, FillRule::Winding, transform, None);
        }
        let sq_color = if stop_flashing {
            Color::from_rgba8(16, 16, 18, alpha)
        } else {
            Color::from_rgba8(250, 250, 252, alpha)
        };
        paint.set_color(sq_color);
        if let Some(sq) = rounded_rect(stop_cx - 3.6, stop_cy - 3.6, 7.2, 7.2, 1.8) {
            frame.fill_path(&sq, &paint, FillRule::Winding, transform, None);
        }
    }

    // A steady monochrome label and motion signature remain visible even before the first token.
    // Surface first-time CLI cold-start status and degraded/offline internet distinctly!
    let (phase_owned, active_row) = if let Some(net) = rows.network_badge.filter(|s| s.starts_with("Offline - retrying")) {
        (net.to_string(), 1usize)
    } else if rows.running {
        match rows.activity {
            Activity::StartingCli => (
                rows.cli_startup.unwrap_or("Starting CLI…").to_string(),
                1usize,
            ),
            Activity::Thinking => ("Thinking".to_string(), 1),
            Activity::Verifying => ("Verifying".to_string(), 1),
            Activity::Reading => ("Reading".to_string(), 2),
            Activity::Acting => ("Acting".to_string(), 2),
            Activity::Watching => ("Watching".to_string(), 2),
            Activity::Idle => ("Working".to_string(), 1),
        }
    } else if rows.speaking {
        ("Speaking".to_string(), 0)
    } else if let Some(cli) = rows.cli_startup {
        (cli.to_string(), 1usize)
    } else if let Some(net_badge) = rows.network_badge {
        (net_badge.to_string(), 1usize)
    } else if rows.listening {
        ("Listening".to_string(), 0)
    } else {
        (String::new(), 0)
    };
    let phase = phase_owned.as_str();
    let face = bold.or(regular);
    let badge_w = 34. + buadive_cursor::typography::measure_text(phase, 11. * scale, face) / scale;
    let badge_x = if stop_active { lw - 43. - badge_w } else { lw - 14. - badge_w };
    if !phase.is_empty() {
        paint.set_color(Color::from_rgba8(239, 239, 241, alpha));
        let badge = rounded_rect(badge_x, 9.5, badge_w, 21., 7.)?;
        frame.fill_path(&badge, &paint, FillRule::Winding, transform, None);
        // One restrained progress glyph, with a different cadence for action and thought.
        let turns = if rows.activity == Activity::Acting { 1.5 } else { 1. };
        let angle = rows.seconds * turns * std::f32::consts::TAU;
        for i in 0..10 {
            let a = angle + i as f32 * std::f32::consts::TAU / 10.;
            let x = badge_x + 12.5 + 4.2 * a.cos();
            let y = 20. + 4.2 * a.sin();
            let tick = PathBuilder::from_circle(x, y, 0.96)?;
            paint.set_color(Color::from_rgba8(19, 19, 21, ((50 + 22 * i) as f32 * alpha_f) as u8));
            frame.fill_path(&tick, &paint, FillRule::Winding, transform, None);
        }
        if let Some(f) = face {
            draw_text(&mut frame, f, phase, 11. * scale, ((badge_x + 23.) * scale) as i32,
                (24. * scale) as i32, scale_rgb((18, 18, 20), alpha_f));
        }
    }

    // Row 1: User spoken transcript / active goal (tail-truncated so newest spoken words stay in view)
    if let Some(f) = regular {
        draw_mic(&mut frame, 103., g.row_y[0].0 + 14., scale, alpha, rows.listening);
        let text_x = 116.0;
        let right = if phase.is_empty() { lw - 46. } else { badge_x - 10. };
        let max_w = (right - text_x - 14.).max(30.) * scale;
        let size = 13.0 * scale;
        let shown = if !rows.listening && !rows.running {
            "Muted".to_string()
        } else if rows.speech.is_empty() {
            "Listening…".to_string()
        } else {
            truncate_tail(rows.speech, f, size, max_w)
        };
        let col = if rows.listening && !rows.partial.is_empty() {
            scale_rgb((195,195,201), alpha_f)
        } else if rows.speech.is_empty() {
            scale_rgb((138, 138, 146), alpha_f)
        } else {
            scale_rgb((246, 246, 249), alpha_f)
        };
        let baseline = (g.row_y[0].0 + 18.5) * scale;
        draw_text(&mut frame, f, &shown, size, (text_x * scale) as i32, baseline as i32, col);
    }

    let row_specs = [
        (1, "Plan", rows.thinking, (215, 215, 220)),
        (2, "Tools", rows.tools, (184, 184, 192)),
        (3, "Reply", rows.output, (238, 238, 244)),
    ];
    for (r_idx, label, content, text_rgb) in row_specs {
        let (y0, y1) = g.row_y[r_idx];
        let cy = (y0 + y1) * 0.5;
        let active = r_idx == active_row;
        if active {
            let rail = rounded_rect(9., cy - 5., 2., 10., 1.)?;
            paint.set_color(Color::from_rgba8(222, 222, 226, alpha));
            frame.fill_path(&rail, &paint, FillRule::Winding, transform, None);
        }

        // Subtle micro tag ("Think", "Tools", "Reply")
        if let Some(fb) = bold.or(regular) {
            let tag_size = 10.2 * scale;
            draw_text(
                &mut frame,
                fb,
                label,
                tag_size,
                (17.0 * scale) as i32,
                ((cy + 3.6) * scale) as i32,
                scale_rgb(if active { (239, 239, 241) } else { (148, 148, 154) }, alpha_f),
            );
        }

        // Single-line compact content (head-truncated cleanly so replies & thoughts read left-to-right!)
        if let Some(f) = regular {
            let content_x = 59.0;
            let has_time = r_idx == 3 && !content.is_empty() && !rows.clock.is_empty();
            let inset = if has_time { 78. } else { 18. };
            if has_time {
                draw_text(&mut frame, f, rows.clock, 10.8 * scale, ((lw - 62.) * scale) as i32,
                    ((cy + 3.8) * scale) as i32, scale_rgb((155, 165, 173), alpha_f));
            }
            let max_w = (lw - inset - content_x).max(60.0) * scale;
            let size = if r_idx == 3 { 12.2 * scale } else { 11.6 * scale };
            let flat = content.trim().replace('\n', "  ");
            let display = if flat.is_empty() {
                if active { format!("{phase}…") } else { "—".into() }
            } else {
                truncate_head(&flat, f, size, max_w)
            };
            let col = if active {
                scale_rgb((233, 237, 245), alpha_f)
            } else if flat.is_empty() {
                scale_rgb((90, 90, 98), alpha_f)
            } else {
                scale_rgb(text_rgb, alpha_f)
            };
            draw_text(
                &mut frame,
                f,
                &display,
                size,
                (content_x * scale) as i32,
                ((cy + 4.0) * scale) as i32,
                col,
            );
        }
    }

    // Individually expanded row drawer (rendered softly inline right beneath the clicked row!)
    if let Some(er) = expanded_row {
        if extra_h > 6.0 {
            let (dy0, dy1) = g.detail_y;
            let drawer_h = (dy1 - dy0 - 4.0).max(8.0);
            paint.set_color(Color::from_rgba8(255, 255, 255, (14.0 * alpha_f) as u8));
            if let Some(box_p) = rounded_rect(12.0, dy0 + 1.0, lw - 24.0, drawer_h, 8.0) {
                frame.fill_path(&box_p, &paint, FillRule::Winding, transform, None);
            }
            if let Some(f) = regular {
                let lines = expanded_detail_lines(er, rows, Some(f), scale);
                let px = 11.5 * scale;
                let col = match er {
                    1 => scale_rgb((186, 186, 196), alpha_f),
                    2 => scale_rgb((196, 224, 220), alpha_f),
                    _ => scale_rgb((240, 240, 246), alpha_f),
                };
                for (i, line) in lines.iter().enumerate() {
                    let ly = dy0 + EXPAND_PAD_TOP + 12.0 + (i as f32) * EXPAND_LINE_H;
                    if ly + 3.0 > dy1 {
                        break;
                    }
                    draw_text(
                        &mut frame,
                        f,
                        line,
                        px,
                        (18.0 * scale) as i32,
                        (ly * scale) as i32,
                        col,
                    );
                }
            }
        }
    }

    // Action-receipt footer: route + latency strip, the product's signature line.
    if rows.receipt_mode == ReceiptDisplay::Full {
        if let Some(rc) = rows.receipt {
            let (fy0, fy1) = receipt_strip_y();
            let fcy = (fy0 + fy1) * 0.5;
            paint.set_color(Color::from_rgba8(255, 255, 255, (12.0 * alpha_f) as u8));
            if let Some(pill) = rounded_rect(12.0, fy0, lw - 24.0, fy1 - fy0, 7.0) {
                frame.fill_path(&pill, &paint, FillRule::Winding, transform, None);
            }
            let (ry, gg, by) = route_rgb(rc.route);
            paint.set_color(Color::from_rgba8(ry, gg, by, alpha));
            if let Some(dot) = PathBuilder::from_circle(25.0, fcy, 3.0) {
                frame.fill_path(&dot, &paint, FillRule::Winding, transform, None);
            }
            if let Some(f) = regular {
                let line = receipt_line(rc, f, scale, (lw - 80.0) * scale);
                draw_text(
                    &mut frame,
                    f,
                    &line,
                    11.2 * scale,
                    (38.0 * scale) as i32,
                    ((fcy + 3.8) * scale) as i32,
                    scale_rgb((203, 207, 213), alpha_f),
                );
            }
        }
    }

    // Keep the transcript, Stop and the timestamped reply available throughout the transition.
    let strength = rows.flash.map_or(0., |(_, a)| a) * alpha_f;
    if let Some((text, _)) = rows.flash {
        if let Some(f) = bold.or(regular) {
            let top = g.row_y[1].0;
            let bottom = if rows.output.is_empty() { g.row_y[3].1 } else { g.row_y[2].1 };
            let cover = rounded_rect(6., top, lw - 12., bottom - top, 10.)?;
            paint.set_color(Color::from_rgba8(0, 0, 0, (strength * 255.) as u8));
            frame.fill_path(&cover, &paint, FillRule::Winding, transform, None);
            let size = 19. * scale;
            let title = truncate_head(text, f, size, (lw - 50.) * scale);
            let width: f32 = buadive_cursor::typography::measure_text(&title, size, Some(f));
            let mut layer = Pixmap::new(w as u32, (36. * scale).ceil() as u32)?;
            draw_text(&mut layer, f, &title, size, ((w - width) * 0.5) as i32,
                (24. * scale) as i32, (246, 246, 248));
            let y = ((top + bottom) * 0.5 - 18. + (1. - strength) * 4.) * scale;
            let blur = (1. - strength) * 4. * scale;
            // A small, separable blur on the title only, never on the live controls.
            if blur >= 0.6 {
                for horizontal in [true, false] {
                    let src = layer.clone();
                    layer.fill(Color::TRANSPARENT);
                    for (k, weight) in [0.06, 0.24, 0.40, 0.24, 0.06].into_iter().enumerate() {
                        let delta = ((k as f32 - 2.) * blur * 0.65).round() as i32;
                        let (dx, dy) = if horizontal { (delta, 0) } else { (0, delta) };
                        layer.draw_pixmap(dx, dy, src.as_ref(), &PixmapPaint {
                            opacity: weight, blend_mode: tiny_skia::BlendMode::Plus, ..Default::default()
                        }, Transform::identity(), None);
                    }
                }
            }
            frame.draw_pixmap(0, y.round() as i32, layer.as_ref(), &PixmapPaint {
                opacity: strength, ..Default::default()
            }, Transform::identity(), None);
        }
    }
    Some(frame)
}

#[test]
fn notch_press_previews_then_continues_or_cancels() {
    for compact in [false, true] {
        let mut motion = NotchMotion::new(false);
        motion.pressed = true;
        for _ in 0..4 {
            motion.advance(false, compact, 0., 1. / 60., false);
        }
        let mut quick_tap = motion;
        quick_tap.pressed = false;
        quick_tap.advance(true, compact, 0., 1. / 60., false);
        assert!(quick_tap.width() > motion.width() && quick_tap.height() > motion.height());

        for _ in 0..60 {
            motion.advance(false, compact, 0., 1. / 60., false);
        }
        assert!(!motion.moving());
        assert_eq!(motion.width().round(), IDLE_W as f32 + 22.);
        assert_eq!(motion.height().round(), IDLE_H as f32 + 4.);
        assert_eq!(reveal(motion.open.value, 0.48), 0.);

        motion.pressed = false;
        let mut canceled = motion;
        for _ in 0..60 {
            motion.advance(true, compact, 0., 1. / 60., false);
            canceled.advance(false, compact, 0., 1. / 60., false);
        }
        assert_eq!(motion.width(), if compact { COMPACT_W } else { EXP_W } as f32);
        assert_eq!(canceled.width(), IDLE_W as f32);
        assert_eq!(canceled.height(), IDLE_H as f32);
    }
}

#[test]
fn notch_reverses_from_live_velocity_and_settles_at_idle() {
    let mut motion = NotchMotion::default();
    motion.advance(true, false, 60., 0.05, false);
    let before = motion.width();
    motion.advance(false, false, 0., 0.001, false);
    assert!(motion.width() > before && motion.width() - before < 5.);
    for _ in 0..90 {
        motion.advance(false, false, 0., 1. / 120., false);
        assert!(motion.width() >= IDLE_W as f32 && motion.height() >= IDLE_H as f32);
    }
    assert!(!motion.moving());
    assert_eq!((motion.width(), motion.height()), (IDLE_W as f32, IDLE_H as f32));
}

#[test]
fn notch_mode_changes_are_continuous_and_frame_rate_independent() {
    let sample = |hz| {
        let mut motion = NotchMotion::default();
        motion.advance(true, true, 0., 0., true);
        for _ in 0..hz / 10 {
            motion.advance(true, false, 0., 1. / hz as f32, false);
        }
        assert!((COMPACT_W as f32..EXP_W as f32).contains(&motion.width()));
        assert!((COMPACT_H as f32..EXP_BASE_H as f32).contains(&motion.height()));
        motion
    };
    let mut motion = sample(60);
    let fast = sample(120);
    assert!((motion.width() - fast.width()).abs() < 0.001);
    assert!((motion.height() - fast.height()).abs() < 0.001);
    assert!(motion.advance(true, true, 35., 0., true));
    assert_eq!((motion.width(), motion.height()), (COMPACT_W as f32, COMPACT_H as f32 + 35.));
    assert!(!motion.moving());
}

#[test]
fn action_flash_holds_through_a_burst_and_fades_out() {
    assert_eq!(flash_strength(0., 0.), 0.);
    assert_eq!(flash_strength(0.5, 0.5), 1.);
    assert_eq!(flash_strength(4., 0.01), 1.);
    assert_eq!(flash_strength(4., 2.), 0.);
}

#[test]
fn compact_notch_prioritizes_cli_startup_speaking_and_active_phases() {
    let base = NotchRows {
        flash: None,
        activity: Activity::Idle,
        clock: "",
        seconds: 0.25,
        speech: "",
        thinking: "",
        tools: "",
        tool_history: &[],
        output: "",
        show_compact_output: false,
        partial: "",
        network_badge: None,
        cli_startup: None,
        speaking: false,
        compact: true,
        running: false,
        listening: true,
        typing_active: false,
        draft: "",
        receipt: None,
        receipt_mode: ReceiptDisplay::Off,
    };
    let (p, lbl, _) = resolve_compact_phase(&base);
    assert!(p == CompactPhase::Listening && lbl == "Listening");

    assert_eq!(resolve_compact_phase(&NotchRows { listening: false, ..base }).1, "Muted");
    let retry = NotchRows {
        running: true,
        activity: Activity::Thinking,
        network_badge: Some("Offline - retrying 1/3"),
        ..base
    };
    assert_eq!(resolve_compact_phase(&retry).1, "Offline - retrying 1/3");

    let speaking = NotchRows {
        speaking: true,
        #[cfg(not(target_os = "linux"))]
        speech: "open youtube",
        #[cfg(target_os = "linux")]
        speech: "earlier request",
        #[cfg(target_os = "linux")]
        partial: "open youtube",
        ..base
    };
    let (p, lbl, sub) = resolve_compact_phase(&speaking);
    assert!(p == CompactPhase::Speaking && lbl == "Speaking" && sub == "open youtube");
    #[cfg(target_os = "linux")]
    assert!(resolve_compact_phase(&NotchRows { partial: "", ..speaking }).2.is_empty());

    let cli_boot = NotchRows {
        cli_startup: Some("Starting agy acp…"),
        activity: Activity::StartingCli,
        ..base
    };
    let (p, lbl, sub) = resolve_compact_phase(&cli_boot);
    assert!(p == CompactPhase::StartingCli && lbl == "Starting agy acp…" && sub == "First start");

    let acting = NotchRows {
        running: true,
        activity: Activity::Acting,
        flash: Some(("Clicking Search", 1.0)),
        ..base
    };
    let (p, lbl, sub) = resolve_compact_phase(&acting);
    assert!(p == CompactPhase::Acting && lbl == "Clicking Search" && sub.is_empty());
    let reading = NotchRows { running: true, activity: Activity::Reading, tools: "Capturing screen", ..base };
    assert_eq!(resolve_compact_phase(&reading).1, "Capturing screen");
    let planning = NotchRows { activity: Activity::Thinking, thinking: "Find the controls tab.\nNext.", ..reading };
    assert_eq!(resolve_compact_phase(&planning).1, "Find the controls tab.");
}

#[test]
fn compact_output_drawer_expands_hides_and_reappears_on_new_output() {
    let t1 = Instant::now();
    // 1. Agent publishes first reply -> drawer expands
    assert!(is_compact_output_visible("Calculator shows 100.", Some(t1), None));
    assert!(compact_output_target_h("Calculator shows 100.", true, None, 1.0) >= 34.0);

    // 2. User reads and clicks Hide -> that output stays hidden
    assert!(!is_compact_output_visible("Calculator shows 100.", Some(t1), Some(t1)));
    assert_eq!(compact_output_target_h("Calculator shows 100.", false, None, 1.0), 0.0);

    // 3. Agent publishes a brand-new output -> drawer automatically re-expands with new output!
    let t2 = t1 + Duration::from_millis(50);
    assert!(is_compact_output_visible("Opened YouTube and navigated to MrBeast.", Some(t2), Some(t1)));
    // 4. Replacing an unhidden output stays visible immediately
    assert!(is_compact_output_visible("New replacement output.", Some(t2), None));
    // 5. Cancellation notices never pop open a sticky output drawer
    assert!(!is_compact_output_visible("Cancelled by user.", Some(t2), None));
}

fn scale_rgb(rgb: (u8, u8, u8), a: f32) -> (u8, u8, u8) {
    (
        (rgb.0 as f32 * a) as u8,
        (rgb.1 as f32 * a) as u8,
        (rgb.2 as f32 * a) as u8,
    )
}

fn truncate_tail(text: &str, f: &Font, size: f32, max_w: f32) -> String {
    let mut width = 0.0;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices().rev() {
        width += char_advance(f, ch, size);
        if width > max_w {
            start = idx + ch.len_utf8();
            if let Some(boundary) = text[start..].find(char::is_whitespace) {
                if boundary < 16 {
                    start += boundary + 1;
                }
            }
            break;
        }
    }
    if start == 0 {
        text.to_string()
    } else {
        format!("…{}", text[start..].trim_start())
    }
}

fn truncate_head(text: &str, f: &Font, size: f32, max_w: f32) -> String {
    buadive_cursor::typography::fit(text, size, Some(f), max_w)
}

fn wrap_text_lines(
    text: &str,
    font: Option<&Font>,
    size: f32,
    max_w: f32,
    max_lines: usize,
) -> Vec<String> {
    let measure = |s: &str| buadive_cursor::typography::measure_text(s, size, font);
    let mut out: Vec<String> = Vec::new();
    let push_capped = |out: &mut Vec<String>, s: String| -> bool {
        out.push(s);
        if out.len() >= max_lines {
            if let Some(last) = out.last_mut() {
                if !last.ends_with('…') {
                    last.push('…');
                }
            }
            return true;
        }
        false
    };
    for para in text.lines() {
        let words: Vec<&str> = para.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut line = String::new();
        for word in words {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{} {}", line, word)
            };
            if measure(&candidate) <= max_w {
                line = candidate;
            } else {
                if !line.is_empty() {
                    if push_capped(&mut out, std::mem::take(&mut line)) {
                        return out;
                    }
                }
                if measure(word) <= max_w {
                    line = word.to_string();
                } else {
                    for ch in word.chars() {
                        let mut next = line.clone();
                        next.push(ch);
                        if !line.is_empty() && measure(&next) > max_w {
                            if push_capped(&mut out, std::mem::take(&mut line)) {
                                return out;
                            }
                        }
                        line.push(ch);
                    }
                }
            }
        }
        if !line.is_empty() {
            out.push(line);
            if out.len() >= max_lines {
                return out;
            }
        }
    }
    out
}

#[test]
fn floating_transition_reverses_without_resizing_the_notch() {
    let mut motion = NotchMotion::new(false);
    motion.advance(true, true, 35., 0., true);
    let size = (motion.width(), motion.height());
    assert!(!motion.lift.advance(1., 0.05, false));
    let halfway = motion.lift.value;
    assert!(halfway > 0. && halfway < 1. && motion.moving());
    motion.lift.advance(0., 0.001, false);
    assert!(motion.lift.value > halfway);
    for _ in 0..60 {
        motion.lift.advance(0., 1. / 60., false);
        assert!((0. ..=1.).contains(&motion.lift.value));
        assert_eq!(size, (motion.width(), motion.height()));
    }
    assert_eq!(motion.lift.value, 0.);
    assert!(!motion.moving());
    assert!(motion.lift.advance(1., 0., true));
    assert_eq!(motion.lift.value, 1.);
}

#[test]
fn floating_notch_rounds_the_top_without_changing_the_default() {
    for floating in [false, true] {
        for (w, h, r) in [(166, 26, 13.), (720, 240, 44.)] {
            let mut frame = Pixmap::new(w, h).unwrap();
            let path = notch_path(w as f32, h as f32, r, NotchMotion::new(floating).lift.value).unwrap();
            frame.fill_path(&path, &Paint::default(), FillRule::Winding, Transform::identity(), None);
            for x in [0, w - 1] {
                assert_eq!(frame.pixel(x, 0).unwrap().alpha(), if floating { 0 } else { 255 });
                assert_eq!(frame.pixel(x, h - 1).unwrap().alpha(), 0);
            }
            assert_eq!(frame.pixel(w / 2, 0).unwrap().alpha(), 255);
        }
    }
}

fn notch_path(w: f32, h: f32, bottom_r: f32, lift: f32) -> Option<tiny_skia::Path> {
    // Round the top as it detaches, keeping the lower corners clear of the upper ones.
    let top = bottom_r.min(w * 0.5).min(h * 0.5) * lift;
    let r = bottom_r.min(w * 0.45).min(h * 0.85).min(h - top);
    let mut pb = PathBuilder::new();
    pb.move_to(top, 0.);
    pb.line_to(w - top, 0.);
    pb.quad_to(w, 0., w, top);
    pb.line_to(w, h - r);
    pb.quad_to(w, h, w - r, h);
    pb.line_to(r, h);
    pb.quad_to(0., h, 0., h - r);
    pb.line_to(0., top);
    pb.quad_to(0., 0., top, 0.);
    pb.close();
    pb.finish()
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

#[test]
fn tray_menu_opens_or_quits_and_ignores_dismissal() {
    let run = |id| {
        let (open, quit) = (AtomicBool::new(false), AtomicBool::new(false));
        if let Some(command) = TrayCommand::from_id(id) {
            command.signal(&open, &quit);
        }
        (open.into_inner(), quit.into_inner())
    };
    assert_eq!(run(TrayCommand::Open.id()), (true, false));
    assert_eq!(run(TrayCommand::Quit.id()), (false, true));
    assert_eq!(run(0), (false, false), "0 means the menu was dismissed");
}

pub fn preview(path: &str) -> Result<()> {
    let regular = inter(false);
    let bold = inter(true);
    let levels = [
        0.1, 0.2, 0.45, 0.32, 0.9, 0.62, 0.25, 0.15, 0.72, 0.9, 0.52, 0.2, 0.16, 0.36, 0.21, 0.1,
    ];
    let history = vec![
        "Opening Paint".to_string(),
        "Drawing the roof and windows".to_string(),
    ];
    let rows = NotchRows {
        flash: None,
        activity: Activity::Idle,
        clock: "14:08:37",
        seconds: 0.35,
        speech: "Draw a house with a red roof",
        thinking: "Checking the roof and windows against the canvas.",
        tools: "Drawing the roof and windows",
        tool_history: &history,
        output: "Drew the house in Paint with a red roof and two windows.",
        show_compact_output: false,
        partial: "",
        network_badge: None,
        cli_startup: None,
        speaking: false,
        compact: false,
        running: false,
        listening: true,
        typing_active: false,
        draft: "",
        receipt: None,
        receipt_mode: ReceiptDisplay::Off,
    };
    let floating = AppConfig::load().floating_notch;
    let preview_motion = |compact, extra| {
        let mut motion = NotchMotion::new(floating);
        motion.advance(true, compact, extra, 0., true);
        motion
    };
    // Render detailed 4-row preview
    paint_notch(
        preview_motion(false, 0.0),
        1.5,
        &levels,
        &rows,
        None,
        None,
        false,
        false,
        false,
        regular,
        bold,
    )
    .ok_or_else(|| anyhow!("Could not paint notch"))?
    .save_png(path)?;

    for (activity, name) in [(Activity::Thinking, "thinking"), (Activity::Acting, "acting"),
        (Activity::Verifying, "verifying"), (Activity::Watching, "watching")] {
        let sample = NotchRows {
            flash: (activity == Activity::Acting).then_some(("Drawing the house", 1.)),
            activity, running: true, output: "", clock: "", thinking: "",
            tools: if activity == Activity::Watching { "Watching for changes…" } else { "Drawing the house…" },
            ..rows
        };
        paint_notch(preview_motion(false, 0.), 1.5, &levels, &sample, None, None, false, false, false,
            regular, bold).ok_or_else(|| anyhow!("Could not paint activity"))?
            .save_png(format!("{}-{name}.png", path.trim_end_matches(".png")))?;
    }

    // Render sleek monotone Compact Notch previews (including expandable/hideable output drawer!)
    let stem = path.trim_end_matches(".png");
    paint_idle_drop(3.0).ok_or_else(|| anyhow!("Idle droplet render failed"))?
        .save_png(format!("{stem}-idle.png"))?;
    let compact_samples = [
        ("typing", NotchRows {
            compact: true, typing_active: true, listening: false,
            speech: "", output: "", draft: "Open my calendar", ..rows
        }, 0.0),
        (
            "compact-speaking",
            NotchRows {
                compact: true,
                speaking: true,
                listening: true,
                running: false,
                speech: "open youtube and go to mrbeast",
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-listening",
            NotchRows {
                compact: true,
                speaking: false,
                listening: true,
                running: false,
                speech: "Listening…",
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-starting-cli",
            NotchRows {
                compact: true,
                activity: Activity::StartingCli,
                cli_startup: Some("Starting agy acp…"),
                listening: false,
                running: false,
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-offline",
            NotchRows {
                compact: true,
                running: true,
                listening: false,
                network_badge: Some("Offline - retrying 2/3"),
                ..rows
            },
            0.0,
        ),
        (
            "compact-thinking",
            NotchRows {
                listening: false,
                thinking: "Find the cursor controls",
                compact: true,
                activity: Activity::Thinking,
                running: true,
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-acting",
            NotchRows {
                compact: true,
                activity: Activity::Acting,
                running: true,
                flash: Some(("Clicking Search", 1.0)),
                tools: "Clicking Search…",
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-watching",
            NotchRows {
                compact: true,
                activity: Activity::Watching,
                running: true,
                tools: "Watching for changes…",
                output: "",
                ..rows
            },
            0.0,
        ),
        (
            "compact-output",
            NotchRows {
                compact: true,
                activity: Activity::Idle,
                running: false,
                listening: false,
                show_compact_output: true,
                output: "Calculator shows 25 × 4 = 100. Ready for your next command whenever you want.",
                ..rows
            },
            compact_output_target_h(
                "Calculator shows 25 × 4 = 100. Ready for your next command whenever you want.",
                true,
                regular,
                1.5,
            ),
        ),
    ];
    for (suffix, sample, eh) in compact_samples {
        paint_notch(preview_motion(true, eh), 1.5, &levels, &sample, None, None, false, false, false, regular, bold)
            .ok_or_else(|| anyhow!("Could not paint {suffix}"))?
            .save_png(format!("{stem}-{suffix}.png"))?;
    }

    // Also render expanded Row 4 (Output) preview alongside for visual verification!
    let extra = target_extra_height(Some(3), &rows, regular, 1.5);
    let exp_path = if let Some(stem) = path.strip_suffix(".png") {
        format!("{}-expanded.png", stem)
    } else {
        format!("{}-expanded.png", path)
    };
    paint_notch(
        preview_motion(false, extra),
        1.5,
        &levels,
        &rows,
        Some(3),
        Some(3),
        false,
        false,
        false,
        regular,
        bold,
    )
    .ok_or_else(|| anyhow!("Could not paint expanded notch"))?
    .save_png(&exp_path)?;
    Ok(())
}

/// Win32 uses physical pixels in a virtual desktop with a top-left origin.
#[cfg(any(windows, test))]
fn panel_origin(bounds: (i32, i32, i32, i32), width: i32, inset: i32) -> (i32, i32) {
    let (left, top, right, _) = bounds;
    (left + (right - left - width) / 2, top + inset)
}

#[test]
fn panel_tracks_equal_sized_displays_and_preserves_top_inset() {
    assert_eq!(panel_origin((0, 0, 1920, 1080), 166, 0), (877, 0));
    assert_eq!(panel_origin((-1920, 0, 0, 1080), 166, 0), (-1043, 0));
    assert_eq!(panel_origin((0, -1080, 1920, 0), 332, 20), (794, -1060));
    assert_eq!(panel_origin((1920, 120, 4480, 1560), 738, 15), (2831, 135));
}

#[cfg(test)]
#[path = "notch/walkthrough.rs"]
mod walkthrough;
