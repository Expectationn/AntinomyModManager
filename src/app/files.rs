//! Folders on this PC, and opening them in Explorer.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use antinomy::steam;
use windows::core::{w, HSTRING};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CLASSES_ROOT, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The settings folder. Tests point it at a copy.
pub fn app_data_dir() -> PathBuf {
    std::env::var_os("ANTINOMY_APP_DATA").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(&std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("AntinomyModManager")
    })
}

/// Where the browser windows keep their sign-ins. Each site has a folder of its own.
pub fn browser_dir(site: &str) -> PathBuf {
    #[cfg(any(test, feature = "headless"))]
    if let Some(data) = std::env::var_os("ANTINOMY_TRIAL_DATA").map(PathBuf::from) {
        return data.join(site);
    }
    app_data_dir().join("browser").join(site)
}

/// Finds a bundled license or notice file next to the executable, falling back to the current directory.
pub fn find_notice(names: &[&str]) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !roots.iter().any(|r| r == &cwd) {
            roots.push(cwd);
        }
    }
    for root in roots {
        for name in names {
            let path = root.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// The sign-in windows are drawn by WebView2, which Windows 11 has and older PCs may lack.
pub fn check_webview() -> std::io::Result<()> {
    wry::webview_version().map(|_| ()).map_err(|_| {
        std::io::Error::other(
            "this needs Microsoft Edge WebView2, which is missing on this PC. Get the Evergreen version from Microsoft at \
             developer.microsoft.com/microsoft-edge/webview2, then try again.",
        )
    })
}

pub fn open_folder(folder: &Path) {
    if cfg!(feature = "headless") {
        return println!("open folder {}", folder.display());
    }
    let _ = Command::new("explorer.exe").arg(folder).spawn();
}

/// Opens the folder holding `file` with the file highlighted.
pub fn show_file(file: &Path) {
    if cfg!(feature = "headless") {
        return println!("show {}", file.display());
    }
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
}

/// Opens a file in the program Windows uses for it, or shows it in Explorer if there is none.
pub fn open_file(file: &Path) -> bool {
    if !file.is_file() {
        return false;
    }
    if cfg!(feature = "headless") {
        println!("open {}", file.display());
        return true;
    }
    let opened = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(file), None, None, SW_SHOWNORMAL) };
    // Up to 32 is an error
    if opened.0 as usize <= 32 {
        show_file(file);
    }
    true
}

/// Opens a web address in the default browser. Anything else, such as a program, is ignored.
pub fn open_link(address: &str) {
    if cfg!(feature = "headless") {
        return println!("open {address}");
    }
    if ["http://", "https://"].iter().any(|s| address.starts_with(s)) {
        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(address), None, None, SW_SHOWNORMAL) };
    }
}

/// Opens a Workshop item in Steam, or on its website if Steam isn't installed. Says whether it was Steam.
pub fn open_in_steam(id: &str) -> bool {
    let Some(address) = steam::client_page(id).filter(|_| has_steam()) else {
        open_link(&steam::item_page(id));
        return false;
    };
    if cfg!(feature = "headless") {
        println!("open {address}");
        return true;
    }
    let opened = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(address), None, None, SW_SHOWNORMAL) };
    // Up to 32 is an error
    if opened.0 as usize <= 32 {
        open_link(&steam::item_page(id));
        return false;
    }
    true
}

/// Whether a program opens `steam://` addresses.
fn has_steam() -> bool {
    let command = w!("steam\\shell\\open\\command");
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, command, None, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}
