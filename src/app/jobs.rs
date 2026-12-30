//! Installing, repairing and uninstalling mods from the window. The work runs in the background,
//! one job at a time.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, PoisonError};

use antinomy::install::{self, Installed};
use antinomy::paths::normpath;
use antinomy::scan::{ModInfo, Source};
use antinomy::workshop;
use serde_json::{json, Map};
use slint::{CloseRequestResponse, ComponentHandle};

use super::dialogs::Pending;
use super::ui::{self, App, DialogKind, PageOf};
use super::{files, with, State};

/// Held while mods are read or changed, so a scan never sees a half-installed mod.
static MOD_FOLDER: Mutex<()> = Mutex::new(());

pub fn with_mod_folder<T>(work: impl FnOnce() -> T) -> T {
    let _guard = MOD_FOLDER.lock().unwrap_or_else(PoisonError::into_inner);
    work()
}

#[derive(Default)]
pub struct Job {
    pub running: bool,
    /// The window was closed meanwhile and goes away once the job is done.
    close_after: bool,
}

pub fn wire(app: &App) {
    let m = app.global::<ui::Mods>();
    m.on_rescan(|| {
        with(|s, app| {
            s.mods_status(app, "Reading the mod folder again…", false);
            s.scan.announce = true;
            s.start_scan(app);
        });
    });
    m.on_open_mod_folder(|| {
        with(|s, app| match s.config.mod_folder().filter(|f| f.is_dir()) {
            Some(folder) => files::open_folder(&folder),
            None => s.mods_status(app, "The mod folder does not exist yet. Check the game data folder in Settings.", true),
        });
    });
    m.on_install(|| choose_archive(false));
    app.global::<ui::Playsets>().on_install(|| choose_archive(true));
    m.on_repair(|i| {
        with(|s, app| {
            if let Some(m) = s.library.mods().get(i as usize).cloned() {
                s.repair_one(app, m);
            }
        });
    });
    m.on_repair_all(|| {
        with(|s, app| s.repair_all(app));
    });
    m.on_uninstall(|i| {
        with(|s, app| {
            if let Some(m) = s.library.mods().get(i as usize).cloned() {
                s.ask_uninstall(app, &m);
            }
        });
    });
    app.window().on_close_requested(|| {
        let wait = with(|s, app| {
            let busy = s.job.running || s.downloads.installing();
            s.job.close_after = busy;
            if busy {
                s.mods_status(app, "Finishing first, then the app closes…", false);
            }
            busy
        });
        if wait == Some(true) { CloseRequestResponse::KeepWindowShown } else { CloseRequestResponse::HideWindow }
    });
}

/// Asks for an archive and installs it. From the Playsets page, offers to add its mods there.
fn choose_archive(from_playsets: bool) {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Install Mod Archive")
        .add_filter("Mod archives", &["zip", "rar", "7z"])
        .add_filter("All Files", &["*"]);
    let dialog = with(|_, app| dialog.clone().set_parent(&app.window().window_handle())).unwrap_or(dialog);
    let _ = slint::spawn_local(async move {
        let Some(file) = dialog.pick_file().await else { return };
        with(|s, app| s.install_archive(app, file.path().to_path_buf(), from_playsets));
    });
}

impl State {
    pub fn mods_status(&self, app: &App, text: &str, is_error: bool) {
        let m = app.global::<ui::Mods>();
        m.set_status(text.into());
        m.set_status_error(is_error);
    }

    /// Runs `work` in the background, then `done` with its result, then reads the mod folder again.
    pub fn start_job<T: Send + 'static>(
        &mut self,
        app: &App,
        status: &str,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut State, &App, Result<T, String>) + Send + 'static,
    ) {
        if self.job.running {
            return;
        }
        self.job.running = true;
        app.global::<ui::Mods>().set_busy(true);
        self.mods_status(app, status, false);
        std::thread::spawn(move || {
            let result = with_mod_folder(|| catch_unwind(AssertUnwindSafe(work)))
                .unwrap_or_else(|_| Err("Something went wrong. The details are in crash.log.".to_owned()));
            let _ = slint::invoke_from_event_loop(move || {
                with(|s, app| {
                    s.job.running = false;
                    app.global::<ui::Mods>().set_busy(false);
                    done(s, app, result);
                    s.close_if_waiting(app);
                    s.start_scan(app);
                });
            });
        });
    }

    /// Closes the window if that was asked for while mods were being changed, unless there is a problem
    /// to read.
    pub fn close_if_waiting(&self, app: &App) {
        let d = app.global::<ui::Dialogs>();
        let shows_problem = d.get_kind() == DialogKind::Message && d.get_is_error();
        if self.job.close_after && !self.job.running && !self.downloads.installing() && !shows_problem {
            let _ = slint::quit_event_loop();
        }
    }

    // ---------------------------------------------------------------- installing

    fn install_archive(&mut self, app: &App, archive: std::path::PathBuf, from_playsets: bool) {
        let Some(mod_dir) = self.config.mod_folder() else {
            return self.message(app, "Installation Failed", "The game data folder is not set. Choose it in Settings.", true);
        };
        let (game, app_data) = (self.config.game().id, self.app_data.clone());
        let status = format!("Installing '{}'…", archive.file_name().unwrap_or_default().to_string_lossy());
        if from_playsets && !self.job.running {
            self.set_status(app, &status, false);
        }
        let signature = Map::from_iter([("source".into(), json!("archive")), ("game".into(), json!(game))]);
        self.start_job(
            app,
            &status,
            move || install::install(&archive, &mod_dir, &app_data, &signature),
            move |s, app, result| {
                let (text, failed) = match &result {
                    Ok(mods) => (installed_text(mods), false),
                    Err(e) => (format!("Installation failed: {e}"), true),
                };
                s.mods_status(app, &text, failed);
                if from_playsets {
                    s.set_status(app, &text, failed);
                }
                match result {
                    Err(e) => s.message(app, "Installation Failed", &e, true),
                    Ok(mods) if from_playsets && s.config.game().id == game => s.ask_add_installed(app, &mods),
                    Ok(mods) => s.message(app, "Mod Installed", &details(&mods), false),
                }
            },
        );
    }

    fn ask_add_installed(&mut self, app: &App, mods: &[Installed]) {
        let playset = self.editor.playsets.active().to_owned();
        let message = format!(
            "{}\n\nAdd {} to the playset '{playset}' and turn {} on?",
            details(mods),
            if mods.len() == 1 { "it" } else { "them" },
            if mods.len() == 1 { "it" } else { "them" },
        );
        let files = mods.iter().map(|m| m.file.clone()).collect();
        self.ask(app, Pending::AddInstalled(files), "Mod Installed", &message, "Add to Playset");
        let d = app.global::<ui::Dialogs>();
        d.set_danger(false);
        d.set_cancel_text("Keep on Disk Only".into());
    }

    // ---------------------------------------------------------------- repairing

    fn repair_one(&mut self, app: &App, m: ModInfo) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let workshop = self.config.paths().workshop;
        self.start_job(
            app,
            &format!("Repairing '{}'…", m.name),
            move || install::repair(&m, &mod_dir, &workshop),
            |s, app, result| {
                let failed = result.is_err();
                s.mods_status(app, &result.unwrap_or_else(|e| e), failed);
            },
        );
    }

    fn repair_all(&mut self, app: &App) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let (workshop, library) = (self.config.paths().workshop, self.library.clone());
        if library.mods().is_empty() {
            return self.mods_status(app, "There are no mods to repair.", false);
        }
        self.start_job(
            app,
            &format!("Repairing {} mods…", library.mods().len()),
            move || {
                let failed = |m: &&ModInfo| install::repair(m, &mod_dir, &workshop).is_err();
                let names: Vec<String> = library.mods().iter().filter(failed).map(|m| m.name.clone()).collect();
                Ok((library.mods().len() - names.len(), names))
            },
            |s, app, result| match result {
                Ok((done, failed)) if failed.is_empty() => {
                    s.mods_status(app, &format!("Checked and repaired {done} mods. No problems remain."), false);
                }
                Ok((done, failed)) => {
                    let text = format!("Repaired {done} mods. {} could not be repaired.", failed.len());
                    s.mods_status(app, &text, true);
                    let shown = failed.iter().take(12).map(|n| format!("•  {n}")).collect::<Vec<_>>().join("\n");
                    let more = if failed.len() > 12 { format!("\n…and {} more", failed.len() - 12) } else { String::new() };
                    let message = format!(
                        "The files of these mods were not found or could not be changed:\n\n{shown}{more}\n\n\
                         Install them again, or uninstall them to clear them from the list."
                    );
                    s.message(app, "Some Mods Could Not Be Repaired", &message, true);
                }
                Err(e) => s.mods_status(app, &e, true),
            },
        );
    }

    // ---------------------------------------------------------------- uninstalling

    pub fn ask_uninstall(&mut self, app: &App, m: &ModInfo) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let kept = install::kept_folder(m, &mod_dir, &self.config.paths().workshop, &self.app_data);
        let what = match &kept {
            Some(folder) => format!(
                "Only its .mod file will be deleted, and it will be removed from all playsets. Its files stay in {}, \
                 because that is not one of the mod folders this app manages.",
                normpath(&folder.to_string_lossy())
            ),
            None => "Its files will be deleted from your drive, and it will be removed from all playsets. This can't be undone."
                .to_owned(),
        };
        // Steam knows nothing of what SteamCMD downloaded, and is done with a mod whose files are gone
        let steams = m.source == Source::Steam && m.is_path_valid && !install::is_from_steamcmd(m, &self.app_data);
        let Some(id) = item_id(m).filter(|_| steams) else {
            let message = format!("Uninstall '{}' ({})?\n\n{what}", m.name, m.filename);
            return self.ask(app, Pending::Uninstall(m.filename.clone()), "Uninstall Mod", &message, "Uninstall");
        };
        let message = format!(
            "'{}' is a Steam Workshop mod. Unsubscribe from it in Steam, and Steam deletes its files.\n\n\
             If only its files are deleted here, Steam will probably download it again.",
            m.name
        );
        let pending = Pending::UnsubscribeInSteam { id, title: m.name.clone(), file: m.filename.clone() };
        self.ask(app, pending, "Unsubscribe in Steam", &message, "Open in Steam");
        let d = app.global::<ui::Dialogs>();
        d.set_danger(false);
        d.set_other_text("Delete Files Only".into());
    }

    pub fn ask_delete_files_only(&mut self, app: &App, file: &str) {
        let Some(m) = self.mod_named(file) else { return };
        let message = format!(
            "Delete the files of '{}' without unsubscribing?\n\nIt will be removed from all playsets. This can't be undone, but Steam will \
             probably download it again while you are subscribed.",
            m.name
        );
        self.ask(app, Pending::Uninstall(m.filename), "Delete Local Files Only", &message, "Delete Files Only");
    }

    pub fn uninstall(&mut self, app: &App, file: &str) {
        let Some(m) = self.mod_named(file) else { return };
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let (game, workshop, app_data) = (self.config.game().id, self.config.paths().workshop, self.app_data.clone());
        let (name, file) = (m.name.clone(), m.filename.clone());
        self.start_job(
            app,
            &format!("Uninstalling '{name}'…"),
            move || install::uninstall(&m, game, &mod_dir, &workshop, &app_data),
            move |s, app, result| {
                let leftover = match result {
                    Ok(leftover) => leftover,
                    Err(e) => {
                        s.mods_status(app, &e, true);
                        s.workshop_status(app, &e, true);
                        return s.message(app, "Not Uninstalled", &e, true);
                    }
                };
                s.editor.playsets.remove_everywhere(game, &file);
                s.mark_changed(app);
                s.flush();
                s.refresh_playsets(app);
                // Its page has nothing left to show
                if app.global::<ui::Page>().get_of() == PageOf::Workshop {
                    s.close_page(app);
                }
                s.workshop_status(app, &format!("Uninstalled '{name}' and removed it from all playsets."), false);
                match leftover {
                    None => s.mods_status(app, &format!("Uninstalled '{name}' and removed it from all playsets."), false),
                    Some(problem) => {
                        s.mods_status(app, &format!("Uninstalled '{name}', but something was left behind."), true);
                        s.message(app, "Something Was Left Behind", &problem, true);
                    }
                }
            },
        );
    }
}

/// A mod's number on the Workshop.
fn item_id(m: &ModInfo) -> Option<String> {
    Some(m.remote_file_id.clone()).filter(|id| !id.is_empty()).or_else(|| workshop::id_of(&m.filename))
}

fn installed_text(mods: &[Installed]) -> String {
    match mods {
        [one] => format!("Installed '{}'.", one.name),
        many => format!("Installed {} mods: {}", many.len(), many.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

fn details(mods: &[Installed]) -> String {
    let [m] = mods else {
        let shown = mods.iter().take(12).map(|m| format!("•  {} (v{})", m.name, m.version)).collect::<Vec<_>>().join("\n");
        let more = if mods.len() > 12 { format!("\n…and {} more", mods.len() - 12) } else { String::new() };
        return format!("{} mods were installed from this archive:\n\n{shown}{more}", mods.len());
    };
    let game = if m.supported_version.is_empty() { "Any" } else { &m.supported_version };
    format!("{}\n\nVersion: {}\nMade for game version: {game}\nFolder: mod/{}", m.name, m.version, m.folder)
}
