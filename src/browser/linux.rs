//! Linux WebKitGTK 4.1 browser implementation.
//!
//! All roles (`Pages`, `Files`, `Mega`, `Site(_)`) run in managed top-level `tao` windows backed by
//! `wry::WebViewBuilderExtUnix::build_gtk` so both Wayland and X11 work cleanly without foreign
//! window reparenting.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::BufRead;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::unix::WindowExtUnix;
use tao::window::{WindowBuilder, WindowId};
use webkit2gtk::gio::Cancellable;
use webkit2gtk::glib;
use webkit2gtk::glib::object::ObjectType;
use webkit2gtk::{
    CookieManagerExt, CookiePersistentStorage, Download, DownloadExt, NetworkError, PolicyError, SettingsExt,
    URIRequestExt, URIResponseExt, WebContextExt, WebProcessTerminationReason, WebViewExt, WebsiteDataManagerExt,
};
use wry::{
    NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
};

use crate::mega;
use crate::sites;

use super::{
    allowed_url, attention, decode_base64, emit, end_soon, failed, keep_name, member_cookies, new_nonce, origin, reply,
    sanitize_download_name, save, Again, Args, ModTab, Pane, Request, Role, SiteId, Stage, Starting, CRASHED,
    DOWNLOAD_GRACE, FETCH_JS, GIVE_UP_AFTER, LEAVE_JS, LOOK_JS, MOST_CRASHES, QUIET_JS, READ_JS, SETTLE, SHOW_AFTER,
    STALLED_AFTER, UNREACHABLE,
};

/// Fetches an image from inside the page session and sends its base64 bytes over IPC.
const PICTURE_FETCH_JS: &str = r##"(async (id, token, url) => {
    const say = m => window.ipc.postMessage(JSON.stringify({ id, token, ...m }));
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(), 30000);
    try {
        const r = await fetch(url, { credentials: "same-origin", signal: stop.signal });
        if (!r.ok) {
            return say({ picture: false });
        }
        const blob = await r.blob();
        const data = await new Promise((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => {
                const s = String(reader.result || "");
                const i = s.indexOf(",");
                resolve(i >= 0 ? s.slice(i + 1) : "");
            };
            reader.onerror = () => reject(new Error("read failed"));
            reader.readAsDataURL(blob);
        });
        if (!data) {
            return say({ picture: false });
        }
        say({ picture: true, data });
    } catch (_) {
        say({ picture: false });
    } finally {
        clearTimeout(timer);
    }
})"##;

enum Msg {
    Command(Value),
    /// The app closed or crashed.
    AppGone,
    Loaded(Role),
    LoadFailed(Role),
    Looked(Role, Value),
    PageRead(Value),
    /// The cookies of a signed-in member.
    Member(Vec<String>),
    /// Something the injected scripts reported.
    Said(Value),
    /// The page being read turned out to be a file.
    PageWasFile { disposition: String },
    WentToMega(Role, String),
    /// A renderer web process crashed or hit its memory limit.
    Crashed { window: WindowId, role: Role },
    Began(i64),
    DownloadProgress { id: i64, done: i64, total: i64 },
    DownloadFailed { id: i64, why: String },
    DownloadFinished { id: i64, saved: Option<PathBuf> },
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

struct ActiveDownload {
    download: Download,
    folder: PathBuf,
    name: String,
    role: Role,
    received: i64,
    since: Instant,
    failed_msg: Option<String>,
}

/// Shared with WebKitGTK's `WebContext::download-started` signals.
#[derive(Default)]
struct Downloads {
    running: HashMap<i64, ActiveDownload>,
    starting: Option<Starting>,
    /// Where files chosen by hand go. Those get negative ids.
    mega_folder: PathBuf,
    site_folders: HashMap<SiteId, PathBuf>,
    by_hand: i64,
    site_again: VecDeque<Again>,
}

fn ask_member(view: &WebView, proxy: &EventLoopProxy<Msg>, url: &str) {
    let proxy = proxy.clone();
    let wk = view.webview();
    let cm = wk
        .website_data_manager()
        .and_then(|m| m.cookie_manager())
        .or_else(|| wk.context().and_then(|c| c.cookie_manager()));
    let Some(cm) = cm else { return };
    cm.cookies(url, None::<&Cancellable>, move |res| {
        if let Ok(cookies) = res {
            let pairs: Vec<(String, String)> = cookies
                .into_iter()
                .map(|mut c| {
                    let name = c.name().map(|s| s.to_string()).unwrap_or_default();
                    let value = c.value().map(|s| s.to_string()).unwrap_or_default();
                    (name, value)
                })
                .collect();
            let _ = proxy.send_event(Msg::Member(member_cookies(&pairs)));
        }
    });
}

/// Runs a script that returns an object, and sends it on.
fn ask(view: &WebView, proxy: &EventLoopProxy<Msg>, script: &str, then: impl Fn(Value) -> Msg + Send + 'static) {
    let proxy = proxy.clone();
    let _ = view.evaluate_script_with_callback(script, move |result| {
        let _ = proxy.send_event(then(serde_json::from_str(&result).unwrap_or(Value::Null)));
    });
}

fn folder_of(command: &Value) -> PathBuf {
    PathBuf::from(command["folder"].as_str().unwrap_or(""))
}

fn site_title(site: SiteId) -> String {
    match sites::site(site) {
        Some(s) => format!("{} — Antinomy Mod Manager", s.name),
        None => "Mod Website — Antinomy Mod Manager".into(),
    }
}

fn attach_download_handler(
    wk_context: &webkit2gtk::WebContext,
    roles: Rc<RefCell<HashMap<usize, Role>>>,
    downloads: Rc<RefCell<Downloads>>,
    proxy: EventLoopProxy<Msg>,
) {
    wk_context.connect_download_started(move |_, download| {
        let role = download
            .web_view()
            .and_then(|wv| roles.borrow().get(&(wv.as_ptr() as usize)).copied());
        let Some(role) = role else {
            download.cancel();
            return;
        };

        let download_id: Rc<RefCell<Option<i64>>> = Rc::new(RefCell::new(None));

        {
            let downloads = downloads.clone();
            let proxy = proxy.clone();
            let download_id = download_id.clone();
            download.connect_decide_destination(move |download, suggested_filename| {
                let address = download
                    .request()
                    .and_then(|r| r.uri())
                    .map(|u| u.to_string())
                    .unwrap_or_default();
                let name = sanitize_download_name(suggested_filename);
                let mut downloads = downloads.borrow_mut();

                let (id, folder) = match role {
                    Role::Pages => {
                        let disposition = download
                            .response()
                            .and_then(|r| r.http_headers())
                            .and_then(|h| h.one("Content-Disposition"))
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        let _ = proxy.send_event(Msg::PageWasFile { disposition });
                        download.cancel();
                        return true;
                    }
                    Role::Files => match downloads.starting.take() {
                        Some(s) if !s.cancelled => {
                            if !sites::is_archive(&name) {
                                let why = format!(
                                    "'{name}' was not downloaded. Only .zip, .7z and .rar files can be installed as mods."
                                );
                                let _ = proxy.send_event(Msg::FileRejected { id: s.id, why });
                                download.cancel();
                                return true;
                            }
                            if s.folder.as_os_str().is_empty() {
                                let _ = proxy.send_event(Msg::FileRejected {
                                    id: s.id,
                                    why: "The download folder is not set.".into(),
                                });
                                download.cancel();
                                return true;
                            }
                            (s.id, s.folder)
                        }
                        _ => {
                            let _ = proxy.send_event(Msg::Began(0));
                            download.cancel();
                            return true;
                        }
                    },
                    Role::Mega | Role::Site(_) if !sites::is_archive(&name) => {
                        let _ = proxy.send_event(Msg::NotAnArchive(name));
                        download.cancel();
                        return true;
                    }
                    Role::Site(_)
                        if downloads
                            .site_again
                            .iter()
                            .any(|a| a.address == address && a.asked.is_some()) =>
                    {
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
                            download.cancel();
                            return true;
                        }
                        (again.id, again.folder)
                    }
                    Role::Mega | Role::Site(_) => {
                        let base = match role {
                            Role::Site(site) => downloads.site_folders.get(site).cloned().unwrap_or_default(),
                            _ => downloads.mega_folder.clone(),
                        };
                        if base.as_os_str().is_empty() {
                            download.cancel();
                            return true;
                        }
                        downloads.by_hand += 1;
                        (-downloads.by_hand, base.join(downloads.by_hand.to_string()))
                    }
                };

                if fs::create_dir_all(&folder).is_err() {
                    if !role.by_hand() {
                        let _ = proxy.send_event(Msg::FileRejected {
                            id,
                            why: "The download folder could not be created.".into(),
                        });
                    }
                    download.cancel();
                    return true;
                }
                let target_path = std::path::absolute(folder.join(&name)).unwrap_or_else(|_| folder.join(&name));
                let Ok(uri) = glib::filename_to_uri(&target_path, None) else {
                    if !role.by_hand() {
                        let _ = proxy.send_event(Msg::FileRejected {
                            id,
                            why: "The download destination could not be prepared.".into(),
                        });
                    }
                    download.cancel();
                    return true;
                };

                download.set_allow_overwrite(true);
                download.set_destination(uri.as_str());
                *download_id.borrow_mut() = Some(id);
                downloads.running.insert(
                    id,
                    ActiveDownload {
                        download: download.clone(),
                        folder,
                        name,
                        role,
                        received: 0,
                        since: Instant::now(),
                        failed_msg: None,
                    },
                );
                let _ = proxy.send_event(Msg::Began(id));
                true
            });
        }

        {
            let proxy = proxy.clone();
            let download_id = download_id.clone();
            download.connect_received_data(move |download, _| {
                if let Some(id) = *download_id.borrow() {
                    let done = download.received_data_length().min(i64::MAX as u64) as i64;
                    let total = download
                        .response()
                        .map(|r| r.content_length().min(i64::MAX as u64) as i64)
                        .unwrap_or(0);
                    let _ = proxy.send_event(Msg::DownloadProgress { id, done, total });
                }
            });
        }

        {
            let proxy = proxy.clone();
            let download_id = download_id.clone();
            download.connect_failed(move |_, _| {
                if let Some(id) = *download_id.borrow() {
                    let _ = proxy.send_event(Msg::DownloadFailed {
                        id,
                        why: "The download stopped before it finished. Try again.".into(),
                    });
                }
            });
        }

        {
            let proxy = proxy.clone();
            download.connect_finished(move |download| {
                if let Some(id) = *download_id.borrow() {
                    let saved = download.destination().map(|dest| {
                        glib::filename_from_uri(dest.as_str())
                            .map(|(p, _)| p)
                            .unwrap_or_else(|_| PathBuf::from(dest.as_str()))
                    });
                    let _ = proxy.send_event(Msg::DownloadFinished { id, saved });
                }
            });
        }
    });
}

struct Browser {
    page_url: String,
    login_url: String,
    profile_dir: PathBuf,
    context: WebContext,
    context_hooked: bool,
    roles: Rc<RefCell<HashMap<usize, Role>>>,
    proxy: EventLoopProxy<Msg>,
    pages: Option<Pane>,
    files: Option<Pane>,
    mega: Option<Pane>,
    mod_tabs: HashMap<SiteId, ModTab>,
    stage: Stage,
    /// Requests that wait for the Pages window to be on the site.
    waiting: Vec<Request>,
    /// Page requests under way.
    asked: HashMap<i64, Request>,
    /// Picture fetches under way (same-origin `fetch` + base64 over nonce-verified IPC).
    pictures: HashMap<i64, Request>,
    /// Pages to open in the window itself, because the site doesn't allow requesting them.
    to_read: VecDeque<Request>,
    reading: Option<(Request, Instant)>,
    to_start: VecDeque<(i64, String, PathBuf)>,
    /// When the last start was decided. Moving on at once can leave both downloads hanging.
    decided: Option<Instant>,
    /// Since a download last finished.
    crashes: u32,
    downloads: Rc<RefCell<Downloads>>,
}

impl Browser {
    fn unregister_pane(&self, pane: &Pane) {
        let key = pane.view.webview().as_ptr() as usize;
        self.roles.borrow_mut().remove(&key);
    }

    fn open_pane(&mut self, target: &EventLoopWindowTarget<Msg>, role: Role) -> Result<Pane, String> {
        let initial_title = match role {
            Role::Site(site) => site_title(site),
            Role::Mega => "MEGA — Antinomy Mod Manager".into(),
            _ => "LoversLab".into(),
        };
        let window = WindowBuilder::new()
            .with_title(&initial_title)
            .with_inner_size(LogicalSize::new(1080.0, 780.0))
            .with_visible(false)
            .build(target)
            .map_err(|e| e.to_string())?;

        let (on_load, on_say, on_go, on_popup) = (
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
        );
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

        // Popups are denied across every role; user-clicked Site links forward only allowed URLs
        builder = builder.with_new_window_req_handler(move |url, _features| {
            if let Role::Site(site) = role {
                if allowed_url(&url) {
                    let _ = on_popup.send_event(Msg::NewWindow(site, url));
                }
            }
            NewWindowResponse::Deny
        });

        let view = if let Some(vbox) = window.default_vbox() {
            builder.build_gtk(vbox)
        } else {
            builder.build_gtk(window.gtk_window())
        }
        .map_err(|e| format!("WebKitGTK could not start: {e}"))?;

        let wk = view.webview();

        // Block automatic script-initiated popup windows in WebKitGTK itself
        if let Some(settings) = WebViewExt::settings(&wk) {
            settings.set_javascript_can_open_windows_automatically(false);
        }

        // Register this WebView -> Role so the shared WebContext download handler routes accurately
        self.roles.borrow_mut().insert(wk.as_ptr() as usize, role);

        // Configure persistent SQLite cookies and download interception once on the shared WebContext
        if !self.context_hooked {
            if let Some(wk_context) = wk.context() {
                if let Some(cm) = wk_context
                    .website_data_manager()
                    .and_then(|m| m.cookie_manager())
                    .or_else(|| wk_context.cookie_manager())
                {
                    let db = self.profile_dir.join("cookies.sqlite");
                    cm.set_persistent_storage(&db.to_string_lossy(), CookiePersistentStorage::Sqlite);
                }
                attach_download_handler(
                    &wk_context,
                    self.roles.clone(),
                    self.downloads.clone(),
                    self.proxy.clone(),
                );
                self.context_hooked = true;
            }
        }

        // Renderer crash recovery
        let (proxy, id) = (self.proxy.clone(), window.id());
        wk.connect_web_process_terminated(move |_, reason| {
            if !matches!(reason, WebProcessTerminationReason::TerminatedByApi) {
                let _ = proxy.send_event(Msg::Crashed { window: id, role });
            }
        });

        // Network/load error detection (WebKitGTK does not use chrome-error: URLs)
        let on_fail = self.proxy.clone();
        wk.connect_load_failed(move |_, _, _, err| {
            if !err.matches(NetworkError::Cancelled)
                && !err.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
            {
                let _ = on_fail.send_event(Msg::LoadFailed(role));
            }
            false
        });

        if let Role::Site(site) = role {
            let history = self.proxy.clone();
            wk.connect_uri_notify(move |_| {
                let _ = history.send_event(Msg::History(site));
            });
        }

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
        let ids = self
            .waiting
            .drain(..)
            .map(|r| r.id)
            .chain(self.asked.drain().map(|(id, _)| id))
            .chain(self.pictures.drain().map(|(id, _)| id))
            .chain(self.to_read.drain(..).map(|r| r.id))
            .chain(self.reading.take().map(|(r, _)| r.id));
        for id in ids {
            reply(id, json!({ "error": why }));
        }
    }

    /// Whatever the page was doing has ended, so it is asked for again later.
    fn ask_again(&mut self) {
        self.waiting.extend(self.asked.drain().map(|(_, r)| r));
        self.waiting.extend(self.reading.take().map(|(r, _)| r));
        self.waiting.extend(self.pictures.drain().map(|(_, r)| r));
    }

    fn crashed(&mut self, target: &EventLoopWindowTarget<Msg>, window: WindowId, role: Role) {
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
        match role {
            Role::Pages => {
                if let Some(old) = self.pages.take() {
                    self.unregister_pane(&old);
                }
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
            Role::Files => {
                if let Some(old) = self.files.take() {
                    self.unregister_pane(&old);
                }
                self.not_started(CRASHED);
            }
            Role::Mega => {
                if let Some(old) = self.mega.take() {
                    self.unregister_pane(&old);
                }
                emit(json!({ "event": "mega-closed", "text": CRASHED }));
            }
            Role::Site(site) => self.site_crashed(target, site),
        }
    }

    /// Opens a mod website again at the same page. Its downloads follow once that has loaded.
    fn site_crashed(&mut self, target: &EventLoopWindowTarget<Msg>, site: SiteId) {
        let Some(old) = self.mod_tabs.remove(site) else { return };
        self.unregister_pane(&old.pane);
        if old.off && !self.downloads.borrow().site_again.iter().any(|a| a.site == site) {
            return;
        }
        let (page, off, was_shown) = (old.page.clone(), old.off, old.pane.shown);
        drop(old);
        let opened = if self.crashes > MOST_CRASHES {
            Err(CRASHED.to_owned())
        } else {
            self.open_pane(target, Role::Site(site))
        };
        match opened {
            Ok(mut pane) => {
                let _ = pane.view.load_url(&page);
                if was_shown && !off {
                    pane.show(&site_title(site));
                }
                self.mod_tabs
                    .insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off });
                self.tell_page(site);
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
            let token = json!(&request.nonce);
            if request.save_to.is_some() {
                self.pictures.insert(id, request);
                let _ = pane
                    .view
                    .evaluate_script(&format!("{PICTURE_FETCH_JS}({id}, {token}, {url})"));
            } else {
                self.asked.insert(id, request);
                let _ = pane.view.evaluate_script(&format!("{FETCH_JS}({id}, {token}, {url})"));
            }
        }
        // Going to a page ends everything the current one is doing, so that waits for the rest
        if self.asked.is_empty() && self.pictures.is_empty() {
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
            if !self.pictures.get(&id).is_some_and(|r| r.nonce == token) {
                return;
            }
            let Some(request) = self.pictures.remove(&id) else { return };
            if loaded {
                let file = request.save_to.expect("pictures have a file");
                match said["data"].as_str().and_then(decode_base64) {
                    Some(bytes) => reply(
                        id,
                        match save(&file, &bytes) {
                            Ok(()) => json!({ "file": file }),
                            Err(e) => json!({ "error": e.to_string() }),
                        },
                    ),
                    None => reply(id, json!({ "error": "The picture could not be read." })),
                }
            } else {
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
        // WebKitGTK has no native pause/resume; treat those as graceful no-ops.
        if action != "cancel" {
            return;
        }
        let running = self.downloads.borrow_mut().running.remove(&id);
        if let Some(active) = running {
            active.download.cancel();
            self.drop_idle();
            return;
        }
        self.downloads.borrow_mut().site_again.retain(|a| a.id != id);
        self.to_start.retain(|(other, ..)| *other != id);
        if let Some(s) = self.downloads.borrow_mut().starting.as_mut().filter(|s| s.id == id) {
            s.cancelled = true;
        }
    }

    /// Cancels downloads that went silent for too long.
    fn check_downloads(&mut self) {
        let mut stalled = Vec::new();
        {
            let downloads = self.downloads.borrow();
            for (&id, d) in &downloads.running {
                if d.since.elapsed() > STALLED_AFTER {
                    stalled.push(id);
                }
            }
        }
        for id in stalled {
            if let Some(active) = self.downloads.borrow_mut().running.remove(&id) {
                active.download.cancel();
                failed(id, "The download stopped receiving data. Try again.");
            }
            self.drop_idle();
        }
    }

    /// Lets go of what was closed or switched off, once its downloads are done.
    fn drop_idle(&mut self) {
        let mut to_unregister = Vec::new();
        {
            let downloads = self.downloads.borrow();
            let busy = |role: Role| downloads.running.values().any(|d| d.role == role);
            if self.mega.as_ref().is_some_and(|p| !p.shown) && !busy(Role::Mega) {
                if let Some(old) = self.mega.take() {
                    to_unregister.push(old.view.webview().as_ptr() as usize);
                }
            }
            self.mod_tabs.retain(|site, tab| {
                let keep = !tab.off
                    || busy(Role::Site(site))
                    || downloads.site_again.iter().any(|a| a.site == *site);
                if !keep {
                    to_unregister.push(tab.pane.view.webview().as_ptr() as usize);
                }
                keep
            });
        }
        let mut roles = self.roles.borrow_mut();
        for key in to_unregister {
            roles.remove(&key);
        }
    }

    // ---------------------------------------------------------------- mod websites, each in a top-level window

    fn open_mod_site(&mut self, target: &EventLoopWindowTarget<Msg>, site: SiteId, command: &Value) {
        self.crashes = 0;
        let page = command["url"].as_str().unwrap_or("about:blank").to_owned();
        if !allowed_url(&page) {
            return;
        }
        let mut pane = match self.mod_tabs.remove(site) {
            Some(tab) => tab.pane,
            None => match self.open_pane(target, Role::Site(site)) {
                Ok(pane) => pane,
                Err(e) => return emit(json!({ "event": "site-closed", "site": site, "text": e })),
            },
        };
        self.downloads.borrow_mut().site_folders.insert(site, folder_of(command));
        let _ = pane.view.load_url(&page);
        pane.show(&site_title(site));
        self.mod_tabs
            .insert(site, ModTab { pane, page, ready: false, started: false, loading: true, off: false });
    }

    /// Reports the site's current URL and navigation state to the app.
    fn tell_page(&self, site: SiteId) {
        let Some(tab) = self.mod_tabs.get(site) else { return };
        let back = tab.pane.view.can_go_back().unwrap_or(false);
        let forward = tab.pane.view.can_go_forward().unwrap_or(false);
        let url = tab.pane.view.url().unwrap_or_default();
        emit(json!({
            "event": "site-page", "site": site, "url": url, "loading": tab.loading,
            "back": back, "forward": forward,
        }));
    }

    fn site_command(&mut self, target: &EventLoopWindowTarget<Msg>, command: &Value) {
        let site = command["site"].as_str().and_then(sites::site).map(|s| s.id);
        // On Linux/Wayland mod sites are managed top-level windows, never foreign-reparented.
        // `site-show` / `place` updates focus if a hidden site is requested and otherwise no-ops.
        if matches!(command["do"].as_str(), Some("site-show" | "place")) {
            if let Some(site) = site {
                if let Some(tab) = self.mod_tabs.get_mut(site) {
                    if !tab.off && !tab.pane.shown {
                        tab.pane.show(&site_title(site));
                    }
                }
            }
            return;
        }
        let Some(site) = site else { return };
        if command["do"] == "site" {
            return self.open_mod_site(target, site, command);
        }
        let Some(tab) = self.mod_tabs.get_mut(site) else { return };
        match command["to"].as_str().unwrap_or("") {
            "back" => {
                let _ = tab.pane.view.go_back();
            }
            "forward" => {
                let _ = tab.pane.view.go_forward();
            }
            "reload" => {
                let _ = tab.pane.view.reload();
            }
            "goto" => {
                if let Some(url) = command["url"].as_str().filter(|u| allowed_url(u)) {
                    let _ = tab.pane.view.load_url(url);
                }
            }
            "show" => {
                tab.pane.show(&site_title(site));
                if !cfg!(feature = "headless") {
                    tab.pane.window.set_focus();
                }
            }
            "hide" => tab.pane.hide(),
            // Switched off in Settings or explicitly closed
            _ => {
                tab.off = true;
                tab.pane.hide();
                self.drop_idle();
            }
        }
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
            "site" | "site-show" | "site-go" | "place" => return self.site_command(target, command),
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
            }
            Msg::LoadFailed(role) => match role {
                Role::Pages => {
                    if let Some((request, _)) = self.reading.take() {
                        reply(request.id, json!({ "error": UNREACHABLE }));
                        self.send_waiting(target);
                    } else if matches!(self.stage, Stage::Opening(_)) {
                        if let Some(pane) = self.pages.as_mut() {
                            pane.hide();
                        }
                        attention("");
                        self.fail_requests(UNREACHABLE);
                    }
                }
                Role::Files => {
                    if self.downloads.borrow().starting.is_some() {
                        self.not_started(UNREACHABLE);
                    }
                }
                Role::Site(site) => {
                    if let Some(tab) = self.mod_tabs.get_mut(site) {
                        tab.loading = false;
                        self.tell_page(site);
                    }
                }
                Role::Mega => {}
            },
            Msg::PageStarted(site) => {
                let Some(tab) = self.mod_tabs.get_mut(site) else { return };
                (tab.started, tab.loading) = (true, true);
                self.tell_page(site);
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
            Msg::Crashed { window, role } => self.crashed(target, window, role),
            Msg::Said(said) => self.said(target, said),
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
            }
            Msg::DownloadProgress { id, done, total } => {
                let mut mega_title = None;
                let mut changed = false;
                if let Some(d) = self.downloads.borrow_mut().running.get_mut(&id) {
                    if done != d.received {
                        d.received = done;
                        d.since = Instant::now();
                        changed = true;
                        if d.role == Role::Mega && total > 0 {
                            mega_title = Some(format!("{}% of {}", done * 100 / total, d.name));
                        }
                    }
                }
                if changed {
                    emit(json!({ "event": "progress", "id": id, "done": done, "total": total.max(0) }));
                    if let (Some(pane), Some(title)) = (&self.mega, mega_title) {
                        pane.window.set_title(&title);
                    }
                }
            }
            Msg::DownloadFailed { id, why } => {
                if let Some(d) = self.downloads.borrow_mut().running.get_mut(&id) {
                    d.failed_msg = Some(why);
                }
            }
            Msg::DownloadFinished { id, saved } => {
                let Some(active) = self.downloads.borrow_mut().running.remove(&id) else {
                    return;
                };
                if let Some(why) = active.failed_msg {
                    failed(id, &why);
                } else {
                    let wanted = active.folder.join(&active.name);
                    let saved_path = saved.unwrap_or_else(|| wanted.clone());
                    match keep_name(&saved_path, &wanted) {
                        Some(file) => {
                            self.crashes = 0;
                            emit(json!({ "event": "finished", "id": id, "file": file }));
                        }
                        None => failed(id, "The downloaded file is gone. Try again."),
                    }
                }
                self.drop_idle();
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

        let (look, silent) = match self.downloads.borrow_mut().starting.as_mut() {
            Some(s) => {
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
        } else if let Some(site) = self
            .mod_tabs
            .iter()
            .find(|(_, tab)| tab.pane.window.id() == window)
            .map(|(site, _)| *site)
        {
            if let Some(tab) = self.mod_tabs.get_mut(site) {
                tab.off = true;
                tab.pane.hide();
            }
            self.drop_idle();
            emit(json!({ "event": "site-closed", "site": site, "text": "" }));
        }
    }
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
    let mut browser = Browser {
        page_url: args.page_url,
        login_url: args.login_url,
        profile_dir: args.profile_dir.clone(),
        context: WebContext::new(Some(args.profile_dir)),
        context_hooked: false,
        roles: Rc::default(),
        proxy: event_loop.create_proxy(),
        pages: None,
        files: None,
        mega: None,
        mod_tabs: HashMap::new(),
        stage: Stage::Empty,
        waiting: Vec::new(),
        asked: HashMap::new(),
        pictures: HashMap::new(),
        to_read: VecDeque::new(),
        reading: None,
        to_start: VecDeque::new(),
        decided: None,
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
