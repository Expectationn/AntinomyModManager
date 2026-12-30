//! Installing and removing the app, for the current Windows account only.
//!
//! Settings, playsets and sign-ins are in `%LOCALAPPDATA%\AntinomyModManager`. Neither touches them.

use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION};
use windows::Win32::Storage::FileSystem::GetLongPathNameW;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
use windows::Win32::System::Registry::{RegDeleteTreeW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

pub const NAME: &str = "Antinomy Mod Manager";
pub const APP: &str = "AntinomyModManager.exe";
pub const UNINSTALLER: &str = "uninstall.exe";
/// Everything an installation holds. Removing it deletes these and nothing else.
pub const FILES: [&str; 6] = [APP, UNINSTALLER, "tools/7z.exe", "tools/7z.dll", "LICENSE.txt", "THIRD_PARTY_LICENSES.md"];

/// Where an installation leaves its traces. Tests use places of their own.
pub struct Place {
    pub folder: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    /// Its entry in Windows' list of installed apps, below `HKEY_CURRENT_USER`.
    pub key: String,
}

impl Place {
    /// The usual places, or the usual ones with the app in `folder`.
    pub fn usual(folder: Option<PathBuf>) -> Option<Self> {
        // To try the programs without leaving anything outside one folder
        if let Some(root) = std::env::var_os("ANTINOMY_SETUP_TEST").map(PathBuf::from) {
            return Some(Self {
                folder: folder.unwrap_or_else(|| root.join("app")),
                start_menu: root.join("menu"),
                desktop: root.join("desktop"),
                key: "Software\\AntinomySetupTest".to_owned(),
            });
        }
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        let roaming = PathBuf::from(std::env::var_os("APPDATA")?);
        let known = |id| unsafe {
            let text = windows::Win32::UI::Shell::SHGetKnownFolderPath(id, Default::default(), None).ok()?;
            let path = text.to_string().ok().map(PathBuf::from);
            windows::Win32::System::Com::CoTaskMemFree(Some(text.0 as _));
            path
        };
        Some(Self {
            folder: folder.unwrap_or_else(|| local.join("Programs").join(NAME)),
            start_menu: known(&windows::Win32::UI::Shell::FOLDERID_Programs)
                .unwrap_or_else(|| roaming.join("Microsoft\\Windows\\Start Menu\\Programs")),
            desktop: known(&windows::Win32::UI::Shell::FOLDERID_Desktop)?,
            key: "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AntinomyModManager".to_owned(),
        })
    }

    pub fn app(&self) -> PathBuf {
        self.folder.join(APP)
    }

    fn shortcuts(&self) -> [PathBuf; 2] {
        [&self.start_menu, &self.desktop].map(|f| f.join(format!("{NAME}.lnk")))
    }
}

/// Windows lets nobody write to a program that is running.
pub fn is_running(place: &Place) -> bool {
    OpenOptions::new().write(true).open(place.app()).is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32))
}

/// Waits for the app to close, for at most `time`. `install` says so if it didn't.
pub fn wait_until_closed(place: &Place, time: Duration) {
    let start = Instant::now();
    while is_running(place) && start.elapsed() < time {
        std::thread::sleep(Duration::from_millis(100));
    }
}

const RUNNING: &str = "Antinomy Mod Manager is open. Close it, then try again.";

/// Installs or updates the app from a zip archive. If anything fails, what was there before stays.
pub fn install(place: &Place, payload: &[u8], on_desktop: bool) -> Result<(), String> {
    if is_running(place) {
        return Err(RUNNING.to_owned());
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(payload)).map_err(|e| format!("The setup program is damaged: {e}"))?;
    let mut contents = Vec::new();
    for name in FILES {
        let mut data = Vec::new();
        let mut file = zip.by_name(name).map_err(|_| format!("The setup program is incomplete: {name} is missing."))?;
        file.read_to_end(&mut data).map_err(|e| format!("The setup program is damaged: {e}"))?;
        contents.push((name, data));
    }

    let (new, old) = (place.folder.join(".new"), place.folder.join(".old"));
    let result = replace_files(&place.folder, &new, &old, &contents);
    let _ = fs::remove_dir_all(&new);
    result.map_err(|e| format!("The files could not be written to {}: {e}", place.folder.display()))?;
    let _ = fs::remove_dir_all(&old);

    let [start_menu, desktop] = place.shortcuts();
    shortcut(&start_menu, &place.app()).map_err(|e| format!("The Start menu entry could not be created: {e}"))?;
    // One from the older Python version would go on opening that
    if on_desktop || desktop.exists() {
        shortcut(&desktop, &place.app()).map_err(|e| format!("The desktop shortcut could not be created: {e}"))?;
    }
    let size = contents.iter().map(|(_, d)| d.len()).sum::<usize>() / 1024;
    register(place, size as u32).map_err(|e| format!("The app could not be added to Windows' list of installed apps: {e}"))
}

fn replace_files(folder: &Path, new: &Path, old: &Path, contents: &[(&str, Vec<u8>)]) -> io::Result<()> {
    let _ = fs::remove_dir_all(new);
    let _ = fs::remove_dir_all(old);
    // Everything is on the disk before anything is replaced
    for (name, data) in contents {
        let file = new.join(name);
        fs::create_dir_all(file.parent().unwrap_or(new))?;
        fs::write(file, data)?;
    }
    let mut done: Vec<(&str, bool)> = Vec::new();
    let mut swap = || {
        for (name, _) in contents {
            let target = folder.join(name);
            let kept = old.join(name);
            fs::create_dir_all(target.parent().unwrap_or(folder))?;
            fs::create_dir_all(kept.parent().unwrap_or(old))?;
            let existed = target.exists();
            if existed {
                fs::rename(&target, &kept)?;
            }
            done.push((name, existed));
            fs::rename(new.join(name), &target)?;
        }
        Ok(())
    };
    let result: io::Result<()> = swap();
    if result.is_err() {
        for (name, existed) in done.iter().rev() {
            let target = folder.join(name);
            let _ = fs::remove_file(&target);
            if *existed {
                let _ = fs::rename(old.join(name), &target);
            }
        }
    }
    result
}

fn shortcut(file: &Path, program: &Path) -> Result<(), String> {
    let work = || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(program))?;
        link.SetWorkingDirectory(&HSTRING::from(program.parent().unwrap_or(program)))?;
        link.SetDescription(&HSTRING::from("Playsets, mods and mod tools for Paradox games"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(file), true)
    };
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    work().map_err(|e: windows::core::Error| e.message())
}

/// The program a shortcut opens.
pub fn opens(file: &Path) -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    let mut work = || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(file), STGM_READ)?;
        link.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
    };
    work().ok()?;
    let end = path.iter().position(|c| *c == 0)?;
    Some(PathBuf::from(String::from_utf16_lossy(&path[..end])))
}

fn register(place: &Place, size: u32) -> windows::core::Result<()> {
    let key = HSTRING::from(&place.key);
    let quoted = |file: &str| format!("\"{}\"", place.folder.join(file).display());
    let texts = [
        ("DisplayName", NAME.to_owned()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_owned()),
        ("Publisher", "Expectationn".to_owned()),
        ("DisplayIcon", place.app().display().to_string()),
        ("InstallLocation", place.folder.display().to_string()),
        ("UninstallString", quoted(UNINSTALLER)),
        ("QuietUninstallString", format!("{} --quiet", quoted(UNINSTALLER))),
    ];
    for (name, text) in texts {
        let text = HSTRING::from(text);
        // With the zero at its end
        let bytes = (text.len() as u32 + 1) * 2;
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &HSTRING::from(name), REG_SZ.0, Some(PCWSTR(text.as_ptr()).0 as _), bytes) }.ok()?;
    }
    for (name, number) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", size)] {
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &HSTRING::from(name), REG_DWORD.0, Some(&raw const number as _), 4) }.ok()?;
    }
    Ok(())
}

/// Expands Windows 8.3 short path components (such as `RUNNER~1`) to their long names.
/// If the target itself no longer exists, expands its deepest existing ancestor.
fn long_path(path: &Path) -> PathBuf {
    let expand = |p: &Path| -> Option<PathBuf> {
        let wide = HSTRING::from(p);
        let len = unsafe { GetLongPathNameW(&wide, None) };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        let written = unsafe { GetLongPathNameW(&wide, Some(&mut buf)) };
        if written == 0 || written as usize >= buf.len() {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..written as usize])))
    };
    if let Some(full) = expand(path) {
        return full;
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else { break };
        if let Some(mut base) = expand(parent) {
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Whether two Windows paths refer to the same location, ignoring case and 8.3 short names.
pub fn same_path(a: &Path, b: &Path) -> bool {
    long_path(a).as_os_str().eq_ignore_ascii_case(long_path(b).as_os_str())
}

/// Removes the app. Files in its folder that it didn't put there stay.
pub fn uninstall(place: &Place) -> Result<(), String> {
    if is_running(place) {
        return Err(RUNNING.to_owned());
    }
    let app = long_path(&place.app());
    let mut left = Vec::new();
    for name in FILES {
        let file = place.folder.join(name);
        // The uninstaller may still be closing
        let mut result = fs::remove_file(&file);
        for _ in 0..50 {
            if !file.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            result = fs::remove_file(&file);
        }
        if let (Err(e), true) = (result, file.exists()) {
            left.push(format!("{}: {e}", file.display()));
        }
    }
    if !left.is_empty() {
        return Err(format!("Some files could not be deleted:\n{}", left.join("\n")));
    }
    // Only if nothing else is in them
    let _ = fs::remove_dir(place.folder.join("tools"));
    let _ = fs::remove_dir(&place.folder);
    for file in place.shortcuts() {
        if opens(&file).is_some_and(|p| same_path(&p, &app)) {
            let _ = fs::remove_file(file);
        }
    }
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&place.key)) } {
        e if e.is_ok() || e == ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(format!("The app is removed, but not from Windows' list of installed apps: {}", e.to_hresult().message())),
    }
}
