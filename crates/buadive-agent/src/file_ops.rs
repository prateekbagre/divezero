//! Deterministic filesystem fast paths: create folder, rename, move, find.
//! Non-destructive only — delete/trash deliberately unsupported (stays cloud-gated).
//! Bare names resolve against the user's scope dirs (Desktop/Documents/Downloads);
//! ambiguous matches are refused rather than guessed.
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_FIND_RESULTS: usize = 50;
const MAX_FIND_DEPTH: usize = 4;

/// Directories a bare file/folder name is searched in, most-specific first.
fn scope_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let mut dirs = Vec::new();
    if let Some(home) = home {
        for sub in ["Desktop", "Documents", "Downloads"] {
            let d = home.join(sub);
            if d.is_dir() {
                dirs.push(d);
            }
        }
    }
    dirs
}

fn is_path_like(name: &str) -> bool {
    name.contains(['\\', '/']) || name.contains(':')
}

/// Resolve a user-given name to exactly one existing path.
/// Path-like input is used as given (relative → Downloads). Bare names are
/// searched non-recursively across scope dirs; >1 match is an error.
pub fn resolve_existing(name: &str) -> Result<PathBuf> {
    let name = name.trim().trim_matches('"');
    if name.is_empty() {
        bail!("empty file name");
    }
    if is_path_like(name) {
        let p = expand_path(name);
        if p.exists() {
            return Ok(p);
        }
        bail!("nothing found at {}", p.display());
    }
    let mut hits: Vec<PathBuf> = scope_dirs()
        .iter()
        .map(|d| d.join(name))
        .filter(|p| p.exists())
        .collect();
    if hits.len() > 1 {
        hits.sort();
        let list = hits
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        bail!("'{name}' matches more than one file: {list} — say the full path");
    }
    hits.pop()
        .with_context(|| format!("nothing named '{name}' on Desktop, Documents, or Downloads"))
}

/// Expand `~`, environment vars, and relative paths (base: Downloads, else first scope dir).
fn expand_path(name: &str) -> PathBuf {
    let mut s = name.trim().to_string();
    if let Some(rest) = s.strip_prefix("~\\").or_else(|| s.strip_prefix("~/")) {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            s = Path::new(&home).join(rest).to_string_lossy().into_owned();
        }
    }
    let p = PathBuf::from(s);
    if p.is_absolute() {
        return p;
    }
    if let Some(d) = scope_dirs().into_iter().find(|d| d.ends_with("Downloads")) {
        return d.join(p);
    }
    p
}

/// Returns the directory path to create.
fn create_target(name: &str, scope_hint: Option<&str>) -> Result<PathBuf> {
    let name = name.trim().trim_matches('"');
    if name.is_empty() {
        bail!("empty folder name");
    }
    if is_path_like(name) {
        return Ok(expand_path(name));
    }
    let base = match scope_hint.unwrap_or("") {
        h if h.contains("desktop") => scope_dirs().into_iter().find(|d| d.ends_with("Desktop")),
        h if h.contains("document") => scope_dirs().into_iter().find(|d| d.ends_with("Documents")),
        h if h.contains("picture") => scope_dirs().into_iter().find(|d| d.ends_with("Pictures")),
        _ => scope_dirs().into_iter().find(|d| d.ends_with("Downloads")),
    };
    Ok(base.context("no user profile folders found")?.join(name))
}

/// Execute a `file_op` tool call. Returns a short human-readable result.
pub fn execute(args: &Value) -> Result<String> {
    let op = args
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match op.as_str() {
        "create_folder" | "mkdir" => {
            let name = args.get("name").and_then(Value::as_str).unwrap_or("");
            let scope = args.get("scope").and_then(Value::as_str);
            let dir = create_target(name, scope)?;
            if dir.exists() {
                bail!("'{}' already exists at {}", dir.display(), dir.display());
            }
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("could not create {}", dir.display()))?;
            Ok(format!("Created folder {}", dir.display()))
        }
        "rename" => {
            let from = resolve_existing(args.get("path").and_then(Value::as_str).unwrap_or(""))?;
            let to_name = args.get("new_name").and_then(Value::as_str).unwrap_or("").trim();
            if to_name.is_empty() || to_name.contains(['\\', '/']) {
                bail!("new name must be a bare name, not a path");
            }
            let to = from.with_file_name(to_name);
            if to.exists() {
                bail!("'{}' already exists", to.display());
            }
            std::fs::rename(&from, &to)
                .with_context(|| format!("could not rename {}", from.display()))?;
            Ok(format!("Renamed {} → {}", from.display(), to.display()))
        }
        "move" => {
            let from = resolve_existing(args.get("path").and_then(Value::as_str).unwrap_or(""))?;
            let dest_raw = args.get("dest").and_then(Value::as_str).unwrap_or("").trim();
            if dest_raw.is_empty() {
                bail!("move needs a destination");
            }
            // Destination may be an existing folder (move inside it) or a new path.
            let dest = if is_path_like(dest_raw) {
                expand_path(dest_raw)
            } else {
                match scope_dirs().iter().map(|d| d.join(dest_raw)).find(|p| p.is_dir()) {
                    Some(d) => d,
                    None => scope_dirs()
                        .into_iter()
                        .find(|d| d.ends_with("Downloads"))
                        .context("no user profile folders found")?
                        .join(dest_raw),
                }
            };
            let target = if dest.is_dir() {
                dest.join(from.file_name().unwrap_or_default())
            } else {
                dest
            };
            if target.exists() {
                bail!("'{}' already exists", target.display());
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("could not create {}", parent.display()))?;
            }
            std::fs::rename(&from, &target)
                .with_context(|| format!("could not move {} (cross-volume moves unsupported)", from.display()))?;
            Ok(format!("Moved {} → {}", from.display(), target.display()))
        }
        "find" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            if query.is_empty() {
                bail!("find needs a name to look for");
            }
            let needle = query.to_ascii_lowercase();
            let mut hits = Vec::new();
            'outer: for base in scope_dirs() {
                let mut stack = vec![(base.clone(), 0usize)];
                while let Some((dir, depth)) = stack.pop() {
                    let Ok(entries) = std::fs::read_dir(&dir) else { continue };
                    for e in entries.flatten() {
                        let p = e.path();
                        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                        if name.contains(&needle) {
                            hits.push(p.display().to_string());
                            if hits.len() >= MAX_FIND_RESULTS {
                                break 'outer;
                            }
                        }
                        if depth < MAX_FIND_DEPTH && p.is_dir() && !name.starts_with('.') {
                            stack.push((p, depth + 1));
                        }
                    }
                }
            }
            if hits.is_empty() {
                return Ok(format!("No files or folders matching '{query}'"));
            }
            let shown: Vec<_> = hits.iter().take(20).cloned().collect();
            let mut out = format!("Found {} match(es) for '{query}':\n{}", hits.len(), shown.join("\n"));
            if hits.len() > 20 {
                out.push_str(&format!("\n… and {} more", hits.len() - 20));
            }
            Ok(out)
        }
        "delete" | "trash" | "remove" => {
            bail!("deleting files is not a local fast path — route through the cloud agent")
        }
        other => bail!("unsupported file_op '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn create_rename_move_find_roundtrip_in_tempdir() {
        let root = std::env::temp_dir().join(format!("file_ops_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = root.join("sub");
        let file = dir.join("notes.txt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, "hi").unwrap();

        // create_folder with an absolute path
        let out = execute(&json!({"op":"create_folder","name":root.join("newdir").to_string_lossy()})).unwrap();
        assert!(root.join("newdir").is_dir(), "{out}");

        // find by absolute-ish query won't hit scope dirs; exercise resolve_existing directly
        assert_eq!(resolve_existing(&file.to_string_lossy()).unwrap(), file);

        // rename
        let renamed = dir.join("renamed.txt");
        execute(&json!({"op":"rename","path":file.to_string_lossy(),"new_name":"renamed.txt"})).unwrap();
        assert!(renamed.is_file());

        // move into another dir
        let dest = root.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        execute(&json!({"op":"move","path":renamed.to_string_lossy(),"dest":dest.to_string_lossy()})).unwrap();
        assert!(dest.join("renamed.txt").is_file());

        // delete is refused
        assert!(execute(&json!({"op":"delete","path":"x"})).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
