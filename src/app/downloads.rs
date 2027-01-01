//! The download queue: three downloads at once, each installed as soon as it is complete.

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use antinomy::category::Card;
use antinomy::games::{self, Game};
use antinomy::install::{self, Installed};
use antinomy::mega;
use antinomy::meter::Meter;
use antinomy::records::{self, Recorded, Records};
use antinomy::sites::ModSite;
use antinomy::{steam, steamcmd, workshop};
use serde_json::{json, Value};
use slint::ComponentHandle;

use super::jobs::with_mod_folder;
use super::ui::{self, App, DownloadRow, DownloadState, Shell};
use super::webpics::{Place, Size};
use super::{color, files, in_background, show_rows, with, State};

const AT_ONCE: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Queued,
    Downloading,
    Paused,
    Installing,
    Done,
    Failed,
    Cancelled,
}

impl Stage {
    pub fn unfinished(self) -> bool {
        matches!(self, Self::Queued | Self::Downloading | Self::Paused | Self::Installing)
    }
}

/// How a file gets here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum From {
    Browser,
    /// Straight from MEGA, without its page.
    Mega,
    /// Chosen by the person in MEGA's own window.
    MegaWindow,
    /// Chosen by the person on another mod website.
    Site(&'static ModSite),
    /// By Valve's own program, which can't be paused and runs once at a time.
    SteamCmd,
}

impl From {
    /// The browser started it because the person clicked it there.
    fn by_hand(self) -> bool {
        matches!(self, Self::MegaWindow | Self::Site(_))
    }

    /// Whether downloads from this source can be paused and resumed.
    fn can_pause(self) -> bool {
        match self {
            Self::SteamCmd => false,
            Self::Mega => true,
            Self::Browser | Self::MegaWindow | Self::Site(_) => cfg!(windows),
        }
    }
}

/// What to download, and what to record once it is installed.
#[derive(Clone)]
pub struct Order {
    pub card: Card,
    /// The version its page shows, if any.
    pub version: String,
    pub url: String,
    /// The file's name, if the page offers more than one.
    pub file: String,
    /// Everything installed from this page before is replaced, whatever it is called.
    pub replace_all: bool,
}

pub struct Task {
    id: i32,
    /// Its number in the browser. A retry gets a new one.
    web_id: i64,
    from: From,
    pub order: Order,
    pub game: &'static Game,
    mod_dir: PathBuf,
    /// Where its files go until they are installed.
    folder: PathBuf,
    pub stage: Stage,
    /// The browser already knows it, so it only has to resume.
    started: bool,
    /// Partial data was kept after a failure, so retrying continues where it left off.
    resumable: bool,
    pub meter: Meter,
    /// How it ended.
    pub note: String,
    stop: Arc<AtomicBool>,
    steamcmd: Arc<steamcmd::Stop>,
    /// Held by the thread writing a file from MEGA, so a quick resume waits for the last one to stop.
    writing: Arc<Mutex<()>>,
    /// The folder to open once it is installed.
    installed_in: PathBuf,
}

impl Task {
    /// What is being done for it right now, for the mod's card, and how far it is.
    pub fn working(&self) -> (String, f32) {
        let part = self.meter.part();
        let text = match self.stage {
            Stage::Queued => "Waiting…".into(),
            Stage::Downloading if self.meter.total > 0 => format!("Downloading {:.0}%", (part * 100.0).floor()),
            Stage::Downloading => "Downloading…".into(),
            Stage::Paused => format!("Paused {:.0}%", (part * 100.0).floor()),
            Stage::Installing => return ("Installing…".into(), 1.0),
            Stage::Done | Stage::Failed | Stage::Cancelled => return Default::default(),
        };
        (text, part)
    }
}

/// The mod MEGA's window was opened for.
struct WindowFor {
    order: Order,
    game: &'static Game,
    mod_dir: PathBuf,
}

#[derive(Default)]
pub struct Downloads {
    pub tasks: Vec<Task>,
    last_id: i32,
    window_for: Option<WindowFor>,
}

impl Downloads {
    pub fn installing(&self) -> bool {
        self.tasks.iter().any(|t| t.stage == Stage::Installing)
    }

    pub fn unfinished(&self) -> bool {
        self.tasks.iter().any(|t| t.stage.unfinished())
    }

    /// Ends SteamCMD, which would go on without the app.
    pub fn stop_steamcmd(&self) {
        for t in self.tasks.iter().filter(|t| t.from == From::SteamCmd && t.stage == Stage::Downloading) {
            t.steamcmd.stop();
        }
    }

    /// The latest download from a mod's LoversLab page.
    pub fn of(&self, game: &str, mod_id: &str) -> Option<&Task> {
        self.tasks.iter().rev().find(|t| !matches!(t.from, From::SteamCmd | From::Site(_)) && t.game.id == game && t.order.card.mod_id == mod_id)
    }

    /// The latest download of a mod from another mod website.
    pub fn of_site(&self, site: &'static ModSite, game: &str, mod_id: &str) -> Option<&Task> {
        self.tasks.iter().rev().find(|t| t.from == From::Site(site) && t.game.id == game && t.order.card.mod_id == mod_id)
    }

    pub fn of_file(&self, url: &str) -> Option<&Task> {
        self.tasks.iter().rev().find(|t| t.order.url == url)
    }

    fn at(&mut self, web_id: i64) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.web_id == web_id)
    }

    fn by_id(&mut self, id: i32) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }
}

fn root(app_data: &Path) -> PathBuf {
    app_data.join("temp_extract").join("downloads")
}

/// Removes what unfinished downloads left behind the last time.
pub fn clean(app_data: &Path) {
    let _ = fs::remove_dir_all(root(app_data));
}

/// Deletes a download's files once the browser has let go of them.
fn discard(folder: PathBuf) {
    std::thread::spawn(move || {
        for _ in 0..20 {
            if !folder.exists() || fs::remove_dir_all(&folder).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

pub fn wire(app: &App) {
    let d = app.global::<ui::Downloads>();
    d.on_pause(|id| {
        with(|s, app| s.pause_download(app, id));
    });
    d.on_resume(|id| {
        with(|s, app| {
            if let Some(t) = s.downloads.by_id(id).filter(|t| t.stage == Stage::Paused) {
                t.stage = Stage::Queued;
            }
            s.start_downloads(app);
        });
    });
    d.on_cancel(|id| {
        with(|s, app| s.cancel_download(app, id));
    });
    d.on_retry(|id| {
        with(|s, app| s.retry_download(app, id));
    });
    d.on_dismiss(|id| {
        with(|s, app| {
            let removed: Vec<Task> = s.downloads.tasks.extract_if(.., |t| t.id == id && !t.stage.unfinished()).collect();
            for t in removed {
                s.cleanup_task(&t);
            }
            s.refresh_downloads(app);
        });
    });
    d.on_open_folder(|id| {
        with(|s, _| {
            if let Some(t) = s.downloads.by_id(id) {
                files::open_folder(if t.installed_in.is_dir() { &t.installed_in } else { &t.mod_dir });
            }
        });
    });
    d.on_clear(|| {
        with(|s, app| {
            let removed: Vec<Task> = s.downloads.tasks.extract_if(.., |t| !t.stage.unfinished()).collect();
            for t in removed {
                s.cleanup_task(&t);
            }
            s.refresh_downloads(app);
        });
    });
}

impl State {
    /// Adds a file to the queue. Fails if it is already being downloaded.
    pub fn queue_download(&mut self, app: &App, order: Order) -> Result<(), String> {
        let game = self.config.game();
        let mod_dir = self.config.mod_folder().ok_or("The game data folder is not set. Choose it in Settings.")?;
        if mega::is_folder(&order.url) {
            return self.open_mega_window(order, game, mod_dir);
        }
        if self.downloads.tasks.iter().any(|t| same_download_url(&t.order.url, &order.url) && t.stage.unfinished()) {
            return Err(format!("'{}' is already downloading.", order.card.title));
        }
        // If an earlier try kept partial progress, continue it instead of starting over.
        if let Some(t) = self.downloads.tasks.iter_mut().find(|t| {
            t.stage == Stage::Failed
                && t.resumable
                && same_download_url(&t.order.url, &order.url)
                && t.game.id == game.id
                && t.mod_dir == mod_dir
        }) {
            t.order = order;
            t.stage = Stage::Queued;
            t.note.clear();
            t.resumable = false;
            t.meter.pause();
            self.start_downloads(app);
            return Ok(());
        }
        // An earlier try of the same file is no longer of interest
        let old: Vec<Task> = self.downloads.tasks.extract_if(.., |t| same_download_url(&t.order.url, &order.url)).collect();
        for t in old {
            self.cleanup_task(&t);
        }
        let from = if mega::is_mega(&order.url) { From::Mega } else { From::Browser };
        let web_id = self.site.new_id();
        self.add_task(web_id, from, order, game, mod_dir);
        self.start_downloads(app);
        Ok(())
    }

    /// Adds a Workshop mod to the queue, to be downloaded with SteamCMD.
    pub fn queue_steamcmd(&mut self, app: &App, card: Card) -> Result<(), String> {
        let game = self.config.game();
        let mod_dir = self.config.mod_folder().ok_or("The game data folder is not set. Choose it in Settings.")?;
        if self.downloads.tasks.iter().any(|t| t.order.url == card.url && t.stage.unfinished()) {
            return Err(format!("'{}' is already downloading.", card.title));
        }
        self.downloads.tasks.retain(|t| t.order.url != card.url);
        if !card.thumbnail.is_empty() {
            self.want_pic(app, &card.thumbnail, Size::Card, Place::Web);
        }
        let order = Order { version: String::new(), url: card.url.clone(), file: String::new(), replace_all: false, card };
        let web_id = self.site.new_id();
        self.add_task(web_id, From::SteamCmd, order, game, mod_dir);
        self.start_downloads(app);
        Ok(())
    }

    fn add_task(&mut self, web_id: i64, from: From, order: Order, game: &'static Game, mod_dir: PathBuf) -> &mut Task {
        self.downloads.last_id += 1;
        let id = self.downloads.last_id;
        self.downloads.tasks.push(Task {
            id,
            web_id,
            from,
            order,
            game,
            mod_dir,
            folder: root(&self.app_data).join(id.to_string()),
            stage: Stage::Queued,
            started: false,
            resumable: false,
            meter: Meter::default(),
            note: String::new(),
            stop: Arc::default(),
            steamcmd: Arc::default(),
            writing: Arc::default(),
            installed_in: PathBuf::new(),
        });
        self.downloads.tasks.last_mut().expect("just added")
    }

    fn open_mega_window(&mut self, order: Order, game: &'static Game, mod_dir: PathBuf) -> Result<(), String> {
        let folder = root(&self.app_data).join(format!("mega_{}", self.site.new_id()));
        fs::create_dir_all(&folder).map_err(|e| format!("The download folder could not be created: {e}"))?;
        self.tell_site(&json!({ "do": "mega", "url": order.url, "folder": folder, "title": order.card.title }))?;
        self.downloads.window_for = Some(WindowFor { order, game, mod_dir });
        Ok(())
    }

    /// A folder of its own for each time a mod website is opened.
    pub fn new_site_folder(&mut self) -> PathBuf {
        root(&self.app_data).join(format!("site_{}", self.site.new_id()))
    }

    /// Starts waiting downloads, oldest first, while there is room.
    fn start_downloads(&mut self, app: &App) {
        loop {
            // Files chosen in the browser started by themselves and don't take a place
            let running = self.downloads.tasks.iter().filter(|t| t.stage == Stage::Downloading && !t.from.by_hand());
            if running.count() >= AT_ONCE {
                break;
            }
            let steamcmd_runs = self.downloads.tasks.iter().any(|t| t.from == From::SteamCmd && matches!(t.stage, Stage::Downloading | Stage::Installing));
            let next = |t: &Task| t.stage == Stage::Queued && !(t.from == From::SteamCmd && steamcmd_runs);
            let Some(i) = self.downloads.tasks.iter().position(next) else { break };
            if let Err(e) = self.start_download(i) {
                self.download_failed(app, i, &e, false);
            }
        }
        self.refresh_downloads(app);
    }

    fn start_download(&mut self, i: usize) -> Result<(), String> {
        let t = &mut self.downloads.tasks[i];
        t.stage = Stage::Downloading;
        if t.from == From::SteamCmd {
            let (web_id, stop, tools) = (t.web_id, t.steamcmd.clone(), steam::steamcmd_folder(&self.app_data));
            let app_id = self.config.paths_of(t.game).app_id;
            let order = steamcmd::Order { id: t.order.card.mod_id.clone(), app_id, user: self.config.steam_username() };
            std::thread::spawn(move || from_steamcmd(web_id, &tools, &order, &stop));
            return Ok(());
        }
        let resume = std::mem::replace(&mut t.started, true);
        fs::create_dir_all(&t.folder).map_err(|e| format!("The download folder could not be created: {e}"))?;
        if t.from == From::Mega {
            t.stop = Arc::default();
            let (web_id, url, folder) = (t.web_id, t.order.url.clone(), t.folder.clone());
            let (stop, writing) = (t.stop.clone(), t.writing.clone());
            std::thread::spawn(move || {
                let _one_at_a_time = writing.lock().unwrap_or_else(PoisonError::into_inner);
                from_mega(web_id, &url, &folder, &stop);
            });
            return Ok(());
        }
        let command = if resume {
            json!({ "do": "resume", "id": t.web_id })
        } else {
            json!({ "do": "download", "id": t.web_id, "url": t.order.url, "folder": t.folder })
        };
        self.tell_site(&command)
    }

    fn pause_download(&mut self, app: &App, id: i32) {
        let Some(t) = self.downloads.by_id(id) else { return };
        let was = t.stage;
        if !matches!(was, Stage::Queued | Stage::Downloading) || !t.from.can_pause() {
            return;
        }
        // Before the first data there is nothing to pause, so it goes back to waiting
        t.stage = Stage::Paused;
        t.meter.pause();
        t.stop.store(true, Ordering::Relaxed);
        let (web_id, from, begun) = (t.web_id, t.from, t.meter.done > 0);
        if was == Stage::Downloading && from != From::Mega {
            if !begun && from == From::Browser {
                t.started = false;
                let new_id = self.site.new_id();
                self.downloads.by_id(id).expect("found above").web_id = new_id;
            }
            let action = if begun || from.by_hand() { "pause" } else { "cancel" };
            let _ = self.tell_site(&json!({ "do": action, "id": web_id }));
        }
        self.start_downloads(app);
    }

    fn cancel_download(&mut self, app: &App, id: i32) {
        let Some(t) = self.downloads.by_id(id) else { return };
        if !matches!(t.stage, Stage::Queued | Stage::Downloading | Stage::Paused) {
            return;
        }
        t.stage = Stage::Cancelled;
        t.resumable = false;
        t.stop.store(true, Ordering::Relaxed);
        if t.from == From::SteamCmd {
            let stop = t.steamcmd.clone();
            std::thread::spawn(move || stop.stop());
        }
        let (web_id, in_browser, folder) = (t.web_id, t.from != From::Mega && t.started, t.folder.clone());
        if in_browser {
            let _ = self.tell_site(&json!({ "do": "cancel", "id": web_id }));
        }
        discard(folder);
        self.start_downloads(app);
    }

    fn retry_download(&mut self, app: &App, id: i32) {
        let Some(i) = self.downloads.tasks.iter().position(|t| t.id == id && matches!(t.stage, Stage::Failed | Stage::Cancelled)) else {
            return;
        };
        if self.downloads.tasks[i].stage == Stage::Failed && self.downloads.tasks[i].resumable {
            let t = &mut self.downloads.tasks[i];
            t.stage = Stage::Queued;
            t.note.clear();
            t.resumable = false;
            t.meter.pause();
            return self.start_downloads(app);
        }
        if let From::Site(site) = self.downloads.tasks[i].from {
            // Its link has usually expired, so the site has to give a new one
            if !self.config.site_on(site.id) {
                let message = format!("{0} is switched off. Switch it on in Settings, then try again.", site.name);
                return self.message(app, &format!("{} Is Off", site.name), &message, true);
            }
            let t = self.downloads.tasks.remove(i);
            self.cleanup_task(&t);
            self.switch_game(app, t.game.id);
            if t.order.card.mod_id.is_empty() {
                self.forget_wanted(site);
                self.set_website(site, true);
                self.load_site(app, site, Some(t.order.url.as_str()).filter(|u| !u.is_empty()));
                self.show_site(app, site);
            } else {
                self.want_download(app, site, t.order);
            }
            return self.start_downloads(app);
        }
        let t = self.downloads.tasks.remove(i);
        self.cleanup_task(&t);
        if t.from == From::MegaWindow {
            if let Err(e) = self.open_mega_window(t.order, t.game, t.mod_dir) {
                self.message(app, "MEGA Could Not Be Opened", &e, true);
            }
        } else {
            let web_id = self.site.new_id();
            self.add_task(web_id, t.from, t.order, t.game, t.mod_dir);
        }
        self.start_downloads(app);
    }

    fn cleanup_task(&mut self, t: &Task) {
        if t.resumable && t.from != From::Mega && t.started {
            let _ = self.tell_open_site(&json!({ "do": "cancel", "id": t.web_id }));
        }
        if t.resumable {
            discard(t.folder.clone());
        }
    }

    fn download_failed(&mut self, _app: &App, i: usize, why: &str, resumable: bool) {
        let t = &mut self.downloads.tasks[i];
        let keep = resumable
            || (t.from == From::Mega
                && t.stage != Stage::Installing
                && t.folder.join("download.part").metadata().is_ok_and(|m| m.len() > 0));
        t.stage = Stage::Failed;
        t.note = why.to_owned();
        t.meter.pause();
        t.resumable = keep;
        if !keep {
            discard(t.folder.clone());
        }
    }

    // ---------------------------------------------------------------- what the browser reports

    pub fn download_said(&mut self, app: &App, event: &Value) {
        let id = event["id"].as_i64().unwrap_or(0);
        let text = |key: &str| event[key].as_str().unwrap_or("").to_owned();
        let kind = text("event");
        if kind == "mega-closed" {
            if !text("text").is_empty() {
                self.message(app, "MEGA Could Not Be Opened", &text("text"), true);
            }
            return;
        }
        if matches!(kind.as_str(), "site-page" | "site-closed") {
            return self.site_page_said(app, event);
        }
        if kind == "not-an-archive" {
            let message = format!(
                "'{}' was not downloaded. Only .zip, .7z and .rar files can be installed as mods.\n\n\
                 If you want this file, download it with your own browser.",
                text("text")
            );
            return self.message(app, "Not a Mod Archive", &message, true);
        }
        if kind == "open-link" {
            return files::open_link(&text("url"));
        }
        if kind == "began" && id < 0 && self.downloads.at(id).is_none() {
            let folder = PathBuf::from(text("folder"));
            let (from, order, game, mod_dir) = if let Some(site) = event["site"].as_str() {
                let Some(open) = self.mod_sites.open.get(site) else { return };
                let (site, game, mod_dir, page) = (open.site, open.game, open.mod_dir.clone(), text("page"));
                let order = self.take_wanted(app, site, game.id, &page).unwrap_or_else(|| {
                    let name = text("name");
                    let title = Path::new(&name).file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let card = Card { title, mod_id: site.mod_id(&page).unwrap_or_default(), url: page.clone(), ..Card::default() };
                    Order { version: String::new(), url: page, file: String::new(), replace_all: false, card }
                });
                // An earlier try of the same file is no longer of interest
                let old: Vec<Task> = self.downloads.tasks.extract_if(.., |t| !t.stage.unfinished() && t.from == From::Site(site) && t.order.url == order.url).collect();
                for t in old {
                    self.cleanup_task(&t);
                }
                (From::Site(site), order, game, mod_dir)
            } else {
                let Some(w) = &self.downloads.window_for else { return };
                (From::MegaWindow, Order { file: text("name"), ..w.order.clone() }, w.game, w.mod_dir.clone())
            };
            let t = self.add_task(id, from, order, game, mod_dir);
            (t.stage, t.started, t.folder) = (Stage::Downloading, true, folder);
            return self.refresh_downloads(app);
        }
        let Some(i) = self.downloads.tasks.iter().position(|t| t.web_id == id) else { return };
        let t = &mut self.downloads.tasks[i];
        if !matches!(t.stage, Stage::Downloading | Stage::Paused) {
            return;
        }
        match kind.as_str() {
            "progress" => {
                let number = |key: &str| event[key].as_u64().unwrap_or(0);
                t.note.clear();
                t.meter.update(Instant::now(), number("done"), number("total"));
                if t.stage == Stage::Paused {
                    t.meter.pause();
                }
            }
            // Said by SteamCMD, or MEGA while reconnecting
            "note" => {
                t.note = text("text");
                if let Some(percent) = event["percent"].as_u64() {
                    t.meter.update(Instant::now(), percent, 100);
                }
            }
            "finished" if t.from == From::SteamCmd => return self.link_steamcmd_mod(app, i, PathBuf::from(text("file"))),
            "finished" => return self.install_download(app, i, PathBuf::from(text("file"))),
            "failed" => {
                let resumable = event["resumable"].as_bool().unwrap_or(false);
                self.download_failed(app, i, &text("text"), resumable);
                return self.start_downloads(app);
            }
            // The page sent the browser on to MEGA
            "mega" => {
                t.order.url = text("url");
                if mega::is_folder(&t.order.url) {
                    let t = self.downloads.tasks.remove(i);
                    if let Err(e) = self.open_mega_window(t.order, t.game, t.mod_dir) {
                        self.message(app, "MEGA Could Not Be Opened", &e, true);
                    }
                } else {
                    (t.from, t.started) = (From::Mega, false);
                    if t.stage == Stage::Downloading {
                        t.stage = Stage::Queued;
                    }
                }
                return self.start_downloads(app);
            }
            _ => return,
        }
        self.refresh_downloads(app);
    }

    /// The browser process is gone, and with it every download it had.
    pub fn site_downloads_lost(&mut self, app: &App, why: &str) {
        for i in 0..self.downloads.tasks.len() {
            let t = &self.downloads.tasks[i];
            if !matches!(t.from, From::Mega | From::SteamCmd) && t.started {
                if matches!(t.stage, Stage::Queued | Stage::Downloading | Stage::Paused) {
                    self.download_failed(app, i, why, false);
                } else if t.stage == Stage::Failed && t.resumable {
                    let t = &mut self.downloads.tasks[i];
                    t.resumable = false;
                    discard(t.folder.clone());
                }
            }
            // The next process counts the files chosen by hand from 1 again
            let t = &mut self.downloads.tasks[i];
            if t.web_id < 0 {
                t.web_id = i64::MIN;
            }
        }
        self.start_downloads(app);
    }

    // ---------------------------------------------------------------- installing

    fn install_download(&mut self, app: &App, i: usize, file: PathBuf) {
        let t = &mut self.downloads.tasks[i];
        t.stage = Stage::Installing;
        t.meter.pause();
        let (id, from, order, game, mod_dir) = (t.id, t.from, t.order.clone(), t.game, t.mod_dir.clone());
        let app_data = self.app_data.clone();
        std::thread::spawn(move || {
            let work = || match from {
                From::Site(site) => {
                    let mods = install::install(&file, &mod_dir, &app_data, &State::site_origin(site, game.id, &order))?;
                    let recorded = match &mods[..] {
                        [one] if site.one_file => records::remove_older(site.id, &order.card.mod_id, one, &mod_dir),
                        _ => Recorded::default(),
                    };
                    Ok((mods, recorded))
                }
                _ => install_and_record(&file, &order, game, &mod_dir, &app_data),
            };
            let result = with_mod_folder(|| catch_unwind(AssertUnwindSafe(work)))
                .unwrap_or_else(|_| Err("Something went wrong. The details are in crash.log.".to_owned()));
            let _ = slint::invoke_from_event_loop(move || {
                with(|s, app| s.download_installed(app, id, result));
            });
        });
        self.start_downloads(app);
    }

    /// Makes the game see a mod SteamCMD downloaded. It stays in SteamCMD's folder.
    fn link_steamcmd_mod(&mut self, app: &App, i: usize, folder: PathBuf) {
        let t = &mut self.downloads.tasks[i];
        t.stage = Stage::Installing;
        t.installed_in = folder.clone();
        let (id, item, mod_dir) = (t.id, t.order.card.mod_id.clone(), t.mod_dir.clone());
        in_background(
            move || {
                with_mod_folder(|| {
                    fs::create_dir_all(&mod_dir)?;
                    workshop::regenerate(&item, &folder, &mod_dir.join(format!("ugc_{item}.mod")), "")
                })
            },
            move |s, app, result: std::io::Result<()>| {
                if let Some(i) = s.downloads.tasks.iter().position(|t| t.id == id) {
                    match result {
                        Ok(()) => {
                            let t = &mut s.downloads.tasks[i];
                            (t.stage, t.note) = (Stage::Done, "Downloaded and installed".into());
                        }
                        Err(e) => s.download_failed(app, i, &format!("It was downloaded, but its .mod file could not be written: {e}"), false),
                    }
                }
                s.start_downloads(app);
                s.close_if_waiting(app);
                s.start_scan(app);
            },
        );
        self.refresh_downloads(app);
    }

    fn download_installed(&mut self, app: &App, id: i32, result: Result<(Vec<Installed>, Recorded), String>) {
        let Some(i) = self.downloads.tasks.iter().position(|t| t.id == id) else { return };
        let (mods, recorded) = match result {
            Ok(done) => done,
            Err(e) => {
                self.download_failed(app, i, &e, false);
                self.refresh_downloads(app);
                return self.close_if_waiting(app);
            }
        };
        let t = &mut self.downloads.tasks[i];
        let game = t.game.id;
        t.stage = Stage::Done;
        t.installed_in = if let [one] = &mods[..] { t.mod_dir.join(&one.folder) } else { t.mod_dir.clone() };
        t.note = match &mods[..] {
            [one] if !recorded.removed.is_empty() => format!("Updated to mod/{}/ (removed old version)", one.folder),
            [one] => format!("Installed to mod/{}/", one.folder),
            many => format!("Installed {} mods to mod/", many.len()),
        };
        if let (From::Site(_), [one]) = (t.from, &mods[..]) {
            t.order.card.title = one.name.clone();
        }
        t.resumable = false;
        discard(t.folder.clone());
        let title = t.order.card.title.clone();
        if !recorded.replaced.is_empty() {
            for (old, new) in &recorded.replaced {
                self.editor.playsets.replace_everywhere(game, old, new);
            }
            self.mark_changed(app);
            self.flush();
            self.refresh_playsets(app);
        }
        if !recorded.left.is_empty() {
            let text = format!("'{title}' was installed, but:\n\n{}", recorded.left.join("\n\n"));
            self.message(app, "An Old Version Is Still There", &text, true);
        }
        self.refresh_downloads(app);
        self.close_if_waiting(app);
        self.start_scan(app);
    }

    // ---------------------------------------------------------------- the Downloads page

    /// Shows the queue, and its progress on the mods' cards.
    pub fn refresh_downloads(&mut self, app: &App) {
        for url in self.downloads.tasks.iter().map(|t| t.order.card.thumbnail.clone()).collect::<Vec<_>>() {
            self.want_web_pic(app, &url, Size::Card);
        }
        let rows: Vec<DownloadRow> = self
            .downloads
            .tasks
            .iter()
            .map(|t| {
                let thumb = self.web_pics.get(&t.order.card.thumbnail, Size::Card);
                let game = games::game(t.game.id);
                DownloadRow {
                    id: t.id,
                    title: t.order.card.title.as_str().into(),
                    file: t.order.file.as_str().into(),
                    game: game.code.into(),
                    accent: color(game.accent),
                    source: match t.from {
                        From::Browser => "LoversLab",
                        From::Mega | From::MegaWindow => "MEGA",
                        From::SteamCmd => "SteamCMD",
                        From::Site(site) => site.name,
                    }
                    .into(),
                    can_pause: t.from.can_pause(),
                    state: match t.stage {
                        Stage::Queued => DownloadState::Queued,
                        Stage::Downloading => DownloadState::Running,
                        Stage::Paused => DownloadState::Paused,
                        Stage::Installing => DownloadState::Installing,
                        Stage::Done => DownloadState::Done,
                        Stage::Failed => DownloadState::Failed,
                        Stage::Cancelled => DownloadState::Cancelled,
                    },
                    part: if matches!(t.stage, Stage::Done | Stage::Installing) { 1.0 } else { t.meter.part() },
                    text: status_text(t).into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            })
            .collect();
        let active = self.downloads.tasks.iter().filter(|t| t.stage.unfinished() && t.stage != Stage::Paused).count();
        let page = app.global::<ui::Downloads>();
        page.set_summary(format!("{active} active • {} total", rows.len()).into());
        page.set_finished(self.downloads.tasks.iter().any(|t| !t.stage.unfinished()));
        show_rows(&self.download_rows, rows);
        app.global::<Shell>().set_active_downloads(active as i32);
        self.refresh_web_progress(app);
        self.refresh_site_progress(app);
    }
}

fn status_text(t: &Task) -> String {
    match t.stage {
        Stage::Queued => "Waiting for its turn…".into(),
        Stage::Downloading if t.from == From::SteamCmd => if t.note.is_empty() { "Starting…".into() } else { t.note.clone() },
        Stage::Downloading if !t.note.is_empty() => t.note.clone(),
        Stage::Downloading if t.meter.done == 0 => "Starting…".into(),
        Stage::Downloading => t.meter.text(),
        Stage::Paused => format!("Paused ({:.0}%)", (t.meter.part() * 100.0).floor()),
        Stage::Installing => "Installing…".into(),
        Stage::Done => t.note.clone(),
        Stage::Failed if t.resumable && t.meter.done > 0 => {
            if t.meter.total > 0 {
                format!("Failed at {:.0}%: {} (retry to resume)", (t.meter.part() * 100.0).floor(), t.note)
            } else {
                format!("Failed: {} (retry to resume)", t.note)
            }
        }
        Stage::Failed => format!("Failed: {}", t.note),
        Stage::Cancelled => "Cancelled".into(),
    }
}

/// Whether two download URLs point to the same file, ignoring a refreshed LoversLab `csrfKey`.
fn same_download_url(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let strip = |raw: &str| {
        let Ok(mut parsed) = url::Url::parse(raw) else { return raw.to_owned() };
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != "csrfKey")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        parsed.query_pairs_mut().clear().extend_pairs(pairs);
        parsed.into()
    };
    strip(a) == strip(b)
}

/// Installs a downloaded archive and records which page it came from.
fn install_and_record(
    file: &Path,
    order: &Order,
    game: &Game,
    mod_dir: &Path,
    app_data: &Path,
) -> Result<(Vec<Installed>, Recorded), String> {
    // First, so nothing is installed that couldn't be recorded
    let mut all = Records::load(app_data, game.id)?;
    let sign = records::signature_for(&order.card, game.id, &order.version);
    let mods = install::install(file, mod_dir, app_data, &sign)?;
    let recorded = all.record_install(&order.card, &order.version, &mods, mod_dir, order.replace_all)?;
    Ok((mods, recorded))
}

/// Runs in the background, reporting the same way as the browser process does.
fn from_steamcmd(web_id: i64, tools: &Path, order: &steamcmd::Order, stop: &steamcmd::Stop) {
    let report = |mut event: Value| {
        event["id"] = json!(web_id);
        let _ = slint::invoke_from_event_loop(move || {
            with(|s, app| s.download_said(app, &event));
        });
    };
    let say = |text: &str| {
        let percent = text.split('%').next().filter(|_| text.contains('%')).and_then(|t| t.trim().parse::<u64>().ok());
        report(json!({ "event": "note", "text": text, "percent": percent }));
    };
    match steamcmd::download(tools, order, stop, &say) {
        Ok(Some(folder)) => report(json!({ "event": "finished", "file": folder })),
        Ok(None) => {}
        Err(e) => report(json!({ "event": "failed", "text": e })),
    }
}

/// Runs in the background, reporting the same way as the browser process does.
fn from_mega(web_id: i64, url: &str, folder: &Path, stop: &AtomicBool) {
    const RETRY_DELAYS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10)];
    const MAX_RECONNECTS: usize = 10;

    let report = |mut event: Value| {
        event["id"] = json!(web_id);
        let _ = slint::invoke_from_event_loop(move || {
            with(|s, app| s.download_said(app, &event));
        });
    };
    let wait = |delay: Duration| -> bool {
        let start = Instant::now();
        while start.elapsed() < delay {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        !stop.load(Ordering::Relaxed)
    };
    let part = folder.join("download.part");
    let work = || -> Result<Option<PathBuf>, String> {
        let (mut consecutive, mut total_reconnects) = (0usize, 0usize);
        let file = loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let before = fs::metadata(&part).map_or(0, |m| m.len());
            let attempt = (|| -> Result<_, String> {
                let file = mega::info(url, Duration::from_secs(15))?;
                let last = Mutex::new(None::<Instant>);
                let outcome = mega::download(&file, &part, stop, &|done| {
                    let mut last = last.lock().expect("only this thread uses it");
                    if done == file.size || last.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
                        *last = Some(Instant::now());
                        report(json!({ "event": "progress", "done": done, "total": file.size }));
                    }
                })?;
                Ok((file, outcome))
            })();
            match attempt {
                Ok((_, mega::Outcome::Stopped)) => return Ok(None),
                Ok((file, mega::Outcome::Finished)) => break file,
                Err(e) => {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    let after = fs::metadata(&part).map_or(0, |m| m.len());
                    if after > before {
                        consecutive = 0;
                    }
                    if mega::is_transient_error(&e) && consecutive < RETRY_DELAYS.len() && total_reconnects < MAX_RECONNECTS {
                        let delay = RETRY_DELAYS[consecutive];
                        consecutive += 1;
                        total_reconnects += 1;
                        report(json!({
                            "event": "note",
                            "text": format!("Connection lost — reconnecting in {}s…", delay.as_secs()),
                        }));
                        if !wait(delay) {
                            return Ok(None);
                        }
                        continue;
                    }
                    return Err(e);
                }
            }
        };
        let name: String = file.name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
        let name = name.trim_matches([' ', '.']);
        let saved = folder.join(if name.is_empty() { "mod_archive.zip" } else { name });
        fs::rename(&part, &saved).map_err(|e| format!("The download could not be saved: {e}"))?;
        Ok(Some(saved))
    };
    match work() {
        Ok(Some(saved)) => report(json!({ "event": "finished", "file": saved })),
        Ok(None) => {}
        Err(e) if !stop.load(Ordering::Relaxed) => {
            let e: String = e;
            report(json!({ "event": "failed", "text": e }));
        }
        Err(_) => {}
    }
}
