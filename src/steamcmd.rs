//! Downloading Workshop mods with Valve's own command-line program.

use std::fs;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

#[cfg(windows)]
use crate::archive;
use crate::steam;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(not(windows))]
const STEAMCMD_LINUX_URL: &str = "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz";

fn kill_process(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(unix)]
    {
        // SteamCMD runs in its own process group (`process_group(0)`), so killing -pid ends it and all children.
        if let Ok(pgid) = libc::pid_t::try_from(pid) {
            if pgid > 0 {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    }
}

/// Lets another thread end a download.
#[derive(Default)]
pub struct Stop(Mutex<(bool, Option<u32>)>);

impl Stop {
    fn state(&self) -> std::sync::MutexGuard<'_, (bool, Option<u32>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stop(&self) {
        let mut state = self.state();
        state.0 = true;
        // SteamCMD starts itself again when it updates, so everything it started goes too. The number is
        // cleared before the process is let go, so it can't be another program's by now.
        if let Some(process) = state.1.take() {
            kill_process(process);
        }
    }

    pub fn stopped(&self) -> bool {
        self.state().0
    }
}

pub struct Order {
    pub id: String,
    pub app_id: String,
    /// Empty for an anonymous download.
    pub user: String,
}

/// Where SteamCMD puts an item.
pub fn item_folder(tools: &Path, app_id: &str, id: &str) -> PathBuf {
    tools.join("steamapps").join("workshop").join("content").join(app_id).join(id)
}

pub fn is_described(folder: &Path) -> bool {
    folder.join("descriptor.mod").is_file() || folder.join(".metadata").join("metadata.json").is_file()
}

/// Gets SteamCMD from Valve if it isn't there yet.
#[cfg(windows)]
fn ensure(tools: &Path, say: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let program = tools.join("steamcmd.exe");
    if program.is_file() {
        return Ok(program);
    }
    say("Downloading SteamCMD from Valve…");
    let failed = |e: String| format!("SteamCMD could not be downloaded from Valve: {e}");
    let fresh = tools.with_file_name("steamcmd_new");
    let _ = fs::remove_dir_all(&fresh);
    let unpacked = fresh.join("files");
    fs::create_dir_all(&unpacked).and_then(|()| fs::create_dir_all(tools)).map_err(|e| failed(e.to_string()))?;
    let zip = fresh.join("steamcmd.zip");
    let work = || {
        let mut answer = steam::agent(Duration::from_secs(120)).get(steam::steamcmd_address()).call().map_err(|e| e.to_string())?;
        if answer.status() != 200 {
            return Err(format!("HTTP {}", answer.status().as_u16()));
        }
        let mut file = fs::File::create(&zip).map_err(|e| e.to_string())?;
        io::copy(&mut answer.body_mut().as_reader(), &mut file).map_err(|e| e.to_string())?;
        drop(file);
        archive::unpack(&zip, &unpacked)?;
        fs::rename(unpacked.join("steamcmd.exe"), &program).map_err(|e| e.to_string())
    };
    let result = work().map_err(failed);
    let _ = fs::remove_dir_all(&fresh);
    result.map(|()| program)
}

/// Finds `steamcmd.sh` in `tools`, or `steamcmd` on `PATH`, or downloads `steamcmd_linux.tar.gz` from Valve.
#[cfg(not(windows))]
fn ensure(tools: &Path, say: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let program = tools.join("steamcmd.sh");
    if program.is_file() {
        return Ok(program);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("steamcmd");
            #[cfg(unix)]
            let ok = {
                use std::os::unix::fs::PermissionsExt;
                fs::metadata(&candidate).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            };
            #[cfg(not(unix))]
            let ok = candidate.is_file();
            if ok {
                return Ok(candidate);
            }
        }
    }
    say("Downloading SteamCMD from Valve…");
    let failed = |e: String| format!("SteamCMD could not be downloaded from Valve: {e}");
    let fresh = tools.with_file_name("steamcmd_new");
    let _ = fs::remove_dir_all(&fresh);
    let unpacked = fresh.join("files");
    fs::create_dir_all(&unpacked).and_then(|()| fs::create_dir_all(tools)).map_err(|e| failed(e.to_string()))?;
    let tarball = fresh.join("steamcmd_linux.tar.gz");
    let work = || {
        let mut answer = steam::agent(Duration::from_secs(120)).get(STEAMCMD_LINUX_URL).call().map_err(|e| e.to_string())?;
        if answer.status() != 200 {
            return Err(format!("HTTP {}", answer.status().as_u16()));
        }
        let mut file = fs::File::create(&tarball).map_err(|e| e.to_string())?;
        io::copy(&mut answer.body_mut().as_reader(), &mut file).map_err(|e| e.to_string())?;
        drop(file);
        let out = Command::new("tar")
            .args(["-xzf"])
            .arg(&tarball)
            .arg("-C")
            .arg(&unpacked)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        for entry in fs::read_dir(&unpacked).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let dest = tools.join(entry.file_name());
            if dest.is_dir() {
                let _ = fs::remove_dir_all(&dest);
            } else if dest.exists() {
                let _ = fs::remove_file(&dest);
            }
            fs::rename(entry.path(), &dest).map_err(|e| e.to_string())?;
        }
        if !program.is_file() {
            return Err("steamcmd.sh was not found in the downloaded archive".to_owned());
        }
        Ok(())
    };
    let result = work().map_err(failed);
    let _ = fs::remove_dir_all(&fresh);
    result.map(|()| program)
}

/// Downloads an item and returns its folder. `None` if it was stopped.
pub fn download(tools: &Path, order: &Order, stop: &Stop, say: &dyn Fn(&str)) -> Result<Option<PathBuf>, String> {
    let Order { id, app_id, user } = order;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(id) || !digits(app_id) {
        return Err("The Steam AppID in Settings has to be a number.".to_owned());
    }
    // SteamCMD would read anything that starts with + as another command
    let user = user.trim();
    if user.starts_with(['+', '-', '@']) || user.contains(char::is_whitespace) {
        return Err("The Steam username in Settings can't be used with SteamCMD.".to_owned());
    }
    let user = if user.is_empty() { "anonymous" } else { user };
    if stop.stopped() {
        return Ok(None);
    }
    let program = ensure(tools, say)?;
    say("Starting SteamCMD…");
    let folder = item_folder(tools, app_id, id);
    let mut command = Command::new(program);
    command
        .args(["+@sSteamCmdForcePlatformType", "windows", "+login", user, "+workshop_download_item", app_id, id, "validate", "+quit"])
        .current_dir(tools)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    command.process_group(0);
    let mut process = {
        let mut state = stop.state();
        if state.0 {
            return Ok(None);
        }
        let process = command.spawn().map_err(|e| format!("SteamCMD could not start: {e}"))?;
        state.1 = Some(process.id());
        process
    };
    let mut output = process.stdout.take().expect("it is piped");
    let (mut all, mut line, mut chunk) = (String::new(), Vec::new(), [0u8; 4096]);
    let mut wants_person = false;
    // In pieces rather than lines, because a question for a password doesn't end its line
    while let Ok(count @ 1..) = output.read(&mut chunk) {
        for &byte in &chunk[..count] {
            if !matches!(byte, b'\n' | b'\r') {
                line.push(byte);
                continue;
            }
            let text = String::from_utf8_lossy(&std::mem::take(&mut line)).trim().to_owned();
            if text.is_empty() {
                continue;
            }
            wants_person |= is_question(&text);
            if let Some(shown) = progress(&text) {
                say(&shown);
            }
            all.push_str(&text);
            all.push('\n');
        }
        wants_person |= is_question(&String::from_utf8_lossy(&line));
        if wants_person {
            let process = stop.state().1.take();
            if let Some(process) = process {
                kill_process(process);
            }
            break;
        }
    }
    stop.state().1 = None;
    let _ = process.wait();
    all.push_str(&String::from_utf8_lossy(&line));
    if stop.stopped() {
        return Ok(None);
    }
    if wants_person {
        return Err(format!(
            "SteamCMD asked for the password or a Steam Guard code of '{user}', which can't be given here. \
             Subscribe to the mod under Browse Online instead."
        ));
    }
    outcome(&all, user, id, is_described(&folder)).map(|()| Some(folder))
}

fn is_question(text: &str) -> bool {
    let text = text.to_lowercase();
    ["password:", "steam guard", "two-factor code", "entering interactive mode"].iter().any(|q| text.contains(q))
}

/// A line of SteamCMD's output that says how far it is.
fn progress(line: &str) -> Option<String> {
    let low = line.to_lowercase();
    ["downloading", "verifying", "connecting", "logging in", "success"].iter().any(|w| low.contains(w)).then(|| {
        // "[ 12%] Downloading update (1,234 of 5,678 KB)..."
        line.trim_start_matches(['[', ' ', '-']).replacen("%] ", "%  ", 1).replacen("---] ", "", 1)
    })
}

/// Whether the item arrived, from what SteamCMD said. A folder from an earlier download is no proof.
fn outcome(output: &str, user: &str, id: &str, described: bool) -> Result<(), String> {
    if output.contains("ERROR!") {
        let why = output.lines().rev().find(|l| l.contains("ERROR!")).unwrap_or("").trim();
        return Err(if user == "anonymous" && why.contains("Download item") {
            format!(
                "SteamCMD could not download item {id} without an account. This game's mods need a signed-in Steam account: \
                 subscribe under Browse Online instead."
            )
        } else {
            format!("SteamCMD could not download item {id}: {}", why.trim_start_matches("ERROR!").trim())
        });
    }
    if described {
        return Ok(());
    }
    let mut last: Vec<&str> = output.lines().rev().filter(|l| !l.trim().is_empty()).take(4).collect();
    last.reverse();
    Err(format!("SteamCMD ended without downloading a mod. It said: {}", if last.is_empty() { "nothing".to_owned() } else { last.join(" / ") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_decides_what_happened() {
        let failed = "Connecting anonymously to Steam Public...OK\nERROR! Download item 123456 failed (Failure).";
        assert!(outcome(failed, "anonymous", "123456", true).unwrap_err().contains("Browse Online"));
        assert!(outcome(failed, "someone", "123456", true).unwrap_err().contains("failed (Failure)"));
        assert!(outcome("Success. Downloaded item 123456", "anonymous", "123456", true).is_ok());
        assert!(outcome("Loading Steam API...OK", "anonymous", "123456", false).unwrap_err().contains("Loading Steam API"));
        assert_eq!(progress("[ 12%] Downloading update (1 of 2 KB)...").as_deref(), Some("12%  Downloading update (1 of 2 KB)..."));
        assert!(is_question("password:") && !is_question("Loading Steam API...OK"));
    }
}
