//! Localization: finding, adding and copying the texts of a mod.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::creator::{layout, slugify};
use crate::scan::decode_any;
use crate::textfiles::{hidden, lines, read_any, walk, with_bom};

pub const LANGUAGES: [&str; 11] = [
    "english", "french", "german", "spanish", "russian", "korean", "simp_chinese", "polish", "braz_por", "japanese",
    "turkish",
];

/// Where a game reads a language from, relative to the mod.
pub fn folder(game: &str, language: &str) -> String {
    let l = layout(game);
    if l.language_folders { format!("{}/{language}", l.localization) } else { l.localization.to_owned() }
}

/// The file the studio adds a mod's texts to.
pub fn file_for(mod_folder: &Path, game: &str, slug: &str, language: &str) -> PathBuf {
    crate::textfiles::join_rel(mod_folder, &folder(game, language)).join(format!("{slug}_l_{language}.yml"))
}

/// The language line a file needs, going by its name.
pub fn header_for(file_name: &str) -> String {
    let name = file_name.to_lowercase();
    let known = LANGUAGES.iter().chain(&["default"]).find(|l| name.contains(&format!("l_{l}")));
    format!("l_{}:", known.unwrap_or(&"english"))
}

/// The first line that says something.
pub fn first_line<'a>(lines: &[&'a str]) -> Option<(usize, &'a str)> {
    lines.iter().map(|l| l.trim()).enumerate().find(|(_, l)| !l.is_empty() && !l.starts_with('#'))
}

pub fn is_header(line: &str) -> bool {
    line.starts_with("l_") && line.ends_with(':')
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// `my_mod_decision_title` as `My Mod Decision`.
pub fn humanize(key: &str) -> String {
    let lower = key.to_ascii_lowercase();
    let endings = ["_title", "_desc", "_tooltip", "_name", "_effect", ".t", ".d", ".desc", ".a", ".b"];
    let kept = endings.iter().find(|e| lower.ends_with(**e)).map_or(key, |e| &key[..key.len() - e.len()]);
    let words: Vec<String> = kept
        .split(['.', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            let first: String = chars.next().into_iter().flat_map(char::to_uppercase).collect();
            first + &chars.as_str().to_lowercase()
        })
        .collect();
    if words.is_empty() { key.to_owned() } else { words.join(" ") }
}

/// The text without the quotes around it. Quotes inside it stay.
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text)
}

/// The text with a `\` before each quote that doesn't have one yet.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_backslash = false;
    for c in text.chars() {
        if c == '"' && !after_backslash {
            out.push('\\');
        }
        after_backslash = c == '\\' && !after_backslash;
        out.push(c);
    }
    out
}

/// What was typed: keys with their text, and the numbers of lines that make no sense.
pub fn parse_typed(text: &str) -> (IndexMap<String, String>, Vec<usize>) {
    let (mut keys, mut bad) = (IndexMap::new(), Vec::new());
    for (i, line) in lines(text).into_iter().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = if let Some((k, v)) = line.split_once('=') {
            (k.trim(), unquoted(v).to_owned())
        } else if let Some((k, v)) = line.split_once(':') {
            let v = v.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
            (k.trim(), unquoted(v).to_owned())
        } else {
            (line, humanize(line))
        };
        if is_key(key) {
            keys.insert(key.to_owned(), value);
        } else {
            bad.push(i + 1);
        }
    }
    (keys, bad)
}

/// The keys a localization file defines, however its lines look otherwise.
pub fn keys_in(text: &str) -> HashSet<String> {
    let key = |line: &str| line.split_once(':').map(|(k, _)| k.trim().to_owned()).filter(|k| is_key(k));
    lines(text).into_iter().filter(|l| !is_header(l.trim())).filter_map(key).collect()
}

/// Adds the keys that `file` lacks and returns how many that were. The file and its language line are
/// created if needed.
pub fn add_keys(file: &Path, language: &str, keys: &IndexMap<String, String>) -> Result<usize, String> {
    let existing = match fs::read(file) {
        // Older files that aren't UTF-8 are read as what they are, so their text survives
        Ok(bytes) => decode_any(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{} could not be read: {e}", file.display())),
    };
    let mut all: Vec<String> = lines(&existing).into_iter().map(str::to_owned).collect();
    let header = format!("l_{language}:");
    if existing.trim().is_empty() {
        all = vec![header];
    } else if !first_line(&lines(&existing)).is_some_and(|(_, l)| l.starts_with("l_")) {
        all.insert(0, header);
    }
    let known = keys_in(&existing);
    let mut added = 0;
    for (key, value) in keys.iter().filter(|(k, _)| !known.contains(*k)) {
        let value = if value.is_empty() { humanize(key) } else { value.clone() };
        all.push(format!(" {key}:0 \"{}\"", escaped(&value)));
        added += 1;
    }
    let save = || {
        fs::create_dir_all(file.parent().unwrap_or(file))?;
        fs::write(file, with_bom(&(all.join("\n") + "\n")))
    };
    save().map_err(|e| format!("{} could not be written: {e}", file.display()))?;
    Ok(added)
}

/// A key's text and the file it is in.
pub type Texts = IndexMap<String, (String, String)>;

/// The key a line starts with, and what follows its `:` and version number.
fn after_key(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once(':')?;
    let key = key.trim();
    is_key(key).then(|| (key, rest.trim_start().trim_start_matches(|c: char| c.is_numeric()).trim_start()))
}

/// The key of a line that gives it a text, whether or not the quotes close.
pub fn defined_key(line: &str) -> Option<&str> {
    after_key(line).filter(|(_, rest)| rest.starts_with('"')).map(|(key, _)| key)
}

/// The key and text of `key:0 "text" # comment`.
fn text_line(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = after_key(line)?;
    let rest = rest.strip_prefix('"')?;
    // The last quote with nothing but a comment after it
    let end = rest.rmatch_indices('"').map(|(i, _)| i).find(|&i| {
        let after = rest[i + 1..].trim_start();
        after.is_empty() || after.starts_with('#')
    })?;
    Some((key, &rest[..end]))
}

/// Every text of a mod, by language.
pub fn collect(mod_folder: &Path) -> HashMap<String, Texts> {
    static LANGUAGE: OnceLock<Regex> = OnceLock::new();
    let language = LANGUAGE.get_or_init(|| Regex::new(r"(?i)_l_([a-z_]+)\.yml$").unwrap());
    let mut out: HashMap<String, Texts> = HashMap::new();
    for f in walk(mod_folder, &hidden) {
        let Some(found) = language.captures(f.name()) else { continue };
        let language = found[1].to_lowercase();
        let text = read_any(&f.path);
        for (key, value) in lines(&text).into_iter().filter_map(text_line) {
            let texts = out.entry(language.clone()).or_default();
            texts.entry(key.to_owned()).or_insert_with(|| (value.to_owned(), f.rel.clone()));
        }
    }
    out
}

/// Which languages lack keys that `source` has, and how many. Only the languages the mod already
/// has, or all of them if it has no other.
pub fn missing(texts: &HashMap<String, Texts>, source: &str) -> Vec<(String, usize)> {
    let Some(from) = texts.get(source) else { return Vec::new() };
    let mut targets: Vec<String> = texts.keys().filter(|l| *l != source).cloned().collect();
    if targets.is_empty() {
        targets = LANGUAGES.iter().filter(|l| **l != source).map(|l| (*l).to_owned()).collect();
    }
    targets.sort();
    let lacks = |l: &String| from.keys().filter(|k| !texts.get(l).is_some_and(|t| t.contains_key(*k))).count();
    targets.into_iter().map(|l| (lacks(&l), l)).filter(|(n, _)| *n > 0).map(|(n, l)| (l, n)).collect()
}

/// Copies the texts that other languages lack into `<slug>_synced_l_<language>.yml`, to be translated.
/// Returns how many each language got.
pub fn sync(mod_folder: &Path, game: &str, slug: &str, source: &str, targets: &[String]) -> Result<Vec<(String, usize)>, String> {
    let texts = collect(mod_folder);
    let none = Texts::new();
    let from = texts.get(source).unwrap_or(&none);
    let mut added = Vec::new();
    for language in targets.iter().filter(|l| *l != source) {
        let have = texts.get(language).unwrap_or(&none);
        let lacking: IndexMap<String, String> =
            from.iter().filter(|(k, _)| !have.contains_key(*k)).map(|(k, (text, _))| (k.clone(), text.clone())).collect();
        if !lacking.is_empty() {
            let file = file_for(mod_folder, game, &slugify(&format!("{slug}_synced")), language);
            add_keys(&file, language, &lacking)?;
        }
        added.push((language.clone(), lacking.len()));
    }
    Ok(added)
}

/// Keys that nothing in the mod mentions, with their file. The games also make up key names
/// themselves, such as `<decision>_desc`, so a key counts as used if its name without a usual ending is.
pub fn unused(mod_folder: &Path, language: &str) -> Vec<(String, String)> {
    const ENDINGS: [&str; 18] = [
        "_desc", "_tooltip", "_confirm", "_name", "_adj", "_title", "_effect", "_flavor", "_plural", ".t", ".d", ".desc",
        ".f", ".a", ".b", ".c", ".e", ".tt",
    ];
    fn note(words: &mut HashSet<String>, text: &str) {
        let is_part = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
        for w in text.split(|c| !is_part(c)).filter(|w| !w.is_empty()) {
            if !words.contains(w) {
                words.insert(w.to_owned());
            }
        }
    }
    let texts = collect(mod_folder).remove(language).unwrap_or_default();
    if texts.is_empty() {
        return Vec::new();
    }
    let mut words = HashSet::new();
    for f in walk(mod_folder, &hidden) {
        let name = f.name().to_lowercase();
        if [".txt", ".gui", ".gfx", ".asset"].iter().any(|e| name.ends_with(e)) {
            note(&mut words, &read_any(&f.path));
        } else if name.ends_with(".yml") {
            for (_, value) in lines(&read_any(&f.path)).into_iter().filter_map(text_line) {
                note(&mut words, value);
            }
        }
    }
    let is_used = |key: &str| {
        words.contains(key) || ENDINGS.iter().find_map(|e| key.strip_suffix(e)).is_some_and(|base| words.contains(base))
    };
    let mut out: Vec<_> = texts.into_iter().filter(|(k, _)| !is_used(k)).map(|(k, (_, file))| (k, file)).collect();
    out.sort();
    out
}
