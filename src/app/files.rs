//! Folders on this PC, and opening them in the system file manager or browser.

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use antinomy::steam;
#[cfg(windows)]
use windows::core::{w, HSTRING};
#[cfg(windows)]
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CLASSES_ROOT, RRF_RT_REG_SZ};
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The settings folder. Tests point it at a copy.
pub fn app_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ANTINOMY_APP_DATA") {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        Path::new(&std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("AntinomyModManager")
    }
    #[cfg(not(windows))]
    {
        dirs::data_local_dir()
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("AntinomyModManager")
    }
}

/// Where the browser windows keep their sign-ins. Each site has a folder of its own.
pub fn browser_dir(site: &str) -> PathBuf {
    #[cfg(any(test, feature = "headless"))]
    if let Some(data) = std::env::var_os("ANTINOMY_TRIAL_DATA").map(PathBuf::from) {
        return data.join(site);
    }
    app_data_dir().join("browser").join(site)
}

/// Finds a bundled license or notice file next to the executable, falling back to standard doc paths and the current directory.
pub fn find_notice(names: &[&str]) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            #[cfg(not(windows))]
            if let Some(prefix) = dir.parent() {
                roots.push(prefix.join("share").join("doc").join("antinomy-mod-manager"));
            }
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

/// The sign-in windows are drawn by WebView2 on Windows, which older PCs may lack.
#[cfg(windows)]
pub fn check_webview() -> std::io::Result<()> {
    wry::webview_version().map(|_| ()).map_err(|_| {
        std::io::Error::other(
            "this needs Microsoft Edge WebView2, which is missing on this PC. Get the Evergreen version from Microsoft at \
             developer.microsoft.com/microsoft-edge/webview2, then try again.",
        )
    })
}

/// On Linux, WebKitGTK is linked at load time.
#[cfg(not(windows))]
pub fn check_webview() -> std::io::Result<()> {
    Ok(())
}

pub fn open_folder(folder: &Path) {
    if cfg!(feature = "headless") {
        return println!("open folder {}", folder.display());
    }
    #[cfg(windows)]
    let _ = Command::new("explorer.exe").arg(folder).spawn();
    #[cfg(not(windows))]
    let _ = Command::new("xdg-open").arg(folder).spawn();
}

/// Opens the folder holding `file` with the file highlighted.
pub fn show_file(file: &Path) {
    if cfg!(feature = "headless") {
        return println!("show {}", file.display());
    }
    #[cfg(windows)]
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
    #[cfg(not(windows))]
    {
        let file = file.to_path_buf();
        std::thread::spawn(move || {
            let abs = std::fs::canonicalize(&file).unwrap_or_else(|_| {
                if file.is_absolute() {
                    file.clone()
                } else {
                    std::env::current_dir().map_or_else(|_| file.clone(), |cwd| cwd.join(&file))
                }
            });
            let shown = url::Url::from_file_path(&abs).ok().is_some_and(|uri| {
                let arg = format!("['{}']", uri.as_str().replace('\'', "%27"));
                Command::new("gdbus")
                    .args([
                        "call",
                        "--session",
                        "--timeout",
                        "2",
                        "--dest",
                        "org.freedesktop.FileManager1",
                        "--object-path",
                        "/org/freedesktop/FileManager1",
                        "--method",
                        "org.freedesktop.FileManager1.ShowItems",
                        &arg,
                        "",
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            });
            if !shown {
                let dir = abs.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
                let _ = Command::new("xdg-open").arg(dir).spawn();
            }
        });
    }
}

/// Opens a file in the default program, or shows it in the file manager if there is none.
pub fn open_file(file: &Path) -> bool {
    if !file.is_file() {
        return false;
    }
    if cfg!(feature = "headless") {
        println!("open {}", file.display());
        return true;
    }
    #[cfg(windows)]
    {
        let opened = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(file), None, None, SW_SHOWNORMAL) };
        // Up to 32 is an error
        if opened.0 as usize <= 32 {
            show_file(file);
        }
    }
    #[cfg(not(windows))]
    {
        if Command::new("xdg-open").arg(file).spawn().is_err() {
            show_file(file);
        }
    }
    true
}

/// Opens a web address in the default browser. Anything else, such as a program, is ignored.
pub fn open_link(address: &str) {
    if cfg!(feature = "headless") {
        return println!("open {address}");
    }
    if ["http://", "https://"].iter().any(|s| address.starts_with(s)) {
        #[cfg(windows)]
        unsafe {
            ShellExecuteW(None, w!("open"), &HSTRING::from(address), None, None, SW_SHOWNORMAL);
        }
        #[cfg(not(windows))]
        {
            let _ = Command::new("xdg-open").arg(address).spawn();
        }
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
    #[cfg(windows)]
    {
        let opened = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(address), None, None, SW_SHOWNORMAL) };
        // Up to 32 is an error
        if opened.0 as usize <= 32 {
            open_link(&steam::item_page(id));
            return false;
        }
        true
    }
    #[cfg(not(windows))]
    {
        let opened = Command::new("xdg-open").arg(&address).spawn().is_ok()
            || Command::new("steam").arg(&address).spawn().is_ok();
        if !opened {
            open_link(&steam::item_page(id));
            return false;
        }
        true
    }
}

/// Whether a program opens `steam://` addresses.
#[cfg(windows)]
fn has_steam() -> bool {
    let command = w!("steam\\shell\\open\\command");
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, command, None, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

#[cfg(not(windows))]
fn has_steam() -> bool {
    if ["/usr/bin/steam", "/usr/games/steam", "/usr/local/bin/steam"].iter().any(|p| Path::new(p).is_file()) {
        return true;
    }
    if let Some(paths) = std::env::var_os("PATH") {
        if std::env::split_paths(&paths).any(|dir| dir.join("steam").is_file()) {
            return true;
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if PathBuf::from(home).join(".var/app/com.valvesoftware.Steam").is_dir() {
            return true;
        }
    }
    Command::new("xdg-mime")
        .args(["query", "default", "x-scheme-handler/steam"])
        .output()
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
}
