//! Reading the game's logs with repeats collapsed.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Value};
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA1_ALG_HANDLE};

use crate::pyjson::{dumps, unique_tmp, Layout};
use crate::textfiles::lines;

pub const FILES: [&str; 3] = ["error.log", "debug.log", "game.log"];
/// Logs can grow huge; only the end is read.
const READ_AT_MOST: u64 = 5 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
    Info,
}

/// A file mentioned in a log, such as `events/a.txt`, and the line in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub file: String,
    pub line: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub message: String,
    pub count: usize,
    pub first: usize,
    pub last: usize,
    pub refs: Vec<Reference>,
    pub level: Level,
}

fn level(message: &str) -> Level {
    let lower = message.to_lowercase();
    if ["error", "failed", "invalid", "unknown", "missing"].iter().any(|w| lower.contains(w)) {
        Level::Error
    } else if lower.contains("warn") {
        Level::Warning
    } else {
        Level::Info
    }
}

fn references(message: &str) -> Vec<Reference> {
    static FILE: OnceLock<Regex> = OnceLock::new();
    let re = FILE.get_or_init(|| {
        Regex::new(r"(?i)(?:file:\s*)?([A-Za-z0-9_./\\\-]+\.(?:txt|gui|yml|mod|gfx|asset))(?:\s*(?::|line[:\s]+)\s*(\d+))?").unwrap()
    });
    let mut out: Vec<Reference> = Vec::new();
    for c in re.captures_iter(message) {
        let file = c[1].replace('\\', "/");
        if Path::new(&file).components().any(|p| matches!(p, Component::ParentDir | Component::Prefix(_))) {
            continue;
        }
        let r = Reference { file, line: c.get(2).map(|n| n.as_str().to_owned()) };
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// The log's different lines, without their times, in the order they first appear.
pub fn read(file: &Path) -> io::Result<Vec<Entry>> {
    static TIME: OnceLock<Regex> = OnceLock::new();
    let time = TIME.get_or_init(|| Regex::new(r"^\[?\d{2}:\d{2}:\d{2}\]?(?:\[\d{4}\.\d{2}\.\d{2}\])?\s*").unwrap());

    let mut f = File::open(file)?;
    let size = f.metadata()?.len();
    let mut bytes = Vec::new();
    if size > READ_AT_MOST {
        f.seek(SeekFrom::Start(size - READ_AT_MOST))?;
        f.read_to_end(&mut bytes)?;
        // The first line is cut off
        if let Some(end) = bytes.iter().position(|b| *b == b'\n') {
            bytes.drain(..=end);
        }
    } else {
        f.read_to_end(&mut bytes)?;
    }
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));

    let mut found: IndexMap<&str, Entry> = IndexMap::new();
    for (i, line) in lines(&text).into_iter().enumerate() {
        let line = line.trim();
        let message = &line[time.find(line).map_or(0, |m| m.end())..];
        if message.is_empty() {
            continue;
        }
        let entry = found.entry(message).or_insert_with(|| Entry {
            message: message.to_owned(),
            count: 0,
            first: i + 1,
            last: 0,
            refs: references(message),
            level: level(message),
        });
        entry.count += 1;
        entry.last = i + 1;
    }
    Ok(found.into_values().collect())
}

// ---------------------------------------------------------------- what was seen before

/// How the list of seen entries names a message.
pub fn id(message: &str) -> String {
    let mut hash = [0u8; 20];
    let status = unsafe { BCryptHash(BCRYPT_SHA1_ALG_HANDLE, None, message.as_bytes(), &mut hash) };
    assert!(status.is_ok(), "Windows could not calculate SHA-1: {status:?}");
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn seen_file(app_data: &Path, game: &str, log: &str) -> PathBuf {
    app_data.join(".cache").join(format!("log_seen_{game}_{log}.json"))
}

/// The entries marked as seen, or `None` if that was never done for this log.
pub fn seen(app_data: &Path, game: &str, log: &str) -> Option<HashSet<String>> {
    let all: Value = serde_json::from_slice(&fs::read(seen_file(app_data, game, log)).ok()?).ok()?;
    Some(all.as_array()?.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
}

pub fn mark_seen(app_data: &Path, game: &str, log: &str, ids: impl Iterator<Item = String>) -> io::Result<()> {
    let mut ids: Vec<String> = ids.collect();
    ids.sort();
    ids.dedup();
    // `json.dump` on one line, with a space after each comma
    let text = dumps(&json!(ids), Layout::Compact, true).replace("\",\"", "\", \"");
    let file = seen_file(app_data, game, log);
    fs::create_dir_all(file.parent().unwrap_or(app_data))?;
    let tmp = unique_tmp(&file);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}
