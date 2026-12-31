//! Finding the installed mods.
//!
//! The game only sees mods that have a `.mod` file, so a scan creates the missing ones. It
//! never changes a file that exists.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::pyjson::text_or_empty;
use crate::sites::{self, ModSite};
use crate::workshop;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Steam,
    LoversLab,
    /// Downloaded from one of the other mod websites.
    Site(&'static ModSite),
    Local,
}

#[derive(Clone, Debug)]
pub struct ModInfo {
    pub filename: String,
    pub name: String,
    pub version: String,
    pub path: String,
    pub supported_version: String,
    pub remote_file_id: String,
    pub archive: String,
    pub full_path: PathBuf,
    pub is_path_valid: bool,
    pub picture: String,
    pub thumbnail_path: Option<PathBuf>,
    pub content_folder: Option<PathBuf>,
    pub source: Source,
    /// When this mod is a frozen local snapshot of a Steam Workshop mod, the original `.mod` filename (e.g. `ugc_123.mod`).
    pub frozen_from: Option<String>,
}

const THUMBNAIL_CANDIDATES: [&str; 6] =
    ["thumbnail.png", "thumbnail.jpg", "cover.png", "preview.png", "cover.jpg", "preview.jpg"];
const SKIPPED_FOLDERS: [&str; 4] = ["__pycache__", ".git", ".cache", ".metadata"];
const GAME_SUBFOLDERS: [&str; 10] =
    ["common", "events", "history", "gfx", "gui", "localization", "in_game", "music", "sound", "map"];
pub const SIGNATURE_FILENAME: &str = ".pdx_loader.json";
pub const SIGNATURE_MAGIC: &str = "pdx-mod-loader";

// ---------------------------------------------------------------- text

/// cp1252's 0x80..=0x9F block; `None` marks the five bytes the code page leaves undefined.
const CP1252_HIGH: [Option<char>; 32] = [
    Some('€'), None, Some('‚'), Some('ƒ'), Some('„'), Some('…'), Some('†'), Some('‡'),
    Some('ˆ'), Some('‰'), Some('Š'), Some('‹'), Some('Œ'), None, Some('Ž'), None,
    None, Some('‘'), Some('’'), Some('“'), Some('”'), Some('•'), Some('–'), Some('—'),
    Some('˜'), Some('™'), Some('š'), Some('›'), Some('œ'), None, Some('ž'), Some('Ÿ'),
];

/// UTF-8 (with or without BOM) first, then cp1252, then latin-1.
pub fn decode_any(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_owned();
    }
    let cp1252: Option<String> = bytes
        .iter()
        .map(|&b| if (0x80..=0x9F).contains(&b) { CP1252_HIGH[(b - 0x80) as usize] } else { Some(b as char) })
        .collect();
    cp1252.unwrap_or_else(|| bytes.iter().map(|&b| b as char).collect())
}

/// Text that `decode_any` read from a file that isn't UTF-8, as the bytes it came from. `None` if it
/// has a character from elsewhere that such a file can't hold.
pub fn encode_cp1252(text: &str) -> Option<Vec<u8>> {
    text.chars()
        .map(|c| match u8::try_from(c) {
            Ok(b) => Some(b),
            Err(_) => CP1252_HIGH.iter().position(|h| *h == Some(c)).map(|i| 0x80 + i as u8),
        })
        .collect()
}

/// Writes a `.mod` file: UTF-8 with BOM and CRLF line ends.
pub fn write_descriptor(file: &Path, text: &str) -> std::io::Result<()> {
    fs::write(file, format!("\u{FEFF}{}", text.replace('\n', "\r\n")))
}

/// One `key="value"` line of a `.mod` file. A `"` in the value would end it early, so it becomes a `'`.
pub fn setting(key: &str, value: &str) -> String {
    format!("{key}=\"{}\"", value.replace('"', "'"))
}

fn read_text(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| decode_any(&b)).filter(|s| !s.is_empty())
}

/// Removes a trailing `# comment`, ignoring `#` inside quoted strings.
fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Value of `key = "value"` or `key = value`; the quoted form wins if both occur.
fn extract(content: &str, key: &str) -> String {
    static CACHE: OnceLock<HashMap<&'static str, (Regex, Regex)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        ["name", "version", "path", "archive", "supported_version", "remote_file_id", "picture"]
            .into_iter()
            .map(|k| {
                let quoted = Regex::new(&format!(r#"(?im)^\s*{k}\s*=\s*"([^"]*)""#)).unwrap();
                let bare = Regex::new(&format!(r#"(?im)^\s*{k}\s*=\s*([^\r\n\t "]+)"#)).unwrap();
                (k, (quoted, bare))
            })
            .collect()
    });
    let (quoted, bare) = &cache[key];
    quoted
        .captures(content)
        .or_else(|| bare.captures(content))
        .map(|c| c[1].trim().to_owned())
        .unwrap_or_default()
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn or(value: String, fallback: &str) -> String {
    if value.is_empty() { fallback.to_owned() } else { value }
}

/// Case- and separator-insensitive key for comparing Windows paths.
fn path_key(p: &Path) -> String {
    let s: PathBuf = p.components().collect();
    s.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn stem(filename: &str) -> &str {
    Path::new(filename).file_stem().and_then(|s| s.to_str()).unwrap_or(filename)
}

// ---------------------------------------------------------------- one .mod file

pub fn parse_mod_file(file: &Path) -> Option<ModInfo> {
    let raw = read_text(file)?;
    let content = raw
        .lines()
        .map(|l| strip_comment(l).trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let filename = file.file_name()?.to_string_lossy().into_owned();
    let mod_dir = file.parent()?;
    let docs_dir = mod_dir.parent().unwrap_or(mod_dir);

    let mut path = extract(&content, "path");
    let archive = extract(&content, "archive");
    let remote = extract(&content, "remote_file_id");
    let sibling = mod_dir.join(stem(&filename));

    let target = if path.is_empty() { &archive } else { &path };
    let resolve_target = |raw: &str| -> PathBuf {
        #[cfg(not(windows))]
        {
            if let Some(host) = crate::load_order::from_proton_path(raw, docs_dir) {
                return host;
            }
            let normalized = raw.replace('\\', "/");
            let t = Path::new(&normalized);
            if t.is_absolute() {
                t.to_path_buf()
            } else {
                let (a, b) = (docs_dir.join(t), mod_dir.join(t));
                if !a.exists() && b.exists() { b } else { a }
            }
        }
        #[cfg(windows)]
        {
            let t = Path::new(raw);
            if t.is_absolute() {
                t.to_path_buf()
            } else {
                let (a, b) = (docs_dir.join(t), mod_dir.join(t));
                if !a.exists() && b.exists() { b } else { a }
            }
        }
    };
    let mut valid = !target.is_empty() && resolve_target(target).exists();
    if !valid && sibling.is_dir() {
        valid = true;
        if path.is_empty() {
            path = format!("mod/{}", stem(&filename));
        }
    }

    let content_folder = if path.is_empty() {
        sibling.is_dir().then_some(sibling)
    } else {
        #[cfg(not(windows))]
        {
            if let Some(host) = crate::load_order::from_proton_path(&path, docs_dir) {
                Some(host)
            } else {
                let normalized = path.replace('\\', "/");
                let p = Path::new(&normalized);
                if p.is_absolute() {
                    Some(p.to_path_buf())
                } else {
                    let (a, b) = (docs_dir.join(p), mod_dir.join(p));
                    Some(if !a.is_dir() && b.is_dir() { b } else { a })
                }
            }
        }
        #[cfg(windows)]
        {
            if Path::new(&path).is_absolute() {
                Some(PathBuf::from(&path))
            } else {
                let (a, b) = (docs_dir.join(&path), mod_dir.join(&path));
                Some(if !a.is_dir() && b.is_dir() { b } else { a })
            }
        }
    };

    Some(ModInfo {
        name: or(extract(&content, "name"), stem(&filename)),
        version: or(extract(&content, "version"), "N/A"),
        supported_version: or(extract(&content, "supported_version"), "Any"),
        remote_file_id: if is_digits(&remote) { remote } else { String::new() },
        picture: extract(&content, "picture"),
        path,
        archive,
        full_path: file.to_path_buf(),
        is_path_valid: valid,
        thumbnail_path: None,
        content_folder,
        source: Source::Local,
        frozen_from: None,
        filename,
    })
}

pub fn find_thumbnail(folder: &Path, picture: &str) -> Option<PathBuf> {
    if !picture.is_empty() {
        let p = folder.join(picture);
        if p.is_file() {
            return Some(p);
        }
    }
    for base in [folder.to_path_buf(), folder.join(".metadata")] {
        let Ok(entries) = fs::read_dir(&base) else { continue };
        let names: HashMap<String, PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| (e.file_name().to_string_lossy().to_lowercase(), e.path()))
            .collect();
        if let Some(hit) = THUMBNAIL_CANDIDATES.iter().find_map(|c| names.get(*c)) {
            return Some(hit.clone());
        }
    }
    None
}

// ---------------------------------------------------------------- whole folder

/// The installed mods, in the order the folder lists them.
#[derive(Default)]
pub struct Library {
    /// The Workshop mods on this PC, whether the game sees them or not.
    pub workshop: Vec<workshop::Item>,
    mods: Vec<ModInfo>,
    by_file: HashMap<String, usize>,
    by_file_lower: HashMap<String, usize>,
}

impl Library {
    pub fn new(mods: Vec<ModInfo>) -> Self {
        let by_file = mods.iter().enumerate().map(|(i, m)| (m.filename.clone(), i)).collect();
        let mut by_file_lower = HashMap::with_capacity(mods.len());
        for (i, m) in mods.iter().enumerate() {
            by_file_lower.entry(m.filename.to_lowercase()).or_insert(i);
        }
        Self { workshop: Vec::new(), mods, by_file, by_file_lower }
    }

    pub fn mods(&self) -> &[ModInfo] {
        &self.mods
    }

    pub fn index(&self, filename: &str) -> Option<usize> {
        self.by_file.get(filename).copied().or_else(|| self.by_file_lower.get(&filename.to_lowercase()).copied())
    }

    pub fn get(&self, filename: &str) -> Option<&ModInfo> {
        self.index(filename).map(|i| &self.mods[i])
    }
}

/// Which folders to scan for one game.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanTarget {
    pub game: &'static str,
    pub mod_dir: PathBuf,
    /// Where Steam keeps the game's Workshop mods.
    pub workshop_dir: String,
    pub steam_app_id: String,
    pub app_data: PathBuf,
}

/// Links new Workshop mods, then lists every mod.
pub fn full_scan(t: &ScanTarget) -> Library {
    let app_id = Some(t.steam_app_id.trim()).filter(|id| !id.is_empty()).unwrap_or(crate::games::game(t.game).steam_app_id);
    let mut items = workshop::list(&workshop::folders(&t.workshop_dir, &t.app_data, app_id), &t.mod_dir);
    if !t.workshop_dir.is_empty() && Path::new(&t.workshop_dir).is_dir() {
        let _ = fs::create_dir_all(&t.mod_dir);
        workshop::sync(&mut items);
    }
    let tracked = TrackedMods::load(&t.app_data.join(crate::records::FILE), t.game);
    Library { workshop: items, ..Library::new(scan_mod_directory(&t.mod_dir, &tracked)) }
}

/// Lists every mod in `mod_dir`, creating the `.mod` file of folders that lack one.
pub fn scan_mod_directory(mod_dir: &Path, tracked: &TrackedMods) -> Vec<ModInfo> {
    let Ok(entries) = fs::read_dir(mod_dir) else { return Vec::new() };
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            folders.push(p);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mod")) && !e.file_name().to_string_lossy().starts_with('.') {
            files.push(p);
        }
    }
    let sort_key = |p: &Path| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        (name.to_lowercase(), name)
    };
    files.sort_by_cached_key(|p| sort_key(p));
    folders.sort_by_cached_key(|p| sort_key(p));

    let mut mods: Vec<ModInfo> = files.iter().filter_map(|f| parse_mod_file(f)).collect();
    let mut known_paths = HashSet::new();
    let mut known_names = HashSet::new();
    for m in &mut mods {
        if let Some(folder) = &m.content_folder {
            known_paths.insert(path_key(folder));
            if m.archive.is_empty() {
                m.thumbnail_path = find_thumbnail(folder, &m.picture);
            }
        }
        known_names.insert(stem(&m.filename).to_lowercase());
    }

    for folder in folders {
        let dir_name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let lower = dir_name.to_lowercase();
        if dir_name.starts_with('.')
            || SKIPPED_FOLDERS.contains(&lower.as_str())
            || known_paths.contains(&path_key(&folder))
            || known_names.contains(&lower)
        {
            continue;
        }
        if let Some(m) = describe_loose_folder(mod_dir, &folder, &dir_name) {
            if let Err(e) = write_descriptor(&m.full_path, &descriptor_text(&m)) {
                eprintln!("Could not create {}: {e}", m.full_path.display());
            }
            mods.push(m);
        }
    }

    for m in &mut mods {
        let (source, frozen_from) = classify_with_freeze(m, tracked);
        m.source = source;
        m.frozen_from = frozen_from;
    }
    mods
}

fn descriptor_text(m: &ModInfo) -> String {
    let mut lines = vec![
        setting("name", &m.name),
        setting("version", &m.version),
        setting("supported_version", &m.supported_version),
        setting("path", &m.path),
    ];
    for (key, value) in [("remote_file_id", &m.remote_file_id), ("picture", &m.picture)] {
        if !value.is_empty() {
            lines.push(setting(key, value));
        }
    }
    lines.join("\n") + "\n"
}

pub fn has_game_subfolder(folder: &Path) -> bool {
    fs::read_dir(folder).into_iter().flatten().flatten().any(|e| {
        e.path().is_dir() && GAME_SUBFOLDERS.contains(&e.file_name().to_string_lossy().to_lowercase().as_str())
    })
}

/// A mod folder that has no outer `.mod` file, described from its metadata (or its folder layout).
fn describe_loose_folder(mod_dir: &Path, folder: &Path, dir_name: &str) -> Option<ModInfo> {
    let (mut name, mut version, mut supported) = (dir_name.to_owned(), "1.0".to_owned(), "Any".to_owned());
    let (mut remote, mut picture) = (String::new(), String::new());
    let mut described = false;

    let meta = folder.join(".metadata").join("metadata.json");
    if meta.is_file() {
        let v: Value = read_text(&meta).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        // As the .mod file will say it, so the next scan finds the same name
        name = or(text_or_empty(&v["name"]).replace('"', "'"), dir_name);
        version = or(text_or_empty(&v["version"]), "1.0");
        supported = or(text_or_empty(&v["supported_game_version"]), "Any");
        remote = Some(text_or_empty(&v["id"]).trim().to_owned()).filter(|s| is_digits(s)).unwrap_or_default();
        described = true;
    } else if let Some(inner) = parse_mod_file(&folder.join("descriptor.mod")) {
        // Without a name, the inner file falls back to its own stem
        name = inner.name;
        version = inner.version;
        supported = inner.supported_version;
        remote = inner.remote_file_id;
        picture = inner.picture;
        described = true;
    }

    if !described && !has_game_subfolder(folder) {
        return None;
    }
    let thumbnail_path = find_thumbnail(folder, &picture);
    if picture.is_empty() {
        let relative = thumbnail_path.as_deref().and_then(|t| t.strip_prefix(folder).ok());
        picture = relative.map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    }

    let filename = format!("{dir_name}.mod");
    Some(ModInfo {
        full_path: mod_dir.join(&filename),
        filename,
        name,
        version,
        path: format!("mod/{dir_name}"),
        supported_version: supported,
        remote_file_id: remote,
        archive: String::new(),
        is_path_valid: true,
        thumbnail_path,
        picture,
        content_folder: Some(folder.to_path_buf()),
        source: Source::Local,
        frozen_from: None,
    })
}

// ---------------------------------------------------------------- where a mod came from

/// `.mod` file and folder names in the list of mods installed from LoversLab.
#[derive(Default)]
pub struct TrackedMods {
    files: HashSet<String>,
    folders: HashSet<String>,
}

impl TrackedMods {
    pub fn load(tracker_json: &Path, game_id: &str) -> Self {
        let mut out = Self::default();
        let Some(v) = read_text(tracker_json).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
            return out;
        };
        let records = v["games"][game_id].as_object().into_iter().flat_map(|m| m.values());
        for rec in records {
            out.add(&rec["local_mod_file"], &rec["local_folder"]);
            for c in rec["components"].as_array().into_iter().flatten() {
                out.add(&c["mod_file"], &c["folder"]);
            }
        }
        out
    }

    fn add(&mut self, file: &Value, folder: &Value) {
        let base = |v: &Value| {
            let s = v.as_str().unwrap_or("").trim_end_matches(['/', '\\']).to_lowercase();
            s.rsplit(['/', '\\']).next().filter(|b| !b.is_empty()).map(str::to_owned)
        };
        self.files.extend(base(file));
        self.folders.extend(base(folder));
    }
}

fn classify_with_freeze(m: &ModInfo, tracked: &TrackedMods) -> (Source, Option<String>) {
    let signature = m
        .content_folder
        .as_ref()
        .and_then(|f| read_text(&f.join(SIGNATURE_FILENAME)))
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v["signature"] == SIGNATURE_MAGIC);
    let origin = signature.as_ref().and_then(|v| v["source"].as_str()).unwrap_or("");
    if origin == crate::freeze::SOURCE_FROZEN {
        let orig = signature
            .as_ref()
            .and_then(|v| v["original_file"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        return (Source::Local, orig);
    }
    let file = m.filename.to_lowercase();
    let folder = m.content_folder.as_ref().map(|f| path_key(f)).unwrap_or_default();
    if file.starts_with("ugc_")
        || !m.remote_file_id.is_empty()
        || (folder.contains("workshop") && folder.contains("content"))
    {
        return (Source::Steam, None);
    }
    if let Some(site) = sites::site(origin) {
        return (Source::Site(site), None);
    }
    let signed = origin == "loverslab";
    let base = folder.rsplit('\\').next().unwrap_or("");
    if signed || tracked.files.contains(&file) || (!base.is_empty() && tracked.folders.contains(base)) {
        return (Source::LoversLab, None);
    }
    (Source::Local, None)
}
