//! Reading the text files of mods.

use std::fs;
use std::path::{Path, PathBuf};

use crate::scan::decode_any;

/// `str.splitlines()`, which also ends lines at the rarer Unicode separators.
pub fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        let is_end = matches!(
            ch,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if is_end {
            out.push(&text[start..i]);
            if ch == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
                start = i + 2;
            } else {
                start = i + ch.len_utf8();
            }
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The text of a file in whichever encoding it uses, or "" if it can't be read.
pub fn read_any(file: &Path) -> String {
    fs::read(file).map(|b| decode_any(&b)).unwrap_or_default()
}

/// A file's lines, or `None` if it is missing or not text.
pub fn read_lines(file: &Path) -> Option<Vec<String>> {
    let bytes = fs::read(file).ok()?;
    if bytes[..bytes.len().min(4096)].contains(&0) {
        return None;
    }
    Some(lines(&decode_any(&bytes)).into_iter().map(str::to_owned).collect())
}

/// UTF-8 text with BOM, as the games want their localization.
pub fn with_bom(text: &str) -> String {
    format!("\u{FEFF}{text}")
}

pub struct Found {
    pub path: PathBuf,
    /// Relative to the walked folder, with `/`.
    pub rel: String,
}

impl Found {
    pub fn name(&self) -> &str {
        base_name(&self.rel)
    }
}

/// The part after the last `/`.
pub fn base_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Every file under `folder`: those directly inside first, then each subfolder in turn. Folders
/// that `skip` names are left out, and links to other folders are not followed.
pub fn walk(folder: &Path, skip: &dyn Fn(&str) -> bool) -> Vec<Found> {
    fn visit(folder: &Path, prefix: &str, skip: &dyn Fn(&str) -> bool, out: &mut Vec<Found>) {
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                if !skip(&name) {
                    folders.push(name);
                }
            } else if !kind.is_symlink() || e.path().is_file() {
                files.push((name, e.path()));
            }
        }
        files.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
        folders.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
        for (name, path) in files {
            out.push(Found { path, rel: format!("{prefix}{name}") });
        }
        for name in folders {
            visit(&folder.join(&name), &format!("{prefix}{name}/"), skip, out);
        }
    }
    let mut out = Vec::new();
    visit(folder, "", skip, &mut out);
    out
}

/// Folders such as `.git` and `.metadata`, which hold nothing the game loads.
pub fn hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Whether two files hold the same bytes. `None` if either can't be read.
pub fn same_contents(a: &Path, b: &Path) -> Option<bool> {
    let size = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
    if size(a)? != size(b)? {
        return Some(false);
    }
    Some(fs::read(a).ok()? == fs::read(b).ok()?)
}

/// `rel` under `folder`, with the platform's path separators.
pub fn join_rel(folder: &Path, rel: &str) -> PathBuf {
    #[cfg(windows)]
    {
        folder.join(rel.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        folder.join(rel.replace('\\', "/"))
    }
}
