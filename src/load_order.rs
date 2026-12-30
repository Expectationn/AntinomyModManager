//! Telling the game which mods to load, and starting it.

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Map, Value};

use crate::config::load_order_name;
use crate::games::Game;
use crate::paths::{abspath, join, normpath, without_extension};
use crate::pyjson::{self, dumps, Layout};
use crate::scan::{parse_mod_file, Library};

/// Whether a game on Linux is running under Wine/Proton rather than natively.
/// True on non-Windows when `game_data` lies inside a Steam Proton prefix (`compatdata` / `drive_c`)
/// or when the configured binary ends in `.exe`. Always false on Windows.
pub fn is_proton_game(game_data: &Path, binary: Option<&Path>) -> bool {
    #[cfg(windows)]
    {
        let _ = (game_data, binary);
        false
    }
    #[cfg(not(windows))]
    {
        let data = game_data.to_string_lossy().to_lowercase();
        if data.contains("/compatdata/") || data.contains("/drive_c/") {
            return true;
        }
        binary.is_some_and(|b| {
            b.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        })
    }
}

/// Translates a POSIX absolute path (`/home/...`) to a Wine/Proton `Z:\home\...` path.
pub fn to_proton_path(path: &str) -> String {
    if path.starts_with('/') {
        format!("Z:{}", path.replace('/', "\\"))
    } else {
        path.to_owned()
    }
}

/// Writes the enabled mods into the game's load order file, keeping everything else in it.
/// Returns the message to show.
pub fn apply(game: &Game, data_path: &str, enabled: &[String], library: &Library) -> Result<String, String> {
    if data_path.is_empty() {
        return Err("Game data path is not configured.".to_owned());
    }
    let name = load_order_name(game);
    let file = PathBuf::from(join(data_path, name));
    // A file the game itself couldn't read is started over
    let mut data = pyjson::read_object(&file).ok().flatten();

    let (count, text) = if game.uses_content_load {
        let data = data.get_or_insert_with(|| object(&["enabledMods", "disabledDLC", "enabledUGC"]));
        let folders = content_folders(data_path, enabled, library);
        let count = folders.len();
        data.insert("enabledMods".into(), folders.iter().map(|f| json!({ "path": f })).collect());
        for key in ["disabledDLC", "enabledUGC"] {
            data.entry(key).or_insert(json!([]));
        }
        (count, dumps(&Value::Object(std::mem::take(data)), Layout::Indent(2), true))
    } else {
        let data = data.get_or_insert_with(|| object(&["disabled_dlcs"]));
        data.insert("enabled_mods".into(), enabled.iter().map(|f| json!(format!("mod/{f}"))).collect());
        data.entry("disabled_dlcs").or_insert(json!([]));
        (enabled.len(), dumps(&Value::Object(std::mem::take(data)), Layout::Compact, true))
    };
    pyjson::write_text(&file, &text).map_err(|e| format!("Failed to write {name}: {e}"))?;
    Ok(format!("Successfully wrote {count} enabled mods to {name}"))
}

fn object(empty_lists: &[&str]) -> Map<String, Value> {
    empty_lists.iter().map(|k| ((*k).to_owned(), json!([]))).collect()
}

/// Content folders of the enabled mods. Mods whose folder can't be worked out are left out.
fn content_folders(data_path: &str, enabled: &[String], library: &Library) -> Vec<String> {
    let mod_dir = join(data_path, "mod");
    let proton = is_proton_game(Path::new(data_path), None);
    enabled
        .iter()
        .filter_map(|file| {
            let known = library.get(file).and_then(|m| m.content_folder.clone());
            known.or_else(|| parse_mod_file(Path::new(&join(&mod_dir, file)))?.content_folder).or_else(|| {
                let folder = PathBuf::from(join(&mod_dir, without_extension(file)));
                folder.is_dir().then_some(folder)
            })
        })
        .map(|folder| {
            let path = abspath(&folder);
            if proton { to_proton_path(&path) } else { path }
        })
        .collect()
}

/// Starts the game on its own, so it keeps running if this app closes. Returns the message to show.
#[cfg(windows)]
pub fn launch(game: &Game, binary: &str, args: &[String]) -> Result<String, String> {
    const DETACHED_PROCESS: u32 = 0x8;
    if binary.is_empty() {
        return Err(format!("{} game binary path is not set.", game.name));
    }
    let binary = PathBuf::from(normpath(binary));
    if !binary.is_file() {
        return Err(format!("Game binary not found at: {}", binary.display()));
    }
    let child = Command::new(&binary)
        .args(args)
        .current_dir(binary.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("Failed to execute game binary: {e}"))?;
    let shown = if args.is_empty() { String::new() } else { format!(" [{}]", args.join(" ")) };
    Ok(format!("{} launched{shown}! (PID: {})", game.name, child.id()))
}

/// Starts the game on its own, so it keeps running if this app closes. Returns the message to show.
/// On Linux, `.exe` binaries (Proton) are launched through Steam (`steam -applaunch <app_id>`,
/// falling back to `xdg-open steam://rungameid/<app_id>`); native ELF binaries are spawned directly.
#[cfg(not(windows))]
pub fn launch(game: &Game, binary: &str, args: &[String]) -> Result<String, String> {
    if binary.is_empty() {
        return Err(format!("{} game binary path is not set.", game.name));
    }
    let binary = PathBuf::from(normpath(binary));
    if !binary.is_file() {
        return Err(format!("Game binary not found at: {}", binary.display()));
    }
    let shown = if args.is_empty() { String::new() } else { format!(" [{}]", args.join(" ")) };
    let is_windows_exe = binary.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if is_windows_exe {
        let steam = Command::new("steam")
            .arg("-applaunch")
            .arg(game.steam_app_id)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match steam {
            Ok(child) => return Ok(format!("{} launched via Steam{shown}! (PID: {})", game.name, child.id())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let uri = format!("steam://rungameid/{}", game.steam_app_id);
                let child = Command::new("xdg-open")
                    .arg(&uri)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|err| format!("Failed to launch via Steam ({uri}): {err}"))?;
                return Ok(format!("{} launched via Steam{shown}! (PID: {})", game.name, child.id()));
            }
            Err(e) => return Err(format!("Failed to launch {} via Steam: {e}", game.name)),
        }
    }
    let child = Command::new(&binary)
        .args(args)
        .current_dir(binary.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to execute game binary: {e}"))?;
    Ok(format!("{} launched{shown}! (PID: {})", game.name, child.id()))
}
