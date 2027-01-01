//! Windows WebView2 browser implementation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::BufRead;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{WindowBuilder, WindowId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2DownloadOperation, ICoreWebView2DownloadStartingEventArgs,
    ICoreWebView2WebResourceResponseReceivedEventArgs, ICoreWebView2_13, ICoreWebView2_2, ICoreWebView2_4,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
    COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::{
    take_pwstr, DownloadStartingEventHandler, GetCookiesCompletedHandler, HistoryChangedEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebResourceResponseReceivedEventHandler,
    WebResourceResponseViewGetContentCompletedHandler,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_TOP, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
};
use windows_core::{Interface, BOOL, HSTRING, PWSTR};
use wry::{PageLoadEvent, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

use crate::mega;
use crate::sites;

use super::{
    allowed_url, attention, emit, end_soon, failed, keep_name, member_cookies, new_nonce, origin, reply, save, Again,
    Args, ModTab, Pane, Request, Role, SiteId, Stage, Starting, CRASHED, DOWNLOAD_GRACE, FETCH_JS, GIVE_UP_AFTER,
    LEAVE_JS, LOOK_JS, MOST_CRASHES, QUIET_JS, READ_JS, SETTLE, SHOW_AFTER, STALLED_AFTER, UNREACHABLE,
};

/// How long after the last byte a whole file is taken as finished.
const SETTLED: Duration = Duration::from_secs(3);
/// How long a picture's bytes may take to arrive after the page says it loaded.
const PICTURE_GRACE: Duration = Duration::from_secs(2);

const PICTURE_JS: &str = r##"((id, token, url) => {
    const say = m => window.ipc.postMessage(JSON.stringify({ id, token, ...m }));
    const image = new Image();
    image.onload = () => say({ picture: true });
    image.onerror = () => say({ picture: false });
    image.src = url;
})"##;

/// For a picture the browser still had in memory, which it shows without a response to read.
const PICTURE_AGAIN_JS: &str = "(url => { fetch(url, { mode: 'no-cors', cache: 'reload' }).catch(() => {}); })";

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
    /// Interrupted by a network drop or stall, but kept alive so `Resume` can continue it.
    interrupted: bool,
    /// When `Resume` was last requested, so a stale pre-resume `INTERRUPTED` state isn't reported immediately.
    resumed_at: Option<Instant>,
    received: i64,
    since: Instant,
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

fn ask_member(view: &WebView, proxy: &EventLoopProxy<Msg>, url: &str) {
    let proxy = proxy.clone();
    ask_cookies(view, url, move |cookies| {
        let _ = proxy.send_event(Msg::Member(member_cookies(&cookies)));
    });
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
    let ask = || unsafe {
        view.webview()
            .cast::<ICoreWebView2_2>()?
            .CookieManager()?
            .GetCookies(&HSTRING::from(url), &done)
    };
    let _ = ask();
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
    let name = offered
        .file_name()
        .map_or_else(|| "mod_archive".into(), |n| n.to_string_lossy().into_owned());
    let mut downloads = downloads.borrow_mut();
    if let Some(known) = downloads.running.values_mut().find(|d| d.address == address) {
        known.earlier.push(std::mem::replace(&mut known.op, op));
        known.since = Instant::now();
        known.interrupted = false;
        known.paused = false;
        known.resumed_at = None;
        return Ok(());
    }
    let (id, url, folder) = match role {
        Role::Pages => {
            let _ = proxy.send_event(Msg::PageWasFile {
                disposition: text(|p| unsafe { op.ContentDisposition(p) }),
            });
            return unsafe { args.SetCancel(true) };
        }
        Role::Files => match downloads.starting.take() {
            Some(s) if !s.cancelled => {
                if !sites::is_archive(&name) {
                    let why = format!(
                        "'{name}' was not downloaded. Only .zip, .7z and .rar files can be installed as mods."
                    );
                    let _ = proxy.send_event(Msg::FileRejected { id: s.id, why });
                    return unsafe { args.SetCancel(true) };
                }
                if s.folder.as_os_str().is_empty() {
                    let _ = proxy.send_event(Msg::FileRejected {
                        id: s.id,
                        why: "The download folder is not set.".into(),
                    });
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
            let at = downloads
                .site_again
                .iter()
                .position(|a| a.address == address)
                .expect("just found");
            let again = downloads.site_again.remove(at).expect("just found");
            if again.folder.as_os_str().is_empty() {
                let _ = proxy.send_event(Msg::FileRejected {
                    id: again.id,
                    why: "The download folder is not set.".into(),
                });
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
    downloads.running.insert(
        id,
        Download {
            op,
            earlier: Vec::new(),
            address,
            url,
            folder,
            name,
            role,
            paused: false,
            interrupted: false,
            resumed_at: None,
            received: 0,
            since: Instant::now(),
        },
    );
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
    let ids: Vec<i64> = pictures
        .borrow()
        .iter()
        .filter(|(_, p)| p.address == address)
        .map(|(id, _)| *id)
        .collect();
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
        let mut window = WindowBuilder::new()
            .with_title("LoversLab")
            .with_inner_size(LogicalSize::new(1080.0, 780.0))
            .with_visible(false);
        if matches!(role, Role::Site(_)) && self.app_window != 0 {
            let plain = window
                .with_decorations(false)
                .with_undecorated_shadow(false)
                .with_resizable(false);
            window = plain.with_parent_window(self.app_window).with_focused(false);
        }
        let window = window.build(target).map_err(|e| e.to_string())?;
        let (on_load, on_say, on_go) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let mut builder =
            WebViewBuilder::new_with_web_context(&mut self.context).with_on_page_load_handler(move |event, _| {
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
        let view = builder
            .build(&window)
            .map_err(|e| format!("WebView2 could not start: {e}"))?;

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
        let ids = ids
            .chain(self.to_read.drain(..).map(|r| r.id))
            .chain(self.reading.take().map(|(r, _)| r.id));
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
        let known = [&self.pages, &self.files, &self.mega]
            .into_iter()
            .flatten()
            .chain(self.mod_tabs.values().map(|t| &t.pane))
            .any(|p| p.window.id() == window);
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
        let opened = if self.crashes > MOST_CRASHES {
            Err(CRASHED.to_owned())
        } else {
            self.open_pane(target, Role::Site(site))
        };
        match opened {
            Ok(pane) => {
                let _ = pane.view.load_url(&page);
                self.mod_tabs
                    .insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off });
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
            if d.interrupted {
                continue;
            }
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
        self.downloads.borrow_mut().starting = Some(Starting {
            id,
            url: url.clone(),
            folder,
            cancelled: false,
            since: Instant::now(),
            page_since: None,
            looking: None,
        });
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
        let known = self
            .downloads
            .borrow()
            .running
            .get(&id)
            .map(|d| (d.op.clone(), d.url.clone(), d.folder.clone()));
        if let Some((op, url, folder)) = known {
            if action == "resume" {
                let ok = unsafe { op.Resume() }.is_ok();
                if ok {
                    if let Some(d) = self.downloads.borrow_mut().running.get_mut(&id) {
                        d.paused = false;
                        d.interrupted = false;
                        d.resumed_at = Some(Instant::now());
                        d.since = Instant::now();
                    }
                    return;
                }
                let _ = unsafe { op.Cancel() };
                self.downloads.borrow_mut().running.remove(&id);
                if !url.is_empty() {
                    let _ = fs::remove_dir_all(&folder);
                    self.to_start.push_back((id, url, folder));
                } else {
                    failed(id, "The download could not be resumed. Try again.");
                }
                self.drop_idle();
                return;
            }
            let _ = match action {
                "pause" => unsafe { op.Pause() },
                _ => unsafe { op.Cancel() },
            };
            let mut downloads = self.downloads.borrow_mut();
            if action == "cancel" {
                downloads.running.remove(&id);
                drop(downloads);
                self.drop_idle();
            } else if let Some(d) = downloads.running.get_mut(&id) {
                d.paused = action == "pause";
                d.interrupted = false;
                d.resumed_at = None;
                d.since = Instant::now();
            }
            return;
        }
        if action == "pause" {
            self.pause_soon.insert(id);
        } else {
            self.pause_soon.remove(&id);
        }
        if action == "resume" {
            let queued = self.to_start.iter().any(|(other, ..)| *other == id)
                || self.downloads.borrow().starting.as_ref().is_some_and(|s| s.id == id);
            if !queued {
                failed(id, "The download could not be resumed. Try again.");
            }
            return;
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
        let mut resumable_failed = Vec::new();
        for (id, d) in &mut self.downloads.borrow_mut().running {
            if d.interrupted {
                continue;
            }
            let (mut done, mut total) = (0, 0);
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
            let mut can_resume = BOOL::default();
            let mut read = || unsafe {
                d.op.BytesReceived(&mut done)?;
                d.op.TotalBytesToReceive(&mut total)?;
                d.op.State(&mut state)?;
                d.op.InterruptReason(&mut reason)?;
                d.op.CanResume(&mut can_resume)
            };
            if read().is_err() {
                // Usually a crash, whose own event is on the way and starts this again
                if d.since.elapsed() < SHOW_AFTER {
                    continue;
                }
                ended.push((*id, Err("The browser lost track of this download. Try again.")));
                continue;
            }
            if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                d.resumed_at = None;
            }
            if done != d.received {
                (d.received, d.since, d.resumed_at) = (done, Instant::now(), None);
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
                    // Wait briefly right after `Resume()` so the pre-resume interrupted state can clear.
                    if d.resumed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                        continue;
                    }
                    if can_resume.as_bool() && done > 0 {
                        d.interrupted = true;
                        d.resumed_at = None;
                        resumable_failed.push((*id, "The download stopped before it finished. Try again to resume."));
                    } else {
                        ended.push((*id, Err("The download stopped before it finished. Try again.")));
                    }
                }
            } else if !d.paused && d.since.elapsed() > STALLED_AFTER {
                if done > 0 && unsafe { d.op.Pause() }.is_ok() {
                    d.interrupted = true;
                    d.paused = true;
                    d.resumed_at = None;
                    resumable_failed.push((*id, "The download stopped receiving data. Try again to resume."));
                } else {
                    let _ = unsafe { d.op.Cancel() };
                    ended.push((*id, Err("The download stopped receiving data. Try again.")));
                }
            }
        }
        for (id, why) in resumable_failed {
            emit(json!({ "event": "failed", "id": id, "text": why, "resumable": true }));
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
        self.mod_tabs.retain(|site, tab| {
            !tab.off || busy(Role::Site(site)) || downloads.site_again.iter().any(|a| a.site == *site)
        });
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
        self.mod_tabs
            .insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off: false });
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
            let numbers = command["at"]
                .as_array()
                .map(|at| [0, 1, 2, 3].map(|i| at.get(i).and_then(Value::as_i64).unwrap_or(0) as i32));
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
        pane.show(&format!(
            "MEGA: {}. Press Download there; it installs by itself",
            command["title"].as_str().unwrap_or("mod")
        ));
    }

    // ---------------------------------------------------------------- events

    fn command(&mut self, target: &EventLoopWindowTarget<Msg>, command: &Value) {
        let id = command["id"].as_i64().unwrap_or(0);
        let url = command["url"].as_str().unwrap_or("").to_owned();
        match command["do"].as_str().unwrap_or("") {
            "page" => self.waiting.push(Request { id, url, save_to: None, checked: false, nonce: String::new() }),
            "picture" => self.waiting.push(Request {
                id,
                url,
                save_to: Some(PathBuf::from(command["file"].as_str().unwrap_or(""))),
                checked: false,
                nonce: String::new(),
            }),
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
                    reply(
                        request.id,
                        if page["offline"] == true {
                            json!({ "error": UNREACHABLE })
                        } else {
                            json!({ "status": 200, "url": page["url"], "html": page["html"] })
                        },
                    );
                }
                self.send_waiting(target);
            }
            Msg::PageWasFile { disposition } => {
                if let Some((request, _)) = self.reading.take() {
                    reply(
                        request.id,
                        json!({ "status": 200, "url": request.url, "file": true, "disposition": disposition }),
                    );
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
                reply(
                    id,
                    match save(&file, &bytes) {
                        Ok(()) => json!({ "file": file }),
                        Err(e) => json!({ "error": e.to_string() }),
                    },
                );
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
                let began = self
                    .downloads
                    .borrow()
                    .running
                    .get(&id)
                    .map(|d| (d.name.clone(), d.folder.clone(), d.role));
                if let Some((name, folder, role)) = began {
                    let site = if let Role::Site(site) = role { Some(site) } else { None };
                    let page = site.and_then(|s| self.mod_tabs.get_mut(s)).and_then(|tab| {
                        tab.page = tab.pane.view.url().ok()?;
                        Some(tab.page.clone())
                    });
                    emit(json!({
                        "event": "began", "id": id, "name": name, "folder": folder, "site": site, "page": page
                    }));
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
            pictures
                .iter()
                .filter(|(_, p)| p.loaded.is_some_and(|t| t.elapsed() > PICTURE_GRACE))
                .map(|(id, _)| *id)
                .collect()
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
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => {
                browser.window_closed(window_id)
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. } | StartCause::WaitCancelled { .. })
                if Instant::now() >= next_tick =>
            {
                browser.tick(target);
                let downloading = !browser.downloads.borrow().running.is_empty();
                next_tick = Instant::now() + Duration::from_millis(if downloading { 250 } else { 500 });
            }
            _ => {}
        }
        *flow = ControlFlow::WaitUntil(next_tick);
    });
}
