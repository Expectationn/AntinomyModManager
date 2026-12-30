//! Checking a mod for mistakes the games punish: localization without BOM, unbalanced braces, a bad
//! descriptor, and texts that are missing.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::conflicts::folder_of;
use crate::loc::{defined_key, first_line, header_for, humanize, is_header};
use crate::scan::{decode_any, ModInfo};
use crate::textfiles::{hidden, lines, read_lines, walk, with_bom};

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub file: String,
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub files: usize,
    pub encoding: Vec<Issue>,
    pub braces: Vec<Issue>,
    pub descriptor: Vec<Issue>,
    pub texts: Vec<Issue>,
    /// The keys behind `texts`.
    pub missing_keys: Vec<String>,
}

impl Report {
    pub fn groups(&self) -> [&[Issue]; 4] {
        [&self.encoding, &self.braces, &self.descriptor, &self.texts]
    }

    pub fn total(&self) -> usize {
        self.groups().iter().map(|g| g.len()).sum()
    }
}

/// Counts the braces of a script, leaving out comments and quoted text. The last number is the line
/// to look at, or 0 if they balance.
pub fn braces(text: &str) -> (usize, usize, usize) {
    let (mut opened, mut closed, mut line) = (0, 0, 1);
    let mut open = Vec::new();
    let mut extra = None;
    let (mut quoted, mut escaped, mut comment) = (false, false, false);
    for b in text.bytes() {
        if b == b'\n' {
            line += 1;
            (escaped, comment) = (false, false);
        } else if comment {
        } else if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
        } else {
            match b {
                b'#' => comment = true,
                b'"' => quoted = true,
                b'{' => {
                    opened += 1;
                    open.push(line);
                }
                b'}' => {
                    closed += 1;
                    if open.pop().is_none() {
                        extra.get_or_insert(line);
                    }
                }
                _ => {}
            }
        }
    }
    (opened, closed, extra.or(open.last().copied()).unwrap_or(0))
}

/// The file as UTF-8, with a `�` for whatever isn't.
fn read_utf8(file: &Path) -> Option<String> {
    let bytes = fs::read(file).ok()?;
    Some(String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).into_owned())
}

pub fn check(m: &ModInfo) -> Report {
    let mut report = Report::default();
    let issue = |file: &str, line: usize, message: String| Issue { file: file.to_owned(), line, message };
    let Some(folder) = folder_of(m) else {
        let folder = m.content_folder.as_ref().map(|f| f.display().to_string()).unwrap_or_default();
        report.descriptor.push(issue(&m.filename, 1, format!("Mod content folder does not exist on disk: '{folder}'")));
        return report;
    };
    check_descriptor(m, folder, &mut report);

    let mut defined = HashSet::new();
    let mut scripts = Vec::new();
    for f in walk(folder, &hidden) {
        report.files += 1;
        let name = f.name().to_lowercase();
        if name.ends_with(".yml") {
            let Ok(bytes) = fs::read(&f.path) else { continue };
            if !bytes.starts_with(b"\xEF\xBB\xBF") {
                let text = "Missing UTF-8 with BOM (\\xef\\xbb\\xbf) signature — Clausewitz engine will ignore this localization file!";
                report.encoding.push(issue(&f.rel, 1, text.to_owned()));
            }
            let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
            let all = lines(&text);
            let (line, first) = first_line(&all).map_or((1, ""), |(i, l)| (i + 1, l));
            if !is_header(first) {
                let found: String = first.chars().take(30).collect();
                let wanted = header_for(f.name());
                let text = format!("Missing valid language header (expected '{wanted}' on first line, found '{found}').");
                report.encoding.push(issue(&f.rel, line, text));
            }
            defined.extend(all.iter().filter_map(|l| defined_key(l)).map(str::to_owned));
        } else if (name.ends_with(".txt") || name.ends_with(".gui")) && !["readme.txt", "changelog.txt", "license.txt"].contains(&name.as_str()) {
            let Some(all) = read_lines(&f.path) else { continue };
            let (opened, closed, line) = braces(&all.join("\n"));
            if line > 0 {
                let what = if opened > closed {
                    format!("Unclosed '{{' block ({opened} open vs {closed} close, +{} unclosed)", opened - closed)
                } else {
                    format!("Unexpected extra '}}' ({opened} open vs {closed} close, {} extra close)", closed - opened)
                };
                report.braces.push(issue(&f.rel, line, format!("{what} near line {line}.")));
            }
            let rel = f.rel.to_lowercase();
            if name.ends_with(".txt") && ["events/", "decisions/", "common/"].iter().any(|p| rel.starts_with(p)) {
                scripts.push((f.rel, all));
            }
        }
    }
    // A mod without any texts of its own uses the game's
    if !defined.is_empty() {
        check_texts(&scripts, &defined, &mut report);
    }
    report
}

fn check_descriptor(m: &ModInfo, folder: &Path, report: &mut Report) {
    let mut add = |file: &str, message: String| report.descriptor.push(Issue { file: file.to_owned(), line: 1, message });
    let inner_file = folder.join("descriptor.mod");
    if !inner_file.is_file() && !folder.join(".metadata").join("metadata.json").is_file() {
        add("descriptor.mod", "Inner 'descriptor.mod' is missing inside the mod content folder.".to_owned());
    }
    if !m.full_path.is_file() {
        add(&m.filename, "Outer '.mod' descriptor file is missing in the mod directory.".to_owned());
    }
    let (inner, outer) = (read_utf8(&inner_file).unwrap_or_default(), read_utf8(&m.full_path).unwrap_or_default());

    static PATTERNS: OnceLock<[Regex; 2]> = OnceLock::new();
    let [version, replace_path] = PATTERNS.get_or_init(|| {
        [
            Regex::new(r#"(?im)^\s*version\s*=\s*"([^"]*)""#).unwrap(),
            Regex::new(r#"(?i)replace_path\s*=\s*"([^"]+)""#).unwrap(),
        ]
    });
    if let (Some(a), Some(b)) = (version.captures(&inner), version.captures(&outer)) {
        if a[1].trim() != b[1].trim() {
            add("descriptor.mod", format!("Version mismatch: descriptor.mod has '{}' vs {} '{}'.", &a[1], m.filename, &b[1]));
        }
    }
    let mut replaced = HashSet::new();
    for c in replace_path.captures_iter(&format!("{inner}\n{outer}")) {
        let path = c[1].trim();
        if !path.is_empty() && replaced.insert(path.to_owned()) {
            add(
                "descriptor.mod",
                format!("Active replace_path rule: replace_path=\"{path}\" (completely overrides vanilla folder)"),
            );
        }
    }
}

/// Finds texts that events, decisions and other scripts use but the mod doesn't define.
fn check_texts(scripts: &[(String, Vec<String>)], defined: &HashSet<String>, report: &mut Report) {
    const NOT_KEYS: [&str; 5] = ["first_valid", "random_valid", "triggered_desc", "secondary_actor", "secondary_recipient"];
    static USED: OnceLock<Regex> = OnceLock::new();
    let used = USED.get_or_init(|| Regex::new(r"\b(title|desc|name|custom_tooltip)\s*=\s*([A-Za-z_][A-Za-z0-9_.]*)\b").unwrap());
    let mut keys = HashSet::new();
    for (file, all) in scripts {
        let mut seen = HashSet::new();
        for (i, line) in all.iter().enumerate() {
            // Quicker than letting the pattern find nothing
            if !["title", "desc", "name", "custom_tooltip"].iter().any(|w| line.contains(w)) {
                continue;
            }
            let line = line.split('#').next().unwrap_or("");
            for c in used.captures_iter(line) {
                let (whole, key) = (c.get(0).unwrap(), &c[2]);
                // Names without a separator, such as `desc = root`, belong to the script language
                if line[whole.end()..].trim_start().starts_with('{')
                    || !key.contains(['_', '.'])
                    || NOT_KEYS.contains(&key.to_lowercase().as_str())
                    || defined.contains(key)
                    || !seen.insert(key.to_owned())
                {
                    continue;
                }
                report.texts.push(Issue {
                    file: file.clone(),
                    line: i + 1,
                    message: format!("Key '{key}' ({} = {key}) is not defined in this mod's localization .yml files.", &c[1]),
                });
                if keys.insert(key.to_owned()) {
                    report.missing_keys.push(key.to_owned());
                }
            }
        }
    }
}

/// Placeholder texts for the keys a report found missing.
pub fn placeholders(report: &Report) -> IndexMap<String, String> {
    report.missing_keys.iter().map(|k| (k.clone(), humanize(k))).collect()
}

/// Gives every `.yml` the encoding and language line the games need. Returns the files that changed.
pub fn fix_localization(folder: &Path) -> Result<Vec<String>, String> {
    let mut fixed = Vec::new();
    for f in walk(folder, &hidden) {
        if !f.name().to_lowercase().ends_with(".yml") {
            continue;
        }
        let read = fs::read(&f.path);
        let bytes = read.map_err(|e| format!("{} could not be read: {e}", f.rel))?;
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF");
        let mut text = decode_any(body.unwrap_or(&bytes));
        let needs_header = !first_line(&lines(&text)).is_some_and(|(_, l)| is_header(l));
        if body.is_some() && !needs_header {
            continue;
        }
        if needs_header {
            text.insert_str(0, &format!("{}\n", header_for(f.name())));
        }
        fs::write(&f.path, with_bom(&text)).map_err(|e| format!("{} could not be written: {e}", f.rel))?;
        fixed.push(f.rel);
    }
    Ok(fixed)
}
