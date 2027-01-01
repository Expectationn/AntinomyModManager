//! MEGA.nz links: finding them in a page, and downloading files directly from MEGA. Folders
//! need MEGA's own website.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use aes::cipher::{BlockModeDecrypt, KeyIvInit, StreamCipher, StreamCipherSeek};
use regex::Regex;
use serde_json::{json, Value};

/// MEGA's public address for file information.
const API: &str = "https://g.api.mega.co.nz/cs";
/// How long MEGA may send nothing before a download counts as broken off.
const SILENCE: Duration = Duration::from_secs(60);
const AGENT: &str = concat!("AntinomyModManager/", env!("CARGO_PKG_VERSION"));

pub fn is_mega(url: &str) -> bool {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("").to_lowercase();
    ["mega.nz", "mega.co.nz"].iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// A folder has several files, so it is opened on MEGA's website. A file inside one is too.
pub fn is_folder(url: &str) -> bool {
    let low = url.to_lowercase();
    (low.contains("/folder/") && !low.rsplit('#').next().unwrap_or("").contains("/file/")) || low.contains("#f!")
}

/// Every MEGA link in a page, without repeats.
pub fn links(html: &str) -> Vec<String> {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| {
        Regex::new(
            r"(?i)https?://(?:www\.)?mega(?:\.co)?\.nz/(?:(?:file|folder)/[A-Za-z0-9_-]+#[A-Za-z0-9_-]+(?:/(?:file|folder)/[A-Za-z0-9_-]+)?|#F?![A-Za-z0-9_-]+![A-Za-z0-9_-]+)",
        )
        .unwrap()
    });
    let mut seen = HashSet::new();
    link.find_iter(html).map(|m| m.as_str().to_owned()).filter(|u| seen.insert(u.clone())).collect()
}

/// The file's id and key from `mega.nz/file/<id>#<key>` or the older `mega.nz/#!<id>!<key>`.
fn id_and_key(url: &str) -> Option<(String, String)> {
    static NEW: OnceLock<Regex> = OnceLock::new();
    static OLD: OnceLock<Regex> = OnceLock::new();
    let new = NEW.get_or_init(|| Regex::new(r"/file/([A-Za-z0-9_-]+)#([A-Za-z0-9_-]+)").unwrap());
    let old = OLD.get_or_init(|| Regex::new(r"#!([A-Za-z0-9_-]+)!([A-Za-z0-9_-]+)").unwrap());
    new.captures(url).or_else(|| old.captures(url)).map(|c| (c[1].to_owned(), c[2].to_owned()))
}

/// Base64 with `-` and `_`, unpadded.
fn decode64(text: &str) -> Vec<u8> {
    let (mut out, mut held, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => continue,
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    aes: [u8; 16],
    nonce: [u8; 8],
}

impl Key {
    /// A file's 256-bit key holds the AES key, mixed with its second half, and the counter's start.
    fn parse(text: &str) -> Result<Self, String> {
        let raw = decode64(text);
        if raw.len() < 32 {
            return Err("The MEGA link has an incomplete key.".into());
        }
        Ok(Self { aes: std::array::from_fn(|i| raw[i] ^ raw[i + 16]), nonce: std::array::from_fn(|i| raw[i + 16]) })
    }

    /// Decrypts a piece of the file that starts at `offset`.
    fn cipher_at(&self, offset: u64) -> ctr::Ctr64BE<aes::Aes128> {
        let mut start = [0; 16];
        start[..8].copy_from_slice(&self.nonce);
        let mut cipher = ctr::Ctr64BE::<aes::Aes128>::new(&self.aes.into(), &start.into());
        cipher.seek(offset);
        cipher
    }

    /// The file's name, from its encrypted attributes.
    fn name(&self, attributes: &str) -> Option<String> {
        let mut bytes = decode64(attributes);
        bytes.resize(bytes.len().next_multiple_of(16), 0);
        let mut cipher = cbc::Decryptor::<aes::Aes128>::new(&self.aes.into(), &[0; 16].into());
        for block in bytes.chunks_exact_mut(16) {
            cipher.decrypt_block(block.try_into().expect("16 bytes"));
        }
        let text = String::from_utf8_lossy(&bytes);
        let body = text.strip_prefix("MEGA")?;
        let found: Value = serde_json::from_str(&body[..=body.rfind('}')?]).ok()?;
        found["n"].as_str().map(str::to_owned).filter(|n| !n.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub address: String,
    pub key: Key,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(crate::steam::tls())
        .timeout_connect(Some(timeout))
        .timeout_recv_response(Some(timeout))
        .user_agent(AGENT)
        .build()
        .into()
}

/// Asks MEGA for a file's name, size and temporary download address.
pub fn info(url: &str, timeout: Duration) -> Result<FileInfo, String> {
    info_from(API, url, timeout)
}

pub fn info_from(api: &str, url: &str, timeout: Duration) -> Result<FileInfo, String> {
    let (id, key) = id_and_key(url).ok_or("This is not a link to a MEGA file with its key.")?;
    let key = Key::parse(&key)?;
    // The API wants a changing number with each request
    let number = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    let body = json!([{ "a": "g", "g": 1, "p": id }]).to_string();
    let answer = agent(timeout)
        .post(format!("{api}?id={number}"))
        .header("Content-Type", "application/json")
        .send(body)
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("MEGA did not answer: {e}"))?;
    let answer: Value = serde_json::from_str(&answer).map_err(|_| "MEGA sent an unexpected answer.")?;
    let file = if answer.is_array() { &answer[0] } else { &answer };
    if let Some(code) = file.as_i64() {
        return Err(match code {
            -2 => "MEGA did not accept the link.".into(),
            -6 => "Too many requests to MEGA. Try again later.".into(),
            -9 => "The file was deleted from MEGA.".into(),
            -11 => "MEGA denied access to the file.".into(),
            -16 => "MEGA blocked or removed the file.".into(),
            -17 => "MEGA's download limit was reached. Try again later.".into(),
            -18 => "The file is not available on MEGA right now. Try again later.".into(),
            _ => format!("MEGA answered with error {code}."),
        });
    }
    let address = file["g"].as_str().filter(|a| !a.is_empty()).ok_or("MEGA did not give a download address.")?.to_owned();
    let name = file["at"].as_str().and_then(|at| key.name(at)).unwrap_or_else(|| format!("mega_{id}.zip"));
    Ok(FileInfo { name, size: file["s"].as_u64().unwrap_or(0), address, key })
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Finished,
    /// `stop` was set. The part file can be continued later.
    Stopped,
}

/// Whether an error from `info` or `download` looks like a temporary connection drop that can be
/// retried and resumed, rather than a permanent refusal, quota limit or disk error.
pub fn is_transient_error(error: &str) -> bool {
    error.starts_with("MEGA did not answer:")
        || error.starts_with("MEGA did not send the file:")
        || error.starts_with("The connection to MEGA was lost")
}

/// Downloads and decrypts into `part`, continuing where it ends. `progress` gets the bytes so far.
pub fn download(file: &FileInfo, part: &Path, stop: &AtomicBool, progress: &dyn Fn(u64)) -> Result<Outcome, String> {
    download_within(SILENCE, file, part, stop, progress)
}

pub fn download_within(
    silence: Duration,
    file: &FileInfo,
    part: &Path,
    stop: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<Outcome, String> {
    let disk = |e: io::Error| format!("Could not write the download: {e}");
    let mut done = fs::metadata(part).map_or(0, |m| m.len());
    if file.size > 0 {
        if done == file.size {
            return Ok(Outcome::Finished);
        }
        if done > file.size {
            done = 0;
        }
    }
    if stop.load(Ordering::Relaxed) {
        return Ok(Outcome::Stopped);
    }
    let mut request = agent(Duration::from_secs(30)).get(&file.address).config().timeout_recv_body(None).build();
    if done > 0 {
        request = request.header("Range", format!("bytes={done}-"));
    }
    let answer = request.call().map_err(|e| match e {
        ureq::Error::StatusCode(509) => "MEGA's download limit was reached. Try again later.".to_owned(),
        e => format!("MEGA did not send the file: {e}"),
    })?;
    if done > 0 && answer.status() != 206 {
        done = 0; // it starts over
    }
    let mut out = OpenOptions::new().create(true).write(true).truncate(done == 0).append(done > 0).open(part).map_err(disk)?;
    let mut cipher = file.key.cipher_at(done);
    // A connection can go silent without ending, and reading then waits forever. So that has a thread
    // of its own, which ends with the connection
    let mut body = answer.into_body().into_reader();
    let (sender, chunks) = sync_channel(4);
    std::thread::spawn(move || {
        let mut buffer = vec![0; 128 * 1024];
        loop {
            let read = body.read(&mut buffer).map(|n| buffer[..n].to_vec());
            let more = read.as_ref().is_ok_and(|chunk| !chunk.is_empty());
            if sender.send(read).is_err() || !more {
                return;
            }
        }
    });
    progress(done);
    let mut heard = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(Outcome::Stopped);
        }
        let mut chunk = match chunks.recv_timeout(Duration::from_millis(200)) {
            Ok(read) => read.map_err(|e| format!("The connection to MEGA was lost: {e}"))?,
            Err(RecvTimeoutError::Timeout) if heard.elapsed() < silence => continue,
            Err(_) => return Err("The connection to MEGA was lost: it stopped sending the file.".into()),
        };
        if chunk.is_empty() {
            break;
        }
        cipher.apply_keystream(&mut chunk);
        out.write_all(&chunk).map_err(disk)?;
        done += chunk.len() as u64;
        progress(done);
        heard = Instant::now();
    }
    if file.size > 0 && done != file.size {
        return Err("The connection to MEGA was lost before the file was complete.".into());
    }
    Ok(Outcome::Finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_mega_links_apart() {
        assert!(is_mega("https://mega.nz/file/a#b") && is_mega("https://www.mega.co.nz/#!a!b"));
        assert!(!is_mega("https://example.com/?to=https://mega.nz/file/a#b") && !is_mega("https://notmega.nz/"));
        assert!(is_folder("https://mega.nz/folder/a#b") && is_folder("https://mega.nz/#F!a!b"));
        assert!(!is_folder("https://mega.nz/folder/a#b/file/c") && !is_folder("https://mega.nz/file/a#b"));
        assert_eq!(id_and_key("https://mega.nz/#!ID!KEY-_"), Some(("ID".into(), "KEY-_".into())));
    }
}
