//! Installing mods from archives, repairing their `.mod` files, and removing them.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::archive;
use crate::paths::{normpath, without_extension};
use crate::pyjson::text_or_empty;
use crate::records;
use crate::scan::{setting, ModInfo};
use crate::signature;
use crate::workshop::{self, quoted, read_text, set_line};

/// One mod an archive contained.
#[derive(Clone, Debug)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub supported_version: String,
    pub folder: String,
    pub file: String,
}

// ---------------------------------------------------------------- installing

/// A folder for unpacking, deleted when dropped.
struct Stage(PathBuf);

impl Stage {
    fn new(app_data: &Path) -> io::Result<Self> {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let folder = app_data.join("temp_extract").join(format!("stage_{}_{unique}", std::process::id()));
        fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Generous caps on what one archive may unpack, large enough for huge total conversions while
/// stopping zip bombs before they fill the drive or hang scanning.
const MAX_EXTRACTED_FILES: usize = 100_000;
const MAX_EXTRACTED_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Walks an unpacked staging folder before moving anything into `mod_dir`: rejects symlinks,
/// reparse points (such as NTFS junctions), and special files, and enforces file-count and
/// total-byte safety caps.
pub fn check_staged(root: &Path, max_files: usize, max_bytes: u64) -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;
    #[cfg(windows)]
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const GIB: u64 = 1024 * 1024 * 1024;

    let mut files: usize = 0;
    let mut bytes: u64 = 0;
    let mut todo = vec![root.to_path_buf()];
    while let Some(folder) = todo.pop() {
        let entries = fs::read_dir(&folder).map_err(|e| format!("could not inspect extracted files: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("could not inspect extracted files: {e}"))?;
            let path = entry.path();
            let entry_type = entry.file_type().map_err(|e| format!("could not inspect extracted files: {e}"))?;
            let meta = fs::symlink_metadata(&path).map_err(|e| format!("could not inspect extracted files: {e}"))?;
            #[cfg(windows)]
            let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
            #[cfg(not(windows))]
            let is_reparse = false;
            if entry_type.is_symlink() || meta.file_type().is_symlink() || is_reparse {
                let rel = path.strip_prefix(root).unwrap_or(&path).display();
                return Err(format!("it contains a symbolic link or reparse point ({rel})"));
            }
            #[cfg(not(windows))]
            if !meta.is_file() && !meta.is_dir() {
                let rel = path.strip_prefix(root).unwrap_or(&path).display();
                return Err(format!("it contains a special file ({rel})"));
            }
            if meta.is_dir() {
                todo.push(path);
            } else {
                files += 1;
                if files > max_files {
                    return Err(format!("it unpacks to more than {max_files} files"));
                }
                bytes = bytes.saturating_add(meta.len());
                if bytes > max_bytes {
                    let limit = if max_bytes >= GIB {
                        format!("{} GiB", max_bytes / GIB)
                    } else {
                        format!("{max_bytes} bytes")
                    };
                    return Err(format!("it unpacks to more than {limit}"));
                }
            }
        }
    }
    Ok(())
}

/// Installs every mod in an archive, replacing older copies with the same name. `origin` is
/// kept in each mod's folder, so the apps can tell later where it came from.
pub fn install(archive: &Path, mod_dir: &Path, app_data: &Path, origin: &Map<String, Value>) -> Result<Vec<Installed>, String> {
    let archive_name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if !archive.is_file() {
        return Err(format!("The archive does not exist: {}", archive.display()));
    }
    if !mod_dir.parent().is_some_and(Path::is_dir) {
        return Err(format!("The game data folder does not exist: {}", mod_dir.parent().unwrap_or(mod_dir).display()));
    }
    fs::create_dir_all(mod_dir).map_err(|e| format!("Could not create {}: {e}", mod_dir.display()))?;

    let stage = Stage::new(app_data).map_err(|e| format!("Could not create a temporary folder: {e}"))?;
    archive::unpack(archive, &stage.0).map_err(|e| format!("Could not unpack '{archive_name}': {e}"))?;
    check_staged(&stage.0, MAX_EXTRACTED_FILES, MAX_EXTRACTED_BYTES)
        .map_err(|e| format!("Refused to install '{archive_name}': {e}"))?;
    let roots = find_mods(&stage.0);
    if roots.is_empty() {
        return Err(format!(
            "'{archive_name}' is not a mod: it has no descriptor.mod or .metadata/metadata.json file inside."
        ));
    }

    let installed_at = utc_now();
    let mut used = HashSet::new();
    let mut installed = Vec::new();
    for root in roots {
        let mut about = describe(&root);
        if about.name.is_empty() {
            let inner = root.file_name().filter(|_| root != stage.0).map(|n| n.to_string_lossy().into_owned());
            about.name = inner.unwrap_or_else(|| without_extension(&archive_name).to_owned());
        }
        if about.descriptor.is_empty() {
            about.descriptor = format!("{}\n{}\n", setting("name", &about.name), setting("version", &about.version));
            if !about.supported_version.is_empty() {
                about.descriptor.push_str(&(setting("supported_version", &about.supported_version) + "\n"));
            }
        }

        let base = folder_name(&about.name);
        let mut folder = base.clone();
        let mut n = 2;
        while !used.insert(folder.to_lowercase()) {
            folder = format!("{base} ({n})");
            n += 1;
        }
        let target = mod_dir.join(&folder);
        place(&root, &target).map_err(|e| format!("Could not install '{}' to {}: {e}", about.name, target.display()))?;

        let file = format!("{folder}.mod");
        write_plain(&mod_dir.join(&file), &set_line(about.descriptor, "path", &format!("mod/{folder}")))
            .map_err(|e| format!("Could not write '{file}': {e}"))?;

        let mut sign = origin.clone();
        for (key, value) in [
            ("mod_name", &about.name),
            ("mod_version", &about.version),
            ("folder", &folder),
            ("mod_file", &file),
            ("archive", &archive_name),
            ("installed_at", &installed_at),
        ] {
            sign.insert(key.into(), json!(value));
        }
        signature::write(&target, sign);

        installed.push(Installed {
            name: about.name,
            version: about.version,
            supported_version: about.supported_version,
            folder,
            file,
        });
    }
    Ok(installed)
}

/// Finds `descriptor.mod` inside `folder`, matching case-insensitively on Unix filesystems.
fn descriptor_in(folder: &Path) -> Option<PathBuf> {
    let exact = folder.join("descriptor.mod");
    if exact.is_file() {
        return Some(exact);
    }
    #[cfg(not(windows))]
    if let Ok(entries) = fs::read_dir(folder) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().eq_ignore_ascii_case("descriptor.mod") && e.path().is_file() {
                return Some(e.path());
            }
        }
    }
    None
}

/// The folder of every mod below `dir`. One inside another mod belongs to that mod.
fn find_mods(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![(0, dir.to_path_buf())];
    while let Some((depth, folder)) = todo.pop() {
        if descriptor_in(&folder).is_some() || folder.join(".metadata").join("metadata.json").is_file() {
            found.push((depth, folder.to_string_lossy().to_lowercase(), folder));
            continue;
        }
        let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
        todo.extend(entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| (depth + 1, e.path())));
    }
    found.sort();
    found.into_iter().map(|(_, _, folder)| folder).collect()
}

struct About {
    name: String,
    version: String,
    supported_version: String,
    /// The text of its `descriptor.mod`, if it has one.
    descriptor: String,
}

fn describe(root: &Path) -> About {
    if let Some(descriptor) = descriptor_in(root) {
        let text = read_text(&descriptor).unwrap_or_default();
        // Cuts at a # inside quotes too, so that a mod keeps the folder name it always got
        let settings = text.lines().map(|l| l.split('#').next().unwrap_or("")).collect::<Vec<_>>().join("\n");
        let value = |key: &str| quoted(&settings, key);
        return About {
            name: value("name").unwrap_or_default(),
            version: value("version").unwrap_or_else(|| "1.0".into()),
            supported_version: value("supported_version").unwrap_or_default(),
            descriptor: text,
        };
    }
    let metadata = workshop::read_json(&root.join(".metadata").join("metadata.json"));
    let value = |key: &str| text_or_empty(&metadata[key]).trim().to_owned();
    About {
        name: value("name"),
        version: Some(value("version")).filter(|v| !v.is_empty()).unwrap_or_else(|| "1.0".into()),
        supported_version: value("supported_game_version"),
        descriptor: String::new(),
    }
}

/// A mod's name as a folder name Windows accepts.
pub fn folder_name(name: &str) -> String {
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let clean: String = name.chars().filter(|c| *c >= ' ' && !r#"<>:"/\|?*"#.contains(*c)).collect();
    let clean = SPACES.get_or_init(|| Regex::new(r"\s+").unwrap()).replace_all(clean.trim_matches(['.', ' ']), " ");
    if clean.is_empty() { "installed_mod".to_owned() } else { clean.into_owned() }
}

/// Moves a folder to `target`. A folder already there is only given up once the new one is in place.
fn place(from: &Path, target: &Path) -> io::Result<()> {
    let old = if target.exists() { Some(set_aside(target)?) } else { None };
    // Moving fails between drives, copying doesn't
    let moved = fs::rename(from, target).or_else(|_| copy_folder(from, target));
    match (&moved, old) {
        (Ok(()), Some(old)) => {
            let _ = fs::remove_dir_all(old);
        }
        (Err(_), old) => {
            let _ = fs::remove_dir_all(target);
            if let Some(old) = old {
                let _ = fs::rename(old, target);
            }
        }
        _ => {}
    }
    moved
}

/// Renames a folder so it no longer counts as a mod. Fails, changing nothing, if a program has any
/// of its files open.
pub(crate) fn set_aside(folder: &Path) -> io::Result<PathBuf> {
    let aside = folder.with_file_name(format!(".{}.old", folder.file_name().unwrap_or_default().to_string_lossy()));
    if aside.exists() {
        fs::remove_dir_all(&aside)?;
    }
    fs::rename(folder, &aside).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => {
            io::Error::other("its files are in use. Close the game and any open files of this mod, then try again")
        }
        _ => e,
    })?;
    Ok(aside)
}

pub(crate) fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(io::Error::other("refused to copy symbolic link"));
        }
        if kind.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// UTF-8 without a BOM and with CRLF line ends.
fn write_plain(file: &Path, text: &str) -> io::Result<()> {
    fs::write(file, text.replace('\n', "\r\n"))
}

/// Splits Unix epoch seconds into `(year, month, day, hour, minute, second)` in UTC.
pub(crate) fn unix_to_utc(secs: u64) -> (i32, u8, u8, u8, u8, u8) {
    let days = (secs / 86_400) as i64 + 719_468;
    let rem = secs % 86_400;
    let hour = (rem / 3_600) as u8;
    let minute = ((rem % 3_600) / 60) as u8;
    let second = (rem % 60) as u8;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = (y + i64::from(month <= 2)) as i32;
    (year, month, day, hour, minute, second)
}

pub(crate) fn format_utc(secs: u64) -> String {
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub(crate) fn utc_now() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    format_utc(secs)
}

// ---------------------------------------------------------------- repairing

/// Writes a mod's `.mod` file again from its own descriptor, pointing at where the mod really is.
/// Returns the message to show.
pub fn repair(m: &ModInfo, mod_dir: &Path, workshop_dir: &str) -> Result<String, String> {
    if !mod_dir.is_dir() {
        return Err(format!("The mod folder does not exist: {}", mod_dir.display()));
    }
    let id = if m.remote_file_id.is_empty() { workshop::id_of(&m.filename).unwrap_or_default() } else { m.remote_file_id.clone() };
    if !id.is_empty() {
        let in_workshop = (!workshop_dir.is_empty()).then(|| Path::new(workshop_dir).join(&id));
        let described = |f: &PathBuf| f.join("descriptor.mod").is_file() || f.join(".metadata").join("metadata.json").is_file();
        let folder = m.content_folder.clone().into_iter().chain(in_workshop).find(described).ok_or_else(|| {
            format!("The files of Workshop mod {id} are not on this PC. Download it again or subscribe to it in Steam.")
        })?;
        let folder = normpath(&folder.to_string_lossy());
        workshop::regenerate(&id, Path::new(&folder), &mod_dir.join(&m.filename), "")
            .map_err(|e| format!("Could not write '{}': {e}", m.filename))?;
        return Ok(format!("Repaired '{}' (it points at {folder}).", m.filename));
    }

    if m.content_folder.is_none() && !m.archive.is_empty() && m.is_path_valid {
        return Ok(format!("'{}' is stored as an archive and needs no repair.", m.name));
    }
    let stem = without_extension(&m.filename);
    let by_name = [mod_dir.join(stem), mod_dir.join(folder_name(if m.name.is_empty() { stem } else { &m.name }))];
    let folder = m
        .content_folder
        .clone()
        .into_iter()
        .chain(by_name)
        .find(|f| f.is_dir())
        .ok_or_else(|| format!("The folder of '{}' was not found in {}.", m.name, mod_dir.display()))?;
    let folder = PathBuf::from(normpath(&folder.to_string_lossy()));
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // A mod kept somewhere else on purpose stays there
    let path = if is_in(&folder, mod_dir) && folder.parent().is_some_and(|p| same_folder(p, mod_dir)) {
        format!("mod/{name}")
    } else {
        folder.to_string_lossy().replace('\\', "/")
    };

    let inner = folder.join("descriptor.mod");
    let filled = |file: &Path| read_text(file).filter(|t| !t.trim().is_empty());
    let text = if let Some(text) = filled(&inner) {
        text
    } else if let Some(text) = filled(&m.full_path) {
        let _ = write_plain(&inner, &text);
        text
    } else {
        format!("{}\n{}\n", setting("name", &m.name), setting("version", &m.version))
    };
    write_plain(&m.full_path, &set_line(text, "path", &path)).map_err(|e| format!("Could not write '{}': {e}", m.filename))?;
    Ok(format!("Repaired '{}' (it points at {path}).", m.name))
}

// ---------------------------------------------------------------- uninstalling

/// The folders whose mods may be deleted. Whatever a `.mod` file claims, nothing outside them is.
fn managed(mod_dir: &Path, workshop_dir: &str, app_data: &Path) -> Vec<PathBuf> {
    let steamcmd = app_data.join("tools/steamcmd/steamapps/workshop/content");
    let workshop = (!workshop_dir.is_empty()).then(|| PathBuf::from(workshop_dir));
    [Some(mod_dir.to_path_buf()), workshop, Some(steamcmd)].into_iter().flatten().collect()
}

/// Whether `child` is really inside `parent`, with links followed.
pub(crate) fn is_in(child: &Path, parent: &Path) -> bool {
    match (child.canonicalize(), parent.canonicalize()) {
        (Ok(c), Ok(p)) => c != p && c.starts_with(&p),
        _ => false,
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Whether SteamCMD downloaded this mod, so Steam itself knows nothing of it.
pub fn is_from_steamcmd(m: &ModInfo, app_data: &Path) -> bool {
    m.content_folder.as_ref().is_some_and(|f| is_in(f, &app_data.join("tools/steamcmd/steamapps/workshop/content")))
}

/// The folder uninstalling `m` would leave alone because it is outside the managed ones.
pub fn kept_folder(m: &ModInfo, mod_dir: &Path, workshop_dir: &str, app_data: &Path) -> Option<PathBuf> {
    let folder = m.content_folder.clone().filter(|f| f.is_dir())?;
    let deletable = managed(mod_dir, workshop_dir, app_data).iter().any(|root| is_in(&folder, root));
    (!deletable).then_some(folder)
}

/// Deletes a mod's folder and `.mod` file, and forgets its LoversLab record. If any file is in use,
/// nothing is deleted. Returns what was left behind, if anything.
pub fn uninstall(m: &ModInfo, game: &str, mod_dir: &Path, workshop_dir: &str, app_data: &Path) -> Result<Option<String>, String> {
    let mut left = Vec::new();
    let folder = m.content_folder.clone().filter(|f| f.is_dir());
    if let Some(folder) = folder.as_ref().filter(|_| kept_folder(m, mod_dir, workshop_dir, app_data).is_none()) {
        match set_aside(folder) {
            Ok(aside) => {
                if let Err(e) = fs::remove_dir_all(&aside) {
                    left.push(format!("Some files could not be deleted ({e}). They are in {}", aside.display()));
                }
            }
            // Steam deletes a mod by itself after unsubscribing, and can be faster
            Err(_) if !folder.exists() => {}
            Err(e) => return Err(format!("'{}' was not uninstalled: {e}.", m.name)),
        }
    }
    match fs::remove_file(&m.full_path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => left.push(format!("Could not delete '{}': {e}", m.filename)),
        _ => {}
    }
    let folder = m.content_folder.as_ref().and_then(|f| f.file_name()).unwrap_or_default().to_string_lossy();
    left.extend(records::forget(app_data, game, &m.filename, &folder).err());
    Ok((!left.is_empty()).then(|| left.join("\n\n")))
}
