//! Finding what enabled mods overwrite: each other's files, each other's objects, and the game's own
//! files. Also builds the compatch that brings clashing mods together.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{json, Map};

use crate::creator::{self, slugify, thumbnail};
use crate::diff;
use crate::install::is_in;
use crate::paths::normpath;
use crate::pyjson::{dumps, Layout};
use crate::scan::{encode_cp1252, setting, ModInfo};
use crate::signature;
use crate::textfiles::{base_name, hidden, join_rel, lines, read_any, read_lines, same_contents, walk, with_bom, Found};

/// Files every mod has, which can't clash.
const IGNORED: [&str; 8] = [
    "descriptor.mod", ".pdx_loader.json", "thumbnail.png", "thumbnail.jpg", "cover.png", "preview.png", ".ds_store",
    "thumbs.db",
];

fn ignored(rel: &str) -> bool {
    let name = base_name(rel).to_lowercase();
    rel.split('/').any(hidden)
        || IGNORED.contains(&name.as_str())
        || ["readme", "changelog", "license"].iter().any(|s| name.starts_with(s))
        || name.ends_with(".mod")
}

/// The folder of a mod's files, if it exists.
pub fn folder_of(m: &ModInfo) -> Option<&Path> {
    m.content_folder.as_deref().filter(|f| f.is_dir())
}

// ---------------------------------------------------------------- the same file in several mods

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    High,
    Medium,
    Low,
}

pub fn severity(rel: &str) -> Severity {
    let path = rel.to_lowercase();
    if path.ends_with(".gui") || path.starts_with("history/") || (path.ends_with(".txt") && base_name(&path).starts_with("00_")) {
        Severity::High
    } else if ["common/", "events/", "decisions/", "localization/", "map_data/"].iter().any(|f| path.starts_with(f)) {
        Severity::Medium
    } else {
        Severity::Low
    }
}

/// One mod's version of a file.
#[derive(Clone, Debug)]
pub struct Version {
    pub mod_file: String,
    pub mod_name: String,
    /// The mod's place among the enabled mods, from 1.
    pub order: usize,
    pub path: PathBuf,
    pub same_as_winner: bool,
}

#[derive(Clone, Debug)]
pub struct FileConflict {
    pub rel: String,
    pub severity: Severity,
    /// In load order: the last one is what the game reads.
    pub versions: Vec<Version>,
    /// Every mod has the same copy, so it makes no difference.
    pub identical: bool,
}

impl FileConflict {
    pub fn winner(&self) -> &Version {
        &self.versions[self.versions.len() - 1]
    }

    pub fn overridden(&self) -> &[Version] {
        &self.versions[..self.versions.len() - 1]
    }
}

/// Marks which versions equal the last one, and returns whether all of them do.
fn compare(versions: &mut [Version]) -> bool {
    let Some((winner, others)) = versions.split_last_mut() else { return true };
    for v in others.iter_mut() {
        v.same_as_winner = same_contents(&v.path, &winner.path) == Some(true);
    }
    others.iter().all(|v| v.same_as_winner)
}

/// Every file that two or more of the enabled mods have, real conflicts first.
pub fn scan_files(enabled: &[ModInfo]) -> Vec<FileConflict> {
    let mut files: IndexMap<String, (String, Vec<Version>)> = IndexMap::new();
    for (i, m) in enabled.iter().enumerate() {
        let Some(folder) = folder_of(m) else { continue };
        for f in walk(folder, &hidden).into_iter().filter(|f| !ignored(&f.rel)) {
            files.entry(f.rel.to_lowercase()).or_insert_with(|| (f.rel, Vec::new())).1.push(Version {
                mod_file: m.filename.clone(),
                mod_name: m.name.clone(),
                order: i + 1,
                path: f.path,
                same_as_winner: false,
            });
        }
    }
    let mut found: Vec<FileConflict> = files
        .into_values()
        .filter(|(_, versions)| versions.len() > 1)
        .map(|(rel, mut versions)| {
            let identical = compare(&mut versions);
            FileConflict { severity: severity(&rel), rel, versions, identical }
        })
        .collect();
    found.sort_by_cached_key(|c| (c.identical, c.severity, c.rel.to_lowercase()));
    found
}

// ---------------------------------------------------------------- the same object in several mods

/// A `key = { ... }` in a script, with its first and last line.
#[derive(Debug, PartialEq)]
pub struct Block {
    pub key: String,
    pub first: usize,
    pub last: usize,
}

/// Splits a script into words, signs and quoted texts, each with its line. Comments are left out.
struct Tokens<'a> {
    text: &'a str,
    at: usize,
    line: usize,
}

impl<'a> Iterator for Tokens<'a> {
    type Item = (&'a str, usize);

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.text.as_bytes();
        loop {
            let start = self.at;
            let first = *bytes.get(start)?;
            let end = match first {
                b'\n' => {
                    self.line += 1;
                    self.at += 1;
                    continue;
                }
                b' ' | b'\t' | b'\r' => {
                    self.at += 1;
                    continue;
                }
                b'#' => {
                    self.at += bytes[start..].iter().position(|b| *b == b'\n').unwrap_or(bytes.len() - start);
                    continue;
                }
                b'"' => quoted_end(bytes, start).unwrap_or(start + 1),
                b'{' | b'}' | b'=' => start + 1,
                b'<' | b'>' | b'!' | b'?' => start + 1 + usize::from(bytes.get(start + 1) == Some(&b'=')),
                _ => {
                    let is_end = |c: char| c.is_whitespace() || "{}=#\"<>!?".contains(c);
                    let length = self.text[start..].find(is_end).unwrap_or(bytes.len() - start);
                    if length == 0 {
                        // One of the rarer spaces
                        self.at += self.text[start..].chars().next()?.len_utf8();
                        continue;
                    }
                    start + length
                }
            };
            self.at = end;
            return Some((&self.text[start..end], self.line));
        }
    }
}

/// Where a quoted text ends, or `None` if it isn't closed on its line.
fn quoted_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    loop {
        match bytes.get(i)? {
            b'"' => return Some(i + 1),
            b'\n' => return None,
            b'\\' if bytes.get(i + 1) == Some(&b'\n') => return None,
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
}

/// The objects a script defines. `@variables` and `namespace` only matter inside their file.
pub fn blocks(text: &str) -> Vec<Block> {
    /// What was read last, outside any braces.
    enum Seen<'a> {
        Nothing,
        Key(&'a str, usize),
        Assigned(&'a str, usize),
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut seen = Seen::Nothing;
    let mut open: Option<(&str, usize)> = None;
    for (token, line) in (Tokens { text, at: 0, line: 1 }) {
        match token {
            "{" => {
                if let (0, Seen::Assigned(key, first)) = (depth, &seen) {
                    open = Some((key, *first));
                }
                depth += 1;
                seen = Seen::Nothing;
            }
            "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some((key, first)) = open.take().filter(|(k, _)| !k.starts_with('@') && *k != "namespace") {
                        out.push(Block { key: key.to_owned(), first, last: line });
                    }
                }
                seen = Seen::Nothing;
            }
            _ if depth > 0 => {}
            "=" | "?=" => {
                seen = match seen {
                    Seen::Key(key, first) => Seen::Assigned(key, first),
                    _ => Seen::Nothing,
                }
            }
            other => {
                let is_key = !other.starts_with('"') && !["<", ">", "<=", ">=", "!="].contains(&other);
                seen = match seen {
                    // The value of `key = value`
                    Seen::Assigned(..) => Seen::Nothing,
                    _ if is_key => Seen::Key(other, line),
                    _ => Seen::Nothing,
                };
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct Definition {
    pub mod_file: String,
    pub mod_name: String,
    pub order: usize,
    pub rel: String,
    pub path: PathBuf,
    pub first: usize,
    pub last: usize,
}

impl Definition {
    pub fn lines(&self) -> Vec<String> {
        let text = read_any(&self.path);
        let all = lines(&text);
        let last = self.last.min(all.len());
        all[(self.first - 1).min(last)..last].iter().map(|l| (*l).to_owned()).collect()
    }
}

#[derive(Clone, Debug)]
pub struct ObjectConflict {
    /// Such as `common/traits`, in lower case.
    pub folder: String,
    pub key: String,
    pub definitions: Vec<Definition>,
    pub identical: bool,
}

impl ObjectConflict {
    /// The games read a folder's files by name and mostly keep the last definition; files with the
    /// same name go by load order.
    pub fn likely_winner(&self) -> usize {
        let rank = |d: &Definition| (base_name(&d.rel).to_lowercase(), d.order);
        // The first of equals
        (0..self.definitions.len()).rev().max_by_key(|&i| rank(&self.definitions[i])).unwrap_or(0)
    }
}

/// The file the game reads for each path below `parts` ("" for everything), and the mod it is from.
fn winning_files<'a>(enabled: &'a [ModInfo], parts: &[&str], wanted: impl Fn(&Found) -> bool) -> Vec<(usize, &'a ModInfo, Found)> {
    let mut winners: IndexMap<String, (usize, &ModInfo, Found)> = IndexMap::new();
    for (i, m) in enabled.iter().enumerate() {
        let Some(folder) = folder_of(m) else { continue };
        for part in parts {
            for mut f in walk(&join_rel(folder, part), &hidden) {
                f.rel.insert_str(0, part);
                if wanted(&f) {
                    winners.insert(f.rel.to_lowercase(), (i + 1, m, f));
                }
            }
        }
    }
    winners.into_values().collect()
}

/// Objects that two or more mods define in different files, which comparing files can't show.
pub fn scan_objects(enabled: &[ModInfo]) -> Vec<ObjectConflict> {
    let is_script = |f: &Found| f.rel.to_lowercase().ends_with(".txt");
    // Each definition with its lines, stripped and without the empty ones
    let mut defined: IndexMap<(String, String), Vec<(Definition, String)>> = IndexMap::new();
    for (order, m, f) in winning_files(enabled, &["common/", "in_game/common/", "main_menu/common/"], is_script) {
        let text = read_any(&f.path);
        let folder = f.rel.rsplit_once('/').map_or("", |(folder, _)| folder).to_lowercase();
        let all = lines(&text);
        for b in blocks(&text) {
            let last = b.last.min(all.len());
            let body: Vec<&str> =
                all[(b.first - 1).min(last)..last].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
            let definition = Definition {
                mod_file: m.filename.clone(),
                mod_name: m.name.clone(),
                order,
                rel: f.rel.clone(),
                path: f.path.clone(),
                first: b.first,
                last: b.last,
            };
            defined.entry((folder.clone(), b.key)).or_default().push((definition, body.join("\n")));
        }
    }
    let mut found: Vec<ObjectConflict> = defined
        .into_iter()
        .filter(|(_, all)| all.iter().map(|(d, _)| &d.mod_file).collect::<HashSet<_>>().len() > 1)
        .map(|((folder, key), all)| ObjectConflict {
            folder,
            key,
            identical: all.iter().all(|(_, body)| *body == all[0].1),
            definitions: all.into_iter().map(|(d, _)| d).collect(),
        })
        .collect();
    found.sort_by_cached_key(|c| (c.identical, c.folder.clone(), c.key.to_lowercase()));
    found
}

// ---------------------------------------------------------------- the game's own files

/// The folder with the game's scripts, found from its program: `<install>/game` for the newer
/// games, the install folder itself for EU4 and HOI4.
pub fn game_files(binary: &str) -> Option<PathBuf> {
    if binary.is_empty() {
        return None;
    }
    let binary = std::path::absolute(binary).ok()?;
    let above = binary.ancestors().skip(1).take(3);
    let found = above.flat_map(|p| [p.join("game"), p.to_path_buf()]).find(|p| {
        p.join("common").is_dir() || p.join("in_game").join("common").is_dir()
    })?;
    Some(PathBuf::from(normpath(&found.to_string_lossy())))
}

/// A mod's file that takes the place of one of the game's.
#[derive(Clone, Debug)]
pub struct Replaced {
    pub rel: String,
    pub mod_name: String,
    pub mod_file: String,
    pub order: usize,
    pub path: PathBuf,
    pub game_path: PathBuf,
    pub identical: bool,
    /// The game's file changed after the mod's was written, so the mod's may be outdated.
    pub game_is_newer: bool,
}

pub fn scan_replaced(enabled: &[ModInfo], game_files: &Path) -> Vec<Replaced> {
    let changed = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut found: Vec<Replaced> = winning_files(enabled, &[""], |f| !ignored(&f.rel))
        .into_iter()
        .filter_map(|(order, m, f)| {
            let game_path = join_rel(game_files, &f.rel);
            if !game_path.is_file() {
                return None;
            }
            let newer = changed(&game_path).zip(changed(&f.path)).and_then(|(game, own)| game.duration_since(own).ok());
            Some(Replaced {
                identical: same_contents(&f.path, &game_path) == Some(true),
                game_is_newer: newer.is_some_and(|by| by > Duration::from_secs(60)),
                rel: f.rel,
                mod_name: m.name.clone(),
                mod_file: m.filename.clone(),
                order,
                path: f.path,
                game_path,
            })
        })
        .collect();
    found.sort_by_cached_key(|r| (r.identical, !r.game_is_newer, r.rel.to_lowercase()));
    found
}

// ---------------------------------------------------------------- compatch

#[derive(Debug, PartialEq)]
pub struct Compatch {
    pub mod_file: String,
    pub name: String,
    pub folder: PathBuf,
    /// Files that now hold every mod's changes.
    pub merged: Vec<String>,
    /// Copies of the winner's file, to be merged by hand.
    pub by_hand: Vec<String>,
}

/// The folder name of a playset's compatch.
pub fn compatch_name(playset: &str) -> String {
    format!("{}_compatch", slugify(playset))
}

/// Every mod's changes to a file combined, or `None` if they clash or there is nothing to combine.
fn merge(versions: &[Version], original: &Path, game: &str) -> Option<Vec<u8>> {
    let base = read_lines(original)?;
    let texts: Vec<Vec<String>> = versions.iter().map(|v| read_lines(&v.path)).collect::<Option<_>>()?;
    let merged = diff::merge_all(&base, &texts)?;
    if merged == texts[texts.len() - 1] {
        return None;
    }
    let text = merged.join("\n") + "\n";
    if fs::read(&versions[versions.len() - 1].path).is_ok_and(|b| b.starts_with(b"\xEF\xBB\xBF")) {
        return Some(with_bom(&text).into_bytes());
    }
    // EU4 reads its scripts as Windows-1252, the other games as UTF-8
    let other = |file: &Path| fs::read(file).is_ok_and(|b| std::str::from_utf8(&b).is_err());
    if game == "eu4" && (other(original) || versions.iter().any(|v| other(&v.path))) {
        return encode_cp1252(&text);
    }
    Some(text.into_bytes())
}

/// Removes conflict files left over from an earlier compatch run, staying strictly inside `folder`.
fn clean_stale_compatch(folder: &Path, mod_dir: &Path, keep: &HashSet<String>) -> std::io::Result<()> {
    const KEEP_ROOT: [&str; 3] = ["descriptor.mod", "thumbnail.png", ".pdx_loader.json"];
    if !folder.is_dir() || !is_in(folder, mod_dir) {
        return Ok(());
    }
    for f in walk(folder, &hidden) {
        let rel = f.rel.to_lowercase();
        if keep.contains(&rel) || KEEP_ROOT.contains(&rel.as_str()) {
            continue;
        }
        let is_link = fs::symlink_metadata(&f.path).is_ok_and(|m| m.file_type().is_symlink());
        if !is_link && is_in(&f.path, folder) {
            fs::remove_file(&f.path)?;
        }
    }
    prune_empty_dirs(folder, folder);
    Ok(())
}

fn prune_empty_dirs(dir: &Path, root: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() || !kind.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if hidden(&name) {
            continue;
        }
        let path = entry.path();
        if is_in(&path, root) {
            prune_empty_dirs(&path, root);
            let _ = fs::remove_dir(&path);
        }
    }
}

/// Writes `mod/<playset>_compatch` with every file the mods disagree on. Where the game's original
/// shows that they changed different places, the changes are merged; other files are the winner's.
///
/// An earlier compatch of this playset doesn't count as one of the mods, or it would only be copied
/// onto itself.
pub fn make_compatch(
    playset: &str,
    conflicts: &[FileConflict],
    mod_dir: &Path,
    game: &str,
    game_files: Option<&Path>,
) -> Result<Compatch, String> {
    let slug = compatch_name(playset);
    let mod_file = format!("{slug}.mod");
    let name = format!("{playset} Compatch");
    let folder = mod_dir.join(&slug);
    let mut wanted = Vec::new();
    for c in conflicts.iter().filter(|c| !c.identical) {
        let mut versions: Vec<Version> = c.versions.iter().filter(|v| !v.mod_file.eq_ignore_ascii_case(&mod_file)).cloned().collect();
        if versions.len() > 1 && !compare(&mut versions) {
            wanted.push((c.rel.as_str(), versions));
        }
    }
    if wanted.is_empty() {
        return Err("No file conflicts to include in a compatch.".to_owned());
    }

    let failed = |e: std::io::Error| format!("The compatch could not be written: {e}");
    let keep: HashSet<String> = wanted.iter().map(|(rel, _)| rel.to_lowercase()).collect();
    clean_stale_compatch(&folder, mod_dir, &keep).map_err(failed)?;

    let (mut merged, mut by_hand) = (Vec::new(), Vec::new());
    fs::create_dir_all(&folder).map_err(failed)?;
    for (rel, versions) in wanted {
        let target = join_rel(&folder, rel);
        fs::create_dir_all(target.parent().unwrap_or(&folder)).map_err(failed)?;
        match game_files.and_then(|g| merge(&versions, &join_rel(g, rel), game)) {
            Some(bytes) => {
                fs::write(&target, bytes).map_err(failed)?;
                merged.push(rel.to_owned());
            }
            None => {
                fs::copy(&versions[versions.len() - 1].path, &target).map_err(failed)?;
                by_hand.push(rel.to_owned());
            }
        }
    }

    let inner = format!(
        "version=\"1.0.0\"\ntags={{\n\t\"Fixes\"\n\t\"Utilities\"\n}}\n{}\npicture=\"thumbnail.png\"\nsupported_version=\"1.*.*\"\n",
        setting("name", &name)
    );
    let outer = format!("{inner}path=\"mod/{slug}\"\n");
    fs::write(folder.join("descriptor.mod"), inner.replace('\n', "\r\n")).map_err(failed)?;
    if let Some(game_id) = creator::layout(game).metadata {
        let about = json!({
            "name": name,
            "id": format!("antinomy.{slug}"),
            "version": "1.0.0",
            "supported_game_version": "1.*.*",
            "short_description": "",
            "tags": ["Fixes", "Utilities"],
            "relationships": [],
            "game_custom_data": {"multiplayer_synchronized": true},
            "game_id": game_id,
            "picture": "thumbnail.png",
        });
        let meta = folder.join(".metadata").join("metadata.json");
        fs::create_dir_all(meta.parent().unwrap_or(&folder)).map_err(failed)?;
        fs::write(meta, dumps(&about, Layout::Indent(2), true)).map_err(failed)?;
    }
    fs::write(mod_dir.join(&mod_file), outer.replace('\n', "\r\n")).map_err(failed)?;
    thumbnail(&folder.join("thumbnail.png"), &name, "Compatch Skeleton");
    signature::write(
        &folder,
        Map::from_iter([
            ("source".into(), json!("local_compatch")),
            ("game".into(), json!(game)),
            ("title".into(), json!(name)),
            ("playset".into(), json!(playset)),
        ]),
    );
    Ok(Compatch { mod_file, name, folder, merged, by_hand })
}

// ---------------------------------------------------------------- which mod a file belongs to

/// Finds the files that logs refer to. Remembers answers, as logs repeat the same few files.
pub struct Owners {
    enabled: Vec<ModInfo>,
    known: HashMap<String, Option<(usize, PathBuf)>>,
}

impl Owners {
    pub fn new(enabled: Vec<ModInfo>) -> Self {
        Self { enabled, known: HashMap::new() }
    }

    /// The enabled mod whose copy of `rel` the game reads, and that file.
    pub fn find(&mut self, rel: &str) -> Option<(&ModInfo, PathBuf)> {
        if !self.known.contains_key(rel) {
            let normalized = rel.replace('\\', "/");
            let has_prefix = Path::new(&normalized).components().any(|c| matches!(c, Component::Prefix(_)));
            let part = normalized.trim_start_matches('/');
            let safe = !has_prefix
                && !part.is_empty()
                && !Path::new(part)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir));
            let found = if safe {
                self.enabled.iter().enumerate().rev().find_map(|(i, m)| {
                    let folder = m.content_folder.as_ref()?;
                    let file = join_rel(folder, part);
                    (file.is_file() && is_in(&file, folder)).then_some((i, file))
                })
            } else {
                None
            };
            self.known.insert(rel.to_owned(), found);
        }
        self.known[rel].as_ref().map(|(i, file)| (&self.enabled[*i], file.clone()))
    }
}
