//! Finding and downloading new versions of the app, from a made-up GitHub on this PC.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use antinomy::config::Config;
use antinomy::updates::{check_trial, clean, download, folder, parse_release, version};
use serde_json::json;

use common::temp;

#[test]
fn versions() {
    assert_eq!(version("v1.2.3"), Some([1, 2, 3]));
    assert!(version("1.10.0") > version("1.9.9"));
    for other in ["", "v", "1.2", "1.2.3.4", "1.2.3-beta", "../1.2.3"] {
        assert_eq!(version(other), None, "{other}");
    }
}

#[test]
fn checking_is_on_until_switched_off() {
    let dir = temp("update_switch");
    let mut config = Config::load(&dir);
    assert!(config.check_updates());
    config.set_check_updates(false);
    assert!(!Config::load(&dir).check_updates());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn finds_downloads_and_checks_a_release() {
    const SETUP: &str = "a made-up setup program";
    const SHA256: &str = "bf35f10e89ec1288135f8e1f43480c8bbdcd826197bdc38b3bb3c910cf8b9b3d";
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", server.local_addr().unwrap());
    let endpoint = format!("{site}/latest");
    let latest = Arc::new(Mutex::new((404, String::new())));
    let answers = latest.clone();
    std::thread::spawn(move || {
        for client in server.incoming() {
            let (mut client, mut request) = (client.unwrap(), [0u8; 4096]);
            let count = client.read(&mut request).unwrap();
            let (code, body) = if request[..count].starts_with(b"GET /latest ") { answers.lock().unwrap().clone() } else { (200, SETUP.to_owned()) };
            let _ = write!(client, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let publish = |tag: &str, name: &str, size: usize, digest: &str| {
        let asset = json!({ "name": name, "size": size, "digest": digest, "browser_download_url": format!("{site}/setup") });
        *latest.lock().unwrap() = (200, json!({ "tag_name": tag, "html_url": "https://github.com/x", "assets": [asset] }).to_string());
    };
    #[cfg(not(target_os = "linux"))]
    let name = "AntinomyModManager-Setup-1.10.0.exe";
    #[cfg(target_os = "linux")]
    let name = "AntinomyModManager-1.10.0-linux-x86_64.tar.gz";
    let digest = format!("sha256:{SHA256}");

    assert_eq!(check_trial(&endpoint, "1.0.0"), Ok(None)); // nothing published
    publish("v1.10.0", name, SETUP.len(), &digest);
    assert_eq!(check_trial(&endpoint, "1.10.0"), Ok(None));
    assert_eq!(check_trial(&endpoint, "2.0.0"), Ok(None));
    let release = check_trial(&endpoint, "1.9.0").unwrap().unwrap();
    assert_eq!((release.name().as_str(), release.page.as_str()), ("1.10.0", "https://github.com/x"));

    let dir = temp("update");
    assert_eq!(download(&release, &dir, &|_| false), Ok(None));
    assert!(!folder(&dir).exists());
    let file = download(&release, &dir, &|_| true).unwrap().unwrap();
    assert!(file.ends_with(format!("updates/{name}")));
    assert_eq!(fs::read_to_string(&file).unwrap(), SETUP);
    clean(&dir, "1.10.0");
    assert!(!folder(&dir).exists());

    // Another file than the published one, and one that goes on after its end
    for (size, digest) in [(SETUP.len(), format!("sha256:{}", "0".repeat(64))), (5, digest.clone())] {
        publish("v1.10.0", name, size, &digest);
        let release = check_trial(&endpoint, "1.9.0").unwrap().unwrap();
        assert!(download(&release, &dir, &|_| true).unwrap_err().contains("damaged"));
        assert!(!folder(&dir).exists());
    }

    publish("v1.10.0", "source.zip", 5, &digest);
    assert!(check_trial(&endpoint, "1.9.0").unwrap_err().contains("isn't there yet"));
    publish("v1.10.0", name, SETUP.len(), "");
    #[cfg(not(target_os = "linux"))]
    assert!(check_trial(&endpoint, "1.9.0").is_err());
    #[cfg(target_os = "linux")]
    {
        // Linux opens the release page rather than self-executing, so an absent digest still reports the release,
        // while `download()` refuses to save an unverified file and malformed digests are rejected.
        let no_digest = check_trial(&endpoint, "1.9.0").unwrap().unwrap();
        assert!(download(&no_digest, &dir, &|_| true).is_err());
        publish("v1.10.0", name, SETUP.len(), "sha256:nothex");
        assert!(check_trial(&endpoint, "1.9.0").is_err());
    }
    publish("newest", name, SETUP.len(), &digest);
    assert!(check_trial(&endpoint, "1.9.0").is_err());
    *latest.lock().unwrap() = (403, String::new());
    assert!(check_trial(&endpoint, "1.9.0").unwrap_err().contains("too many"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn validates_github_release_urls() {
    const FALLBACK: &str = "https://github.com/Expectationn/AntinomyModManager/releases/latest";
    #[cfg(not(target_os = "linux"))]
    const ASSET_NAME: &str = "AntinomyModManager-Setup-1.10.0.exe";
    #[cfg(target_os = "linux")]
    const ASSET_NAME: &str = "AntinomyModManager-1.10.0-linux-x86_64.tar.gz";
    #[cfg(not(target_os = "linux"))]
    const GOOD_DOWNLOAD: &str =
        "https://github.com/Expectationn/AntinomyModManager/releases/download/v1.10.0/AntinomyModManager-Setup-1.10.0.exe";
    #[cfg(target_os = "linux")]
    const GOOD_DOWNLOAD: &str =
        "https://github.com/Expectationn/AntinomyModManager/releases/download/v1.10.0/AntinomyModManager-1.10.0-linux-x86_64.tar.gz";
    const GOOD_PAGE: &str = "https://github.com/Expectationn/AntinomyModManager/releases/tag/v1.10.0";
    let digest = format!("sha256:{}", "a".repeat(64));
    let payload = |download_url: &str, html_url: Option<&str>| {
        let mut body = json!({
            "tag_name": "v1.10.0",
            "assets": [{
                "name": ASSET_NAME,
                "size": 1024,
                "digest": digest,
                "browser_download_url": download_url,
            }]
        });
        if let Some(page) = html_url {
            body["html_url"] = json!(page);
        }
        body.to_string()
    };

    let ok = parse_release(&payload(GOOD_DOWNLOAD, Some(GOOD_PAGE)), "1.9.0").unwrap().unwrap();
    assert_eq!(ok.page, GOOD_PAGE);

    #[cfg(target_os = "linux")]
    {
        let appimage = json!({
            "tag_name": "v1.10.0",
            "html_url": GOOD_PAGE,
            "assets": [{
                "name": "AntinomyModManager-1.10.0-x86_64.AppImage",
                "size": 2048,
                "browser_download_url": "https://github.com/Expectationn/AntinomyModManager/releases/download/v1.10.0/AntinomyModManager-1.10.0-x86_64.AppImage",
            }]
        })
        .to_string();
        assert_eq!(parse_release(&appimage, "1.9.0").unwrap().unwrap().page, GOOD_PAGE);
    }

    for bad_download in [
        "https://evil.example.com/AntinomyModManager-Setup-1.10.0.exe",
        "http://github.com/Expectationn/AntinomyModManager/releases/download/v1.10.0/AntinomyModManager-Setup-1.10.0.exe",
        "https://github.com/Other/AntinomyModManager/releases/download/v1.10.0/AntinomyModManager-Setup-1.10.0.exe",
        "https://github.com/Expectationn/AntinomyModManager/releases/download-evil/v1.10.0/setup.exe",
        "",
    ] {
        assert!(parse_release(&payload(bad_download, Some(GOOD_PAGE)), "1.9.0").is_err(), "{bad_download}");
    }

    for bad_page in [
        None,
        Some(""),
        Some("https://evil.example.com/phish"),
        Some("http://github.com/Expectationn/AntinomyModManager/releases/tag/v1.10.0"),
        Some("https://github.com/Other/AntinomyModManager/releases/tag/v1.10.0"),
        Some("file:///C:/Windows/System32/calc.exe"),
    ] {
        let release = parse_release(&payload(GOOD_DOWNLOAD, bad_page), "1.9.0").unwrap().unwrap();
        assert_eq!(release.page, FALLBACK, "{bad_page:?}");
    }
}

#[test]
fn clean_removes_old_installers_and_keeps_newer() {
    let dir = temp("update_clean");
    let updates = folder(&dir);
    fs::create_dir_all(&updates).unwrap();
    let older = updates.join("AntinomyModManager-Setup-1.0.0.exe");
    let current = updates.join("AntinomyModManager-Setup-1.0.1.exe");
    let newer = updates.join("AntinomyModManager-Setup-1.0.2.exe");
    let stale_tmp = updates.join("AntinomyModManager-Setup-1.0.1.exe.tmp");
    for f in [&older, &current, &newer, &stale_tmp] {
        fs::write(f, b"x").unwrap();
    }

    clean(&dir, "1.0.1");
    assert!(!older.exists());
    assert!(!current.exists());
    assert!(!stale_tmp.exists());
    assert!(newer.is_file());
    assert!(updates.is_dir());

    clean(&dir, "1.0.2");
    assert!(!newer.exists());
    assert!(!updates.exists());
    fs::remove_dir_all(dir).unwrap();
}
