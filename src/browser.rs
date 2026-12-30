//! The browser, run as a separate process (`AntinomyModManager --web <address>`) that stays open while the
//! app uses LoversLab, MEGA or one of the other mod websites.
//!
//! Everything from LoversLab comes through this real WebView2 browser, in the session the person signed
//! in to. If the site wants to check the browser, its window is shown and the person completes the check.
//!
//! The other mod websites are only shown, inside the app's own window: the person finds and downloads mods
//! there by hand.
//!
//! Commands arrive on stdin and results go to stdout, one JSON object per line. Cookie values never
//! leave this process: the session lives only in the WebView2 profile folder.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder, WindowId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2DownloadOperation, ICoreWebView2DownloadStartingEventArgs, ICoreWebView2WebResourceResponseReceivedEventArgs,
    ICoreWebView2_13, ICoreWebView2_2, ICoreWebView2_4, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
    COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::{
    take_pwstr, DownloadStartingEventHandler, GetCookiesCompletedHandler, HistoryChangedEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebResourceResponseReceivedEventHandler, WebResourceResponseViewGetContentCompletedHandler,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_TOP, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
};
use windows_core::{Interface, BOOL, HSTRING, PWSTR};
use wry::{PageLoadEvent, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

use crate::mega;
use crate::sites;

/// Cookies Invision Community sets for a signed-in member.
const MEMBER_COOKIES: [&str; 4] = ["ips4_member_id", "ips4_logged_in", "ips4_loggedIn", "ips4_pass_hash"];
/// A hidden page that takes longer than this is shown, in case the site is waiting for the person.
const SHOW_AFTER: Duration = Duration::from_secs(20);
const GIVE_UP_AFTER: Duration = Duration::from_secs(90);
/// A direct download also ends the page load, so wait this long before treating it as a page.
const DOWNLOAD_GRACE: Duration = Duration::from_millis(1500);
/// WebView2 waits forever for a server that went silent, so give up after this long without new data.
const STALLED_AFTER: Duration = Duration::from_secs(30);
const UNREACHABLE: &str = "LoversLab could not be reached. Check your internet connection and try again.";
const CRASHED: &str = "The browser stopped unexpectedly. Try again.";
/// Stops asking again after this many crashes, in case the page itself causes them.
const MOST_CRASHES: u32 = 3;
/// How long after the last byte a whole file is taken as finished.
const SETTLED: Duration = Duration::from_secs(3);
const SETTLE: Duration = Duration::from_millis(400);
/// How long a picture's bytes may take to arrive after the page says it loaded.
const PICTURE_GRACE: Duration = Duration::from_secs(2);

const LOOK_JS: &str = r##"(() => ({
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
const READ_JS: &str = r#"(() => ({
    old: !!window.appLeft,
    offline: location.protocol === "chrome-error:",
    url: location.href,
    html: document.documentElement.outerHTML,
}))()"#;
const LEAVE_JS: &str = "window.appLeft = true;";

/// Stops the page that is only there to give requests the right origin.
const QUIET_JS: &str = "window.stop(); document.documentElement.innerHTML = '';";

/// Requests a page from inside the site, as the site's own scripts do.
const FETCH_JS: &str = r##"(async (id, token, url) => {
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

const PICTURE_JS: &str = r##"((id, token, url) => {
    const say = m => window.ipc.postMessage(JSON.stringify({ id, token, ...m }));
    const image = new Image();
    image.onload = () => say({ picture: true });
    image.onerror = () => say({ picture: false });
    image.src = url;
})"##;

/// For a picture the browser still had in memory, which it shows without a response to read.
const PICTURE_AGAIN_JS: &str = "(url => { fetch(url, { mode: 'no-cors', cache: 'reload' }).catch(() => {}); })";

pub struct Args {
    /// The mod list. Requests are made from this page's site.
    pub page_url: String,
    pub login_url: String,
    pub profile_dir: PathBuf,
}

/// The `id` of one of `sites::SITES`.
type SiteId = &'static str;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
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
    fn by_hand(self) -> bool {
        matches!(self, Self::Mega | Self::Site(_))
    }
}

enum Msg {
    Command(Value),
    /// The app closed or crashed.
    AppGone,
    Loaded(Role),
    Looked(Role, Value),
    PageRead(Value),
    /// The cookies of a signed-in member.
    Member(Vec<String>),
    /// Something the injected scripts reported.
    Said(Value),
    PictureAddress { id: i64, address: String },
    PictureBytes { id: i64, bytes: Vec<u8> },
    /// The page being read turned out to be a file.
    PageWasFile { disposition: String },
    WentToMega(Role, String),
    /// Part of the browser crashed. `all` when it was the browser itself, not one page.
    Crashed { window: WindowId, role: Role, all: bool },
    Began(i64),
    /// A mod website started to show a page.
    PageStarted(SiteId),
    /// The person can go back or forward to other pages there than before.
    History(SiteId),
    /// The person clicked something on a mod website that opens in a new window.
    NewWindow(SiteId, String),
    /// The person downloaded something there that can't be a mod.
    NotAnArchive(String),
    /// A requested download was rejected before starting (wrong type or missing folder).
    FileRejected { id: i64, why: String },
}

struct Pane {
    window: Window,
    view: WebView,
    shown: bool,
}

impl Pane {
    /// Brings the window up for the person, saying why in its title.
    fn show(&mut self, title: &str) -> bool {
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

    fn hide(&mut self) {
        self.shown = false;
        self.window.set_visible(false);
    }
}

/// A mod website that is open in the app. It stays as it was while the person uses other tabs.
struct ModTab {
    pane: Pane,
    /// The last page shown there, to come back to after a crash.
    page: String,
    /// Whether that page is there, so downloads can be started from it.
    ready: bool,
    /// Whether there is anything to see yet.
    started: bool,
    loading: bool,
    /// Switched off in Settings. Goes away once its downloads are done.
    off: bool,
}

/// Where the Pages window is.
enum Stage {
    Empty,
    /// Going to the mod list, so requests can be made from that site.
    Opening(Instant),
    Ready,
    /// The person is signing in. Holds the member cookies from before, to notice new ones.
    SigningIn(Option<Vec<String>>),
}

struct Request {
    id: i64,
    url: String,
    /// Set for a picture: where to save it.
    save_to: Option<PathBuf>,
    /// Once checked by the site after a request, it may be asked only one more time.
    checked: bool,
    /// Per-request random token required in IPC replies.
    nonce: String,
}

struct Picture {
    request: Request,
    /// The address as the browser writes it, to recognise its response.
    address: String,
    loaded: Option<Instant>,
    again: bool,
}

struct Download {
    op: ICoreWebView2DownloadOperation,
    /// The ones it replaced. Letting go of them would stop the new one's updates.
    earlier: Vec<ICoreWebView2DownloadOperation>,
    address: String,
    /// What was asked for, to start over if the browser crashes. Empty for a file chosen by hand.
    url: String,
    folder: PathBuf,
    name: String,
    role: Role,
    paused: bool,
    received: i64,
    since: Instant,
}

/// A download from a mod website that a crash ended, to be started again.
struct Again {
    id: i64,
    site: SiteId,
    address: String,
    folder: PathBuf,
    asked: Option<Instant>,
}

struct Starting {
    id: i64,
    url: String,
    folder: PathBuf,
    cancelled: bool,
    since: Instant,
    page_since: Option<Instant>,
    looking: Option<Instant>,
}

/// Shared with WebView2's download events, which need an answer at once.
#[derive(Default)]
struct Downloads {
    running: HashMap<i64, Download>,
    starting: Option<Starting>,
    /// Where files chosen by hand go. Those get negative ids.
    mega_folder: PathBuf,
    site_folders: HashMap<SiteId, PathBuf>,
    by_hand: i64,
    site_again: VecDeque<Again>,
}

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn reply(id: i64, mut with: Value) {
    with["event"] = json!("reply");
    with["id"] = json!(id);
    emit(with);
}

fn failed(id: i64, text: &str) {
    emit(json!({ "event": "failed", "id": id, "text": text }));
}

/// Tells the app that a window needs the person, or (empty) that it no longer does.
fn attention(text: &str) {
    emit(json!({ "event": "attention", "text": text }));
}

/// "https://host/path" -> "https://host"
pub fn origin(url: &str) -> &str {
    let start = url.find("://").map_or(0, |i| i + 3);
    &url[..url[start..].find(['/', '?', '#']).map_or(url.len(), |i| start + i)]
}

/// Only web pages (and blank/blob pages used by the browser) may be navigated to.
fn allowed_url(url: &str) -> bool {
    url.eq_ignore_ascii_case("about:blank")
        || ["http://", "https://", "blob:"].iter().any(|prefix| {
            url.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
}

/// Unpredictable per-request token so third-party page scripts cannot forge IPC replies.
fn new_nonce() -> String {
    let mut bytes = [0u8; 16];
    if unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().is_err() {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let v = RandomState::new().build_hasher().finish().to_ne_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ask_member(view: &WebView, proxy: &EventLoopProxy<Msg>, url: &str) {
    let proxy = proxy.clone();
    ask_cookies(view, url, move |cookies| {
        let _ = proxy.send_event(Msg::Member(member_cookies(&cookies)));
    });
}

fn member_cookies(cookies: &[(String, String)]) -> Vec<String> {
    let member = cookies.iter().filter(|(name, value)| MEMBER_COOKIES.contains(&name.as_str()) && !matches!(value.as_str(), "" | "0"));
    let mut found: Vec<String> = member.map(|(name, value)| format!("{name}={value}")).collect();
    found.sort();
    found
}

/// Hands the cookies `url` would get to `then`. `wry` can only wait for them, which never ends if the
/// browser crashes meanwhile.
fn ask_cookies(view: &WebView, url: &str, then: impl FnOnce(Vec<(String, String)>) + 'static) {
    let done = GetCookiesCompletedHandler::create(Box::new(move |_, list| {
        let mut found = Vec::new();
        if let Some(list) = list {
            let mut count = 0;
            unsafe { list.Count(&mut count)? };
            for cookie in (0..count).filter_map(|i| unsafe { list.GetValueAtIndex(i) }.ok()) {
                found.push((text(|t| unsafe { cookie.Name(t) }), text(|t| unsafe { cookie.Value(t) })));
            }
        }
        then(found);
        Ok(())
    }));
    let ask = || unsafe { view.webview().cast::<ICoreWebView2_2>()?.CookieManager()?.GetCookies(&HSTRING::from(url), &done) };
    let _ = ask();
}

/// Ends this process even if it is stuck, once it had the time to close by itself.
fn end_soon() {
    std::thread::sleep(Duration::from_secs(4));
    std::process::exit(0);
}

/// Reads a text property of a WebView2 object.
fn text(read: impl FnOnce(*mut PWSTR) -> windows_core::Result<()>) -> String {
    let mut value = PWSTR::null();
    match read(&mut value) {
        Ok(()) => take_pwstr(value),
        Err(_) => String::new(),
    }
}

fn read_all(stream: &IStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut read = 0;
        let result = unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut read)) };
        if result.is_err() || read == 0 {
            return bytes;
        }
        bytes.extend_from_slice(&chunk[..read as usize]);
    }
}

/// Runs a script that returns an object, and sends it on.
fn ask(view: &WebView, proxy: &EventLoopProxy<Msg>, script: &str, then: impl Fn(Value) -> Msg + Send + 'static) {
    let proxy = proxy.clone();
    let _ = view.evaluate_script_with_callback(script, move |result| {
        let _ = proxy.send_event(then(serde_json::from_str(&result).unwrap_or(Value::Null)));
    });
}

/// A new download, or one WebView2 reconnected by itself: that arrives as a second download from the
/// same address, and carries on with the first one's id.
fn on_download(
    role: Role,
    args: &ICoreWebView2DownloadStartingEventArgs,
    downloads: &RefCell<Downloads>,
    proxy: &EventLoopProxy<Msg>,
) -> windows_core::Result<()> {
    let op = unsafe {
        args.SetHandled(true)?;
        args.DownloadOperation()?
    };
    let address = text(|p| unsafe { op.Uri(p) });
    let offered = PathBuf::from(text(|p| unsafe { args.ResultFilePath(p) }));
    let name = offered.file_name().map_or_else(|| "mod_archive".into(), |n| n.to_string_lossy().into_owned());
    let mut downloads = downloads.borrow_mut();
    if let Some(known) = downloads.running.values_mut().find(|d| d.address == address) {
        known.earlier.push(std::mem::replace(&mut known.op, op));
        known.since = Instant::now();
        return Ok(());
    }
    let (id, url, folder) = match role {
        Role::Pages => {
            let _ = proxy.send_event(Msg::PageWasFile { disposition: text(|p| unsafe { op.ContentDisposition(p) }) });
            return unsafe { args.SetCancel(true) };
        }
        Role::Files => match downloads.starting.take() {
            Some(s) if !s.cancelled => {
                if !sites::is_archive(&name) {
                    let why = format!("'{name}' was not downloaded. Only .zip, .7z and .rar files can be installed as mods.");
                    let _ = proxy.send_event(Msg::FileRejected { id: s.id, why });
                    return unsafe { args.SetCancel(true) };
                }
                if s.folder.as_os_str().is_empty() {
                    let _ = proxy.send_event(Msg::FileRejected { id: s.id, why: "The download folder is not set.".into() });
                    return unsafe { args.SetCancel(true) };
                }
                (s.id, s.url, s.folder)
            }
            _ => {
                let _ = proxy.send_event(Msg::Began(0));
                return unsafe { args.SetCancel(true) };
            }
        },
        Role::Mega | Role::Site(_) if !sites::is_archive(&name) => {
            let _ = proxy.send_event(Msg::NotAnArchive(name));
            return unsafe { args.SetCancel(true) };
        }
        Role::Site(_) if downloads.site_again.iter().any(|a| a.address == address && a.asked.is_some()) => {
            let at = downloads.site_again.iter().position(|a| a.address == address).expect("just found");
            let again = downloads.site_again.remove(at).expect("just found");
            if again.folder.as_os_str().is_empty() {
                let _ = proxy.send_event(Msg::FileRejected { id: again.id, why: "The download folder is not set.".into() });
                return unsafe { args.SetCancel(true) };
            }
            (again.id, String::new(), again.folder)
        }
        Role::Mega | Role::Site(_) => {
            let base = match role {
                Role::Site(site) => downloads.site_folders.get(site).cloned().unwrap_or_default(),
                _ => downloads.mega_folder.clone(),
            };
            if base.as_os_str().is_empty() {
                return unsafe { args.SetCancel(true) };
            }
            downloads.by_hand += 1;
            (-downloads.by_hand, String::new(), base.join(downloads.by_hand.to_string()))
        }
    };
    fs::create_dir_all(&folder)?;
    unsafe { args.SetResultFilePath(&HSTRING::from(folder.join(&name).as_path()))? };
    downloads.running.insert(id, Download { op, earlier: Vec::new(), address, url, folder, name, role, paused: false, received: 0, since: Instant::now() });
    let _ = proxy.send_event(Msg::Began(id));
    Ok(())
}

fn on_response(
    args: &ICoreWebView2WebResourceResponseReceivedEventArgs,
    pictures: &RefCell<HashMap<i64, Picture>>,
    proxy: &EventLoopProxy<Msg>,
) -> windows_core::Result<()> {
    if pictures.borrow().is_empty() {
        return Ok(());
    }
    let (request, response) = unsafe { (args.Request()?, args.Response()?) };
    let address = text(|p| unsafe { request.Uri(p) });
    let mut status = 0;
    unsafe { response.StatusCode(&mut status)? };
    let ids: Vec<i64> = pictures.borrow().iter().filter(|(_, p)| p.address == address).map(|(id, _)| *id).collect();
    if ids.is_empty() || status != 200 {
        return Ok(());
    }
    let proxy = proxy.clone();
    let done = WebResourceResponseViewGetContentCompletedHandler::create(Box::new(move |result, stream| {
        if let (Ok(()), Some(stream)) = (result, stream) {
            let bytes = read_all(&stream);
            for id in ids {
                let _ = proxy.send_event(Msg::PictureBytes { id, bytes: bytes.clone() });
            }
        }
        Ok(())
    }));
    unsafe { response.GetContent(&done) }
}

struct Browser {
    page_url: String,
    login_url: String,
    /// The browser's own download folder, so nothing ever lands in the person's.
    staging: PathBuf,
    context: WebContext,
    proxy: EventLoopProxy<Msg>,
    pages: Option<Pane>,
    files: Option<Pane>,
    mega: Option<Pane>,
    mod_tabs: HashMap<SiteId, ModTab>,
    /// The mod website whose tab is open in the app, and where in the app's window it goes.
    front: Option<SiteId>,
    place: Option<[i32; 4]>,
    app_window: isize,
    stage: Stage,
    /// Requests that wait for the Pages window to be on the site.
    waiting: Vec<Request>,
    /// Page requests under way.
    asked: HashMap<i64, Request>,
    pictures: Rc<RefCell<HashMap<i64, Picture>>>,
    /// Pages to open in the window itself, because the site doesn't allow requesting them.
    to_read: VecDeque<Request>,
    reading: Option<(Request, Instant)>,
    to_start: VecDeque<(i64, String, PathBuf)>,
    /// When the last start was decided. Moving on at once can leave both downloads hanging.
    decided: Option<Instant>,
    /// Downloads to pause as soon as they start.
    pause_soon: HashSet<i64>,
    /// Since a download last finished.
    crashes: u32,
    downloads: Rc<RefCell<Downloads>>,
}

impl Browser {
    fn open_pane(&mut self, target: &EventLoopWindowTarget<Msg>, role: Role) -> Result<Pane, String> {
        let mut window = WindowBuilder::new().with_title("LoversLab").with_inner_size(LogicalSize::new(1080.0, 780.0)).with_visible(false);
        if matches!(role, Role::Site(_)) && self.app_window != 0 {
            let plain = window.with_decorations(false).with_undecorated_shadow(false).with_resizable(false);
            window = plain.with_parent_window(self.app_window).with_focused(false);
        }
        let window = window.build(target).map_err(|e| e.to_string())?;
        let (on_load, on_say, on_go) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let mut builder = WebViewBuilder::new_with_web_context(&mut self.context).with_on_page_load_handler(move |event, _| {
            let _ = match (event, role) {
                (PageLoadEvent::Finished, _) => on_load.send_event(Msg::Loaded(role)),
                (PageLoadEvent::Started, Role::Site(site)) => on_load.send_event(Msg::PageStarted(site)),
                _ => Ok(()),
            };
        });
        if role == Role::Pages {
            builder = builder.with_ipc_handler(move |message| {
                if let Ok(said) = serde_json::from_str(message.body()) {
                    let _ = on_say.send_event(Msg::Said(said));
                }
            });
        }
        if matches!(role, Role::Site(_)) {
            // Opening a tab leaves the keyboard where it is.
            builder = builder.with_focused(false);
        }
        // Links that start another program (file:, ms-msdt:, nxm:, etc.) are blocked in every role
        builder = builder.with_navigation_handler(move |url| {
            if !allowed_url(&url) {
                return false;
            }
            if matches!(role, Role::Pages | Role::Files) && mega::is_mega(&url) {
                // A download that is really on MEGA goes to the app, which fetches it from there
                let _ = on_go.send_event(Msg::WentToMega(role, url));
                return false;
            }
            true
        });
        let view = builder.build(&window).map_err(|e| format!("WebView2 could not start: {e}"))?;

        let (downloads, proxy) = (self.downloads.clone(), self.proxy.clone());
        let on_start = DownloadStartingEventHandler::create(Box::new(move |_, args| match args {
            Some(args) => on_download(role, &args, &downloads, &proxy),
            None => Ok(()),
        }));
        let (pictures, proxy) = (self.pictures.clone(), self.proxy.clone());
        let on_answer = WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| match args {
            Some(args) => on_response(&args, &pictures, &proxy),
            None => Ok(()),
        }));
        // WebView2 saves a download it reconnected here first, whatever path it is given
        fs::create_dir_all(&self.staging).map_err(|e| e.to_string())?;
        let (proxy, id) = (self.proxy.clone(), window.id());
        let on_crash = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
            if let Some(args) = args {
                unsafe { args.ProcessFailedKind(&mut kind)? };
            }
            let all = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
            if all || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                let _ = proxy.send_event(Msg::Crashed { window: id, role, all });
            }
            Ok(())
        }));
        let (proxy, history) = (self.proxy.clone(), self.proxy.clone());
        let site = if let Role::Site(site) = role { site } else { "" };
        let on_history = HistoryChangedEventHandler::create(Box::new(move |_, _| {
            let _ = history.send_event(Msg::History(site));
            Ok(())
        }));
        let on_window = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut clicked = BOOL::default();
            unsafe {
                args.SetHandled(true)?;
                args.IsUserInitiated(&mut clicked)?;
            }
            // Whatever opens by itself is an advertisement; other roles never open popups
            if let Role::Site(site) = role {
                if clicked.as_bool() {
                    let _ = proxy.send_event(Msg::NewWindow(site, text(|p| unsafe { args.Uri(p) })));
                }
            }
            Ok(())
        }));
        let attach = || unsafe {
            let webview = view.webview();
            webview.add_ProcessFailed(&on_crash, &mut 0)?;
            webview.add_NewWindowRequested(&on_window, &mut 0)?;
            let staging = HSTRING::from(self.staging.as_path());
            webview.cast::<ICoreWebView2_13>()?.Profile()?.SetDefaultDownloadFolderPath(&staging)?;
            webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&on_start, &mut 0)?;
            if role == Role::Pages {
                webview.cast::<ICoreWebView2_2>()?.add_WebResourceResponseReceived(&on_answer, &mut 0)?;
            }
            if matches!(role, Role::Site(_)) {
                webview.add_HistoryChanged(&on_history, &mut 0)?;
            }
            windows_core::Result::Ok(())
        };
        attach().map_err(|e| format!("This version of WebView2 is too old: {e}"))?;
        Ok(Pane { window, view, shown: false })
    }

    // ---------------------------------------------------------------- pages and pictures

    /// Goes to the mod list, from where requests can be made.
    fn open_site(&mut self, target: &EventLoopWindowTarget<Msg>) {
        if self.pages.is_none() {
            match self.open_pane(target, Role::Pages) {
                Ok(pane) => self.pages = Some(pane),
                Err(e) => return self.fail_requests(&e),
            }
        }
        self.stage = Stage::Opening(Instant::now());
        let view = &self.pages.as_ref().expect("just opened").view;
        let _ = view.evaluate_script(LEAVE_JS);
        let _ = view.load_url(&self.page_url);
    }

    fn fail_requests(&mut self, why: &str) {
        self.stage = Stage::Empty;
        let ids = self.waiting.drain(..).map(|r| r.id).chain(self.asked.drain().map(|(id, _)| id));
        let ids = ids.chain(self.to_read.drain(..).map(|r| r.id)).chain(self.reading.take().map(|(r, _)| r.id));
        let pictures: Vec<i64> = self.pictures.borrow_mut().drain().map(|(id, _)| id).collect();
        for id in ids.chain(pictures) {
            reply(id, json!({ "error": why }));
        }
    }

    /// Whatever the page was doing has ended, so it is asked for again later.
    fn ask_again(&mut self) {
        self.waiting.extend(self.asked.drain().map(|(_, r)| r));
        self.waiting.extend(self.reading.take().map(|(r, _)| r));
        self.waiting.extend(self.pictures.borrow_mut().drain().map(|(_, p)| p.request));
    }

    fn crashed(&mut self, target: &EventLoopWindowTarget<Msg>, window: WindowId, role: Role, all: bool) {
        // Each window reports the same crash, some after they were replaced
        let known = [&self.pages, &self.files, &self.mega].into_iter().flatten().chain(self.mod_tabs.values().map(|t| &t.pane)).any(|p| p.window.id() == window);
        if !known {
            return;
        }
        self.crashes += 1;
        attention("");
        if all {
            self.start_again();
            self.files = None;
            if self.mega.take().is_some() {
                emit(json!({ "event": "mega-closed", "text": "" }));
            }
            for site in self.mod_tabs.keys().copied().collect::<Vec<_>>() {
                self.site_crashed(target, site);
            }
        } else if role == Role::Files {
            self.not_started(CRASHED);
        } else if let Role::Site(site) = role {
            self.site_crashed(target, site);
        }
        if all || role == Role::Pages {
            self.pages = None;
            if matches!(self.stage, Stage::SigningIn(_)) {
                emit(json!({ "event": "sign-in", "ok": false, "text": CRASHED }));
            }
            self.stage = Stage::Empty;
            if self.crashes > MOST_CRASHES {
                return self.fail_requests(CRASHED);
            }
            self.ask_again();
            self.send_waiting(target);
        }
    }

    /// Opens a mod website again at the same page. Its downloads follow once that has loaded.
    fn site_crashed(&mut self, target: &EventLoopWindowTarget<Msg>, site: SiteId) {
        let Some(old) = self.mod_tabs.remove(site) else { return };
        if old.off && !self.downloads.borrow().site_again.iter().any(|a| a.site == site) {
            return;
        }
        let (page, off) = (old.page.clone(), old.off);
        drop(old);
        let opened = if self.crashes > MOST_CRASHES { Err(CRASHED.to_owned()) } else { self.open_pane(target, Role::Site(site)) };
        match opened {
            Ok(pane) => {
                let _ = pane.view.load_url(&page);
                self.mod_tabs.insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off });
                self.tell_page(site);
                self.arrange();
            }
            Err(e) => {
                self.downloads.borrow_mut().site_again.retain(|a| {
                    if a.site == site {
                        failed(a.id, CRASHED);
                    }
                    a.site != site
                });
                emit(json!({ "event": "site-closed", "site": site, "text": e }));
            }
        }
    }

    /// Starts the downloads a crash ended again, one at a time.
    fn site_again(&mut self) {
        let mut downloads = self.downloads.borrow_mut();
        let Some(first) = downloads.site_again.front_mut() else { return };
        match (first.asked, self.mod_tabs.get(first.site)) {
            (None, Some(tab)) if tab.ready => {
                first.asked = Some(Instant::now());
                let address = first.address.clone();
                drop(downloads);
                let _ = tab.pane.view.load_url(&address);
            }
            (None, Some(_)) => {}
            (Some(asked), Some(_)) if asked.elapsed() < SHOW_AFTER => {}
            _ => {
                let gone = downloads.site_again.pop_front().expect("just seen");
                failed(gone.id, CRASHED);
            }
        }
    }

    /// Puts the downloads a crash ended back in the queue. Some programs that draw over games (RivaTuner
    /// for one) load themselves into WebView2 and crash it now and then, usually on the first download.
    fn start_again(&mut self) {
        let mut downloads = self.downloads.borrow_mut();
        let (mut again, mut site_again) = (Vec::new(), Vec::new());
        if let Some(s) = downloads.starting.take().filter(|s| !s.cancelled) {
            again.push((s.id, s.url, s.folder));
        }
        for (id, d) in downloads.running.drain() {
            match d.role {
                Role::Site(site) if !d.paused && self.crashes <= MOST_CRASHES => {
                    let _ = fs::remove_dir_all(&d.folder);
                    site_again.push(Again { id, site, address: d.address, folder: d.folder, asked: None });
                }
                role if role.by_hand() || d.paused => failed(id, CRASHED),
                _ => again.push((id, d.url, d.folder)),
            }
        }
        for a in &mut downloads.site_again {
            a.asked = None;
        }
        downloads.site_again.extend(site_again);
        again.sort_by_key(|(id, ..)| *id);
        for (id, url, folder) in again.into_iter().rev() {
            if self.crashes > MOST_CRASHES {
                failed(id, CRASHED);
                continue;
            }
            // The folder is only for this download, and holds at most a part of it
            let _ = fs::remove_dir_all(&folder);
            self.to_start.push_front((id, url, folder));
        }
        self.decided = Some(Instant::now());
    }

    /// Sends what is waiting, once the window is on the site.
    fn send_waiting(&mut self, target: &EventLoopWindowTarget<Msg>) {
        if self.waiting.is_empty() && self.to_read.is_empty() {
            return;
        }
        match self.stage {
            Stage::Empty => return self.open_site(target),
            Stage::Ready if self.reading.is_none() => {}
            _ => return,
        }
        let Some(pane) = &self.pages else { return };
        for mut request in self.waiting.drain(..) {
            let (id, url) = (request.id, json!(request.url));
            request.nonce = new_nonce();
            if request.save_to.is_some() {
                let picture = Picture { request, address: String::new(), loaded: None, again: false };
                self.pictures.borrow_mut().insert(id, picture);
                ask(&pane.view, &self.proxy, &format!("new URL({url}, location.href).href"), move |address| {
                    Msg::PictureAddress { id, address: address.as_str().unwrap_or("").to_owned() }
                });
            } else {
                let token = json!(&request.nonce);
                self.asked.insert(id, request);
                let _ = pane.view.evaluate_script(&format!("{FETCH_JS}({id}, {token}, {url})"));
            }
        }
        // Going to a page ends everything the current one is doing, so that waits for the rest
        if self.asked.is_empty() && self.pictures.borrow().is_empty() {
            if let Some(request) = self.to_read.pop_front() {
                let _ = pane.view.evaluate_script(LEAVE_JS);
                let _ = pane.view.load_url(&request.url);
                self.reading = Some((request, Instant::now()));
            }
        }
    }

    fn said(&mut self, target: &EventLoopWindowTarget<Msg>, said: Value) {
        let Some(id) = said["id"].as_i64() else { return };
        let Some(token) = said["token"].as_str() else { return };
        if let Some(loaded) = said["picture"].as_bool() {
            if !self.pictures.borrow().get(&id).is_some_and(|p| p.request.nonce == token) {
                return;
            }
            if loaded {
                if let Some(p) = self.pictures.borrow_mut().get_mut(&id) {
                    p.loaded = Some(Instant::now());
                }
            } else if self.pictures.borrow_mut().remove(&id).is_some() {
                reply(id, json!({ "error": "The picture did not load." }));
            }
            return self.send_waiting(target);
        }
        if !self.asked.get(&id).is_some_and(|r| r.nonce == token) {
            return;
        }
        let Some(mut request) = self.asked.remove(&id) else { return };
        if said["challenge"] == true {
            if std::mem::replace(&mut request.checked, true) {
                reply(id, json!({ "error": "LoversLab keeps asking for a browser check. Try again later." }));
            } else {
                // Its window comes up there if the person has to do something
                self.waiting.push(request);
                if matches!(self.stage, Stage::Ready) {
                    self.stage = Stage::Empty;
                    self.ask_again();
                }
            }
        } else if said["failed"].is_string() {
            self.to_read.push_back(request);
        } else {
            let mut answer = said;
            if let Some(obj) = answer.as_object_mut() {
                obj.remove("token");
            }
            answer["picture"] = Value::Null;
            reply(id, answer);
        }
        self.send_waiting(target);
    }

    fn looked_at_page(&mut self, target: &EventLoopWindowTarget<Msg>, page: &Value) {
        let url = page["url"].as_str().unwrap_or("");
        let Some(pane) = self.pages.as_mut().filter(|_| page["ready"] == true) else { return };
        match &self.stage {
            Stage::Opening(_) if page["offline"] == true => {
                pane.hide();
                attention("");
                self.fail_requests(UNREACHABLE);
            }
            Stage::Opening(_) if page["challenge"] == true => {
                if pane.show("Complete the browser check to continue") {
                    attention("LoversLab wants to check your browser. Complete it in the window that opened.");
                }
            }
            Stage::Opening(_) if origin(url) != origin(&self.page_url) => {
                if pane.show("LoversLab sent you to another page") {
                    attention("LoversLab sent you to another page. See the window that opened.");
                }
            }
            // The sign-in page can still finish loading after the person signed in
            Stage::Opening(_) if !url.starts_with(&self.login_url) => {
                let _ = pane.view.evaluate_script(QUIET_JS);
                if pane.shown {
                    pane.hide();
                }
                attention("");
                self.stage = Stage::Ready;
                self.send_waiting(target);
            }
            Stage::SigningIn(_) if page["user"] == true => self.signed_in(target),
            _ => {}
        }
    }

    fn sign_in(&mut self, target: &EventLoopWindowTarget<Msg>) {
        if self.pages.is_none() {
            match self.open_pane(target, Role::Pages) {
                Ok(pane) => self.pages = Some(pane),
                Err(e) => return emit(json!({ "event": "sign-in", "ok": false, "text": e })),
            }
        }
        self.ask_again();
        let pane = self.pages.as_mut().expect("just opened");
        self.stage = Stage::SigningIn(None);
        ask_member(&pane.view, &self.proxy, &self.page_url);
        let _ = pane.view.evaluate_script(LEAVE_JS);
        let _ = pane.view.load_url(&self.login_url);
        pane.show("Sign in to LoversLab");
    }

    fn signed_in(&mut self, target: &EventLoopWindowTarget<Msg>) {
        emit(json!({ "event": "sign-in", "ok": true }));
        self.open_site(target);
    }

    // ---------------------------------------------------------------- downloads

    /// Downloads start one at a time, so each can be matched to its request. Then they run together.
    fn start_next(&mut self, target: &EventLoopWindowTarget<Msg>) {
        if self.downloads.borrow().starting.is_some() || self.decided.is_some_and(|t| t.elapsed() < SETTLE) {
            return;
        }
        let Some((id, url, folder)) = self.to_start.pop_front() else { return };
        if self.files.is_none() {
            match self.open_pane(target, Role::Files) {
                Ok(pane) => self.files = Some(pane),
                Err(e) => return failed(id, &e),
            }
        }
        self.downloads.borrow_mut().starting =
            Some(Starting { id, url: url.clone(), folder, cancelled: false, since: Instant::now(), page_since: None, looking: None });
        let view = &self.files.as_ref().expect("just opened").view;
        let _ = view.evaluate_script(LEAVE_JS);
        let _ = view.load_url(&url);
    }

    /// Ends the start under way, with a reason to show unless it was cancelled.
    fn not_started(&mut self, why: &str) {
        if let Some(s) = self.downloads.borrow_mut().starting.take().filter(|s| !s.cancelled) {
            failed(s.id, why);
        }
        if let Some(pane) = self.files.as_mut().filter(|p| p.shown) {
            pane.hide();
            attention("");
        }
        self.decided = Some(Instant::now());
    }

    fn looked_at_file(&mut self, page: &Value) {
        match self.downloads.borrow_mut().starting.as_mut() {
            Some(s) => s.looking = None,
            None => return,
        }
        if page["ready"] != true {
            // The page from before is still there
        } else if page["offline"] == true {
            self.not_started(UNREACHABLE);
        } else if page["challenge"] == true {
            let pane = self.files.as_mut().expect("it was looked at");
            if pane.show("Complete the browser check to download") {
                attention("LoversLab wants to check your browser. Complete it in the window that opened.");
            }
        } else if page["login"] == true && page["user"] != true {
            self.not_started("LoversLab wants you to sign in before downloading. Press Sign in, then try again.");
        } else {
            self.not_started("LoversLab showed a page instead of the file. Open the mod's page and pick a file there.");
        }
    }

    fn control(&mut self, action: &str, id: i64) {
        let known = self.downloads.borrow().running.get(&id).map(|d| d.op.clone());
        if let Some(op) = known {
            let _ = match action {
                "pause" => unsafe { op.Pause() },
                "resume" => unsafe { op.Resume() },
                _ => unsafe { op.Cancel() },
            };
            let mut downloads = self.downloads.borrow_mut();
            if action == "cancel" {
                downloads.running.remove(&id);
            } else if let Some(d) = downloads.running.get_mut(&id) {
                d.paused = action == "pause";
                d.since = Instant::now();
            }
            return;
        }
        if action == "pause" {
            self.pause_soon.insert(id);
        } else {
            self.pause_soon.remove(&id);
        }
        if action == "cancel" {
            self.downloads.borrow_mut().site_again.retain(|a| a.id != id);
            self.to_start.retain(|(other, ..)| *other != id);
            if let Some(s) = self.downloads.borrow_mut().starting.as_mut().filter(|s| s.id == id) {
                s.cancelled = true;
            }
        }
    }

    /// Reports how far each download is, and the ones that ended.
    fn check_downloads(&mut self) {
        let mut ended = Vec::new();
        for (id, d) in &mut self.downloads.borrow_mut().running {
            let (mut done, mut total) = (0, 0);
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
            let mut read = || unsafe {
                d.op.BytesReceived(&mut done)?;
                d.op.TotalBytesToReceive(&mut total)?;
                d.op.State(&mut state)?;
                d.op.InterruptReason(&mut reason)
            };
            if read().is_err() {
                // Usually a crash, whose own event is on the way and starts this again
                if d.since.elapsed() < SHOW_AFTER {
                    continue;
                }
                ended.push((*id, Err("The browser lost track of this download. Try again.")));
                continue;
            }
            if done != d.received {
                (d.received, d.since) = (done, Instant::now());
                emit(json!({ "event": "progress", "id": id, "done": done, "total": total.max(0) }));
                if let Some(pane) = self.mega.as_ref().filter(|_| d.role == Role::Mega && total > 0) {
                    pane.window.set_title(&format!("{}% of {}", done * 100 / total, d.name));
                }
            }
            // Now and then the browser never says that a download is finished. The file only gets its real
            // name once it is whole.
            let saved = d.folder.join(&d.name);
            let whole = || total > 0 && done == total && fs::metadata(&saved).is_ok_and(|f| f.len() == total as u64);
            if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS && d.since.elapsed() > SETTLED && whole() {
                ended.push((*id, Ok(saved)));
            } else if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                let saved = PathBuf::from(text(|p| unsafe { d.op.ResultFilePath(p) }));
                ended.push((*id, keep_name(&saved, &d.folder.join(&d.name)).ok_or("The downloaded file is gone. Try again.")));
            } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                if reason != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
                    ended.push((*id, Err("The download stopped before it finished. Try again.")));
                }
            } else if !d.paused && d.since.elapsed() > STALLED_AFTER {
                let _ = unsafe { d.op.Cancel() };
                ended.push((*id, Err("The download stopped receiving data. Try again.")));
            }
        }
        for (id, result) in ended {
            self.downloads.borrow_mut().running.remove(&id);
            match result {
                Ok(file) => {
                    self.crashes = 0;
                    emit(json!({ "event": "finished", "id": id, "file": file }));
                }
                Err(why) => failed(id, why),
            }
            self.drop_idle();
        }
    }

    /// Lets go of what was closed or switched off, once its downloads are done.
    fn drop_idle(&mut self) {
        let downloads = self.downloads.borrow();
        let busy = |role: Role| downloads.running.values().any(|d| d.role == role);
        if self.mega.as_ref().is_some_and(|p| !p.shown) && !busy(Role::Mega) {
            self.mega = None;
        }
        self.mod_tabs.retain(|site, tab| !tab.off || busy(Role::Site(site)) || downloads.site_again.iter().any(|a| a.site == *site));
    }

    // ---------------------------------------------------------------- mod websites, each in a tab of the app

    fn open_mod_site(&mut self, target: &EventLoopWindowTarget<Msg>, site: SiteId, command: &Value) {
        self.app_window = command["window"].as_i64().unwrap_or(0) as isize;
        // The person asked for it, so an earlier crash doesn't count
        self.crashes = 0;
        let page = command["url"].as_str().unwrap_or("about:blank").to_owned();
        let pane = match self.mod_tabs.remove(site) {
            Some(tab) => tab.pane,
            None => match self.open_pane(target, Role::Site(site)) {
                Ok(pane) => pane,
                Err(e) => return emit(json!({ "event": "site-closed", "site": site, "text": e })),
            },
        };
        self.downloads.borrow_mut().site_folders.insert(site, folder_of(command));
        let _ = pane.view.load_url(&page);
        self.mod_tabs.insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off: false });
        self.arrange();
    }

    /// Shows the site whose tab is open, where the app wants it, and hides the others.
    fn arrange(&self) {
        for (site, tab) in &self.mod_tabs {
            let place = self.place.filter(|_| tab.started && self.front == Some(*site));
            let window = HWND(tab.pane.window.hwnd() as _);
            let (at, flags) = match place {
                Some(at) if self.app_window != 0 => (at, SWP_NOACTIVATE | SWP_SHOWWINDOW),
                // Without a window of the app to be in, as in tests, it stays hidden
                Some(at) => (at, SWP_NOACTIVATE | SWP_NOMOVE),
                None => ([0; 4], SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_HIDEWINDOW),
            };
            let [x, y, width, height] = at;
            let _ = unsafe { SetWindowPos(window, Some(HWND_TOP), x, y, width, height, flags) };
            if self.app_window != 0 {
                let _ = tab.pane.view.set_visible(place.is_some());
            }
        }
    }

    /// There is no address bar, so the app shows whose page this is.
    fn tell_page(&self, site: SiteId) {
        let Some(tab) = self.mod_tabs.get(site) else { return };
        let (mut back, mut forward) = (BOOL::default(), BOOL::default());
        let webview = tab.pane.view.webview();
        let _ = unsafe { webview.CanGoBack(&mut back).and_then(|()| webview.CanGoForward(&mut forward)) };
        let url = tab.pane.view.url().unwrap_or_default();
        emit(json!({
            "event": "site-page", "site": site, "url": url, "loading": tab.loading,
            "back": back.as_bool(), "forward": forward.as_bool(),
        }));
    }

    fn site_command(&mut self, target: &EventLoopWindowTarget<Msg>, command: &Value) {
        let site = command["site"].as_str().and_then(sites::site).map(|s| s.id);
        if command["do"] == "site-show" {
            self.front = site;
            let numbers = command["at"].as_array().map(|at| [0, 1, 2, 3].map(|i| at.get(i).and_then(Value::as_i64).unwrap_or(0) as i32));
            self.place = numbers.filter(|[_, _, width, height]| *width > 0 && *height > 0);
            return self.arrange();
        }
        let Some(site) = site else { return };
        if command["do"] == "site" {
            return self.open_mod_site(target, site, command);
        }
        let Some(tab) = self.mod_tabs.get_mut(site) else { return };
        let webview = tab.pane.view.webview();
        let _ = match command["to"].as_str().unwrap_or("") {
            "back" => unsafe { webview.GoBack() },
            "forward" => unsafe { webview.GoForward() },
            "reload" => unsafe { webview.Reload() },
            // Switched off in Settings
            _ => {
                tab.off = true;
                self.arrange_off(site);
                Ok(())
            }
        };
    }

    fn arrange_off(&mut self, site: SiteId) {
        if self.front == Some(site) {
            self.front = None;
        }
        self.arrange();
        self.drop_idle();
    }

    fn open_mega(&mut self, target: &EventLoopWindowTarget<Msg>, command: &Value) {
        if self.mega.is_none() {
            match self.open_pane(target, Role::Mega) {
                Ok(pane) => self.mega = Some(pane),
                Err(e) => return emit(json!({ "event": "mega-closed", "text": e })),
            }
        }
        self.downloads.borrow_mut().mega_folder = folder_of(command);
        let pane = self.mega.as_mut().expect("just opened");
        let _ = pane.view.load_url(command["url"].as_str().unwrap_or("about:blank"));
        pane.show(&format!("MEGA: {}. Press Download there; it installs by itself", command["title"].as_str().unwrap_or("mod")));
    }

    // ---------------------------------------------------------------- events

    fn command(&mut self, target: &EventLoopWindowTarget<Msg>, command: &Value) {
        let id = command["id"].as_i64().unwrap_or(0);
        let url = command["url"].as_str().unwrap_or("").to_owned();
        match command["do"].as_str().unwrap_or("") {
            "page" => self.waiting.push(Request { id, url, save_to: None, checked: false, nonce: String::new() }),
            "picture" => self.waiting.push(Request { id, url, save_to: Some(PathBuf::from(command["file"].as_str().unwrap_or(""))), checked: false, nonce: String::new() }),
            "sign-in" => return self.sign_in(target),
            "download" => {
                self.to_start.push_back((id, url, folder_of(command)));
                return self.start_next(target);
            }
            "mega" => return self.open_mega(target, command),
            "site" | "site-show" | "site-go" => return self.site_command(target, command),
            "note" => {
                if let Some(pane) = &self.mega {
                    pane.window.set_title(command["text"].as_str().unwrap_or(""));
                }
                return;
            }
            action => return self.control(action, id),
        }
        self.send_waiting(target);
    }

    fn message(&mut self, target: &EventLoopWindowTarget<Msg>, msg: Msg) {
        match msg {
            Msg::Command(command) => self.command(target, &command),
            Msg::AppGone => {}
            Msg::Member(now) => match &mut self.stage {
                Stage::SigningIn(before @ None) => *before = Some(now),
                Stage::SigningIn(Some(before)) if !now.is_empty() && now != *before => self.signed_in(target),
                _ => {}
            },
            Msg::Loaded(Role::Pages) => {
                let Some(pane) = &self.pages else { return };
                if self.reading.is_some() {
                    ask(&pane.view, &self.proxy, READ_JS, Msg::PageRead);
                } else {
                    ask(&pane.view, &self.proxy, LOOK_JS, |page| Msg::Looked(Role::Pages, page));
                }
            }
            Msg::Loaded(Role::Files) => {
                if let Some(s) = self.downloads.borrow_mut().starting.as_mut() {
                    // Also restarts the wait when the site reloads after a browser check
                    s.page_since = Some(Instant::now());
                    s.looking = None;
                }
            }
            Msg::Loaded(Role::Mega) => {}
            Msg::Loaded(Role::Site(site)) => {
                let Some(tab) = self.mod_tabs.get_mut(site) else { return };
                (tab.ready, tab.started, tab.loading) = (true, true, false);
                if let Ok(page) = tab.pane.view.url() {
                    tab.page = page;
                }
                self.tell_page(site);
                self.arrange();
            }
            Msg::PageStarted(site) => {
                let Some(tab) = self.mod_tabs.get_mut(site) else { return };
                (tab.started, tab.loading) = (true, true);
                self.tell_page(site);
                self.arrange();
            }
            Msg::History(site) => self.tell_page(site),
            Msg::NewWindow(site, url) => {
                let Some(tab) = self.mod_tabs.get(site) else { return };
                if !allowed_url(&url) {
                    return;
                }
                if sites::same_site(&url, &tab.pane.view.url().unwrap_or_default()) {
                    let _ = tab.pane.view.load_url(&url);
                } else {
                    emit(json!({ "event": "open-link", "url": url }));
                }
            }
            Msg::NotAnArchive(name) => emit(json!({ "event": "not-an-archive", "text": name })),
            Msg::FileRejected { id, why } => {
                failed(id, &why);
                if let Some(pane) = self.files.as_mut().filter(|p| p.shown) {
                    pane.hide();
                    attention("");
                }
                self.decided = Some(Instant::now());
            }
            Msg::Looked(Role::Files, page) => self.looked_at_file(&page),
            Msg::Looked(_, page) => self.looked_at_page(target, &page),
            Msg::PageRead(page) if page["old"] == true => {}
            Msg::PageRead(page) => {
                if let Some((request, _)) = self.reading.take() {
                    if origin(page["url"].as_str().unwrap_or("")) != origin(&self.page_url) {
                        self.stage = Stage::Empty;
                    }
                    reply(request.id, if page["offline"] == true {
                        json!({ "error": UNREACHABLE })
                    } else {
                        json!({ "status": 200, "url": page["url"], "html": page["html"] })
                    });
                }
                self.send_waiting(target);
            }
            Msg::PageWasFile { disposition } => {
                if let Some((request, _)) = self.reading.take() {
                    reply(request.id, json!({ "status": 200, "url": request.url, "file": true, "disposition": disposition }));
                }
                self.send_waiting(target);
            }
            Msg::Crashed { window, role, all } => self.crashed(target, window, role, all),
            Msg::Said(said) => self.said(target, said),
            Msg::PictureAddress { id, address } => {
                let mut pictures = self.pictures.borrow_mut();
                let (Some(picture), Some(pane)) = (pictures.get_mut(&id), &self.pages) else { return };
                picture.address = address;
                let _ = pane.view.evaluate_script(&format!(
                    "{PICTURE_JS}({id}, {}, {})",
                    json!(&picture.request.nonce),
                    json!(&picture.request.url)
                ));
            }
            Msg::PictureBytes { id, bytes } => {
                let Some(picture) = self.pictures.borrow_mut().remove(&id) else { return };
                let file = picture.request.save_to.expect("pictures have a file");
                reply(id, match save(&file, &bytes) {
                    Ok(()) => json!({ "file": file }),
                    Err(e) => json!({ "error": e.to_string() }),
                });
                self.send_waiting(target);
            }
            Msg::WentToMega(Role::Files, url) => {
                let starting = self.downloads.borrow_mut().starting.take();
                if let Some(s) = starting.filter(|s| !s.cancelled) {
                    emit(json!({ "event": "mega", "id": s.id, "url": url }));
                }
                self.decided = Some(Instant::now());
            }
            Msg::WentToMega(_, url) => {
                if let Some((request, _)) = self.reading.take() {
                    reply(request.id, json!({ "status": 200, "url": url, "html": "" }));
                }
                self.send_waiting(target);
            }
            Msg::Began(id) => {
                let began = self.downloads.borrow().running.get(&id).map(|d| (d.name.clone(), d.folder.clone(), d.role));
                if let Some((name, folder, role)) = began {
                    let site = if let Role::Site(site) = role { Some(site) } else { None };
                    let page = site.and_then(|s| self.mod_tabs.get_mut(s)).and_then(|tab| {
                        tab.page = tab.pane.view.url().ok()?;
                        Some(tab.page.clone())
                    });
                    emit(json!({ "event": "began", "id": id, "name": name, "folder": folder, "site": site, "page": page }));
                }
                if let Some(pane) = self.files.as_mut().filter(|p| p.shown) {
                    pane.hide();
                    attention("");
                }
                self.decided = Some(Instant::now());
                if self.pause_soon.remove(&id) {
                    self.control("pause", id);
                }
            }
        }
    }

    fn tick(&mut self, target: &EventLoopWindowTarget<Msg>) {
        self.check_downloads();
        self.start_next(target);
        self.site_again();
        if let (Stage::Opening(_) | Stage::SigningIn(_), Some(pane)) = (&self.stage, &self.pages) {
            ask(&pane.view, &self.proxy, LOOK_JS, |page| Msg::Looked(Role::Pages, page));
        }
        match (&self.stage, &mut self.pages) {
            (Stage::Opening(since), Some(pane)) if since.elapsed() > SHOW_AFTER && !pane.shown => {
                pane.show("Still loading. Complete the page here if it asks you to");
                attention("LoversLab is slow to answer. See the window that opened.");
            }
            // Sites often sign in without a full page load, so the cookie is also checked here
            (Stage::SigningIn(_), Some(pane)) => {
                ask_member(&pane.view, &self.proxy, &self.page_url);
            }
            _ => {}
        }
        if self.reading.as_ref().is_some_and(|(_, since)| since.elapsed() > SHOW_AFTER) {
            let (request, _) = self.reading.take().expect("just checked");
            reply(request.id, json!({ "error": "LoversLab did not answer. Try again." }));
            self.send_waiting(target);
        }

        let late: Vec<i64> = {
            let pictures = self.pictures.borrow();
            pictures.iter().filter(|(_, p)| p.loaded.is_some_and(|t| t.elapsed() > PICTURE_GRACE)).map(|(id, _)| *id).collect()
        };
        for id in late {
            let mut pictures = self.pictures.borrow_mut();
            let (Some(picture), Some(pane)) = (pictures.get_mut(&id), &self.pages) else { continue };
            if !std::mem::replace(&mut picture.again, true) {
                picture.loaded = Some(Instant::now());
                let _ = pane.view.evaluate_script(&format!("{PICTURE_AGAIN_JS}({})", json!(picture.request.url)));
            } else {
                pictures.remove(&id);
                reply(id, json!({ "error": "The picture could not be read." }));
            }
        }

        let (look, silent) = match self.downloads.borrow_mut().starting.as_mut() {
            Some(s) => {
                // The answer can get lost when the page changes just then
                let look = match s.looking {
                    Some(asked) => asked.elapsed() > DOWNLOAD_GRACE,
                    None => s.page_since.is_some_and(|t| t.elapsed() > DOWNLOAD_GRACE),
                };
                if look {
                    s.looking = Some(Instant::now());
                    s.page_since = None;
                }
                (look, s.since.elapsed() > GIVE_UP_AFTER || (s.cancelled && s.since.elapsed() > SHOW_AFTER))
            }
            None => return,
        };
        let shown = self.files.as_ref().is_some_and(|p| p.shown);
        if silent && !shown {
            self.not_started("LoversLab did not answer. Try again.");
        } else if let Some(pane) = self.files.as_ref().filter(|_| look) {
            ask(&pane.view, &self.proxy, LOOK_JS, |page| Msg::Looked(Role::Files, page));
        }
    }

    fn window_closed(&mut self, window: WindowId) {
        let is = |pane: &Option<Pane>| pane.as_ref().is_some_and(|p| p.window.id() == window);
        if is(&self.pages) {
            self.pages.as_mut().expect("just checked").hide();
            attention("");
            if matches!(self.stage, Stage::SigningIn(_)) {
                emit(json!({ "event": "sign-in", "ok": false, "text": "" }));
            }
            self.fail_requests("The LoversLab window was closed before it finished.");
        } else if is(&self.files) {
            self.not_started("The LoversLab window was closed before the download started.");
        } else if is(&self.mega) {
            // Files still downloading need its page, so it only goes away once they are done
            self.mega.as_mut().expect("just checked").hide();
            self.drop_idle();
            emit(json!({ "event": "mega-closed", "text": "" }));
        }
    }
}

/// The folder a command names. WebView2 doesn't save to a path with `/` in it.
fn folder_of(command: &Value) -> PathBuf {
    PathBuf::from(command["folder"].as_str().unwrap_or("").replace('/', "\\"))
}

/// Gives a finished file the name it was meant to have. A reconnected one gets another.
fn keep_name(saved: &Path, wanted: &Path) -> Option<PathBuf> {
    if !saved.is_file() {
        return None;
    }
    if saved != wanted && fs::rename(saved, wanted).is_ok() {
        return Some(wanted.to_path_buf());
    }
    Some(saved.to_path_buf())
}

/// Writes a file in one step, so another program never sees half of it.
fn save(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = file.with_extension("part");
    fs::write(&part, bytes)?;
    fs::rename(&part, file)
}

pub fn run(args: Args) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    let commands = event_loop.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(command) = serde_json::from_str(&line) {
                let _ = commands.send_event(Msg::Command(command));
            }
        }
        let _ = commands.send_event(Msg::AppGone);
        end_soon();
    });
    let staging = std::path::absolute(args.profile_dir.with_file_name("reconnected")).map_err(|e| e.to_string())?;
    // Left from a time the app was closed in the middle of a download
    let _ = fs::remove_dir_all(&staging);
    let mut browser = Browser {
        page_url: args.page_url,
        login_url: args.login_url,
        staging,
        context: WebContext::new(Some(args.profile_dir)),
        proxy: event_loop.create_proxy(),
        pages: None,
        files: None,
        mega: None,
        mod_tabs: HashMap::new(),
        front: None,
        place: None,
        app_window: 0,
        stage: Stage::Empty,
        waiting: Vec::new(),
        asked: HashMap::new(),
        pictures: Rc::default(),
        to_read: VecDeque::new(),
        reading: None,
        to_start: VecDeque::new(),
        decided: None,
        pause_soon: HashSet::new(),
        crashes: 0,
        downloads: Rc::default(),
    };
    let mut next_tick = Instant::now();
    event_loop.run(move |event, target, flow| {
        match event {
            Event::UserEvent(Msg::AppGone) => {
                *flow = ControlFlow::Exit;
                return;
            }
            Event::UserEvent(msg) => browser.message(target, msg),
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => browser.window_closed(window_id),
            Event::NewEvents(StartCause::ResumeTimeReached { .. } | StartCause::WaitCancelled { .. }) if Instant::now() >= next_tick => {
                browser.tick(target);
                let downloading = !browser.downloads.borrow().running.is_empty();
                next_tick = Instant::now() + Duration::from_millis(if downloading { 250 } else { 500 });
            }
            _ => {}
        }
        *flow = ControlFlow::WaitUntil(next_tick);
    });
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
}
