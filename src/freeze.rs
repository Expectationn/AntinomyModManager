//! Freezing Steam Workshop mods into local campaign snapshots so automatic Steam updates
//! cannot break an ongoing playthrough, and unfreezing them when the campaign is over.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Map};

use crate::install::{copy_folder, is_in, set_aside, unix_to_utc};
use crate::paths::without_extension;
use crate::scan::{setting, write_descriptor, ModInfo, Source};
use crate::signature;
use crate::workshop::{self, read_text, set_line};

pub const SOURCE_FROZEN: &str = "frozen";

#[derive(Clone, Debug)]
pub struct FrozenMod {
    pub original_file: String,
    pub frozen_file: String,
    pub frozen_folder: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct FreezeResult {
    pub frozen: Vec<FrozenMod>,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct UnfreezeResult {
    /// Pairs of `(frozen_file, original_file)` to swap back in the active playset.
    pub restored: Vec<(String, String)>,
    pub deleted_folders: usize,
    pub freed_bytes: u64,
    pub warnings: Vec<String>,
}

/// Whether `m` is a live Steam Workshop mod on disk that can be frozen into a local snapshot.
pub fn is_freezable(m: &ModInfo) -> bool {
    m.source == Source::Steam
        && m.frozen_from.is_none()
        && m.is_path_valid
        && m.content_folder.as_ref().is_some_and(|f| f.is_dir())
}

/// Total size in bytes of all regular files inside `root`, ignoring symlinks.
pub fn folder_size(root: &Path) -> u64 {
    let mut total: u64 = 0;
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                todo.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Human-readable byte size (`420 KB`, `18.4 MB`, `1.42 GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn today_stamp() -> (String, String) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let (y, m, d, _, _, _) = unix_to_utc(secs);
    (format!("{y:04}{m:02}{d:02}"), format!("{y:04}-{m:02}-{d:02}"))
}

fn strip_remote_file_id(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?im)^\s*remote_file_id\s*=[^\r\n]*(?:\r?\n)?").unwrap());
    re.replace_all(text, "").into_owned()
}

fn unique_frozen_name(mod_dir: &Path, stem: &str, stamp: &str) -> String {
    let clean: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let clean = clean.trim_matches('_');
    let id = if clean.is_empty() { "mod" } else { clean };
    let base = format!("frozen_{id}_{stamp}");
    let taken = |name: &str| mod_dir.join(name).exists() || mod_dir.join(format!("{name}.mod")).exists();
    if !taken(&base) {
        return base;
    }
    for n in 2..=9999 {
        let candidate = format!("{base}_{n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base}_{}", std::process::id())
}

fn build_frozen_descriptor(m: &ModInfo, folder: &Path, folder_name: &str) -> String {
    let inner = read_text(&folder.join("descriptor.mod")).filter(|t| !t.trim().is_empty());
    let outer = read_text(&m.full_path).filter(|t| !t.trim().is_empty());
    let mut text = inner.or(outer).unwrap_or_else(|| {
        let mut lines = vec![setting("name", &m.name)];
        if !m.version.is_empty() && m.version != "N/A" {
            lines.push(setting("version", &m.version));
        }
        if !m.supported_version.is_empty() && m.supported_version != "Any" {
            lines.push(setting("supported_version", &m.supported_version));
        }
        if !m.picture.is_empty() {
            lines.push(setting("picture", &m.picture));
        }
        lines.join("\n") + "\n"
    });
    text = strip_remote_file_id(&text);
    text = set_line(text, "path", &format!("mod/{folder_name}"));
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Copies each live Steam Workshop mod in `mods` into a local frozen snapshot inside `mod_dir`.
/// Partial failures leave no half-copied mods behind.
pub fn freeze_mods(mods: &[ModInfo], game: &str, playset: &str, mod_dir: &Path) -> Result<FreezeResult, String> {
    if !mod_dir.parent().is_some_and(Path::is_dir) {
        return Err(format!("The game data folder does not exist: {}", mod_dir.parent().unwrap_or(mod_dir).display()));
    }
    fs::create_dir_all(mod_dir).map_err(|e| format!("Could not create mod folder: {e}"))?;
    let (stamp_compact, stamp_iso) = today_stamp();
    let mut out = FreezeResult::default();

    for (idx, m) in mods.iter().enumerate() {
        let Some(src) = m.content_folder.as_deref().filter(|f| f.is_dir()) else {
            return Err(format!("The folder of '{}' is missing on disk.", m.name));
        };
        let workshop_id = if !m.remote_file_id.is_empty() {
            m.remote_file_id.clone()
        } else {
            workshop::id_of(&m.filename).unwrap_or_else(|| without_extension(&m.filename).to_owned())
        };
        let folder_name = unique_frozen_name(mod_dir, &workshop_id, &stamp_compact);
        let stage = mod_dir.join(format!(".freeze_stage_{}_{idx}", std::process::id()));
        let target = mod_dir.join(&folder_name);
        let mod_file = mod_dir.join(format!("{folder_name}.mod"));

        let _ = fs::remove_dir_all(&stage);
        if let Err(e) = copy_folder(src, &stage) {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("Could not copy '{}' into a frozen snapshot: {e}", m.name));
        }

        // Strip `remote_file_id` from the copied inner descriptor.mod too so Clausewitz games
        // never confuse the frozen snapshot with the live Steam Workshop subscription.
        let inner_desc = stage.join("descriptor.mod");
        if inner_desc.is_file() {
            if let Some(inner_text) = read_text(&inner_desc) {
                let cleaned = strip_remote_file_id(&inner_text);
                let _ = write_descriptor(&inner_desc, &cleaned);
            }
        }

        let mut about = Map::new();
        about.insert("source".into(), json!(SOURCE_FROZEN));
        about.insert("game".into(), json!(game));
        about.insert("original_file".into(), json!(m.filename));
        about.insert("original_workshop_id".into(), json!(workshop_id));
        about.insert("frozen_version".into(), json!(m.version));
        about.insert("frozen_at".into(), json!(stamp_iso));
        about.insert("playset".into(), json!(playset));
        signature::write(&stage, about);

        let bytes = folder_size(&stage);
        if let Err(e) = fs::rename(&stage, &target) {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("Could not finalize frozen snapshot for '{}': {e}", m.name));
        }

        let descriptor = build_frozen_descriptor(m, &target, &folder_name);
        if let Err(e) = write_descriptor(&mod_file, &descriptor) {
            let _ = fs::remove_dir_all(&target);
            return Err(format!("Could not write '{folder_name}.mod': {e}"));
        }

        out.total_bytes = out.total_bytes.saturating_add(bytes);
        out.frozen.push(FrozenMod {
            original_file: m.filename.clone(),
            frozen_file: format!("{folder_name}.mod"),
            frozen_folder: target,
        });
    }
    Ok(out)
}

/// Restores frozen mods back to their original live `.mod` filenames and deletes any frozen
/// snapshot files on disk that are no longer referenced by any other playset.
pub fn unfreeze_mods(mods: &[ModInfo], used_elsewhere: &HashSet<String>, mod_dir: &Path) -> Result<UnfreezeResult, String> {
    let mut out = UnfreezeResult::default();
    let mut errors = Vec::new();

    for m in mods {
        let Some(orig) = m.frozen_from.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        out.restored.push((m.filename.clone(), orig.to_owned()));

        if used_elsewhere.contains(&m.filename.to_lowercase()) {
            continue;
        }
        if let Some(folder) = m.content_folder.as_deref().filter(|f| f.is_dir()) {
            if is_in(folder, mod_dir) {
                let bytes = folder_size(folder);
                match set_aside(folder) {
                    Ok(aside) => {
                        if let Err(e) = fs::remove_dir_all(&aside) {
                            errors.push(format!("Could not delete {}: {e}", folder.display()));
                        } else {
                            out.deleted_folders += 1;
                            out.freed_bytes = out.freed_bytes.saturating_add(bytes);
                        }
                    }
                    Err(e) => errors.push(format!("Could not remove '{}': {e}", m.name)),
                }
            }
        }
        if m.full_path.is_file() && is_in(&m.full_path, mod_dir) {
            if let Err(e) = fs::remove_file(&m.full_path) {
                errors.push(format!("Could not delete '{}': {e}", m.filename));
            }
        }
    }

    out.warnings = errors;
    Ok(out)
}
