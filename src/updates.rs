//! New versions of the app, from its releases on GitHub.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

use crate::steam;

const UNREACHABLE: &str = "GitHub could not be reached. Check your internet connection and try again.";
const LARGEST_SETUP: u64 = 300 * 1024 * 1024;

pub type Version = [u64; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Its page on GitHub, which says what is new.
    pub page: String,
    setup: String,
    size: u64,
    sha256: String,
}

impl Release {
    pub fn name(&self) -> String {
        name(self.version)
    }
}

fn name(v: Version) -> String {
    v.map(|n| n.to_string()).join(".")
}

/// Reads "1.2.3" or "v1.2.3".
pub fn version(text: &str) -> Option<Version> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.').map(|n| n.parse().ok());
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// Points at a made-up GitHub on this PC in tests.
fn address() -> String {
    std::env::var("ANTINOMY_TRIAL_UPDATES")
        .unwrap_or_else(|_| "https://api.github.com/repos/Expectationn/AntinomyModManager/releases/latest".to_owned())
}

/// The newest release if it is newer than `current`.
pub fn check(current: &str) -> Result<Option<Release>, String> {
    let agent = steam::agent(Duration::from_secs(20));
    let mut answer =
        agent.get(address()).header("Accept", "application/vnd.github+json").call().map_err(|_| UNREACHABLE.to_owned())?;
    match answer.status().as_u16() {
        200 => {}
        // Nothing is published yet
        404 => return Ok(None),
        403 | 429 => return Err("GitHub is answering too many requests right now. Try again in an hour.".to_owned()),
        code => return Err(format!("GitHub answered with an error (HTTP {code}). Try again later.")),
    }
    let text = answer.body_mut().read_to_string().map_err(|_| UNREACHABLE.to_owned())?;
    newer(&text, current)
}

fn newer(text: &str, current: &str) -> Result<Option<Release>, String> {
    let unclear = || "GitHub's answer could not be read. Try again later.".to_owned();
    let all: Value = serde_json::from_str(text).map_err(|_| unclear())?;
    let found = all["tag_name"].as_str().and_then(version).ok_or_else(unclear)?;
    if version(current).is_none_or(|current| found <= current) {
        return Ok(None);
    }
    let name = name(found);
    let file = format!("AntinomyModManager-Setup-{name}.exe");
    let asset = all["assets"].as_array().into_iter().flatten().find(|a| a["name"] == file.as_str());
    let asset = asset.ok_or_else(|| format!("Version {name} is out, but its setup program isn't there yet. Try again later."))?;
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:"));
    Ok(Some(Release {
        version: found,
        page: all["html_url"].as_str().unwrap_or_default().to_owned(),
        setup: asset["browser_download_url"].as_str().ok_or_else(unclear)?.to_owned(),
        size: asset["size"].as_u64().filter(|s| (1..=LARGEST_SETUP).contains(s)).ok_or_else(unclear)?,
        // Without it nobody could tell whether the download is whole
        sha256: sha256.ok_or_else(unclear)?.to_lowercase(),
    }))
}

/// Where setup programs are kept until they have run.
pub fn folder(app_data: &Path) -> PathBuf {
    app_data.join("updates")
}

/// Downloads the setup program and checks that it is the published one. `None` if `go_on`, which is told
/// how far it is from 0 to 1, says to stop.
pub fn download(release: &Release, app_data: &Path, go_on: &dyn Fn(f32) -> bool) -> Result<Option<PathBuf>, String> {
    let mut answer = steam::agent(Duration::from_secs(3600)).get(&release.setup).call().map_err(|_| UNREACHABLE.to_owned())?;
    if answer.status() != 200 {
        return Err(format!("GitHub answered with an error (HTTP {}). Try again later.", answer.status().as_u16()));
    }
    let mut body = answer.body_mut().as_reader().take(release.size + 1);
    let (mut data, mut chunk) = (Vec::with_capacity(release.size as usize), vec![0u8; 64 * 1024]);
    loop {
        if !go_on((data.len() as f32 / release.size as f32).min(1.0)) {
            return Ok(None);
        }
        match body.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => data.extend_from_slice(&chunk[..count]),
            Err(_) => return Err("The download was interrupted. Check your internet connection and try again.".to_owned()),
        }
    }
    if sha256(&data)? != release.sha256 {
        return Err("The downloaded file is damaged, so it was not used. Try again.".to_owned());
    }
    let folder = folder(app_data);
    let file = folder.join(format!("AntinomyModManager-Setup-{}.exe", release.name()));
    fs::create_dir_all(&folder).and_then(|()| fs::write(&file, data)).map_err(|e| format!("{} could not be saved: {e}", file.display()))?;
    Ok(Some(file))
}

fn sha256(data: &[u8]) -> Result<String, String> {
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) }.ok().map_err(|e| e.message())?;
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// Deletes setup programs that have run. The last one may still be closing.
pub fn clean(app_data: &Path) {
    let folder = folder(app_data);
    for _ in 0..20 {
        if !folder.exists() || fs::remove_dir_all(&folder).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
