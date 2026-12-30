//! Updating the app: the check, the download, and handing over to the new version's setup program.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;

use antinomy::updates::{self, Release};
use slint::ComponentHandle;

use super::dialogs::Pending;
use super::ui::{self, App};
use super::{files, in_background, with, State};

const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub struct Updates {
    checking: bool,
    found: Option<Release>,
    /// Set while downloading. True ends it.
    download: Option<Arc<AtomicBool>>,
}

pub fn wire(app: &App) {
    let g = app.global::<ui::Updates>();
    g.on_check(|| {
        with(|s, app| s.check_for_update(app));
    });
    g.on_install(|| {
        with(|s, app| s.ask_update(app));
    });
    g.on_cancel(|| {
        with(|s, _| {
            if let Some(stop) = &s.updates.download {
                stop.store(true, Ordering::Relaxed);
            }
        });
    });
    g.on_set_automatic(|on| {
        with(|s, app| {
            s.config.set_check_updates(on);
            app.global::<ui::Updates>().set_automatic(on);
            s.report_problems(app);
        });
    });
}

/// The folder the app is installed in. `None` on Linux or for a copy that setup didn't put there.
#[cfg(windows)]
fn installed_in() -> Option<PathBuf> {
    let folder = std::env::current_exe().ok()?.parent()?.to_path_buf();
    folder.join("uninstall.exe").is_file().then_some(folder)
}

#[cfg(not(windows))]
fn installed_in() -> Option<PathBuf> {
    None
}

/// Starts the setup program, which waits for this app to close and opens the new one.
#[cfg(windows)]
fn start_setup(setup: &Path, folder: &Path) -> std::io::Result<()> {
    let mut command = Command::new(setup);
    command.arg("--update").arg("--folder").arg(folder);
    if let Some(own) = setup.parent() {
        command.current_dir(own);
    }
    command.spawn().map(|_| ())
}

#[cfg(not(windows))]
fn start_setup(_setup: &Path, _folder: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "automatic setup is only supported on Windows"))
}

impl State {
    /// What to do about updates when the app opens.
    pub fn start_updates(&mut self, app: &App) {
        let app_data = self.app_data.clone();
        std::thread::spawn(move || updates::clean(&app_data, CURRENT));
        let automatic = self.config.check_updates();
        app.global::<ui::Updates>().set_automatic(automatic);
        // Tests without a window only ask a made-up GitHub
        #[cfg(feature = "headless")]
        let should_check = automatic && std::env::var_os("ANTINOMY_TRIAL_UPDATES").is_some();
        #[cfg(not(feature = "headless"))]
        let should_check = automatic;
        if should_check {
            self.check_for_update(app);
        }
    }

    fn update_status(&self, app: &App, text: &str, error: bool) {
        let u = app.global::<ui::Updates>();
        u.set_status(text.into());
        u.set_status_error(error);
    }

    fn check_for_update(&mut self, app: &App) {
        if self.updates.checking || self.updates.download.is_some() {
            return;
        }
        self.updates.checking = true;
        app.global::<ui::Updates>().set_checking(true);
        self.update_status(app, "Checking…", false);
        in_background(
            || updates::check(CURRENT),
            |s, app, result| {
                s.updates.checking = false;
                let g = app.global::<ui::Updates>();
                g.set_checking(false);
                match result {
                    Ok(found) => {
                        let version = found.as_ref().map(Release::name).unwrap_or_default();
                        s.updates.found = found;
                        let text = if version.is_empty() { "You have the newest version.".to_owned() } else { format!("Version {version} is available.") };
                        g.set_version(version.into());
                        s.update_status(app, &text, false);
                    }
                    Err(e) => s.update_status(app, &e, true),
                }
            },
        );
    }

    fn ask_update(&mut self, app: &App) {
        let Some(release) = self.updates.found.clone().filter(|_| self.updates.download.is_none()) else { return };
        if installed_in().is_none() {
            // Setup would install a second copy
            return files::open_link(&release.page);
        }
        let message = format!(
            "You have version {CURRENT}. The app downloads the new one, closes, and opens again by itself.\n\n\
             Your playsets, settings and mods are not changed."
        );
        self.ask(app, Pending::Update, &format!("Update to Version {}?", release.name()), &message, "Update");
        let d = app.global::<ui::Dialogs>();
        d.set_danger(false); // it deletes nothing
        d.set_other_text("What's New".into());
    }

    pub fn show_whats_new(&self) {
        if let Some(release) = &self.updates.found {
            files::open_link(&release.page);
        }
    }

    /// Mods are being downloaded or changed, which closing the app would break off.
    fn too_busy_to_update(&mut self, app: &App) -> bool {
        let busy = self.job.running || self.downloads.unfinished();
        if busy {
            self.update_status(app, "Waiting for your downloads.", false);
            self.message(app, "Not Updated Yet", "Wait until your downloads are installed, or cancel them, then try again.", true);
        }
        busy
    }

    pub fn update(&mut self, app: &App) {
        let Some(release) = self.updates.found.clone().filter(|_| self.updates.download.is_none()) else { return };
        if self.too_busy_to_update(app) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.updates.download = Some(stop.clone());
        let g = app.global::<ui::Updates>();
        g.set_percent(0);
        g.set_downloading(true);
        self.update_status(app, &format!("Downloading version {}…", release.name()), false);
        let app_data = self.app_data.clone();
        in_background(
            move || {
                let shown = AtomicI32::new(0);
                updates::download(&release, &app_data, &|part| {
                    let percent = (part * 100.0) as i32;
                    if shown.swap(percent, Ordering::Relaxed) != percent {
                        let _ = slint::invoke_from_event_loop(move || {
                            with(|_, app| app.global::<ui::Updates>().set_percent(percent));
                        });
                    }
                    !stop.load(Ordering::Relaxed)
                })
            },
            |s, app, result| {
                s.updates.download = None;
                app.global::<ui::Updates>().set_downloading(false);
                match result {
                    Ok(Some(setup)) => s.hand_over(app, &setup),
                    Ok(None) => s.update_status(app, "The update was cancelled.", false),
                    Err(e) => s.update_failed(app, &e),
                }
            },
        );
    }

    fn hand_over(&mut self, app: &App, setup: &Path) {
        if self.too_busy_to_update(app) {
            return;
        }
        let Some(folder) = installed_in() else { return };
        match start_setup(setup, &folder) {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(e) => self.update_failed(app, &format!("The setup program did not start: {e}")),
        }
    }

    fn update_failed(&mut self, app: &App, problem: &str) {
        self.update_status(app, "The update failed.", true);
        self.message(app, "The App Was Not Updated", problem, true);
    }
}
