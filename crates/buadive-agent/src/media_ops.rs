//! Deterministic media fast paths backed by ffmpeg: currently video trimming.
//! "trim video X from 1:00 to 2:30" → `ffmpeg -ss .. -to ..` re-encode, no UIA.
//! ffmpeg is discovered on PATH or under %LOCALAPPDATA%\Programs\ffmpeg.
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

/// Parse "1:00", "1:02:30", "90", "90 seconds", "2 minutes", "a minute" into seconds.
/// Bare numbers are rejected — too ambiguous for a destructive-ish edit.
pub fn parse_timestamp(text: &str) -> Option<f64> {
    let t = text.trim().trim_end_matches(['.', ',', 's']).to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    // h:mm:ss or mm:ss
    if t.contains(':') {
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return None;
        }
        let mut secs = 0f64;
        for p in &parts {
            secs = secs * 60.0 + p.trim().parse::<f64>().ok()?;
        }
        return (secs >= 0.0).then_some(secs);
    }
    let (num, unit) = t.split_once(' ').unwrap_or((t.as_str(), ""));
    let n = match num {
        "a" | "an" | "one" => 1.0,
        "half" => 0.5,
        _ => num.parse::<f64>().ok()?,
    };
    let mult = match unit.trim() {
        "" => return None, // bare number: ambiguous
        "sec" | "secs" | "second" | "seconds" | "s" => 1.0,
        "minute" | "minutes" | "min" | "mins" | "m" => 60.0,
        "hour" | "hours" | "hr" | "hrs" | "h" => 3600.0,
        _ => return None,
    };
    Some(n * mult)
}

fn find_ffmpeg() -> Result<PathBuf> {
    // PATH first
    if Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        return Ok(PathBuf::from("ffmpeg"));
    }
    // Common Windows install layout: %LOCALAPPDATA%\Programs\ffmpeg\<ver>-essentials_build\bin\ffmpeg.exe
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let root = PathBuf::from(local).join("Programs").join("ffmpeg");
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut cands: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("bin").join("ffmpeg.exe"))
                .filter(|p| p.is_file())
                .collect();
            cands.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
            if let Some(p) = cands.pop() {
                return Ok(p);
            }
        }
    }
    bail!("ffmpeg not found — install it or add it to PATH")
}

/// Execute `media_op`. Currently only `trim_video`.
pub fn execute(args: &Value) -> Result<String> {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "trim_video" => trim_video(args),
        other => bail!("unsupported media_op '{other}'"),
    }
}

fn trim_video(args: &Value) -> Result<String> {
    let path_raw = args.get("path").and_then(Value::as_str).unwrap_or("");
    let src = crate::file_ops::resolve_existing(path_raw)
        .with_context(|| format!("could not resolve video '{path_raw}'"))?;
    let start_s = args.get("start_s").and_then(Value::as_u64).unwrap_or(0);
    let end_s = args
        .get("end_s")
        .and_then(Value::as_f64)
        .or_else(|| args.get("end_s").and_then(Value::as_u64).map(|v| v as f64));
    let end_s = end_s.context("trim_video needs end_s")?;
    if end_s <= start_s as f64 {
        bail!("end time must be after start time");
    }

    let ffmpeg = find_ffmpeg()?;
    // Output next to the source: <stem>_trimmed.<ext>, refuse to overwrite.
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = src.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    let mut dst = src.with_file_name(format!("{stem}_trimmed.{ext}"));
    let mut n = 2;
    while dst.exists() {
        dst = src.with_file_name(format!("{stem}_trimmed{n}.{ext}"));
        n += 1;
    }

    // Re-encode (not -c copy) so the cut lands on exact frames, not keyframes.
    let out = Command::new(&ffmpeg)
        .args([
            "-y", "-hide_banner", "-loglevel", "error",
            "-ss", &format!("{start_s}"),
            "-to", &format!("{end_s:.3}"),
            "-i", &src.to_string_lossy(),
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "20",
            "-c:a", "aac", "-movflags", "+faststart",
            &dst.to_string_lossy(),
        ])
        .output()
        .context("failed to run ffmpeg")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg failed: {}", err.trim().chars().take(300).collect::<String>());
    }
    let secs = end_s - start_s as f64;
    Ok(format!(
        "Trimmed {} → {} ({} to {}s, {:.0}s long)",
        src.display(),
        dst.display(),
        start_s,
        end_s,
        secs
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_time_formats() {
        assert_eq!(parse_timestamp("1:00"), Some(60.0));
        assert_eq!(parse_timestamp("1:02:30"), Some(3750.0));
        assert_eq!(parse_timestamp("0:30"), Some(30.0));
        assert_eq!(parse_timestamp("90 seconds"), Some(90.0));
        assert_eq!(parse_timestamp("2 minutes"), Some(120.0));
        assert_eq!(parse_timestamp("a minute"), Some(60.0));
        assert_eq!(parse_timestamp("half hour"), Some(1800.0));
        assert_eq!(parse_timestamp("90"), None); // bare number ambiguous
        assert_eq!(parse_timestamp("soon"), None);
    }

    #[test]
    fn trim_rejects_bad_args() {
        assert!(execute(&serde_json::json!({"op":"trim_video","path":"x","start_s":10,"end_s":5})).is_err());
        assert!(execute(&serde_json::json!({"op":"bogus"})).is_err());
    }
}
