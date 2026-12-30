//! Making subscribed Workshop mods visible to the game: one `ugc_<id>.mod` file each in the mod
//! folder.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::{NoExpand, Regex};
use serde_json::Value;

use crate::paths::normpath;
use crate::pyjson::text_or_empty;
use crate::scan::{find_thumbnail, has_game_subfolder, setting, write_descriptor};
use crate::steam::steamcmd_folder;
use crate::steamcmd::is_described;

const PREVIEWS: [&str; 6] =
    ["thumbnail.png", "thumbnail.jpg", "preview.png", "cover.png", ".metadata/thumbnail.png", "Thumbnail.png"];

/// A Workshop mod on this PC.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub version: String,
    pub supported_version: String,
    pub picture: String,
    /// The file of its picture, if it has one.
    pub thumbnail: Option<PathBuf>,
    pub folder: PathBuf,
    /// The `.mod` file that makes the game see it.
    pub mod_file: PathBuf,
    /// Whether that file is there.
    pub synced: bool,
    /// Whether the mod says what it is. The app only creates the `.mod` file of those by itself.
    pub described: bool,
}

impl Item {
    /// The name of its `.mod` file, which is how the rest of the app knows it.
    pub fn filename(&self) -> String {
        format!("ugc_{}.mod", self.id)
    }
}

/// The folders with a game's Workshop mods: Steam's, and SteamCMD's.
pub fn folders(workshop_dir: &str, app_data: &Path, app_id: &str) -> Vec<PathBuf> {
    let steam = (!workshop_dir.is_empty()).then(|| PathBuf::from(workshop_dir));
    let steamcmd = steamcmd_folder(app_data).join("steamapps").join("workshop").join("content").join(app_id);
    steam.into_iter().chain([steamcmd]).collect()
}

/// Every Workshop mod in `folders`, by title. One that is in several counts where it comes first.
pub fn list(folders: &[PathBuf], mod_dir: &Path) -> Vec<Item> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for folder in folders.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().flatten().map(|e| e.path()) {
        let id = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !id.bytes().all(|b| b.is_ascii_digit()) || !folder.is_dir() || seen.contains(&id) {
            continue;
        }
        let described = is_described(&folder);
        if !described && !has_game_subfolder(&folder) {
            continue;
        }
        let descriptor = read_text(&folder.join("descriptor.mod")).unwrap_or_default();
        let metadata = read_json(&folder.join(".metadata").join("metadata.json"));
        let own = |key: &str| quoted(&descriptor, key).filter(|v| !v.is_empty());
        let from_metadata = |key: &str| Some(text_or_empty(&metadata[key]).trim().to_owned()).filter(|v| !v.is_empty());
        let value = |key: &str, metadata_key: &str, default: &str| {
            own(key).or_else(|| from_metadata(metadata_key)).unwrap_or_else(|| default.to_owned())
        };
        let mod_file = mod_dir.join(format!("ugc_{id}.mod"));
        let picture = own("picture").or_else(|| preview_in(&folder)).unwrap_or_default();
        items.push(Item {
            title: value("name", "name", &format!("Workshop Mod {id}")),
            version: value("version", "version", "1.0"),
            supported_version: value("supported_version", "supported_game_version", "Any"),
            thumbnail: find_thumbnail(&folder, &picture),
            picture,
            synced: mod_file.is_file(),
            described,
            mod_file,
            folder,
            id: id.clone(),
        });
        seen.insert(id);
    }
    items.sort_by_cached_key(|i| i.title.to_lowercase());
    items
}

/// Creates the missing `ugc_<id>.mod` files. Existing ones are never touched.
pub fn sync(items: &mut [Item]) {
    for item in items.iter_mut().filter(|i| i.described && !i.synced) {
        let details = Details {
            name: item.title.clone(),
            version: item.version.clone(),
            supported_version: item.supported_version.clone(),
            picture: Some(item.picture.clone()).filter(|p| !p.is_empty()),
        };
        let descriptor = read_text(&item.folder.join("descriptor.mod")).unwrap_or_default();
        match write_descriptor(&item.mod_file, &mod_text(&item.id, &item.folder, &item.mod_file, &descriptor, details)) {
            Ok(()) => item.synced = true,
            Err(e) => eprintln!("Could not create {}: {e}", item.mod_file.display()),
        }
    }
}

/// Writes a Workshop mod's `.mod` file again, from what the mod's own files say. `title` is for a mod
/// that doesn't say its name, and may be empty.
pub fn regenerate(id: &str, folder: &Path, out: &Path, title: &str) -> std::io::Result<()> {
    let metadata = read_json(&folder.join(".metadata").join("metadata.json"));
    let details = Details {
        name: Some(title.to_owned()).filter(|t| !t.is_empty()).unwrap_or_else(|| text_or_empty(&metadata["name"])),
        version: text_or_empty(&metadata["version"]),
        supported_version: text_or_empty(&metadata["supported_game_version"]),
        picture: None,
    };
    write_descriptor(out, &mod_text(id, folder, out, &read_text(&folder.join("descriptor.mod")).unwrap_or_default(), details))
}

/// The Workshop id in a file name like `ugc_123.mod`.
pub fn id_of(filename: &str) -> Option<String> {
    let lower = filename.to_lowercase();
    let id = lower.strip_prefix("ugc_")?.strip_suffix(".mod")?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
}

/// UTF-8 with or without BOM, else Latin-1, with plain `\n` line ends.
pub fn read_text(file: &Path) -> Option<String> {
    let bytes = fs::read(file).ok()?;
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let text = String::from_utf8(body.to_vec()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

pub fn read_json(file: &Path) -> Value {
    read_text(file).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// The value of `key = "value"` in a descriptor.
pub fn quoted(text: &str, key: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?im)^\s*{key}\s*=\s*"([^"]*)""#)).unwrap();
    re.captures(text).map(|c| c[1].trim().to_owned())
}

/// What to add where a mod's own descriptor says nothing. Empty values add nothing.
struct Details {
    name: String,
    version: String,
    supported_version: String,
    picture: Option<String>,
}

/// A mod's own descriptor, completed and pointed at its Workshop folder.
fn mod_text(id: &str, folder: &Path, out: &Path, descriptor: &str, details: Details) -> String {
    let Details { name, version, supported_version, picture } = details;
    let more = [("version", &version), ("supported_version", &supported_version)];
    let more = more.into_iter().filter(|(_, value)| !value.is_empty());
    let mut text = descriptor.to_owned();
    if text.trim().is_empty() {
        let name = if name.is_empty() { format!("Workshop Mod {id}") } else { name };
        text = setting("name", &name) + "\n";
        more.for_each(|(key, value)| text.push_str(&(setting(key, value) + "\n")));
    } else {
        if !name.is_empty() && !has_line(&text, "name") {
            text.insert_str(0, &(setting("name", &name) + "\n"));
        }
        for (key, value) in more {
            if !has_line(&text, key) {
                // Joined onto an unfinished last line, it would break both settings
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&(setting(key, value) + "\n"));
            }
        }
    }
    let normalized = normpath(&folder.to_string_lossy());
    let path = if crate::load_order::is_proton_game(out, None) {
        // Clausewitz `.mod` files expect forward slashes (backslashes can act as escapes).
        crate::load_order::to_proton_path(&normalized).replace('\\', "/")
    } else {
        normalized.replace('\\', "/")
    };
    text = set_line(text, "path", &path);
    text = set_line(text, "remote_file_id", id);
    match picture.or_else(|| preview_in(folder)) {
        Some(p) if !has_line(&text, "picture") => format!("{}\n{}\n", text.trim_end(), setting("picture", &p)),
        _ => text,
    }
}

fn preview_in(folder: &Path) -> Option<String> {
    PREVIEWS.iter().find(|p| folder.join(p).is_file()).map(|p| (*p).to_owned())
}

/// Matches a whole `key = ...` line.
fn line(key: &str) -> &'static Regex {
    static LINES: OnceLock<Vec<(&str, Regex)>> = OnceLock::new();
    let lines = LINES.get_or_init(|| {
        ["name", "version", "supported_version", "path", "remote_file_id", "picture"]
            .map(|k| (k, Regex::new(&format!(r"(?m)^\s*{k}\s*=.*$")).unwrap()))
            .into()
    });
    &lines.iter().find(|(k, _)| *k == key).expect("every key used is listed").1
}

fn has_line(text: &str, key: &str) -> bool {
    line(key).is_match(text)
}

/// Changes a setting, or adds it at the end.
pub fn set_line(text: String, key: &str, value: &str) -> String {
    let new = setting(key, value);
    if has_line(&text, key) {
        line(key).replace_all(&text, NoExpand(&new)).into_owned()
    } else {
        format!("{}\n{new}\n", text.trim_end())
    }
}
