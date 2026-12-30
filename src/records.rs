//! `installed_ll_mods.json`: which local mods came from which LoversLab page.
//!
//! One LoversLab page can own several local mods, called components: add-ons, patches, or an archive
//! with more than one mod.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use regex::{Captures, Regex};
use serde_json::{json, Map, Value};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Time::FileTimeToSystemTime;

use crate::category::{re, Card};
use crate::install::{is_in, set_aside, utc_now, Installed};
use crate::paths::basename;
use crate::pyjson::{self, dumps, text_or_empty, truthy, Layout};
use crate::scan::ModInfo;
use crate::signature;

pub const FILE: &str = "installed_ll_mods.json";

pub type Record = Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    Installed,
    UpdateAvailable,
}

/// What recording an installed mod changed besides the record.
#[derive(Debug, Default, PartialEq)]
pub struct Recorded {
    pub version: String,
    /// Old versions that were removed, as `(folder, .mod file)`.
    pub removed: Vec<(String, String)>,
    /// `(old, new)` `.mod` files, for the playsets. `new` is empty if nothing takes its place.
    pub replaced: Vec<(String, String)>,
    /// Old versions that could not be removed, for the person to read.
    pub left: Vec<String>,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn component(folder: &str, file: &str) -> Value {
    json!({ "folder": folder, "mod_file": file })
}

/// The local mods a record owns, as `{folder, mod_file}`, main one first.
pub fn components(record: &Record) -> Vec<Value> {
    let listed = record["components"].as_array().into_iter().flatten().filter(|c| c.is_object());
    let mut all: Vec<Value> = listed.cloned().collect();
    let (folder, file) = (text(record, "local_folder"), text(record, "local_mod_file"));
    if !(folder.is_empty() && file.is_empty())
        && !all.iter().any(|c| same(text(c, "mod_file"), file) && same(text(c, "folder"), folder))
    {
        all.insert(0, component(folder, file));
    }
    all
}

/// The `.mod` files of a record's mods.
pub fn files(record: &Record) -> Vec<String> {
    components(record).iter().map(|c| basename(text(c, "mod_file")).to_owned()).filter(|f| !f.is_empty()).collect()
}

fn exists(mod_dir: &Path, c: &Value) -> bool {
    let (file, folder) = (text(c, "mod_file"), text(c, "folder"));
    !file.is_empty() && mod_dir.join(file).is_file() || !folder.is_empty() && mod_dir.join(folder).is_dir()
}

fn set_main(record: &mut Record, kept: Vec<Value>) {
    let (folder, file) = (json!(text(&kept[0], "folder")), json!(text(&kept[0], "mod_file")));
    record["components"] = Value::Array(kept);
    record["local_folder"] = folder;
    record["local_mod_file"] = file;
}

/// The author to save for a card; unknown ones are left empty.
fn known_author(card: &Card) -> &str {
    if card.author == "Unknown" { "" } else { &card.author }
}

/// Removes the copy of a mod that `new` takes the place of. It has another folder if the mod's name changed.
/// A folder that was copied or renamed by hand still names the old one, and is left alone.
pub fn remove_older(site: &str, mod_id: &str, new: &Installed, mod_dir: &Path) -> Recorded {
    let mut result = Recorded::default();
    let entries = fs::read_dir(mod_dir).into_iter().flatten().flatten().filter(|e| !mod_id.is_empty() && e.path().is_dir());
    for entry in entries {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let Some(sign) = signature::read(&entry.path()).filter(|_| !same(&folder, &new.folder) && !folder.starts_with('.')) else { continue };
        let says = |key: &str| sign.get(key).map(text_or_empty).unwrap_or_default();
        if says("source") != site || says("mod_id") != mod_id || !same(&says("folder"), &folder) {
            continue;
        }
        let file = basename(&says("mod_file")).to_owned();
        match set_aside(&entry.path()) {
            Ok(aside) => _ = fs::remove_dir_all(aside),
            Err(e) => {
                result.left.push(format!("The old version in mod/{folder}/ could not be removed: {e}."));
                continue;
            }
        }
        if !file.is_empty() && !same(&file, &new.file) {
            let _ = fs::remove_file(mod_dir.join(&file));
            result.replaced.push((file.clone(), new.file.clone()));
        }
        result.removed.push((folder, file));
    }
    result
}

/// The folders this app installed from LoversLab for `game`, with what their signature says.
fn signed_folders(mod_dir: &Path, game: &str) -> Vec<(String, Map<String, Value>)> {
    let entries = fs::read_dir(mod_dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir());
    let mut found: Vec<_> = entries
        .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), signature::read(&e.path())?)))
        .filter(|(_, s)| {
            s.get("source").is_some_and(|v| v == "loverslab") && s.get("game").map_or("ck3".into(), text_or_empty) == game
        })
        .collect();
    found.retain(|(name, _)| !name.starts_with('.')); // set aside while being replaced
    found
}

pub struct Records {
    path: PathBuf,
    game: String,
    data: Map<String, Value>,
    /// The mod folder holds none of the recorded mods, so this is only to look at and never saved.
    elsewhere: bool,
}

impl Records {
    /// Fails, rather than starting empty, if the file is damaged: saving would lose what is in it.
    pub fn load(app_data: &Path, game: &str) -> Result<Self, String> {
        let path = app_data.join(FILE);
        let found = pyjson::read_object(&path).map_err(|e| format!("{FILE} could not be read: {e}"))?.unwrap_or_default();
        let mut data = if found.contains_key("games") || found.is_empty() {
            found
        } else {
            // From before the app supported more than one game
            Map::from_iter([("games".into(), json!({ "ck3": found }))])
        };
        for (parent, key) in [(None, "games"), (Some("games"), game)] {
            let at = match parent {
                None => &mut data,
                Some(p) => data[p].as_object_mut().expect("made in the round before"),
            };
            if !at.get(key).is_some_and(Value::is_object) {
                at.insert(key.into(), json!({}));
            }
        }
        Ok(Self { path, game: game.to_owned(), data, elsewhere: false })
    }

    fn save(&self) -> Result<(), String> {
        if self.elsewhere {
            return Ok(());
        }
        let text = dumps(&Value::Object(self.data.clone()), Layout::Indent(4), true);
        pyjson::write_text(&self.path, &text).map_err(|e| format!("{FILE} could not be updated: {e}"))
    }

    pub fn all(&self) -> &Map<String, Value> {
        self.data["games"][&self.game].as_object().expect("load made it an object")
    }

    fn all_mut(&mut self) -> &mut Map<String, Value> {
        self.data["games"][&self.game].as_object_mut().expect("load made it an object")
    }

    pub fn get(&self, mod_id: &str) -> Option<&Record> {
        self.all().get(mod_id)
    }

    /// Takes out everything a deleted `.mod` file or folder belonged to.
    fn forget(&mut self, mod_file: &str, folder: &str) -> Result<(), String> {
        let is = |c: &Value, key: &str, name: &str| !name.is_empty() && same(basename(text(c, key)), basename(name));
        let found = self.all().iter().find_map(|(id, record)| {
            let owned = components(record);
            let count = owned.len();
            let kept: Vec<Value> =
                owned.into_iter().filter(|c| !is(c, "mod_file", mod_file) && !is(c, "folder", folder)).collect();
            (kept.len() != count).then(|| (id.clone(), kept))
        });
        let Some((id, kept)) = found else { return Ok(()) };
        if kept.is_empty() {
            self.all_mut().shift_remove(&id);
        } else {
            set_main(&mut self.all_mut()[&id], kept);
        }
        self.save()
    }

    // ---------------------------------------------------------------- matching what is on disk

    /// Makes the records agree with the mod folder: adds signed mods that have no record, drops what is
    /// gone, and signs recorded folders that have no signature yet.
    pub fn sync_with_disk(&mut self, mod_dir: &Path) -> Result<(), String> {
        if !mod_dir.is_dir() {
            return Ok(());
        }
        let mut changed = false;
        for (name, sign) in signed_folders(mod_dir, &self.game) {
            let get = |key: &str| sign.get(key).cloned().unwrap_or(json!(""));
            let first = |keys: &[&str], or: &str| keys.iter().map(|k| get(k)).find(truthy).unwrap_or(json!(or));
            let id = text_or_empty(&get("mod_id"));
            if id.is_empty() {
                continue;
            }
            let file = first(&["mod_file"], &format!("{name}.mod"));
            let owned = json!({ "folder": name, "mod_file": file });
            if let Some(record) = self.all_mut().get_mut(&id) {
                let mut all = components(record);
                if all.iter().any(|c| same(text(c, "folder"), &name)) {
                    continue;
                }
                all.push(owned);
                record["components"] = Value::Array(all);
            } else {
                let record = json!({
                    "mod_id": id,
                    "title": first(&["title", "mod_name"], &name),
                    "version": first(&["version", "mod_version"], "N/A"),
                    "updated_iso": get("updated_iso"),
                    "updated_display": get("updated_display"),
                    "url": get("url"),
                    "author": get("author"),
                    "thumbnail_url": get("thumbnail_url"),
                    "local_folder": name,
                    "local_mod_file": file,
                    "components": [owned],
                    "installed_at": get("installed_at"),
                });
                self.all_mut().insert(id, record);
            }
            changed = true;
        }

        // With every mod gone at once it is most likely another folder. The mods are left out here, but
        // the file keeps them for when the old folder is back.
        self.elsewhere = !changed && self.all().len() > 1
            && !self.all().values().any(|r| components(r).iter().any(|c| exists(mod_dir, c)));
        let game = self.game.clone();
        self.all_mut().retain(|id, record| {
            let owned = components(record);
            let alive: Vec<Value> = owned.iter().filter(|c| exists(mod_dir, c)).cloned().collect();
            if alive.is_empty() {
                changed = true;
                return false;
            }
            for c in alive.iter().filter(|c| !text(c, "folder").is_empty()) {
                let folder = mod_dir.join(text(c, "folder"));
                if folder.is_dir() && signature::read(&folder).is_none() {
                    let mut sign = Map::from_iter([
                        ("source".into(), json!("loverslab")),
                        ("game".into(), json!(game)),
                        ("mod_id".into(), json!(id)),
                    ]);
                    for key in ["title", "author", "version", "updated_iso", "updated_display", "url", "thumbnail_url"] {
                        sign.insert(key.into(), record.get(key).cloned().unwrap_or(json!("")));
                    }
                    sign.insert("folder".into(), json!(text(c, "folder")));
                    sign.insert("mod_file".into(), json!(text(c, "mod_file")));
                    sign.insert("installed_at".into(), record.get("installed_at").cloned().unwrap_or(json!("")));
                    signature::write(&folder, sign);
                }
            }
            if alive.len() != owned.len() || record.get("components").is_none() {
                set_main(record, alive);
                changed = true;
            }
            true
        });
        if changed { self.save() } else { Ok(()) }
    }

    /// Mods that are neither from the Workshop nor from a recorded LoversLab page, by name.
    pub fn local_only<'a>(&self, mods: impl Iterator<Item = &'a ModInfo>) -> Vec<&'a ModInfo> {
        let owned: HashSet<String> = self.all().values().flat_map(files).map(|f| f.to_lowercase()).collect();
        let mut found: Vec<&ModInfo> = mods
            .filter(|m| {
                let file = m.filename.to_lowercase();
                m.remote_file_id.is_empty() && !file.starts_with("ugc_") && !owned.contains(&file)
            })
            .collect();
        found.sort_by_key(|m| m.name.to_lowercase());
        found
    }

    /// Records local mods whose name matches a mod in the list, and keeps pictures and authors current.
    pub fn match_local<'a>(&mut self, mods: impl Iterator<Item = &'a ModInfo>, cards: &[Card]) -> Result<(), String> {
        let by_title: HashMap<String, &ModInfo> = self
            .local_only(mods)
            .into_iter()
            .filter(|m| m.full_path.exists() || !m.path.is_empty() && Path::new(&m.path).exists())
            .map(|m| (plain_title(&m.name), m))
            .filter(|(title, _)| !title.is_empty())
            .collect();
        let mut changed = false;
        for card in cards {
            let Some(m) = by_title.get(&plain_title(&card.title)).filter(|_| self.get(&card.mod_id).is_none()) else { continue };
            let since = modified(Path::new(&m.path)).or_else(|| modified(&m.full_path));
            let since = since.unwrap_or_else(|| "2000-01-01T00:00:00Z".into());
            let folder = if m.path.is_empty() { &m.name } else { basename(&m.path) };
            let record = json!({
                "mod_id": card.mod_id,
                "title": card.title,
                "version": m.version,
                "updated_iso": since,
                "updated_display": format!("Local v{}", m.version),
                "url": card.url,
                "author": known_author(card),
                "thumbnail_url": card.thumbnail,
                "local_folder": folder,
                "local_mod_file": m.filename,
                "components": [component(folder, &m.filename)],
                "installed_at": since,
            });
            self.all_mut().insert(card.mod_id.clone(), record);
            changed = true;
        }
        for card in cards {
            let Some(record) = self.all_mut().get_mut(&card.mod_id) else { continue };
            let picture = !card.thumbnail.is_empty() && text(record, "thumbnail_url") != card.thumbnail;
            let author = text(record, "author").is_empty() && !known_author(card).is_empty();
            if picture || author {
                if picture {
                    record["thumbnail_url"] = json!(card.thumbnail);
                }
                if author {
                    record["author"] = json!(card.author);
                }
                changed = true;
            }
        }
        if changed { self.save() } else { Ok(()) }
    }

    // ---------------------------------------------------------------- reading

    /// Cards for every recorded mod, so installed mods can be listed without the site.
    pub fn cards(&self) -> Vec<Card> {
        self.all().iter().map(|(id, record)| card_of(id, record)).collect()
    }

    pub fn status(&self, card: &Card) -> Status {
        let Some(record) = self.get(&card.mod_id) else { return Status::NotInstalled };
        let (since, version) = (text(record, "updated_iso"), text(record, "version"));
        let newer_date = !card.updated_iso.is_empty() && !since.is_empty() && card.updated_iso.as_str() > since;
        let newer_version = !matches!(card.version.as_str(), "Latest" | "N/A" | "")
            && !matches!(version, "N/A" | "")
            && numbers(&card.version) > numbers(version);
        if newer_date || newer_version { Status::UpdateAvailable } else { Status::Installed }
    }

    // ---------------------------------------------------------------- after installing

    /// Records what an archive from `card`'s page installed, and removes the versions it replaces.
    /// `version` is the one its page shows, if any. With `replace_all`, everything recorded for the page
    /// before counts as replaced; otherwise only mods with the same name apart from the version.
    pub fn record_install(
        &mut self,
        card: &Card,
        version: &str,
        installed: &[Installed],
        mod_dir: &Path,
        replace_all: bool,
    ) -> Result<Recorded, String> {
        let mut result = self.remove_superseded(&card.mod_id, mod_dir, installed, replace_all);
        let unknown = |v: &str| matches!(v, "Latest" | "N/A" | "");
        result.version = if version.is_empty() { &card.version } else { version }.to_owned();
        if unknown(&result.version) && !installed[0].version.is_empty() {
            result.version = installed[0].version.clone();
        }

        let old = self.get(&card.mod_id).cloned();
        let gone = |c: &Value| {
            let (folder, file) = (basename(text(c, "folder")), basename(text(c, "mod_file")));
            result.removed.iter().any(|(f, m)| {
                !folder.is_empty() && same(folder, basename(f)) || !file.is_empty() && same(file, basename(m))
            })
        };
        let new: Vec<Value> = installed.iter().map(|m| component(&m.folder, &m.file)).collect();
        let main_kept = old
            .as_ref()
            .filter(|r| !gone(&component(text(r, "local_folder"), text(r, "local_mod_file"))));
        let old_kept: Vec<Value> = old.as_ref().map(components).unwrap_or_default().into_iter().filter(|c| !gone(c)).collect();
        let ordered = if main_kept.is_some() { [old_kept, new].concat() } else { [new, old_kept].concat() };
        let mut seen = HashSet::new();
        let merged: Vec<Value> = ordered
            .iter()
            .map(|c| (text(c, "folder"), text(c, "mod_file")))
            .filter(|(folder, file)| {
                let key = if file.is_empty() { folder } else { file }.to_lowercase();
                !key.is_empty() && seen.insert(key)
            })
            .map(|(folder, file)| component(folder, file))
            .collect();
        let or_old = |new: &str, key: &str| {
            json!(if new.is_empty() { old.as_ref().map_or("", |r| text(r, key)) } else { new })
        };
        let main = |key: &str, new: &str| {
            json!(main_kept.map(|r| text(r, key)).filter(|t| !t.is_empty()).unwrap_or(new))
        };
        let record = json!({
            "mod_id": card.mod_id,
            "title": card.title,
            "version": result.version,
            "updated_iso": if card.updated_iso.is_empty() { utc_now() } else { card.updated_iso.clone() },
            "updated_display": card.updated,
            "url": card.url,
            "author": or_old(known_author(card), "author"),
            "thumbnail_url": or_old(&card.thumbnail, "thumbnail_url"),
            "local_folder": main("local_folder", &installed[0].folder),
            "local_mod_file": main("local_mod_file", &installed[0].file),
            "components": merged,
            "installed_at": utc_now(),
        });
        self.all_mut().insert(card.mod_id.clone(), record);
        self.save()?;
        Ok(result)
    }

    /// Deletes every local mod recorded for a page. Returns the `.mod` files that are gone, and what
    /// could not be deleted, which stays recorded.
    pub fn uninstall(&mut self, mod_id: &str, mod_dir: &Path) -> Result<(Vec<String>, Vec<String>), String> {
        let (mut gone, mut left) = (Vec::new(), Vec::new());
        for c in self.get(mod_id).map(components).unwrap_or_default() {
            let (folder, file) = (text(&c, "folder"), basename(text(&c, "mod_file")));
            match delete_old(mod_dir, folder, file) {
                Ok(()) => {
                    self.forget(file, folder)?;
                    if !file.is_empty() {
                        gone.push(file.to_owned());
                    }
                }
                Err(e) => left.push(format!("'{}' was not uninstalled: {e}.", if folder.is_empty() { file } else { folder })),
            }
        }
        Ok((gone, left))
    }

    fn remove_superseded(&self, mod_id: &str, mod_dir: &Path, installed: &[Installed], replace_all: bool) -> Recorded {
        // What the page owned before: from the record and from signed folders
        let mut existing: Vec<(String, String, String)> = Vec::new();
        let mut add = |folder: &str, file: &str, name: String| {
            let (folder, file) = (folder.trim(), basename(file.trim()));
            let known = existing.iter_mut().find(|(f, m, _)| same(f, folder) && same(m, file));
            match known {
                Some(known) => known.2 = name,
                None if folder.is_empty() && file.is_empty() => {}
                None => existing.push((folder.to_owned(), file.to_owned(), name)),
            }
        };
        for c in self.get(mod_id).map(components).unwrap_or_default() {
            let folder = text(&c, "folder");
            let sign = (!folder.is_empty()).then(|| signature::read(&mod_dir.join(folder))).flatten();
            add(folder, text(&c, "mod_file"), sign.and_then(|s| s.get("mod_name").map(text_or_empty)).unwrap_or_default());
        }
        for (folder, sign) in signed_folders(mod_dir, &self.game) {
            if sign.get("mod_id").map(text_or_empty).as_deref() == Some(mod_id) {
                let file = sign.get("mod_file").filter(|f| truthy(f)).map_or_else(|| format!("{folder}.mod"), text_or_empty);
                add(&folder, &file, sign.get("mod_name").map(text_or_empty).unwrap_or_default());
            }
        }

        let mut by_identity: HashMap<String, &Installed> = HashMap::new();
        for m in installed {
            for name in [&m.name, &m.folder, &m.file] {
                let id = identity(name);
                if !id.is_empty() {
                    by_identity.entry(id).or_insert(m);
                }
            }
        }
        let superseded: Vec<_> = existing
            .iter()
            .filter(|(folder, file, _)| {
                !installed.iter().any(|m| {
                    !folder.is_empty() && same(&m.folder, basename(folder)) || !file.is_empty() && same(&m.file, file)
                })
            })
            .map(|old| (old, [&old.0, &old.1, &old.2].iter().find_map(|n| by_identity.get(&identity(n)).copied())))
            .filter(|(_, new)| new.is_some() || replace_all)
            .collect();

        let mut result = Recorded::default();
        let only_one = installed.len() == 1 || superseded.len() == 1;
        for ((folder, file, _), new) in &superseded {
            let new_file = new.or(installed.first().filter(|_| only_one)).map_or("", |m| m.file.as_str());
            if let Err(e) = delete_old(mod_dir, folder, file) {
                result.left.push(format!("The old version '{}' was kept: {e}.", if folder.is_empty() { file } else { folder }));
                continue;
            }
            result.removed.push((folder.clone(), file.clone()));
            if !file.is_empty() && !same(file, new_file) {
                result.replaced.push((file.clone(), new_file.to_owned()));
            }
        }
        result
    }
}

/// Deletes one local mod, only inside the mod folder. If its files are in use, nothing is deleted.
fn delete_old(mod_dir: &Path, folder: &str, file: &str) -> std::io::Result<()> {
    let folder = mod_dir.join(folder);
    if folder.is_dir() && is_in(&folder, mod_dir) {
        let aside = set_aside(&folder)?;
        let _ = fs::remove_dir_all(aside);
    }
    let file = mod_dir.join(file);
    if file.is_file() && is_in(&file, mod_dir) {
        fs::remove_file(file)?;
    }
    Ok(())
}

/// A card made from a record, with the site's own defaults for what is missing.
pub fn card_of(id: &str, record: &Record) -> Card {
    let or = |key: &str, default: &str| {
        let found = text_or_empty(&record[key]);
        if found.is_empty() { default.to_owned() } else { found }
    };
    let updated_iso = or("updated_iso", "");
    Card {
        mod_id: id.to_owned(),
        title: or("title", &format!("Mod #{id}")),
        author: or("author", "Unknown"),
        version: or("version", "Latest"),
        updated: or("updated_display", if updated_iso.is_empty() { "Unknown date" } else { &updated_iso }),
        updated_iso,
        downloads: "0".into(),
        url: or("url", ""),
        thumbnail: or("thumbnail_url", ""),
        summary: String::new(),
    }
}

/// What to write in the folders installed for a card.
pub fn signature_for(card: &Card, game: &str, version: &str) -> Map<String, Value> {
    let version = if version.is_empty() { &card.version } else { version };
    Map::from_iter(
        [
            ("source", "loverslab"),
            ("game", game),
            ("mod_id", &card.mod_id),
            ("title", &card.title),
            ("author", known_author(card)),
            ("version", version),
            ("updated_iso", &card.updated_iso),
            ("updated_display", &card.updated),
            ("url", &card.url),
            ("thumbnail_url", &card.thumbnail),
        ]
        .map(|(k, v)| (k.to_owned(), json!(v))),
    )
}

/// Forgets a mod that was deleted, given its `.mod` file and folder names.
pub fn forget(app_data: &Path, game: &str, mod_file: &str, folder: &str) -> Result<(), String> {
    Records::load(app_data, game)?.forget(mod_file, folder)
}

fn modified(path: &Path) -> Option<String> {
    let since = fs::metadata(path).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let ticks = (since + 11_644_473_600) * 10_000_000;
    let mut t = Default::default();
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    unsafe { FileTimeToSystemTime(&time, &mut t).ok()? };
    Some(format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond))
}

fn numbers(version: &str) -> Vec<u128> {
    let found: Vec<u128> = version.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
    if found.is_empty() { vec![0] } else { found }
}

/// A title without its bracketed parts and punctuation, for matching local mods.
fn plain_title(name: &str) -> String {
    static GROUPS: OnceLock<Regex> = OnceLock::new();
    let name = name.to_lowercase();
    let name = re(&GROUPS, r"\[.*?\]|\(.*?\)").replace_all(&name, "");
    name.split(|c: char| !matches!(c, 'a'..='z' | '0'..='9')).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// A name without its version, so that "Mod (1.20 'Crozier')" and "Mod (1.21 'Florin')" are the same
/// mod, while "Mod (AGOT)" is another one.
pub fn identity(name: &str) -> String {
    static EXTENSION: OnceLock<Regex> = OnceLock::new();
    static ROUND: OnceLock<Regex> = OnceLock::new();
    static SQUARE: OnceLock<Regex> = OnceLock::new();
    static VERSION: OnceLock<Regex> = OnceLock::new();
    static GAME: OnceLock<Regex> = OnceLock::new();
    static DATE: OnceLock<Regex> = OnceLock::new();
    static DOTTED: OnceLock<Regex> = OnceLock::new();
    static SHORT: OnceLock<Regex> = OnceLock::new();
    let version = re(
        &VERSION,
        r"(?i)(?:\bv\d|\d+\.\d+|(?:ck3|hoi4|vic3|eu4|eu5)\s*v?\d|(?:19|20)\d{2}[-./]\d{1,2}|\b(?:build|rev|patch|beta|alpha|rc)\s*\d)",
    );
    let letters = |s: &str| s.to_lowercase().chars().filter(|c| matches!(c, 'a'..='z' | '0'..='9')).collect::<String>();
    let drop_versions = |c: &Captures| if version.is_match(&c[1]) { " ".to_owned() } else { c[0].to_owned() };

    let s = re(&EXTENSION, r"(?i)\.(?:mod|zip|7z|rar)$").replace(name.trim(), "").trim().replace('_', " ");
    let s = re(&ROUND, r"\(([^()]*)\)").replace_all(&s, drop_versions);
    let s = re(&SQUARE, r"\[([^\[\]]*)\]").replace_all(&s, drop_versions);
    let s = re(&GAME, r"(?i)\b(?:for\s+)?(?:ck3|hoi4|vic3|eu4|eu5)\s*v?\d+(?:\.\d+)*[a-z]?\+?\b").replace_all(&s, " ");
    let s = re(&DATE, r"\b(?:19|20)\d{2}[-./]\d{1,2}(?:[-./]\d{1,2})?\b").replace_all(&s, " ");
    let s = re(&DOTTED, r#"(?i)\bv?\d+\.\d+(?:\.\d+)*[a-z]?\+?\s*(?:['"][^'"]+['"])?"#).replace_all(&s, " ");
    let s = re(&SHORT, r"(?i)\bv\d+[a-z]?\+?\b").replace_all(&s, " ");
    let found = letters(&s);
    if found.is_empty() { letters(name) } else { found }
}
