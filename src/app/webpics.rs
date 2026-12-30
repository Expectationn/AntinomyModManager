//! Pictures for the mod lists and pages: fetched from the web, kept on disk, and decoded in the background.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use antinomy::steam;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use super::ui::App;
use super::{in_background, with, State};

/// How many pictures the browser fetches at once.
const AT_ONCE: usize = 6;
/// The oldest pictures on disk go once they take more than this.
const MOST_ON_DISK: u64 = 200 * 1024 * 1024;
const LARGEST_PAGE_PICTURE: u32 = 1280;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    /// For the cards in the list.
    Card,
    /// For a mod's page.
    Page,
}

/// Where a picture comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// LoversLab, through the browser the person signed in with.
    Browser,
    /// Anywhere else on the web.
    Web,
    /// A file on this PC, named by its path instead of an address.
    ThisPc,
}

type Key = (String, Size);

enum Found {
    Loading,
    Ready(Image),
    Failed,
}

struct Decode {
    key: Key,
    file: PathBuf,
    most: (u32, u32),
    copy: Copy,
}

/// What the file being decoded is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copy {
    Fetched,
    /// Kept from before, so fetch it again if it turns out damaged.
    Kept,
    /// The person's own file, which is never changed.
    Theirs,
}

pub struct WebPics {
    known: HashMap<Key, Found>,
    to_fetch: VecDeque<Key>,
    fetching: HashSet<Key>,
    /// The addresses that don't need the browser.
    direct: HashSet<String>,
    decoder: Sender<Decode>,
}

impl WebPics {
    pub fn new(app_data: &Path) -> Self {
        let folder = folder(app_data);
        std::thread::spawn(move || trim(&folder));
        let (decoder, jobs) = mpsc::channel::<Decode>();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..3 {
            let jobs = jobs.clone();
            std::thread::spawn(move || loop {
                let next = jobs.lock().map(|j| j.recv());
                let Ok(Ok(job)) = next else { return };
                let pixels = decode(&job.file, job.most);
                let _ = slint::invoke_from_event_loop(move || {
                    with(|s, app| s.web_pic_decoded(app, job, pixels));
                });
            });
        }
        Self { known: HashMap::new(), to_fetch: VecDeque::new(), fetching: HashSet::new(), direct: HashSet::new(), decoder }
    }

    pub fn get(&self, url: &str, size: Size) -> Option<Image> {
        match self.known.get(&(url.to_owned(), size)) {
            Some(Found::Ready(image)) => Some(image.clone()),
            _ => None,
        }
    }

    pub fn failed(&self, url: &str, size: Size) -> bool {
        matches!(self.known.get(&(url.to_owned(), size)), Some(Found::Failed))
    }

    /// Frees the pictures of a mod's page that was closed, and lets failed ones be tried again.
    pub fn drop_page(&mut self) {
        self.to_fetch.retain(|(_, size)| *size != Size::Page);
        let fetching = &self.fetching;
        self.known.retain(|key, _| key.1 != Size::Page || fetching.contains(key));
    }

    pub fn retry_failed(&mut self) {
        self.known.retain(|_, found| !matches!(found, Found::Failed));
    }
}

fn folder(app_data: &Path) -> PathBuf {
    app_data.join(".cache").join("loverslab")
}

fn file_of(app_data: &Path, url: &str) -> PathBuf {
    let mut hash = DefaultHasher::new();
    url.hash(&mut hash);
    folder(app_data).join(format!("{:016x}.img", hash.finish()))
}

fn trim(folder: &Path) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let about = e.metadata().ok().filter(|m| m.is_file())?;
            Some((about.modified().ok()?, about.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, size, file) in files {
        if total <= MOST_ON_DISK {
            break;
        }
        if fs::remove_file(file).is_ok() {
            total -= size;
        }
    }
}

fn decode(file: &Path, (w, h): (u32, u32)) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let full = reader.decode().ok()?;
    let small = if full.width() > w || full.height() > h { full.thumbnail(w, h) } else { full }.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(&small, small.width(), small.height()))
}

impl State {
    /// Starts loading a picture from wherever it came from before, or else through the browser.
    pub fn want_web_pic(&mut self, app: &App, url: &str, size: Size) {
        let place = if self.web_pics.direct.contains(url) { Place::Web } else { Place::Browser };
        self.want_pic(app, url, size, place);
    }

    /// Starts loading a picture unless that was done before. Pages go before the list's cards.
    pub fn want_pic(&mut self, app: &App, url: &str, size: Size, place: Place) {
        if url.is_empty() {
            return;
        }
        let key = (url.to_owned(), size);
        if self.web_pics.known.contains_key(&key) {
            return;
        }
        self.web_pics.known.insert(key.clone(), Found::Loading);
        match place {
            Place::ThisPc => return self.decode_web_pic(app, key, PathBuf::from(url), Copy::Theirs),
            Place::Web => _ = self.web_pics.direct.insert(url.to_owned()),
            Place::Browser => {}
        }
        let file = file_of(&self.app_data, url);
        if file.is_file() {
            return self.decode_web_pic(app, key, file, Copy::Kept);
        }
        match size {
            Size::Card => self.web_pics.to_fetch.push_back(key),
            // After the page's own earlier pictures, before any card's
            Size::Page => {
                let at = self.web_pics.to_fetch.iter().position(|k| k.1 == Size::Card).unwrap_or(self.web_pics.to_fetch.len());
                self.web_pics.to_fetch.insert(at, key);
            }
        }
        self.fetch_web_pics(app);
    }

    fn decode_web_pic(&mut self, app: &App, key: Key, file: PathBuf, copy: Copy) {
        let most = match key.1 {
            Size::Card => {
                let scale = app.window().scale_factor().max(1.0);
                // Square ones are cropped to the card's width
                ((300.0 * scale) as u32, (300.0 * scale) as u32)
            }
            Size::Page => (LARGEST_PAGE_PICTURE, LARGEST_PAGE_PICTURE),
        };
        let _ = self.web_pics.decoder.send(Decode { key, file, most, copy });
    }

    fn fetch_web_pics(&mut self, app: &App) {
        while self.web_pics.fetching.len() < AT_ONCE {
            let Some(key) = self.web_pics.to_fetch.pop_front() else { return };
            let file = file_of(&self.app_data, &key.0);
            let _ = fs::create_dir_all(folder(&self.app_data));
            self.web_pics.fetching.insert(key.clone());
            let url = key.0.clone();
            let to = file.clone();
            let done = move |s: &mut State, app: &App, result: Result<(), String>| {
                s.web_pics.fetching.remove(&key);
                match result {
                    Ok(()) => s.decode_web_pic(app, key, file, Copy::Fetched),
                    Err(_) => s.web_pic_done(app, key, Found::Failed),
                }
                s.fetch_web_pics(app);
            };
            if self.web_pics.direct.contains(&url) {
                in_background(move || steam::save_picture(&url, &to), done);
            } else {
                self.get_picture(app, &url, &to, move |s, app, result| done(s, app, result.map(|_| ())));
            }
        }
    }

    fn web_pic_decoded(&mut self, app: &App, job: Decode, pixels: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        match pixels {
            Some(pixels) => self.web_pic_done(app, job.key, Found::Ready(Image::from_rgba8(pixels))),
            None if job.copy == Copy::Theirs => self.web_pic_done(app, job.key, Found::Failed),
            None => {
                let _ = fs::remove_file(&job.file);
                if job.copy == Copy::Kept {
                    self.web_pics.known.remove(&job.key);
                    let (url, size) = job.key;
                    self.want_web_pic(app, &url, size);
                } else {
                    self.web_pic_done(app, job.key, Found::Failed);
                }
            }
        }
    }

    fn web_pic_done(&mut self, app: &App, key: Key, found: Found) {
        let (url, size) = key.clone();
        self.web_pics.known.insert(key, found);
        match size {
            Size::Card => {
                self.web_picture_ready(&url);
                self.item_picture_ready(&url);
                self.site_picture_ready(app, &url);
                self.refresh_downloads(app);
            }
            Size::Page => self.page_picture_ready(&url),
        }
    }
}
