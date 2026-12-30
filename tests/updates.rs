//! Finding and downloading new versions of the app, from a made-up GitHub on this PC.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use antinomy::config::Config;
use antinomy::updates::{check, clean, download, folder, version};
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
    // Only this test looks at it
    std::env::set_var("ANTINOMY_TRIAL_UPDATES", format!("{site}/latest"));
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
    let (name, digest) = ("AntinomyModManager-Setup-1.10.0.exe", format!("sha256:{SHA256}"));

    assert_eq!(check("1.0.0"), Ok(None)); // nothing published
    publish("v1.10.0", name, SETUP.len(), &digest);
    assert_eq!(check("1.10.0"), Ok(None));
    assert_eq!(check("2.0.0"), Ok(None));
    let release = check("1.9.0").unwrap().unwrap();
    assert_eq!((release.name().as_str(), release.page.as_str()), ("1.10.0", "https://github.com/x"));

    let dir = temp("update");
    assert_eq!(download(&release, &dir, &|_| false), Ok(None));
    assert!(!folder(&dir).exists());
    let file = download(&release, &dir, &|_| true).unwrap().unwrap();
    assert!(file.ends_with(format!("updates/{name}")));
    assert_eq!(fs::read_to_string(&file).unwrap(), SETUP);
    clean(&dir);
    assert!(!folder(&dir).exists());

    // Another file than the published one, and one that goes on after its end
    for (size, digest) in [(SETUP.len(), format!("sha256:{}", "0".repeat(64))), (5, digest.clone())] {
        publish("v1.10.0", name, size, &digest);
        let release = check("1.9.0").unwrap().unwrap();
        assert!(download(&release, &dir, &|_| true).unwrap_err().contains("damaged"));
        assert!(!folder(&dir).exists());
    }

    publish("v1.10.0", "source.zip", 5, &digest);
    assert!(check("1.9.0").unwrap_err().contains("isn't there yet"));
    publish("v1.10.0", name, SETUP.len(), "");
    assert!(check("1.9.0").is_err());
    publish("newest", name, SETUP.len(), &digest);
    assert!(check("1.9.0").is_err());
    *latest.lock().unwrap() = (403, String::new());
    assert!(check("1.9.0").unwrap_err().contains("too many"));
    fs::remove_dir_all(dir).unwrap();
}
