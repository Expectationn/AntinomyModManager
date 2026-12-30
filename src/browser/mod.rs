//! The browser, run as a separate process (`AntinomyModManager --web <address>`) that stays open while the
//! app uses LoversLab, MEGA or one of the other mod websites.
//!
//! Everything from LoversLab comes through this real browser engine (WebView2 on Windows, WebKitGTK 4.1 on
//! Linux), in the session the person signed in to. If the site wants to check the browser, its window is
//! shown and the person completes the check.
//!
//! Commands arrive on stdin and results go to stdout, one JSON object per line. Cookie values never
//! leave this process: the session lives only in the browser profile folder.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::window::Window;
use wry::WebView;

/// Cookies Invision Community sets for a signed-in member.
pub(super) const MEMBER_COOKIES: [&str; 4] = [
    "ips4_member_id",
    "ips4_logged_in",
    "ips4_loggedIn",
    "ips4_pass_hash",
];
/// A hidden page that takes longer than this is shown, in case the site is waiting for the person.
pub(super) const SHOW_AFTER: Duration = Duration::from_secs(20);
pub(super) const GIVE_UP_AFTER: Duration = Duration::from_secs(90);
/// A direct download also ends the page load, so wait this long before treating it as a page.
pub(super) const DOWNLOAD_GRACE: Duration = Duration::from_millis(1500);
/// Give up on a download after this long without new data.
pub(super) const STALLED_AFTER: Duration = Duration::from_secs(30);
pub(super) const UNREACHABLE: &str =
    "LoversLab could not be reached. Check your internet connection and try again.";
pub(super) const CRASHED: &str = "The browser stopped unexpectedly. Try again.";
/// Stops asking again after this many crashes, in case the page itself causes them.
pub(super) const MOST_CRASHES: u32 = 3;
pub(super) const SETTLE: Duration = Duration::from_millis(400);

pub(super) const LOOK_JS: &str = r##"(() => ({
    url: location.href,
    offline: location.protocol === "chrome-error:",
    ready: !window.appLeft && document.readyState !== "loading" && location.href !== "about:blank",
    challenge: !document.querySelector('li.ipsDataItem') && !!(window._cf_chl_opt || /^just a moment/i.test(document.title || "")
        || document.querySelector('#challenge-form, #challenge-stage, script[src*="/cdn-cgi/challenge-platform/h/"]')),
    user: !!document.querySelector('#elUserLink'),
    login: !!document.querySelector('input[type=password]'),
}))()"##;

/// `old` when this is still the page from before: going to a file leaves it in place. `offline` when it
/// is the browser's own page about an error.
pub(super) const READ_JS: &str = r#"(() => ({
    old: !!window.appLeft,
    offline: location.protocol === "chrome-error:",
    url: location.href,
    html: document.documentElement.outerHTML,
}))()"#;
pub(super) const LEAVE_JS: &str = "window.appLeft = true;";

/// Stops the page that is only there to give requests the right origin.
pub(super) const QUIET_JS: &str = "window.stop(); document.documentElement.innerHTML = '';";

/// Requests a page from inside the site, as the site's own scripts do.
pub(super) const FETCH_JS: &str = r##"(async (id, token, url) => {
    const say = m => window.ipc.postMessage(JSON.stringify({ id, token, ...m }));
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(), 30000);
    try {
        const r = await fetch(url, { credentials: "same-origin", signal: stop.signal });
        const type = r.headers.get("content-type") || "", disposition = r.headers.get("content-disposition") || "";
        if (r.ok && (/attachment/i.test(disposition) || !/text\/html/i.test(type))) {
            say({ status: r.status, url: r.url, file: true, disposition });
            return stop.abort();
        }
        const html = await r.text();
        const challenge = r.headers.get("cf-mitigated") === "challenge" || (!r.ok && html.includes("_cf_chl_opt"));
        say({ status: r.status, url: r.url, challenge, html: challenge ? "" : html });
    } catch (e) {
        say({ failed: String(e) });
    } finally {
        clearTimeout(timer);
    }
})"##;

pub struct Args {
    /// The mod list. Requests are made from this page's site.
    pub page_url: String,
    pub login_url: String,
    pub profile_dir: PathBuf,
}

/// The `id` of one of `sites::SITES`.
pub(super) type SiteId = &'static str;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Role {
    /// Pages, pictures and signing in.
    Pages,
    /// Goes to a file's address to start its download.
    Files,
    /// MEGA's own website, for folders and links that need it.
    Mega,
    /// Another mod website, where the person browses and downloads by hand.
    Site(SiteId),
}

impl Role {
    /// Downloads there are started by the person, not asked for by the app.
    pub(super) fn by_hand(self) -> bool {
        matches!(self, Self::Mega | Self::Site(_))
    }
}

pub(super) struct Pane {
    pub(super) window: Window,
    pub(super) view: WebView,
    pub(super) shown: bool,
}

impl Pane {
    /// Brings the window up for the person, saying why in its title.
    pub(super) fn show(&mut self, title: &str) -> bool {
        self.window.set_title(title);
        if self.shown {
            return false;
        }
        self.shown = true;
        // Tests must not disturb whoever uses the PC
        if !cfg!(feature = "headless") {
            self.window.set_visible(true);
            self.window.set_focus();
        }
        true
    }

    pub(super) fn hide(&mut self) {
        self.shown = false;
        self.window.set_visible(false);
    }
}

/// A mod website that is open in the app. It stays as it was while the person uses other tabs.
pub(super) struct ModTab {
    pub(super) pane: Pane,
    /// The last page shown there, to come back to after a crash.
    pub(super) page: String,
    /// Whether that page is there, so downloads can be started from it.
    pub(super) ready: bool,
    /// Whether there is anything to see yet.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) started: bool,
    pub(super) loading: bool,
    /// Switched off in Settings. Goes away once its downloads are done.
    pub(super) off: bool,
}

/// Where the Pages window is.
pub(super) enum Stage {
    Empty,
    /// Going to the mod list, so requests can be made from that site.
    Opening(Instant),
    Ready,
    /// The person is signing in. Holds the member cookies from before, to notice new ones.
    SigningIn(Option<Vec<String>>),
}

pub(super) struct Request {
    pub(super) id: i64,
    pub(super) url: String,
    /// Set for a picture: where to save it.
    pub(super) save_to: Option<PathBuf>,
    /// Once checked by the site after a request, it may be asked only one more time.
    pub(super) checked: bool,
    /// Per-request random token required in IPC replies.
    pub(super) nonce: String,
}

/// A download from a mod website that a crash ended, to be started again.
pub(super) struct Again {
    pub(super) id: i64,
    pub(super) site: SiteId,
    pub(super) address: String,
    pub(super) folder: PathBuf,
    pub(super) asked: Option<Instant>,
}

pub(super) struct Starting {
    pub(super) id: i64,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) url: String,
    pub(super) folder: PathBuf,
    pub(super) cancelled: bool,
    pub(super) since: Instant,
    pub(super) page_since: Option<Instant>,
    pub(super) looking: Option<Instant>,
}

pub(super) fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

pub(super) fn reply(id: i64, mut with: Value) {
    with["event"] = json!("reply");
    with["id"] = json!(id);
    emit(with);
}

pub(super) fn failed(id: i64, text: &str) {
    emit(json!({ "event": "failed", "id": id, "text": text }));
}

/// Tells the app that a window needs the person, or (empty) that it no longer does.
pub(super) fn attention(text: &str) {
    emit(json!({ "event": "attention", "text": text }));
}

/// "https://host/path" -> "https://host"
pub fn origin(url: &str) -> &str {
    let start = url.find("://").map_or(0, |i| i + 3);
    &url[..url[start..].find(['/', '?', '#']).map_or(url.len(), |i| start + i)]
}

/// Only web pages (and blank/blob pages used by the browser) may be navigated to.
pub fn allowed_url(url: &str) -> bool {
    url.eq_ignore_ascii_case("about:blank")
        || ["http://", "https://", "blob:"].iter().any(|prefix| {
            url.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
}

/// Unpredictable per-request token so third-party page scripts cannot forge IPC replies.
pub(super) fn new_nonce() -> String {
    let mut bytes = [0u8; 16];
    let ok = fill_os_random(&mut bytes);
    if !ok {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let v = RandomState::new().build_hasher().finish().to_ne_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(windows)]
fn fill_os_random(bytes: &mut [u8]) -> bool {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    unsafe { BCryptGenRandom(None, bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().is_ok()
}

#[cfg(unix)]
fn fill_os_random(bytes: &mut [u8]) -> bool {
    use std::io::Read;
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(bytes)).is_ok()
}

#[cfg(not(any(windows, unix)))]
fn fill_os_random(_bytes: &mut [u8]) -> bool {
    false
}

pub(super) fn member_cookies(cookies: &[(String, String)]) -> Vec<String> {
    let member = cookies
        .iter()
        .filter(|(name, value)| MEMBER_COOKIES.contains(&name.as_str()) && !matches!(value.as_str(), "" | "0"));
    let mut found: Vec<String> = member.map(|(name, value)| format!("{name}={value}")).collect();
    found.sort();
    found
}

/// Ends this process even if it is stuck, once it had the time to close by itself.
pub(super) fn end_soon() {
    std::thread::sleep(Duration::from_secs(4));
    std::process::exit(0);
}

/// Gives a finished file the name it was meant to have. A reconnected one gets another.
pub(super) fn keep_name(saved: &Path, wanted: &Path) -> Option<PathBuf> {
    if !saved.is_file() {
        return None;
    }
    if saved != wanted && fs::rename(saved, wanted).is_ok() {
        return Some(wanted.to_path_buf());
    }
    Some(saved.to_path_buf())
}

/// Writes a file in one step, so another program never sees half of it.
pub(super) fn save(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = file.with_extension("part");
    fs::write(&part, bytes)?;
    fs::rename(&part, file)
}

/// Strips directory traversal, path separators, and control characters from a server-suggested filename.
#[cfg_attr(windows, allow(dead_code))]
pub(super) fn sanitize_download_name(suggested: &str) -> String {
    let tail = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = tail.chars().filter(|&c| c != '\0' && !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "mod_archive".into()
    } else {
        trimmed.to_owned()
    }
}

/// Decodes standard RFC 4648 base64 (ignoring ASCII whitespace).
#[cfg_attr(windows, allow(dead_code))]
pub(super) fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for (idx, chunk) in clean.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == clean.len();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c = val(chunk[2])?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            break;
        }
        let d = val(chunk[3])?;
        out.push((c << 6) | d);
    }
    Some(out)
}

pub fn run(args: Args) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::run(args)
    }
    #[cfg(target_os = "linux")]
    {
        linux::run(args)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = args;
        Err("The built-in browser is not supported on this platform.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_stops_at_path_query_or_end() {
        assert_eq!(origin("https://www.loverslab.com/files/?a=1"), "https://www.loverslab.com");
        assert_eq!(origin("http://127.0.0.1:8080?x"), "http://127.0.0.1:8080");
        assert_eq!(origin("https://example.com"), "https://example.com");
    }

    #[test]
    fn navigation_allows_only_web_blank_and_blob_urls() {
        assert!(allowed_url("https://mods.paradoxplaza.com/mods/1/Any"));
        assert!(allowed_url("HTTP://127.0.0.1:8080/page"));
        assert!(allowed_url("about:blank"));
        assert!(allowed_url("ABOUT:BLANK"));
        assert!(allowed_url("blob:https://mega.nz/1234"));
        for blocked in [
            "file:///C:/Windows/win.ini",
            "ms-msdt:/id",
            "search-ms:query=test",
            "nxm://skyrim/mods/1",
            "javascript:alert(1)",
            "data:text/html,hi",
            "about:settings",
            "http:relative",
        ] {
            assert!(!allowed_url(blocked), "should block {blocked}");
        }
    }

    #[test]
    fn ipc_nonces_are_hex_and_unique() {
        let a = new_nonce();
        let b = new_nonce();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn sanitize_download_name_strips_traversal_and_separators() {
        assert_eq!(sanitize_download_name("cool_mod.zip"), "cool_mod.zip");
        assert_eq!(sanitize_download_name("../../evil/mod.7z"), "mod.7z");
        assert_eq!(sanitize_download_name("C:\\temp\\pack.rar"), "pack.rar");
        assert_eq!(sanitize_download_name(".."), "mod_archive");
        assert_eq!(sanitize_download_name(""), "mod_archive");
        assert_eq!(sanitize_download_name("bad\0name.zip"), "badname.zip");
    }

    #[test]
    fn decode_base64_decodes_valid_and_rejects_invalid() {
        assert_eq!(decode_base64("SGVsbG8=").as_deref(), Some(&b"Hello"[..]));
        assert_eq!(decode_base64("SGVsbG8h\n").as_deref(), Some(&b"Hello!"[..]));
        assert_eq!(decode_base64("YQ==").as_deref(), Some(&b"a"[..]));
        assert_eq!(decode_base64(""), None);
        assert_eq!(decode_base64("abc"), None);
        assert_eq!(decode_base64("!!!!"), None);
        assert_eq!(decode_base64("YQ==YQ=="), None);
    }

    #[test]
    fn member_cookies_filters_and_sorts() {
        let cookies = vec![
            ("session".into(), "xyz".into()),
            ("ips4_pass_hash".into(), "abc".into()),
            ("ips4_member_id".into(), "42".into()),
            ("ips4_logged_in".into(), "0".into()),
        ];
        assert_eq!(member_cookies(&cookies), vec!["ips4_member_id=42", "ips4_pass_hash=abc"]);
    }
}
