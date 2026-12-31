//! `playsets.json`: the playsets of every game.
//!
//! Changes stay in memory; the caller writes `Playsets::text` with `save_file`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::config::read_or_set_aside;
use crate::paths::{basename, without_extension};
use crate::pyjson::{self, dumps, text_or_empty, truthy, Layout};
use crate::scan::Library;

/// One mod in a playset. The JSON object keeps any extra keys the file had.
pub type Entry = Value;

pub fn filename(entry: &Entry) -> &str {
    entry["filename"].as_str().unwrap_or("")
}

pub fn is_enabled(entry: &Entry) -> bool {
    truthy(&entry["enabled"])
}

fn new_entry(file: &str, enabled: bool) -> Entry {
    json!({ "filename": file, "enabled": enabled })
}

pub struct Playsets {
    pub file: PathBuf,
    game: &'static str,
    data: Map<String, Value>,
    /// Set when the file could not be read, for the window to show.
    pub problem: Option<String>,
}

impl Playsets {
    pub fn load(app_data: &Path, game: &'static str, load_order_file: Option<&Path>) -> Self {
        let file = app_data.join("playsets.json");
        let (found, problem) = read_or_set_aside(&file);
        let raw = found.unwrap_or_default();
        let data = if raw.contains_key("playsets") && !raw.contains_key("games") {
            // From before the app supported more than one game
            let active = raw.get("active_playset").cloned().unwrap_or(json!("Default"));
            let sets = raw.get("playsets").cloned().unwrap_or_default();
            Map::from_iter([("games".into(), json!({ "ck3": { "active_playset": active, "playsets": sets } }))])
        } else if raw.get("games").is_some_and(Value::is_object) {
            raw
        } else {
            Map::from_iter([("games".into(), json!({}))])
        };
        let mut playsets = Self { file, game, data, problem };
        playsets.switch_game(game, load_order_file);
        playsets
    }

    /// Selects a game. One seen for the first time starts with the mods its load order file enables.
    pub fn switch_game(&mut self, game: &'static str, load_order_file: Option<&Path>) {
        self.game = game;
        let games = self.data["games"].as_object_mut().expect("load made it an object");
        if !games.get(game).is_some_and(Value::is_object) {
            let mods = load_order_file.map(enabled_in_game).unwrap_or_default();
            games.insert(game.into(), json!({ "active_playset": "Default", "playsets": { "Default": { "mods": mods } } }));
            return;
        }
        let g = games[game].as_object_mut().expect("just checked");
        if !g.get("playsets").is_some_and(|p| p.is_object() && truthy(p)) {
            g.insert("playsets".into(), json!({ "Default": { "mods": [] } }));
        }
        let sets = g["playsets"].as_object().expect("just made sure");
        let active = g.get("active_playset").and_then(Value::as_str);
        if !active.is_some_and(|a| sets.contains_key(a)) {
            let first = sets.keys().next().cloned();
            g.insert("active_playset".into(), json!(first));
        }
    }

    /// The whole file, as it is saved.
    pub fn text(&self) -> String {
        dumps(&Value::Object(self.data.clone()), Layout::Indent(4), true)
    }

    fn sets(&self) -> &Map<String, Value> {
        self.data["games"][self.game]["playsets"].as_object().expect("switch_game made it an object")
    }

    fn game_mut(&mut self) -> &mut Map<String, Value> {
        self.data["games"][self.game].as_object_mut().expect("switch_game made it an object")
    }

    fn sets_mut(&mut self) -> &mut Map<String, Value> {
        self.game_mut()["playsets"].as_object_mut().expect("switch_game made it an object")
    }

    // ---------------------------------------------------------------- playsets

    pub fn names(&self) -> Vec<String> {
        self.sets().keys().cloned().collect()
    }

    pub fn active(&self) -> &str {
        self.data["games"][self.game]["active_playset"].as_str().unwrap_or("Default")
    }

    pub fn set_active(&mut self, name: &str) {
        if self.sets().contains_key(name) {
            self.game_mut().insert("active_playset".into(), json!(name));
        }
    }

    /// Adds a playset and selects it, empty or with the mods of `copy_from`. False if the name is
    /// empty or taken.
    pub fn create(&mut self, name: &str, copy_from: Option<&str>) -> bool {
        let name = name.trim();
        if name.is_empty() || self.sets().contains_key(name) {
            return false;
        }
        let source = copy_from.and_then(|c| self.sets().get(c)).and_then(|s| s["mods"].as_array());
        let mods: Vec<Entry> = source.into_iter().flatten().map(|m| new_entry(filename(m), is_enabled(m))).collect();
        self.sets_mut().insert(name.into(), json!({ "mods": mods }));
        self.set_active(name);
        true
    }

    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || !self.sets().contains_key(old) {
            return false;
        }
        if new == old {
            return true;
        }
        if self.sets().contains_key(new) {
            return false;
        }
        let was_active = self.active() == old;
        let set = self.sets_mut().shift_remove(old).expect("just checked");
        self.sets_mut().insert(new.into(), set);
        if was_active {
            self.set_active(new);
        }
        true
    }

    /// Deletes a playset, unless it is the only one.
    pub fn delete(&mut self, name: &str) -> bool {
        if !self.sets().contains_key(name) || self.sets().len() <= 1 {
            return false;
        }
        let was_active = self.active() == name;
        self.sets_mut().shift_remove(name);
        if was_active {
            let first = self.names().remove(0);
            self.set_active(&first);
        }
        true
    }

    // ---------------------------------------------------------------- mods of the active playset

    pub fn mods(&self) -> &[Entry] {
        self.mods_of(self.active()).unwrap_or(&[])
    }

    /// The mods of any playset, or `None` if it doesn't exist.
    pub fn mods_of(&self, playset: &str) -> Option<&[Entry]> {
        self.sets().get(playset)?["mods"].as_array().map(Vec::as_slice)
    }

    pub fn set_mods(&mut self, mods: Vec<Entry>) {
        let active = self.active().to_owned();
        if let Some(set) = self.sets_mut().get_mut(&active).and_then(Value::as_object_mut) {
            set.insert("mods".into(), Value::Array(mods));
        }
    }

    /// File names of the enabled mods, in load order.
    pub fn enabled(&self) -> Vec<String> {
        self.mods().iter().filter(|m| is_enabled(m)).map(|m| filename(m).to_owned()).collect()
    }

    pub fn set_enabled(&mut self, on: bool, applies: impl Fn(&str) -> bool) {
        let mut mods = self.mods().to_vec();
        for m in mods.iter_mut().filter(|m| applies(filename(m))) {
            m["enabled"] = json!(on);
        }
        self.set_mods(mods);
    }

    /// Adds mods that aren't in the playset yet, enabled, at the end. Returns how many.
    pub fn add(&mut self, files: &[String]) -> usize {
        let mut mods = self.mods().to_vec();
        let before = mods.len();
        for file in files {
            if !file.is_empty() && !mods.iter().any(|m| filename(m) == file) {
                mods.push(new_entry(file, true));
            }
        }
        let added = mods.len() - before;
        self.set_mods(mods);
        added
    }

    pub fn remove(&mut self, files: &HashSet<String>) {
        let mods = self.mods().iter().filter(|m| !files.contains(filename(m))).cloned().collect();
        self.set_mods(mods);
    }

    /// Takes a mod out of every playset of a game, for one that was deleted.
    pub fn remove_everywhere(&mut self, game: &str, file: &str) {
        let sets = self.data["games"].get_mut(game).and_then(|g| g.get_mut("playsets")).and_then(Value::as_object_mut);
        for mods in sets.into_iter().flat_map(Map::values_mut).filter_map(|s| s.get_mut("mods")?.as_array_mut()) {
            mods.retain(|m| filename(m) != file);
        }
    }

    /// Puts an updated mod in the place of its old version, in every playset of a game. The old one is
    /// only removed where there is no `new` file or it is already in the playset.
    pub fn replace_everywhere(&mut self, game: &str, old: &str, new: &str) {
        let (old, new) = (basename(old.trim()), basename(new.trim()));
        let is = |m: &Entry, name: &str| filename(m).to_lowercase() == name.to_lowercase();
        if old.is_empty() || old.to_lowercase() == new.to_lowercase() {
            return;
        }
        let sets = self.data["games"].get_mut(game).and_then(|g| g.get_mut("playsets")).and_then(Value::as_object_mut);
        for mods in sets.into_iter().flat_map(Map::values_mut).filter_map(|s| s.get_mut("mods")?.as_array_mut()) {
            let mut there = new.is_empty() || mods.iter().any(|m| is(m, new));
            mods.retain_mut(|m| {
                if !is(m, old) {
                    return true;
                }
                *m = new_entry(new, m.get("enabled").is_none_or(truthy));
                !std::mem::replace(&mut there, true)
            });
        }
    }

    /// Replaces `(old, new)` mod filenames in the active playset, keeping exact order and enabled state.
    /// Avoids creating duplicate entries if `new` is already present in the playset.
    pub fn replace_in_active(&mut self, swaps: &[(String, String)]) -> usize {
        if swaps.is_empty() {
            return 0;
        }
        let mut mods = self.mods().to_vec();
        let mut replaced = 0;
        for (old, new) in swaps {
            let (old, new) = (basename(old.trim()), basename(new.trim()));
            if old.is_empty() || new.is_empty() || old.eq_ignore_ascii_case(new) {
                continue;
            }
            let already_has_new = mods.iter().any(|m| filename(m).eq_ignore_ascii_case(new));
            let mut kept_one = already_has_new;
            mods.retain_mut(|m| {
                if !filename(m).eq_ignore_ascii_case(old) {
                    return true;
                }
                replaced += 1;
                if kept_one {
                    return false;
                }
                kept_one = true;
                *m = new_entry(new, m.get("enabled").is_none_or(truthy));
                true
            });
        }
        if replaced > 0 {
            self.set_mods(mods);
        }
        replaced
    }

    /// Lowercase filenames referenced by any playset of this game other than the active one.
    pub fn used_in_other_playsets(&self) -> HashSet<String> {
        let active = self.active();
        self.sets()
            .iter()
            .filter(|(name, _)| name.as_str() != active)
            .flat_map(|(_, set)| set["mods"].as_array().into_iter().flatten())
            .map(|m| filename(m).to_lowercase())
            .filter(|f| !f.is_empty())
            .collect()
    }

    /// Drops entries without a file name and repeated ones, in every playset of this game.
    pub fn remove_repeats(&mut self) {
        for set in self.sets_mut().values_mut().filter_map(Value::as_object_mut) {
            let mut seen = HashSet::new();
            let mods = set.get("mods").and_then(Value::as_array).cloned().unwrap_or_default();
            let kept = mods.into_iter().filter(|m| !filename(m).is_empty() && seen.insert(filename(m).to_owned())).collect();
            set.insert("mods".into(), Value::Array(kept));
        }
    }

    // ---------------------------------------------------------------- sharing

    /// Writes the active playset in the Paradox Launcher's format. Returns the message to show.
    pub fn export(&self, out: &Path, library: &Library) -> Result<String, String> {
        let mods: Vec<Value> = self
            .mods()
            .iter()
            .enumerate()
            .filter(|(_, m)| !filename(m).is_empty())
            .map(|(position, m)| {
                let file = filename(m);
                let info = library.get(file);
                let name = info.map(|i| i.name.as_str()).filter(|n| !n.is_empty()).unwrap_or(without_extension(file));
                let mut entry = json!({ "displayName": name, "enabled": is_enabled(m), "position": position, "filename": file });
                let steam_id = info.map(|i| i.remote_file_id.clone()).filter(|id| !id.is_empty()).or_else(|| {
                    let lower = file.to_lowercase();
                    let id = lower.strip_prefix("ugc_")?.strip_suffix(".mod")?;
                    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
                });
                if let Some(id) = steam_id {
                    entry["steamId"] = json!(id);
                }
                entry
            })
            .collect();
        let count = mods.len();
        let payload = json!({ "game": self.game, "name": self.active(), "exportedBy": "AntinomyModManager", "mods": mods });
        pyjson::write_text(out, &dumps(&payload, Layout::Indent(2), false))
            .map_err(|e| format!("Could not write playset file: {e}"))?;
        let name = out.file_name().unwrap_or_default().to_string_lossy();
        Ok(format!("Exported playset '{}' ({count} mods) to {name}.", self.active()))
    }

    /// Adds a playset from an Antinomy or Paradox Launcher file and selects it. Returns the message
    /// to show.
    pub fn import(&mut self, file: &Path, library: &Library) -> Result<String, String> {
        let bytes = fs::read(file).map_err(|_| "Playset JSON file does not exist.".to_owned())?;
        let raw: Value = serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .map_err(|e| format!("Invalid JSON file: {e}"))?;
        let (mods, name) = match &raw {
            Value::Object(o) => (o.get("mods"), text_or_empty(&raw["name"]).trim().to_owned()),
            Value::Array(_) => (Some(&raw), String::new()),
            _ => return Err("Unsupported playset JSON structure.".to_owned()),
        };
        let mods = mods.and_then(Value::as_array).ok_or("Playset JSON is missing a 'mods' list.")?;
        let name = if name.is_empty() { without_extension(basename(&file.to_string_lossy())).to_owned() } else { name };

        // The launcher's `position` decides the order; entries without one follow in file order
        let mut ordered: Vec<(usize, &Value)> = mods.iter().enumerate().collect();
        ordered.sort_by_key(|(i, m)| match whole_number(&m["position"]) {
            Some(position) => (0, position, *i),
            None => (1, *i as i64, *i),
        });

        let mut by_steam_id = HashMap::new();
        let mut by_name = HashMap::new();
        for info in library.mods() {
            if !info.remote_file_id.is_empty() {
                by_steam_id.insert(info.remote_file_id.as_str(), info.filename.as_str());
            }
            let name = info.name.trim().to_lowercase();
            if !name.is_empty() {
                by_name.entry(name).or_insert(info.filename.as_str());
            }
        }

        let mut seen = HashSet::new();
        let mut imported = Vec::new();
        let mut on_disk = 0;
        for (_, m) in ordered.iter().filter(|(_, m)| m.is_object()) {
            let text = |key: &str| text_or_empty(&m[key]).trim().to_owned();
            let (listed, steam_id) = (text("filename"), text("steamId"));
            let title = if truthy(&m["displayName"]) { text("displayName") } else { text("name") }.to_lowercase();
            let ugc = format!("ugc_{steam_id}.mod");
            let resolved = if library.get(&listed).is_some() {
                listed
            } else if let Some(found) = by_steam_id.get(steam_id.as_str()) {
                (*found).to_owned()
            } else if !steam_id.is_empty() && library.get(&ugc).is_some() {
                ugc
            } else if let Some(found) = by_name.get(&title) {
                (*found).to_owned()
            } else if !listed.is_empty() {
                listed
            } else if !steam_id.is_empty() {
                ugc
            } else {
                continue;
            };
            if seen.insert(resolved.clone()) {
                on_disk += usize::from(library.get(&resolved).is_some());
                imported.push(new_entry(&resolved, m.get("enabled").is_none_or(truthy)));
            }
        }

        let mut free = name.clone();
        let mut n = 2;
        while self.sets().contains_key(&free) {
            free = format!("{name} ({n})");
            n += 1;
        }
        let (count, missing) = (imported.len(), imported.len() - on_disk);
        self.sets_mut().insert(free.clone(), json!({ "mods": imported }));
        self.set_active(&free);
        let missing = if missing > 0 { format!(", {missing} missing on disk") } else { String::new() };
        Ok(format!("Imported '{free}' ({count} mods: {on_disk} installed{missing})."))
    }
}

/// A whole number, also from text or one with a fraction.
fn whole_number(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The mods a game's `dlc_load.json`, `content_load.json`, or EU5 `playsets.json` currently enables.
fn enabled_in_game(file: &Path) -> Vec<Entry> {
    let Ok(Some(data)) = pyjson::read_object(file) else { return Vec::new() };
    if let Some(mods) = data.get("enabled_mods") {
        let refs = mods.as_array().into_iter().flatten().filter_map(Value::as_str);
        return refs.map(basename).filter(|f| !f.is_empty()).map(|f| new_entry(f, true)).collect();
    }
    if let Some(sets) = data.get("playsets").and_then(Value::as_array) {
        let active = sets
            .iter()
            .find(|p| p.get("isActive").and_then(Value::as_bool) == Some(true))
            .or_else(|| sets.first());
        let mods = active
            .and_then(|p| p.get("orderedListMods"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        return mods
            .filter(|m| m.get("isEnabled").and_then(Value::as_bool) != Some(false))
            .filter_map(|m| folder_path_to_entry(text_or_empty(&m["path"])))
            .collect();
    }
    let folders = data.get("enabledMods").and_then(Value::as_array).into_iter().flatten();
    folders
        .map(|m| if m.is_object() { text_or_empty(&m["path"]) } else { text_or_empty(m) })
        .filter_map(folder_path_to_entry)
        .collect()
}

fn folder_path_to_entry(path: String) -> Option<Entry> {
    let path = path.trim_end_matches(['/', '\\']);
    let base = basename(path);
    let from_workshop = path.to_lowercase().replace('\\', "/").contains("/workshop/content/");
    let file = if path.is_empty() {
        return None;
    } else if from_workshop && !base.is_empty() && base.bytes().all(|b| b.is_ascii_digit()) {
        format!("ugc_{base}.mod")
    } else if base.to_lowercase().ends_with(".mod") {
        base.to_owned()
    } else {
        format!("{base}.mod")
    };
    Some(new_entry(&file, true))
}

/// Replaces `playsets.json`, keeping the previous version as `playsets.json.bak`.
pub fn save_file(file: &Path, text: &str) -> Result<(), String> {
    if fs::metadata(file).is_ok_and(|m| m.len() > 0) {
        let _ = fs::copy(file, pyjson::with_suffix(file, ".bak"));
    }
    pyjson::write_text(file, text).map_err(|e| format!("Could not save playsets.json: {e}"))
}
