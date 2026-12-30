//! The supported games, and finding their folders on this PC.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
#[cfg(windows)]
use windows::core::{w, HSTRING, PCWSTR};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
#[cfg(windows)]
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

use crate::paths::{join, normpath};

/// Which load-order file a game reads for enabled mods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadOrderFormat {
    /// `dlc_load.json` (CK3, HOI4, EU4).
    DlcLoad,
    /// `content_load.json` (Victoria 3).
    ContentLoad,
    /// In-game `playsets.json` (Europa Universalis V).
    Eu5Playsets,
}

pub struct Game {
    pub id: &'static str,
    pub code: &'static str,
    pub name: &'static str,
    /// Folder names inside `Documents\Paradox Interactive`, the usual one first.
    pub doc_folders: &'static [&'static str],
    pub steam_app_id: &'static str,
    pub exe_subpaths: &'static [&'static str],
    pub steam_folders: &'static [&'static str],
    pub accent: u32,
    /// Which load-order file this game reads.
    pub load_order: LoadOrderFormat,
}

pub const DEFAULT_CATEGORY: &str = "https://www.loverslab.com/files/category/263-crusader-kings-3/";

pub static GAMES: [Game; 5] = [
    Game {
        id: "ck3",
        code: "CK3",
        name: "Crusader Kings III",
        doc_folders: &["Crusader Kings III", "Crusader Kings 3"],
        steam_app_id: "1158310",
        exe_subpaths: &["binaries\\ck3.exe", "ck3.exe"],
        steam_folders: &["Crusader Kings III", "Crusader Kings 3"],
        accent: 0x1f6aa5,
        load_order: LoadOrderFormat::DlcLoad,
    },
    Game {
        id: "eu5",
        code: "EU5",
        name: "Europa Universalis V",
        doc_folders: &["Europa Universalis V", "Europa Universalis 5", "Project Caesar"],
        steam_app_id: "3450310",
        exe_subpaths: &["binaries\\eu5.exe", "eu5.exe", "binaries\\caesar.exe", "caesar.exe"],
        steam_folders: &["Europa Universalis V", "Project Caesar", "Europa Universalis 5"],
        accent: 0xd35400,
        load_order: LoadOrderFormat::Eu5Playsets,
    },
    Game {
        id: "vic3",
        code: "VIC3",
        name: "Victoria 3",
        doc_folders: &["Victoria 3", "Victoria III"],
        steam_app_id: "529340",
        exe_subpaths: &["binaries\\victoria3.exe", "victoria3.exe", "binaries\\vic3.exe", "vic3.exe"],
        steam_folders: &["Victoria 3", "Victoria III"],
        accent: 0x8e44ad,
        load_order: LoadOrderFormat::ContentLoad,
    },
    Game {
        id: "hoi4",
        code: "HOI4",
        name: "Hearts of Iron IV",
        doc_folders: &["Hearts of Iron IV", "Hearts of Iron 4"],
        steam_app_id: "394360",
        exe_subpaths: &["hoi4.exe", "binaries\\hoi4.exe"],
        steam_folders: &["Hearts of Iron IV", "Hearts of Iron 4"],
        accent: 0x27ae60,
        load_order: LoadOrderFormat::DlcLoad,
    },
    Game {
        id: "eu4",
        code: "EU4",
        name: "Europa Universalis IV",
        doc_folders: &["Europa Universalis IV", "Europa Universalis 4"],
        steam_app_id: "236850",
        exe_subpaths: &["eu4.exe", "binaries\\eu4.exe"],
        steam_folders: &["Europa Universalis IV", "Europa Universalis 4"],
        accent: 0xf39c12,
        load_order: LoadOrderFormat::DlcLoad,
    },
];

/// The game with this id, or CK3 if there is none.
pub fn game(id: &str) -> &'static Game {
    GAMES.iter().find(|g| g.id == id).unwrap_or(&GAMES[0])
}

pub fn is_game(id: &str) -> bool {
    GAMES.iter().any(|g| g.id == id)
}

/// Where Steam and the games may be installed; looked up once, on first use.
#[cfg(windows)]
struct Places {
    documents: Option<String>,
    steam_libraries: Vec<String>,
    drives: Vec<String>,
}

#[cfg(windows)]
fn places() -> &'static Places {
    static PLACES: OnceLock<Places> = OnceLock::new();
    PLACES.get_or_init(|| Places {
        documents: dirs::document_dir().map(|p| p.to_string_lossy().into_owned()),
        steam_libraries: steam_libraries(),
        drives: fixed_drives(),
    })
}

/// Local fixed drives only, so a disconnected network share can't stall the search.
#[cfg(windows)]
fn fixed_drives() -> Vec<String> {
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|root| unsafe { GetDriveTypeW(&HSTRING::from(root)) } == DRIVE_FIXED)
        .collect()
}

#[cfg(windows)]
fn steam_path_from_registry() -> Option<String> {
    let mut buffer = [0u16; 520];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    result.ok().ok()?;
    unsafe { PCWSTR(buffer.as_ptr()).to_string() }.ok()
}

/// Steam's own folder plus every library listed in `libraryfolders.vdf`.
#[cfg(windows)]
fn steam_libraries() -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let add = |roots: &mut Vec<String>, p: &str| {
        let p = normpath(p);
        if !roots.contains(&p) && Path::new(&p).is_dir() {
            roots.push(p);
        }
    };
    if let Some(p) = steam_path_from_registry().filter(|p| !p.is_empty()) {
        add(&mut roots, &p);
    }
    add(&mut roots, "C:\\Program Files (x86)\\Steam");
    add(&mut roots, "C:\\Program Files\\Steam");

    let path_entry = Regex::new(r#"(?i)"path"\s+"([^"]+)""#).unwrap();
    for base in roots.clone() {
        for vdf in ["steamapps\\libraryfolders.vdf", "config\\libraryfolders.vdf"] {
            let Ok(bytes) = fs::read(join(&base, vdf)) else { continue };
            for m in path_entry.captures_iter(&String::from_utf8_lossy(&bytes)) {
                add(&mut roots, &m[1].replace("\\\\", "\\"));
            }
        }
    }
    roots
}

fn first_existing(candidates: impl Iterator<Item = String>, exists: fn(&Path) -> bool) -> Option<String> {
    candidates.map(|c| normpath(&c)).find(|c| exists(Path::new(c)))
}

/// The game's data folder in Documents, or where it would be if it doesn't exist yet.
#[cfg(windows)]
pub fn detect_data_folder(game: &Game) -> String {
    let documents = &places().documents;
    let profile = std::env::var("USERPROFILE").ok().filter(|p| !p.is_empty());
    let known = documents.iter().flat_map(|d| game.doc_folders.iter().map(move |f| format!("{d}\\Paradox Interactive\\{f}")));
    let in_profile = profile.iter().flat_map(|p| {
        game.doc_folders.iter().flat_map(move |f| {
            ["Documents", "OneDrive\\Documents"].map(|d| format!("{p}\\{d}\\Paradox Interactive\\{f}"))
        })
    });
    first_existing(known.chain(in_profile), Path::is_dir)
        .or_else(|| {
            let base = documents.clone().or_else(|| profile.as_ref().map(|p| format!("{p}\\Documents")))?;
            Some(normpath(&format!("{base}\\Paradox Interactive\\{}", game.doc_folders[0])))
        })
        .unwrap_or_default()
}

/// The game's program file, or an empty string.
#[cfg(windows)]
pub fn detect_binary(game: &Game) -> String {
    let steamapps = places().steam_libraries.iter().map(|l| format!("{l}\\steamapps")).chain(
        places().drives.iter().flat_map(|d| {
            ["steamapps", "SteamLibrary\\steamapps", "Steam\\steamapps", "Games\\SteamLibrary\\steamapps"]
                .map(|s| format!("{d}{s}"))
        }),
    );
    let candidates = steamapps.flat_map(|s| {
        game.steam_folders.iter().flat_map(move |folder| {
            let s = s.clone();
            game.exe_subpaths.iter().map(move |exe| format!("{s}\\common\\{folder}\\{exe}"))
        })
    });
    first_existing(candidates, Path::is_file).unwrap_or_default()
}

/// The game's Workshop folder, or Steam's usual place for it if none exists.
#[cfg(windows)]
pub fn detect_workshop(game: &Game, binary: &str) -> String {
    let content = format!("workshop\\content\\{}", game.steam_app_id);
    let binary = Path::new(binary);
    let above_binary: Vec<PathBuf> = if binary.is_file() {
        std::path::absolute(binary).iter().flat_map(|p| p.ancestors().skip(1).take(5).map(Path::to_path_buf)).collect()
    } else {
        Vec::new()
    };
    let candidates = above_binary
        .iter()
        .map(|p| format!("{}\\{content}", p.display()))
        .chain(places().steam_libraries.iter().map(|l| format!("{l}\\steamapps\\{content}")))
        .chain(places().drives.iter().flat_map(|d| {
            ["SteamLibrary", "Steam", "Games\\SteamLibrary"].map(|s| format!("{d}{s}\\steamapps\\{content}"))
        }));
    first_existing(candidates, Path::is_dir)
        .unwrap_or_else(|| format!("C:\\Program Files (x86)\\Steam\\steamapps\\{content}"))
}

// ---------------------------------------------------------------- Linux (native + Proton)

#[cfg(not(windows))]
struct Places {
    home: Option<String>,
    data_local: Option<String>,
    steam_libraries: Vec<String>,
}

#[cfg(not(windows))]
fn places() -> &'static Places {
    static PLACES: OnceLock<Places> = OnceLock::new();
    PLACES.get_or_init(|| Places {
        home: dirs::home_dir().map(|p| p.to_string_lossy().into_owned()),
        data_local: dirs::data_local_dir().map(|p| p.to_string_lossy().into_owned()),
        steam_libraries: steam_libraries(),
    })
}

#[cfg(not(windows))]
fn native_exe_subpaths(game_id: &str) -> &'static [&'static str] {
    match game_id {
        "ck3" => &["binaries/ck3", "ck3"],
        "eu5" => &["binaries/eu5", "eu5"],
        "vic3" => &["binaries/victoria3", "victoria3", "binaries/vic3", "vic3"],
        "hoi4" => &["hoi4", "binaries/hoi4"],
        "eu4" => &["eu4", "binaries/eu4"],
        _ => &[],
    }
}

/// Steam's Linux roots (native + Flatpak) plus every library listed in `libraryfolders.vdf`.
#[cfg(not(windows))]
fn steam_libraries() -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen_canon: Vec<PathBuf> = Vec::new();
    let add = |roots: &mut Vec<String>, seen_canon: &mut Vec<PathBuf>, p: &str| {
        let p = normpath(p);
        let path = Path::new(&p);
        if !path.is_dir() {
            return;
        }
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !roots.contains(&p) && !seen_canon.contains(&canon) {
            seen_canon.push(canon);
            roots.push(p);
        }
    };
    if let Some(home) = dirs::home_dir() {
        let h = home.to_string_lossy();
        add(&mut roots, &mut seen_canon, &format!("{h}/.local/share/Steam"));
        add(&mut roots, &mut seen_canon, &format!("{h}/.steam/steam"));
        add(&mut roots, &mut seen_canon, &format!("{h}/.steam/root"));
        add(&mut roots, &mut seen_canon, &format!("{h}/.var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }

    let path_entry = Regex::new(r#"(?i)"path"\s+"([^"]+)""#).unwrap();
    for base in roots.clone() {
        for vdf in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            let Ok(bytes) = fs::read(join(&base, vdf)) else { continue };
            for m in path_entry.captures_iter(&String::from_utf8_lossy(&bytes)) {
                add(&mut roots, &mut seen_canon, &m[1].replace("\\\\", "\\"));
            }
        }
    }
    roots
}

/// The game's data folder on Linux: native `$XDG_DATA_HOME/Paradox Interactive/<Game>`
/// (falling back to `~/.local/share/Paradox Interactive/<Game>`), or Steam Proton `compatdata`
/// when running the Windows build (e.g. EU5 or Proton-forced Paradox games).
#[cfg(not(windows))]
pub fn detect_data_folder(game: &Game) -> String {
    let xdg_data = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| places().data_local.clone())
        .or_else(|| places().home.as_ref().map(|h| format!("{h}/.local/share")));

    let native: Vec<String> = xdg_data
        .iter()
        .flat_map(|d| game.doc_folders.iter().map(move |f| format!("{d}/Paradox Interactive/{f}")))
        .collect();
    let proton: Vec<String> = places()
        .steam_libraries
        .iter()
        .flat_map(|lib| {
            game.doc_folders.iter().map(move |f| {
                format!(
                    "{lib}/steamapps/compatdata/{}/pfx/drive_c/users/steamuser/Documents/Paradox Interactive/{f}",
                    game.steam_app_id
                )
            })
        })
        .collect();

    let binary = detect_binary(game);
    let prefers_proton = Path::new(&binary)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));

    let ordered: Vec<String> = if prefers_proton {
        proton.into_iter().chain(native).collect()
    } else {
        native.into_iter().chain(proton).collect()
    };

    // Prefer an existing data folder that actually has mods or a load-order file over an empty stub.
    let has_content = |p: &Path| {
        p.is_dir()
            && (p.join("dlc_load.json").is_file()
                || p.join("content_load.json").is_file()
                || p.join("playsets.json").is_file()
                || fs::read_dir(p.join("mod")).is_ok_and(|mut d| d.next().is_some()))
    };
    if let Some(found) = first_existing(ordered.iter().cloned(), has_content) {
        return found;
    }
    if let Some(found) = first_existing(ordered.into_iter(), Path::is_dir) {
        return found;
    }

    // If neither data folder exists yet, prefer an existing Proton prefix when the game binary is a `.exe`.
    if prefers_proton {
        for lib in &places().steam_libraries {
            let docs = format!(
                "{lib}/steamapps/compatdata/{}/pfx/drive_c/users/steamuser/Documents",
                game.steam_app_id
            );
            if Path::new(&docs).is_dir() {
                return normpath(&format!("{docs}/Paradox Interactive/{}", game.doc_folders[0]));
            }
        }
    }

    xdg_data
        .map(|base| normpath(&format!("{base}/Paradox Interactive/{}", game.doc_folders[0])))
        .unwrap_or_default()
}

/// The game's program file on Linux (native ELF binary first, then `.exe` for Proton), or an empty string.
#[cfg(not(windows))]
pub fn detect_binary(game: &Game) -> String {
    let steamapps = places().steam_libraries.iter().map(|l| format!("{l}/steamapps"));
    let native_subpaths = native_exe_subpaths(game.id);
    let native = steamapps.clone().flat_map(|s| {
        game.steam_folders.iter().flat_map(move |folder| {
            let s = s.clone();
            native_subpaths.iter().map(move |exe| format!("{s}/common/{folder}/{exe}"))
        })
    });
    let proton = steamapps.flat_map(|s| {
        game.steam_folders.iter().flat_map(move |folder| {
            let s = s.clone();
            game.exe_subpaths
                .iter()
                .map(move |exe| format!("{s}/common/{folder}/{}", exe.replace('\\', "/")))
        })
    });
    first_existing(native.chain(proton), Path::is_file).unwrap_or_default()
}

/// The game's Workshop folder on Linux, or Steam's usual place for it if none exists.
#[cfg(not(windows))]
pub fn detect_workshop(game: &Game, binary: &str) -> String {
    let content = format!("workshop/content/{}", game.steam_app_id);
    let binary = Path::new(binary);
    let above_binary: Vec<PathBuf> = if binary.is_file() {
        std::path::absolute(binary).iter().flat_map(|p| p.ancestors().skip(1).take(5).map(Path::to_path_buf)).collect()
    } else {
        Vec::new()
    };
    let candidates = above_binary
        .iter()
        .map(|p| format!("{}/{content}", p.display()))
        .chain(places().steam_libraries.iter().map(|l| format!("{l}/steamapps/{content}")));
    first_existing(candidates, Path::is_dir).unwrap_or_else(|| {
        if let Some(first_lib) = places().steam_libraries.first() {
            return join(first_lib, &format!("steamapps/{content}"));
        }
        if let Some(data_local) = &places().data_local {
            return normpath(&format!("{data_local}/Steam/steamapps/{content}"));
        }
        if let Some(home) = &places().home {
            return normpath(&format!("{home}/.local/share/Steam/steamapps/{content}"));
        }
        format!("steamapps/{content}")
    })
}
