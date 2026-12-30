//! Real-time local reflex loop (C-next): tight capture→CV→input at 30-90 FPS for
//! games and real-time apps, bypassing the turn-by-turn agent loop entirely.
//!
//! A *profile* defines where to look (ROI) and what counts as a trigger; the loop
//! fires a key/mouse action the instant the detector crosses its threshold.
//! v1 ships the `dino` profile (Chrome offline dinosaur) plus the framework for
//! more. Detection runs on the 96x54 luma CV frame (~10KB), so all thresholds
//! are in CV pixels — cheap enough for <1ms per frame on top of ~3-6ms capture.
use buadive_cursor::{capture_luma_sized, send_hotkey};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ReflexConfig {
    /// Registry name — "dino", or user-chosen.
    pub name: String,
    /// Pixel ROI on screen; `None` = whole capture region (window/monitor).
    pub roi: Option<(i32, i32, i32, i32)>,
    /// Preferred capture hwnd for tagging; actions only fire while it is foreground.
    pub hwnd: isize,
    /// Target FPS, clamped 15..=90.
    pub fps: u32,
    /// Key combo sent on trigger ("space", "ctrl+x", ...).
    pub action: String,
    /// Detector parameters (profile-specific, see `profile_params`).
    pub params: ReflexParams,
    /// Capture resolution — 192x108 resolves small game sprites that are
    /// sub-pixel at the default 96x54 CV size. Cost is still a few ms.
    pub cv_w: u32,
    pub cv_h: u32,
    /// When true, triggers are counted but no keys are sent (testing/observation).
    pub dry_run: bool,
}

/// One captured luma frame at the configured resolution.
pub struct ReflexFrame {
    hwnd: isize,
    w: usize,
    h: usize,
    luma: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ReflexParams {
    /// Dino's x position as a fraction of frame width.
    pub dino_x_frac: f32,
    /// Half-width of the dino sprite in CV px — the scan starts past it so the
    /// sprite's own dark pixels never self-trigger.
    pub sprite_px: i32,
    /// Ground line row as a fraction of frame height.
    pub ground_row_frac: f32,
    /// Top of the obstacle scan band as a fraction of frame height.
    pub band_top_frac: f32,
    /// Jump when the obstacle's leading edge is within this many CV px of the dino.
    pub jump_gap_px: i32,
    /// Luma below this counts as "dark" (obstacle/dino sprite).
    pub dark_luma: u8,
    /// Minimum dark pixels in a column to count as obstacle.
    pub min_dark_px: usize,
    /// Minimum ms between actions (anti-spam / air time).
    pub cooldown_ms: u64,
    /// Skip detection unless at least this fraction of frame pixels are near-white.
    /// Guards against false triggers in text-heavy apps (the dino scene is mostly white).
    pub min_white_frac: f32,
    /// No actions may fire during the first N ms after start (focus settle time).
    pub arm_after_ms: u64,
    /// Calibrate the play lane from the frame itself (ground line + lane extent +
    /// dino anchor) instead of trusting fixed window fractions — required because
    /// the game is a small centered box inside a full browser window.
    pub auto_lane: bool,
    /// "Ink" = pixels differing from the estimated background by more than this
    /// luma delta. Works for BOTH themes: dark sprites on white AND light sprites
    /// on dark (Brave/Chrome dark mode renders dino light-on-dark).
    pub ink_delta: u8,
    /// "Line" = pixels differing from background by more than this smaller delta.
    /// The ground strip is only ~bg+15..45 — too dim for ink_delta — so ground
    /// calibration uses this threshold instead.
    pub line_delta: u8,
}

impl Default for ReflexParams {
    fn default() -> Self {
        Self {
            dino_x_frac: 0.10,
            sprite_px: 0,
            ground_row_frac: 0.82,
            band_top_frac: 0.50,
            jump_gap_px: 15,
            dark_luma: 120,
            min_dark_px: 2,
            cooldown_ms: 420,
            min_white_frac: 0.0,
            arm_after_ms: 500,
            auto_lane: false,
            ink_delta: 60,
            line_delta: 12,
        }
    }
}

#[derive(Debug, Default)]
pub struct ReflexStats {
    pub frames: u64,
    pub actions: u64,
    pub foreground_misses: u64,
    pub capture_us_total: u64,
    pub detect_us_total: u64,
    pub last_gap_px: i32,
    /// Triggers observed while `dry_run` was set (or total fires otherwise).
    pub would_fire: u64,
    /// Calibration attempts that found no lane (auto_lane profiles only).
    pub lane_missing: u64,
    /// Calibration attempts that found a lane.
    pub lane_found: u64,
    /// Consecutive capture failures (window gone/minimized/GDI error).
    pub capture_fails: u64,
    /// Last measured white fraction ×1000 (scene-gate telemetry).
    pub last_white_x1000: u32,
    pub started: Option<Instant>,
}

pub struct ReflexHandle {
    pub name: String,
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<ReflexStats>>,
}

static REGISTRY: std::sync::LazyLock<Mutex<HashMap<String, Arc<ReflexHandle>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> std::sync::MutexGuard<'static, HashMap<String, Arc<ReflexHandle>>> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// Title substrings used to auto-locate a profile's target window when the user
/// doesn't name one — checked before falling back to the foreground window.
pub fn window_hints(profile: &str) -> Vec<&'static str> {
    match profile {
        "dino" => vec!["dino", "offline"],
        _ => vec![],
    }
}

/// Cross-process status: the in-memory registry only lives as long as the host
/// process, so the loop also mirrors its status line to a temp file that any
/// `buadive run "reflex status"` can read.
fn status_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("divezero-reflex-{name}.status"))
}

fn write_status_file(name: &str, line: &str) {
    let _ = std::fs::write(status_path(name), line);
}

fn remove_status_file(name: &str) {
    let _ = std::fs::remove_file(status_path(name));
}

fn status_files() -> Vec<String> {
    let mut names = Vec::new();
    let fresh_after = std::time::SystemTime::now() - std::time::Duration::from_secs(20);
    if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            let Some(rest) = fname.strip_prefix("divezero-reflex-") else { continue };
            let Some(name) = rest.strip_suffix(".status") else { continue };
            // A live loop rewrites its file every 500ms; anything older than 20s
            // belongs to a dead process and must not show up as "running".
            let fresh = e
                .metadata()
                .and_then(|m| m.modified())
                .map(|t| t > fresh_after)
                .unwrap_or(false);
            if fresh {
                names.push(name.to_string());
            } else {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    names
}

/// Built-in profiles. `dino` = Chrome/Brave/Edge offline dinosaur (chrome://dino,
/// brave://dino, edge://dino or the internet-offline page).
pub fn profiles() -> Vec<(&'static str, &'static str)> {
    vec![
        ("dino", "Chrome offline dinosaur — jumps obstacles with Space"),
    ]
}

pub fn profile_params(name: &str) -> ReflexParams {
    match name {
        // Chrome/Brave/Edge offline dinosaur: the game is a small centered box
        // inside a full browser window, so detection auto-calibrates the lane
        // (ground line, lane extent, dino anchor) and adapts to light/dark theme
        // via background-relative "ink" pixels. No white-scene gate — lane
        // calibration is the gate.
        "dino" => ReflexParams {
            sprite_px: 6,
            band_top_frac: 0.40,
            jump_gap_px: 25,
            min_dark_px: 3,
            min_white_frac: 0.0,
            auto_lane: true,
            ink_delta: 60,
            ..Default::default()
        },
        _ => ReflexParams::default(),
    }
}

/// Fraction of pixels with luma above `white_luma`. One pass over the frame.
fn white_fraction(frame: &ReflexFrame, white_luma: u8) -> f32 {
    if frame.luma.is_empty() {
        return 0.0;
    }
    let white = frame.luma.iter().filter(|&&l| l >= white_luma).count();
    white as f32 / frame.luma.len() as f32
}

/// Column scan: returns the x (CV px) of the obstacle's leading edge — the first
/// column right of the dino with >= `min_dark_px` dark pixels in the band —
/// plus the dark-pixel count there. `None` when the lane is clear.
fn obstacle_edge(frame: &ReflexFrame, p: &ReflexParams) -> Option<(usize, usize)> {
    let w = frame.w;
    let h = frame.h;
    if w == 0 || h == 0 || frame.luma.len() < w * h {
        return None;
    }
    let dino_x = ((p.dino_x_frac * w as f32) as usize).saturating_add(p.sprite_px.max(0) as usize);
    let ground = (p.ground_row_frac * h as f32) as usize;
    let band_top = (p.band_top_frac * h as f32) as usize;
    let band_bot = ground.saturating_sub(1).min(h.saturating_sub(1));
    if band_top >= band_bot || dino_x >= w {
        return None;
    }
    for x in dino_x..w {
        let mut dark = 0usize;
        for y in band_top..=band_bot {
            if frame.luma[y * w + x] < p.dark_luma {
                dark += 1;
                if dark >= p.min_dark_px {
                    return Some((x, dark));
                }
            }
        }
    }
    None
}

/// One detector step: returns the gap (CV px) between the dino's front edge and
/// the obstacle's leading edge, or `None` when clear. Pure — unit-testable
/// without a screen.
pub fn detect_gap(frame: &ReflexFrame, p: &ReflexParams) -> Option<i32> {
    let edge = obstacle_edge(frame, p)?;
    let front = (p.dino_x_frac * frame.w as f32) as i32 + p.sprite_px;
    Some(edge.0 as i32 - front)
}

/// Calibrated play-lane geometry, in CV pixels.
#[derive(Debug, Clone, Copy)]
pub struct LaneGeom {
    /// X of the dino's front edge (right side of its sprite).
    pub dino_front: i32,
    /// Right edge of the lane (obstacles enter here).
    pub scan_right: i32,
    /// Top of the obstacle scan band.
    pub band_top: i32,
    /// Top row of the ground band itself.
    pub ground_top: i32,
    /// Bottom row of the ground band.
    pub ground_bot: i32,
    /// Estimated background luma — sprite ink deviates from this by ink_delta.
    pub bg: u8,
    /// Median luma of the ground band — grounded sprites must ALSO differ from
    /// this, otherwise the ground line itself reads as ink on light themes.
    pub ground_luma: u8,
}

/// Median luma over a strided sample — the scene background.
fn estimate_bg(luma: &[u8], w: usize, h: usize) -> u8 {
    let mut samples: Vec<u8> = Vec::with_capacity(1024);
    let step_x = (w / 32).max(1);
    let step_y = (h / 32).max(1);
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            samples.push(luma[y * w + x]);
            x += step_x;
        }
        y += step_y;
    }
    if samples.is_empty() {
        return 0;
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}

/// Finds the dino lane in a frame, theme-agnostic. Two thresholds off the
/// estimated background:
/// - `line` (small delta): the ground strip — a ~10px band only ~15-45 luma off
///   bg, too dim for sprite ink. Found as the longest contiguous run in rows
///   30-80% of the frame, then expanded into a band.
/// - `ink` (large delta): sprites/text — the dino is the leftmost ink blob in
///   the lane's left third, hugging the bottom of the ground band (feet rows),
///   which excludes floating score text higher up.
/// Returns `None` when no convincing lane exists (e.g. browser chrome only).
pub fn calibrate_lane(frame: &ReflexFrame, ink_delta: u8, line_delta: u8) -> Option<LaneGeom> {
    let w = frame.w as i32;
    let h = frame.h as i32;
    if w < 32 || h < 24 || frame.luma.len() < (w * h) as usize {
        return None;
    }
    let bg = estimate_bg(&frame.luma, frame.w, frame.h);
    let luma_at = |x: i32, y: i32| frame.luma[y as usize * w as usize + x as usize];
    let line = |x: i32, y: i32| luma_at(x, y).abs_diff(bg) > line_delta;

    // Ground band: longest contiguous `line` run within central columns.
    let y0 = h * 30 / 100;
    let y1 = h * 80 / 100;
    let x0 = w * 10 / 100;
    let x1 = w * 90 / 100;
    let mut best_y = 0i32;
    let mut best_run = 0i32;
    let mut best_lx = 0i32;
    let mut best_rx = 0i32;
    for y in y0..=y1 {
        let mut run_start = -1i32;
        for x in x0..=x1 {
            if line(x, y) {
                if run_start < 0 {
                    run_start = x;
                }
            } else if run_start >= 0 {
                let len = x - run_start;
                if len > best_run {
                    best_run = len;
                    best_y = y;
                    best_lx = run_start;
                    best_rx = x - 1;
                }
                run_start = -1;
            }
        }
        if run_start >= 0 {
            let len = x1 + 1 - run_start;
            if len > best_run {
                best_run = len;
                best_y = y;
                best_lx = run_start;
                best_rx = x1;
            }
        }
    }
    // The lane must span a meaningful contiguous width — text/UI lines break.
    if best_run < w / 8 || best_run < 30 {
        return None;
    }

    // Expand the single best row into the full ground band: keep extending while
    // most pixels across the lane extent still read as `line`.
    let lane_w = best_rx - best_lx + 1;
    let row_line_frac = |y: i32| -> f32 {
        let mut on = 0i32;
        for x in best_lx..=best_rx {
            if line(x, y) {
                on += 1;
            }
        }
        on as f32 / lane_w as f32
    };
    let mut ground_top = best_y;
    while ground_top > y0 && row_line_frac(ground_top - 1) > 0.5 {
        ground_top -= 1;
    }
    let mut ground_bot = best_y;
    while ground_bot < y1 && row_line_frac(ground_bot + 1) > 0.5 {
        ground_bot += 1;
    }

    // Ground luma first: the anchor and obstacle scans need it to exclude
    // ground-line pixels from "sprite ink" on light themes.
    let mut gs: Vec<u8> = Vec::with_capacity((lane_w * (ground_bot - ground_top + 1)) as usize);
    for y in ground_top..=ground_bot {
        for x in best_lx..=best_rx {
            gs.push(luma_at(x, y));
        }
    }
    gs.sort_unstable();
    let ground_luma = gs[gs.len() / 2];

    // Dino anchor: leftmost column in the lane's left third with sprite ink in
    // the bottom ~10px above/at the ground — the sprite's feet. Score/game-over
    // text sits higher and is excluded; obstacles reaching this zone are close
    // enough that anchoring on them still jumps correctly.
    // Fallback: at game over the dino is gone, but the frozen obstacles remain
    // — estimate the front edge at ~1/8 into the lane so detection (and the
    // auto-restart jump) keeps working.
    let foot_top = (ground_bot - 10).max(0);
    let dx1 = best_lx + lane_w / 3;
    let probe = ReflexParams { ink_delta, line_delta, ..Default::default() };
    let probe_lane = LaneGeom {
        dino_front: 0,
        scan_right: best_rx,
        band_top: 0,
        ground_top,
        ground_bot,
        bg,
        ground_luma,
    };
    let mut dino_col = -1i32;
    'col: for x in best_lx..=dx1 {
        let mut hits = 0i32;
        for y in foot_top..=ground_bot {
            if sprite_px(&frame.luma, frame.w, x, y, &probe_lane, &probe) {
                hits += 1;
                if hits >= 3 {
                    dino_col = x;
                    break 'col;
                }
            }
        }
    }
    let dino_front = if dino_col >= 0 {
        // Measure the sprite's actual width: walk right while columns still
        // carry feet-zone ink, so the scan starts past the dino's right edge
        // and the sprite can never self-trigger.
        let mut right = dino_col;
        let mut misses = 0i32;
        for x in dino_col..=(dx1 + lane_w / 4).min(best_rx) {
            let mut hits = 0i32;
            for y in foot_top..=ground_bot {
                if sprite_px(&frame.luma, frame.w, x, y, &probe_lane, &probe) {
                    hits += 1;
                }
            }
            if hits >= 2 {
                right = x;
                misses = 0;
            } else {
                misses += 1;
                if misses > 2 {
                    break;
                }
            }
        }
        right + 3
    } else {
        best_lx + (lane_w / 8).max(10)
    };

    Some(LaneGeom {
        dino_front,
        scan_right: best_rx,
        // Obstacles (cacti) stand on the ground; pterodactyls fly up to ~15px
        // above it at this capture scale.
        band_top: (ground_top - 18).max(0),
        ground_top,
        ground_bot,
        bg,
        ground_luma,
    })
}

/// True sprite pixel: differs from BOTH the scene background and the ground
/// band by meaningful margins — excludes ground-line pixels on any theme.
fn sprite_px(l: &[u8], w: usize, x: i32, y: i32, lane: &LaneGeom, p: &ReflexParams) -> bool {
    let v = l[y as usize * w + x as usize];
    v.abs_diff(lane.bg) > p.ink_delta && v.abs_diff(lane.ground_luma) > p.line_delta * 2
}

/// Lane-mode detection: first column right of the dino front with enough sprite
/// ink in the calibrated band (above the ground AND inside it — cacti overlap
/// the ground rows). Returns gap in CV px.
pub fn detect_gap_lane(frame: &ReflexFrame, p: &ReflexParams, lane: &LaneGeom) -> Option<i32> {
    let w = frame.w as usize;
    let h = frame.h as usize;
    if w == 0 || h == 0 || frame.luma.len() < w * h {
        return None;
    }
    // Grounded-obstacle rule: a column counts only if its sprite ink reaches
    // the bottom ~6 rows of the band. Cacti stand on the ground; score and
    // "GAME OVER" text floats ~9px above it and is excluded. (Pterodactyls
    // fly higher and are missed in v1 — noted limitation.)
    let foot_zone = (lane.ground_bot - 6).max(lane.band_top);
    for x in lane.dino_front..lane.scan_right {
        let mut ink = 0usize;
        let mut grounded = false;
        for y in lane.band_top..=lane.ground_bot {
            if sprite_px(&frame.luma, w, x, y, lane, p) {
                ink += 1;
                if y >= foot_zone {
                    grounded = true;
                }
                if ink >= p.min_dark_px && grounded {
                    return Some(x - lane.dino_front);
                }
            }
        }
    }
    None
}

fn run_loop(cfg: ReflexConfig, stop: Arc<AtomicBool>, stats: Arc<Mutex<ReflexStats>>) {
    let frame_dur = Duration::from_secs_f64(1.0 / cfg.fps.clamp(15, 90) as f64);
    let started = Instant::now();
    let mut last_write = Instant::now() - Duration::from_secs(10);
    let mut last_fire = Instant::now() - Duration::from_secs(10);
    let mut lane: Option<LaneGeom> = None;
    let mut since_cal = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let t0 = Instant::now();
        let captured = capture_luma_sized(
            Some(cfg.hwnd),
            cfg.roi,
            cfg.cv_w as i32,
            cfg.cv_h as i32,
        );
        let frame = match captured {
            Ok((hwnd, luma)) => ReflexFrame {
                hwnd: if hwnd == 0 { cfg.hwnd } else { hwnd },
                w: cfg.cv_w as usize,
                h: cfg.cv_h as usize,
                luma,
            },
            Err(_) => {
                stats.lock().unwrap_or_else(|e| e.into_inner()).capture_fails += 1;
                thread::sleep(frame_dur);
                continue;
            }
        };
        let cap_us = t0.elapsed().as_micros() as u64;
        let dt0 = Instant::now();

        // Safety gates: armed only after settle time; scene must look like the
        // profile's expected background; target must stay foreground.
        let armed = started.elapsed() >= Duration::from_millis(cfg.params.arm_after_ms);
        let white_frac = white_fraction(&frame, 200);
        let white_x1000 = (white_frac * 1000.0) as u32;
        let scene_ok = cfg.params.min_white_frac <= 0.0 || white_frac >= cfg.params.min_white_frac;
        let foreground_ok = cfg.hwnd == 0 || frame.hwnd == cfg.hwnd || frame.hwnd == 0;
        let gap = if armed && scene_ok {
            if cfg.params.auto_lane {
                // Recalibrate every ~0.5s at 60fps — the lane is static but the
                // window may be resized/moved mid-session. A failed calibration
                // (e.g. dino airborne mid-jump, feet off the ground) keeps the
                // previous lane: geometry is static, and dropping to None would
                // blind the detector for half a second per jump.
                if since_cal >= 30 || lane.is_none() {
                    if let Some(l) = calibrate_lane(&frame, cfg.params.ink_delta, cfg.params.line_delta) {
                        lane = Some(l);
                        stats.lock().unwrap_or_else(|e| e.into_inner()).lane_found += 1;
                    } else {
                        stats.lock().unwrap_or_else(|e| e.into_inner()).lane_missing += 1;
                    }
                    since_cal = 0;
                } else {
                    since_cal += 1;
                }
                lane.and_then(|l| detect_gap_lane(&frame, &cfg.params, &l))
            } else {
                detect_gap(&frame, &cfg.params)
            }
        } else {
            None
        };
        let detect_us = dt0.elapsed().as_micros() as u64;

        {
            let mut st = stats.lock().unwrap_or_else(|e| e.into_inner());
            st.frames += 1;
            st.capture_us_total += cap_us;
            st.detect_us_total += detect_us;
            st.last_gap_px = gap.unwrap_or(-1);
            st.last_white_x1000 = white_x1000;
            if !foreground_ok {
                st.foreground_misses += 1;
            }
            if last_write.elapsed() >= Duration::from_millis(500) {
                // The status file doubles as a remote stop flag: if another
                // process deleted it, this loop terminates on the next tick
                // (before the rewrite below could resurrect it).
                if !status_path(&cfg.name).exists() {
                    break;
                }
                last_write = Instant::now();
                let elapsed = st.started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
                let fps = if elapsed > 0.2 { st.frames as f64 / elapsed } else { 0.0 };
                let cap_ms = if st.frames > 0 {
                    st.capture_us_total as f64 / st.frames as f64 / 1000.0
                } else {
                    0.0
                };
                write_status_file(
                    &cfg.name,
                    &format!(
                        "reflex '{}' (pid {}): {:.1} fps, {} frames, {:.1}ms capture avg, {} actions, last gap {}px, {} fg skips, {} cap fails, white {:.2}, lane {}/{}",
                        cfg.name,
                        std::process::id(),
                        fps,
                        st.frames,
                        cap_ms,
                        st.actions,
                        st.last_gap_px,
                        st.foreground_misses,
                        st.capture_fails,
                        st.last_white_x1000 as f32 / 1000.0,
                        st.lane_found,
                        st.lane_found + st.lane_missing
                    ),
                );
            }
        }

        if let Some(gap) = gap {
            if gap >= 0 && gap <= cfg.params.jump_gap_px && foreground_ok
                && last_fire.elapsed() >= Duration::from_millis(cfg.params.cooldown_ms)
            {
                let fired = if cfg.dry_run {
                    true
                } else {
                    send_hotkey(&cfg.action).is_ok()
                };
                if fired {
                    last_fire = Instant::now();
                    let mut st = stats.lock().unwrap_or_else(|e| e.into_inner());
                    st.actions += 1;
                    if cfg.dry_run {
                        st.would_fire += 1;
                    }
                }
            }
        }

        let elapsed = t0.elapsed();
        if elapsed < frame_dur {
            thread::sleep(frame_dur - elapsed);
        }
    }
}

/// Start (or replace) a reflex loop. Returns a human-readable status line.
pub fn start(cfg: ReflexConfig) -> Result<String, String> {
    let name = cfg.name.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Err("reflex profile needs a name".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Mutex::new(ReflexStats {
        started: Some(Instant::now()),
        ..Default::default()
    }));
    {
        let mut map = registry();
        if let Some(old) = map.get(&name) {
            old.stop.store(true, Ordering::Relaxed);
        }
        map.insert(
            name.clone(),
            Arc::new(ReflexHandle {
                name: name.clone(),
                stop: stop.clone(),
                stats: stats.clone(),
            }),
        );
    }
    let cfg_t = cfg.clone();
    // Create the status file up-front so the loop's remote-stop check sees it
    // and other processes can find this loop immediately.
    write_status_file(&name, &format!("reflex '{name}' (pid {}): starting", std::process::id()));
    if let Err(e) = thread::Builder::new()
        .name(format!("reflex-{name}"))
        .spawn(move || run_loop(cfg_t, stop, stats))
    {
        remove_status_file(&name);
        return Err(format!("failed to spawn reflex thread: {e}"));
    }
    Ok(format!("reflex '{name}' running at {} fps", cfg.fps))
}

/// Stop a reflex loop — works cross-process: deleting the status file makes the
/// owning loop self-terminate on its next frame (~16ms), and the in-process
/// registry stop covers loops owned by this process.
pub fn stop(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let remote = status_files().contains(&name);
    remove_status_file(&name);
    let mut map = registry();
    if let Some(h) = map.remove(&name) {
        h.stop.store(true, Ordering::Relaxed);
        return true;
    }
    remote
}

/// Stop every running reflex loop, in this process and in other processes
/// (via their status files). Returns the number of loops signalled.
pub fn stop_all() -> usize {
    let remote = status_files();
    for name in &remote {
        remove_status_file(name);
    }
    let mut map = registry();
    let local = map.len();
    for (_, h) in map.drain() {
        h.stop.store(true, Ordering::Relaxed);
    }
    local + remote.len()
}

pub fn status(name: &str) -> Option<String> {
    let name = name.trim().to_ascii_lowercase();
    {
        let map = registry();
        if let Some(h) = map.get(&name) {
            let st = h.stats.lock().unwrap_or_else(|e| e.into_inner());
            let elapsed = st.started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
            let fps = if elapsed > 0.2 { st.frames as f64 / elapsed } else { 0.0 };
            let cap_ms = if st.frames > 0 {
                st.capture_us_total as f64 / st.frames as f64 / 1000.0
            } else {
                0.0
            };
            return Some(format!(
                "reflex '{name}': {:.1} fps ({} frames, {:.1}ms capture avg), {} actions, last gap {}px, {} fg skips, {} cap fails, white {:.2}, lane {}/{}",
                fps, st.frames, cap_ms, st.actions, st.last_gap_px, st.foreground_misses,
                st.capture_fails, st.last_white_x1000 as f32 / 1000.0,
                st.lane_found, st.lane_found + st.lane_missing
            ));
        }
    }
    // Cross-process: read the status file the owning loop mirrors out.
    std::fs::read_to_string(status_path(&name))
        .ok()
        .map(|s| format!("{} (reported by another process — may be stale)", s.trim()))
}

/// Running reflex names — union of this process's registry and status files
/// left by other processes.
pub fn list() -> Vec<String> {
    let mut names: Vec<String> = registry().keys().cloned().collect();
    for n in status_files() {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// Only loops owned by THIS process — used by `run` to decide whether to stay
/// alive (status files from other processes must not keep a status/stop run
/// blocked forever).
pub fn list_local() -> Vec<String> {
    registry().keys().cloned().collect()
}

/// Build a ReflexConfig from tool args. `window` resolves via executor-supplied
/// hwnd/roi already computed; this only validates profile + numeric args.
pub fn config_from_args(args: &Value, hwnd: isize, roi: Option<(i32, i32, i32, i32)>) -> Result<ReflexConfig, String> {
    let profile = args
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("dino")
        .to_ascii_lowercase();
    if !profiles().iter().any(|(n, _)| *n == profile) {
        return Err(format!(
            "unknown reflex profile '{profile}' — available: {}",
            profiles().iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
        ));
    }
    let fps = args.get("fps").and_then(Value::as_u64).unwrap_or(60).clamp(15, 90) as u32;
    let action = args
        .get("key")
        .or_else(|| args.get("action_key"))
        .and_then(Value::as_str)
        .unwrap_or("space")
        .to_string();
    let mut params = profile_params(&profile);
    if let Some(v) = args.get("jump_gap_px").and_then(Value::as_i64) {
        params.jump_gap_px = v.clamp(4, 60) as i32;
    }
    if let Some(v) = args.get("cooldown_ms").and_then(Value::as_u64) {
        params.cooldown_ms = v.clamp(100, 2000);
    }
    let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
    let cv_w = args.get("cv_w").and_then(Value::as_u64).unwrap_or(384).clamp(96, 384) as u32;
    let cv_h = args.get("cv_h").and_then(Value::as_u64).unwrap_or(216).clamp(54, 216) as u32;
    Ok(ReflexConfig {
        name: profile,
        roi,
        hwnd,
        fps,
        action,
        params,
        cv_w,
        cv_h,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TW: usize = 96;
    const TH: usize = 54;

    fn frame_with_obstacle_at(x: usize) -> ReflexFrame {
        // 96x54 all-white frame, dark 6x10 obstacle block at column x, rows 30..40.
        let mut luma = vec![240u8; TW * TH];
        for y in 30..40 {
            for dx in 0..6 {
                luma[y * TW + x + dx] = 60;
            }
        }
        ReflexFrame { hwnd: 1, w: TW, h: TH, luma }
    }

    #[test]
    fn detects_obstacle_edge_and_gap() {
        let p = ReflexParams::default();
        // dino_x ≈ 9 (0.10*96), obstacle at x=40 → gap 31 → no jump (jump_gap=15)
        let f = frame_with_obstacle_at(40);
        assert_eq!(detect_gap(&f, &p), Some(31));
        // obstacle at x=20 → gap 11 → inside jump range
        let f2 = frame_with_obstacle_at(20);
        assert_eq!(detect_gap(&f2, &p), Some(11));
        // clear frame → None
        let clear = ReflexFrame { hwnd: 1, w: TW, h: TH, luma: vec![240u8; TW * TH] };
        assert_eq!(detect_gap(&clear, &p), None);
    }

    #[test]
    fn ignores_dark_pixels_above_band() {
        let p = ReflexParams::default();
        // dark blob at rows 5..10 (sky — e.g. a bird high up is still in band? band_top=27)
        let mut luma = vec![240u8; TW * TH];
        for y in 5..10 {
            for x in 40..46 {
                luma[y * TW + x] = 60;
            }
        }
        let f = ReflexFrame { hwnd: 1, w: TW, h: TH, luma };
        assert_eq!(detect_gap(&f, &p), None, "sky pixels must not trigger");
    }

    #[test]
    fn calibrates_lane_and_detects_gap() {
        // 192x108 synthetic dino scene: white bg, ground line at y=80 spanning
        // x=60..170, dino blob at x=70..77 (rows 60..79), cactus at x=140..145.
        let w = 192usize;
        let h = 108usize;
        let mut luma = vec![240u8; w * h];
        for x in 60..=170 {
            luma[80 * w + x] = 100; // ground line
        }
        for y in 60..80 {
            for x in 70..78 {
                luma[y * w + x] = 60; // dino
            }
            for x in 140..146 {
                luma[y * w + x] = 60; // cactus
            }
        }
        let f = ReflexFrame { hwnd: 1, w, h, luma };
        let lane = calibrate_lane(&f, 60, 12).expect("lane should calibrate");
        assert_eq!(lane.ground_bot, 80);
        assert!(lane.dino_front >= 74 && lane.dino_front <= 82, "dino_front={}", lane.dino_front);
        assert!(lane.scan_right >= 160);
        let p = profile_params("dino");
        let gap = detect_gap_lane(&f, &p, &lane).expect("cactus should be seen");
        // cactus left edge 140 minus dino front (~78) ≈ 62 CV px
        assert!((gap - 62).abs() <= 8, "gap={gap}");
        // Clear lane (no cactus) → None
        let mut clear = vec![240u8; w * h];
        for x in 60..=170 {
            clear[80 * w + x] = 100;
        }
        for y in 60..80 {
            for x in 70..78 {
                clear[y * w + x] = 60;
            }
        }
        let f2 = ReflexFrame { hwnd: 1, w, h, luma: clear };
        let lane2 = calibrate_lane(&f2, 60, 12).unwrap();
        assert_eq!(detect_gap_lane(&f2, &p, &lane2), None);
    }

    #[test]
    fn config_from_args_validates_profile() {
        let args = serde_json::json!({"profile":"dino","fps":120});
        let cfg = config_from_args(&args, 0, None).unwrap();
        assert_eq!(cfg.fps, 90, "fps clamps to 90");
        assert!(config_from_args(&serde_json::json!({"profile":"nope"}), 0, None).is_err());
    }

    #[test]
    fn detect_is_sub_millisecond() {
        // Detector must stay cheap: at 60fps the whole loop budget is ~16ms and
        // capture already takes ~3-6ms, so detection needs to be <<1ms.
        let p = profile_params("dino");
        let f = frame_with_obstacle_at(30);
        let iters = 20_000;
        let t0 = Instant::now();
        let mut hits = 0;
        for _ in 0..iters {
            if detect_gap(&f, &p).is_some() {
                hits += 1;
            }
        }
        let per = t0.elapsed() / iters;
        assert!(hits > 0);
        assert!(per < Duration::from_micros(500), "detect took {per:?}/frame — too slow for 60fps");
    }

    /// Manual verification against the real Brave dino window on this machine.
    /// `cargo test -p buadive-agent real_dino -- --ignored --nocapture`
    #[test]
    #[ignore = "machine-specific rect; run manually"]
    fn calibrate_on_real_brave_dino() {
        let (hwnd, luma) = capture_luma_sized(None, Some((-8, -8, 1936, 1096)), 384, 216)
            .expect("capture failed");
        let f = ReflexFrame { hwnd, w: 384, h: 216, luma };
        let mut pgm = b"P5\n384 216\n255\n".to_vec();
        pgm.extend_from_slice(&f.luma);
        let out = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/dino_luma.pgm");
        std::fs::write(out, &pgm).expect("pgm write");
        let lane = calibrate_lane(&f, 60, 12);
        println!("lane: {lane:?}");
        assert!(lane.is_some(), "lane should calibrate on the real dino window");
        let p = profile_params("dino");
        println!("gap: {:?}", detect_gap_lane(&f, &p, &lane.unwrap()));
    }

    /// Live FPS/latency smoke — captures the real screen in dry-run mode (no keys
    /// sent). Run manually: `cargo test -p buadive-agent reflex_live -- --ignored --nocapture`
    #[test]
    #[ignore = "requires a real display; run manually"]
    fn reflex_live_fps_smoke() {
        let cfg = ReflexConfig {
            name: "smoke".into(),
            roi: None,
            hwnd: 0,
            fps: 60,
            action: "space".into(),
            params: ReflexParams {
                arm_after_ms: 0,
                ..profile_params("dino")
            },
            cv_w: 384,
            cv_h: 216,
            dry_run: true,
        };
        start(cfg.clone()).unwrap();
        thread::sleep(Duration::from_millis(1500));
        let full = status("smoke").expect("smoke loop should be registered");
        println!("full-screen: {full}");
        assert!(stop("smoke"));

        // ROI mode — the realistic game config (window-sized region).
        let mut cfg = cfg;
        cfg.roi = Some((0, 0, 1200, 800));
        start(cfg).unwrap();
        thread::sleep(Duration::from_millis(1500));
        let roi = status("smoke").expect("smoke loop should be registered");
        println!("roi 1200x800: {roi}");
        assert!(stop("smoke"));

        for line in [&full, &roi] {
            let frames: u64 = line
                .split('(')
                .nth(1)
                .and_then(|s| s.split("frames").next())
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            assert!(frames > 30, "expected >30 frames in ~1.5s, got {frames} in {line}");
            assert!(line.contains("capture avg"));
        }
    }
}
