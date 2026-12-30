//! Writing playsets and load orders off the window's thread, in the order they were asked for.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use antinomy::games::Game;
use antinomy::load_order;
use antinomy::playsets::{filename, is_enabled, save_file};
use antinomy::scan::Library;
use slint::{ComponentHandle, Timer, TimerMode, Weak};
#[cfg(windows)]
use windows::Win32::System::SystemInformation::GetLocalTime;

use super::ui::{self, App};
use super::{with, State};

/// Rapid edits collapse into one save shortly after the last one.
const DELAY: Duration = Duration::from_millis(400);

struct Job {
    file: PathBuf,
    text: String,
    game: &'static Game,
    playset: String,
    data_path: String,
    enabled: Vec<String>,
    library: Arc<Library>,
}

enum Message {
    Write(Job),
    Sync(Sender<()>),
}

pub struct Saver {
    jobs: Option<Sender<Message>>,
    worker: Option<JoinHandle<()>>,
    timer: Timer,
    /// The playset with unsaved edits.
    changed: Option<String>,
    /// False when only made-up mods are shown.
    pub enabled: bool,
}

impl Saver {
    pub fn start(app: Weak<App>, enabled: bool) -> Self {
        let (jobs, queue) = mpsc::channel::<Message>();
        let worker = std::thread::spawn(move || {
            for msg in queue {
                match msg {
                    Message::Write(job) => {
                        let result = write(&job);
                        let _ = app.upgrade_in_event_loop(move |app| {
                            let p = app.global::<ui::Playsets>();
                            p.set_save_error(result.is_err());
                            p.set_save_text(result.map_or_else(|e| e, |()| format!("Auto-saved at {}", clock())).into());
                        });
                    }
                    Message::Sync(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        Self { jobs: Some(jobs), worker: Some(worker), timer: Timer::default(), changed: None, enabled }
    }

    /// Waits until every save already queued has finished on disk.
    pub fn drain(&self) {
        let Some(jobs) = &self.jobs else { return };
        let (done, wait) = mpsc::channel();
        if jobs.send(Message::Sync(done)).is_ok() {
            let _ = wait.recv();
        }
    }

    /// Waits until everything asked for is on disk.
    pub fn finish(&mut self) {
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn write(job: &Job) -> Result<(), String> {
    save_file(&job.file, &job.text)?;
    if job.data_path.is_empty() {
        return Ok(());
    }
    load_order::apply_named(job.game, &job.data_path, Some(&job.playset), &job.enabled, &job.library).map(|_| ())
}

#[cfg(windows)]
fn clock() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

#[cfg(target_os = "linux")]
fn clock() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    let ok = unsafe { !libc::localtime_r(&secs, tm.as_mut_ptr()).is_null() };
    if ok {
        let tm = unsafe { tm.assume_init() };
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    } else {
        let s = secs.rem_euclid(86_400);
        format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn clock() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() % 86_400)
        .unwrap_or(0);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

impl State {
    /// Schedules a save of the playsets and the game's load order file.
    pub fn mark_changed(&mut self, app: &App) {
        if !self.saver.enabled {
            return;
        }
        // The load order file gets the playset that was edited, even if another one is chosen first
        if self.saver.changed.is_none() {
            self.saver.changed = Some(self.editor.playsets.active().to_owned());
        }
        let p = app.global::<ui::Playsets>();
        p.set_save_text("Saving…".into());
        p.set_save_error(false);
        self.saver.timer.start(TimerMode::SingleShot, DELAY, || {
            with(|s, _| s.flush());
        });
    }

    /// Hands any unsaved edits to the writer now.
    pub fn flush(&mut self) {
        self.saver.timer.stop();
        let Some(playset) = self.saver.changed.take() else { return };
        let playsets = &self.editor.playsets;
        let mods = playsets.mods_of(&playset).unwrap_or(playsets.mods());
        let job = Job {
            file: playsets.file.clone(),
            text: playsets.text(),
            game: self.config.game(),
            playset,
            data_path: self.config.paths().data,
            enabled: mods.iter().filter(|m| is_enabled(m)).map(|m| filename(m).to_owned()).collect(),
            library: self.library.clone(),
        };
        if let Some(jobs) = &self.saver.jobs {
            let _ = jobs.send(Message::Write(job));
        }
    }

    /// Hands any unsaved edits to the writer and waits until all queued saves are on disk.
    pub fn flush_and_wait(&mut self) {
        self.flush();
        self.saver.drain();
    }
}
