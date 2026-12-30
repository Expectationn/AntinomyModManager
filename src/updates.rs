//! New versions of the app, from its releases on GitHub.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::steam;

const AGENT: &str = concat!("AntinomyModManager/", env!("CARGO_PKG_VERSION"));
const UNREACHABLE: &str = "GitHub could not be reached. Check your internet connection and try again.";
const LARGEST_SETUP: u64 = 300 * 1024 * 1024;
const GITHUB_API: &str = "https://api.github.com/repos/Expectationn/AntinomyModManager/releases/latest";
const GITHUB_REPO: &str = "https://github.com/Expectationn/AntinomyModManager/";
const GITHUB_DOWNLOAD: &str = "https://github.com/Expectationn/AntinomyModManager/releases/download/";
const GITHUB_LATEST_PAGE: &str = "https://github.com/Expectationn/AntinomyModManager/releases/latest";

pub type Version = [u64; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Its page on GitHub, which says what is new.
    pub page: String,
    asset_name: String,
    setup: String,
    size: u64,
    sha256: String,
    https_only: bool,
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

fn agent(timeout: Duration, https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(steam::tls())
        .https_only(https_only)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(AGENT)
        .build()
        .into()
}

/// Points at a made-up GitHub on this PC in tests and headless builds.
fn trial_address() -> Option<String> {
    #[cfg(any(test, feature = "headless"))]
    {
        std::env::var("ANTINOMY_TRIAL_UPDATES").ok().filter(|s| !s.is_empty())
    }
    #[cfg(not(any(test, feature = "headless")))]
    {
        None
    }
}

/// The newest release if it is newer than `current`.
pub fn check(current: &str) -> Result<Option<Release>, String> {
    match trial_address() {
        Some(url) => check_at(&url, current, false),
        None => check_at(GITHUB_API, current, true),
    }
}

/// Checks a local loopback mock server in integration tests.
#[doc(hidden)]
pub fn check_trial(endpoint: &str, current: &str) -> Result<Option<Release>, String> {
    if !endpoint.starts_with("http://127.0.0.1:") {
        return Err(UNREACHABLE.to_owned());
    }
    check_at(endpoint, current, false)
}

fn check_at(endpoint: &str, current: &str, strict: bool) -> Result<Option<Release>, String> {
    let mut answer = agent(Duration::from_secs(20), strict)
        .get(endpoint)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|_| UNREACHABLE.to_owned())?;
    match answer.status().as_u16() {
        200 => {}
        // Nothing is published yet
        404 => return Ok(None),
        403 | 429 => return Err("GitHub is answering too many requests right now. Try again in an hour.".to_owned()),
        code => return Err(format!("GitHub answered with an error (HTTP {code}). Try again later.")),
    }
    let text = answer.body_mut().read_to_string().map_err(|_| UNREACHABLE.to_owned())?;
    newer(&text, current, strict)
}

/// Parses a GitHub release JSON response using strict GitHub URL validation.
pub fn parse_release(text: &str, current: &str) -> Result<Option<Release>, String> {
    newer(text, current, true)
}

fn newer(text: &str, current: &str, strict: bool) -> Result<Option<Release>, String> {
    let unclear = || "GitHub's answer could not be read. Try again later.".to_owned();
    let all: Value = serde_json::from_str(text).map_err(|_| unclear())?;
    let found = all["tag_name"].as_str().and_then(version).ok_or_else(unclear)?;
    if version(current).is_none_or(|current| found <= current) {
        return Ok(None);
    }
    let name = name(found);
    let page = all["html_url"]
        .as_str()
        .filter(|u| if strict { u.starts_with(GITHUB_REPO) } else { !u.is_empty() })
        .unwrap_or(GITHUB_LATEST_PAGE)
        .to_owned();

    #[cfg(not(target_os = "linux"))]
    let (asset_name, asset) = {
        let file = format!("AntinomyModManager-Setup-{name}.exe");
        let found_asset = all["assets"].as_array().into_iter().flatten().find(|a| a["name"] == file.as_str());
        let asset = found_asset.ok_or_else(|| format!("Version {name} is out, but its setup program isn't there yet. Try again later."))?;
        (file, asset)
    };

    #[cfg(target_os = "linux")]
    let (asset_name, asset) = {
        let candidates = [
            format!("AntinomyModManager-{name}-linux-x86_64.tar.gz"),
            format!("AntinomyModManager-{name}-x86_64.AppImage"),
        ];
        let assets = all["assets"].as_array().into_iter().flatten();
        let found_asset = candidates.iter().find_map(|file| {
            assets.clone().find(|a| a["name"] == file.as_str()).map(|a| (file.clone(), a))
        });
        found_asset.ok_or_else(|| format!("Version {name} is out, but its Linux package isn't there yet. Try again later."))?
    };

    let setup = asset["browser_download_url"]
        .as_str()
        .filter(|u| !strict || u.starts_with(GITHUB_DOWNLOAD))
        .ok_or_else(unclear)?
        .to_owned();
    let size = asset["size"].as_u64().filter(|s| (1..=LARGEST_SETUP).contains(s)).ok_or_else(unclear)?;
    let raw_digest = asset["digest"].as_str().unwrap_or("");
    let parsed_sha256 = raw_digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_lowercase);

    #[cfg(not(target_os = "linux"))]
    let sha256 = parsed_sha256.ok_or_else(unclear)?;

    // Linux opens the GitHub release page rather than self-executing, so accept a valid release
    // with .tar.gz/.AppImage even if the digest field is absent; still reject malformed digests.
    #[cfg(target_os = "linux")]
    let sha256 = if raw_digest.is_empty() {
        String::new()
    } else {
        parsed_sha256.ok_or_else(unclear)?
    };

    Ok(Some(Release {
        version: found,
        page,
        asset_name,
        setup,
        size,
        sha256,
        https_only: strict,
    }))
}

/// Where setup programs are kept until they have run.
pub fn folder(app_data: &Path) -> PathBuf {
    app_data.join("updates")
}

/// Downloads the setup program and checks that it is the published one. `None` if `go_on`, which is told
/// how far it is from 0 to 1, says to stop.
pub fn download(release: &Release, app_data: &Path, go_on: &dyn Fn(f32) -> bool) -> Result<Option<PathBuf>, String> {
    let mut answer = agent(Duration::from_secs(3600), release.https_only)
        .get(&release.setup)
        .call()
        .map_err(|_| UNREACHABLE.to_owned())?;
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
    if release.sha256.is_empty() {
        return Err("The downloaded file has no SHA-256 checksum, so it was not used. Try again.".to_owned());
    }
    if sha256(&data)? != release.sha256 {
        return Err("The downloaded file is damaged, so it was not used. Try again.".to_owned());
    }
    let folder = folder(app_data);
    let file = folder.join(&release.asset_name);
    fs::create_dir_all(&folder).and_then(|()| fs::write(&file, data)).map_err(|e| format!("{} could not be saved: {e}", file.display()))?;
    Ok(Some(file))
}

fn sha256(data: &[u8]) -> Result<String, String> {
    let hash = Sha256::digest(data);
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

fn setup_version(file_name: &str) -> Option<Version> {
    file_name
        .strip_prefix("AntinomyModManager-Setup-")
        .and_then(|s| s.strip_suffix(".exe"))
        .or_else(|| file_name.strip_prefix("AntinomyModManager-").and_then(|s| s.strip_suffix("-linux-x86_64.tar.gz")))
        .or_else(|| file_name.strip_prefix("AntinomyModManager-").and_then(|s| s.strip_suffix("-x86_64.AppImage")))
        .and_then(version)
}

/// Deletes setup programs for `current` or older (and stale `.tmp` files), preserving any newer
/// downloaded setup so a concurrent download is never wiped. The last setup may still be closing.
pub fn clean(app_data: &Path, current: &str) {
    let Some(current) = version(current) else { return };
    let folder = folder(app_data);
    for _ in 0..20 {
        let Ok(entries) = fs::read_dir(&folder) else { return };
        let mut pending = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let removable = entry.file_name().to_str().is_some_and(|n| {
                setup_version(n).is_some_and(|v| v <= current) || n.ends_with(".tmp")
            });
            if removable && fs::remove_file(&path).is_err() && path.exists() {
                pending = true;
            }
        }
        let _ = fs::remove_dir(&folder);
        if !pending {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn https_only_agent_rejects_plain_http() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let result = agent(Duration::from_secs(5), true).get(&format!("http://{addr}/latest")).call();
        assert!(result.is_err());
    }
}
