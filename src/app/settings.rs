//! The Settings page.

use std::fs;
use std::path::{Path, PathBuf};

use antinomy::config::GamePaths;
use antinomy::games::{detect_binary, detect_data_folder, detect_workshop};
use antinomy::paths::normpath;
use slint::ComponentHandle;

use super::dialogs::Pending;
use super::ui::{self, App, PathKind};
use super::{files, with, State};

pub fn wire(app: &App) {
    let g = app.global::<ui::Settings>();
    g.set_about(format!("Antinomy Mod Manager v{}", env!("CARGO_PKG_VERSION")).into());
    g.on_turn_on_adult(|| {
        with(|s, app| {
            let message = "This is for adults only.\n\nYou also need a LoversLab account. If you aren't signed in yet, \
                           LoversLab's own sign-in page opens next.";
            s.ask(app, Pending::TurnOnAdult, "LoversLab (18+)", message, "I'm 18 or Older");
            app.global::<ui::Dialogs>().set_danger(false); // it deletes nothing
        });
    });
    g.on_turn_off_adult(|| {
        with(|s, app| s.set_adult_browser(app, false));
    });
    g.on_show_game(|id, on| {
        with(|s, app| s.show_game(app, &id, on));
    });
    g.on_browse(browse);
    g.on_detect(|kind| {
        with(|s, app| s.detect(app, kind));
    });
    g.on_detect_all(|| {
        with(|s, app| s.detect_all(app));
    });
    g.on_save(|| {
        with(|s, app| s.save_settings(app));
    });
    g.on_clear_cache(|| {
        with(|s, app| {
            let size = app.global::<ui::Settings>().get_cache_size();
            let message = format!(
                "Clear all cached thumbnails and temporary files? {size}\n\nThey are downloaded again as you browse. \
                 Your settings, playsets, and sign-ins stay as they are."
            );
            s.ask(app, Pending::ClearCache, "Clear Local Cache", &message, "Clear Cache");
        });
    });
    g.on_open_data_dir(|| {
        with(|s, _| files::open_folder(&s.app_data));
    });
    g.on_open_crash_log(|| {
        with(|s, app| {
            let log = s.app_data.join("crash.log");
            if log.is_file() {
                files::show_file(&log);
            } else {
                s.message(app, "No Crash Log Yet", &format!("There is no crash.log in:\n{}", s.app_data.display()), false);
            }
        });
    });
    g.on_open_license(|| {
        with(|s, app| {
            if let Some(file) = files::find_notice(&["LICENSE.txt", "LICENSE"]) {
                files::open_file(&file);
            } else {
                s.message(app, "License File Not Found", "Could not find LICENSE.txt next to the application.", false);
            }
        });
    });
    g.on_open_third_party_notices(|| {
        with(|s, app| {
            if let Some(file) = files::find_notice(&["THIRD_PARTY_LICENSES.md"]) {
                files::open_file(&file);
            } else {
                s.message(app, "Notices File Not Found", "Could not find THIRD_PARTY_LICENSES.md next to the application.", false);
            }
        });
    });
}

fn browse(kind: PathKind) {
    let Some(dialog) = with(|_, app| {
        let current = field(app, kind);
        let start = Path::new(&current).ancestors().find(|p| p.is_dir()).unwrap_or(Path::new("")).to_path_buf();
        rfd::AsyncFileDialog::new().set_directory(start).set_parent(&app.window().window_handle())
    }) else {
        return;
    };
    let _ = slint::spawn_local(async move {
        let chosen = match kind {
            PathKind::Data => dialog.set_title("Select Game Data Folder").pick_folder().await,
            PathKind::Workshop => dialog.set_title("Select Steam Workshop Content Folder").pick_folder().await,
            PathKind::Binary => {
                dialog.set_title("Select Game Program").add_filter("Programs", &["exe"]).add_filter("All Files", &["*"]).pick_file().await
            }
        };
        if let Some(chosen) = chosen {
            with(|_, app| set_field(app, kind, &normpath(&chosen.path().to_string_lossy())));
        }
    });
}

fn field(app: &App, kind: PathKind) -> String {
    let g = app.global::<ui::Settings>();
    match kind {
        PathKind::Data => g.get_data(),
        PathKind::Binary => g.get_binary(),
        PathKind::Workshop => g.get_workshop(),
    }
    .trim()
    .to_owned()
}

fn set_field(app: &App, kind: PathKind, value: &str) {
    let g = app.global::<ui::Settings>();
    match kind {
        PathKind::Data => g.set_data(value.into()),
        PathKind::Binary => g.set_binary(value.into()),
        PathKind::Workshop => g.set_workshop(value.into()),
    }
}

impl State {
    pub fn refresh_settings(&mut self, app: &App) {
        let g = app.global::<ui::Settings>();
        let (game, paths) = (self.config.game(), self.config.paths());
        g.set_game_title(format!("{} ({}) Configuration", game.name, game.code).into());
        g.set_has_adult_browser(game.id == "ck3");
        g.set_adult_browser(self.config.adult_browser());
        g.set_games(self.game_ticks());
        g.set_sites(self.site_ticks());
        g.set_steam_user(self.config.steam_username().into());
        g.set_data(paths.data.into());
        g.set_binary(paths.binary.into());
        g.set_workshop(paths.workshop.into());
        g.set_app_id(paths.app_id.into());
        g.set_launch_args(paths.launch_args.into());
        g.set_category_url(paths.category_url.into());
        g.set_data_dir(self.app_data.display().to_string().into());
        g.set_status("".into());
        self.measure_cache();
    }

    pub fn set_adult_browser(&mut self, app: &App, on: bool) {
        self.config.set_adult_browser(on);
        app.global::<ui::Settings>().set_adult_browser(on);
        self.refresh_shell(app);
    }

    fn set_settings_status(&self, app: &App, text: &str) {
        app.global::<ui::Settings>().set_status(text.into());
    }

    /// Shows settings that could not be read or written.
    pub fn report_problems(&mut self, app: &App) {
        if let Some(problem) = self.config.problem.take() {
            self.message(app, "Settings Problem", &problem, true);
        }
    }

    /// Looks for one path. The Workshop search starts from the program shown on the page.
    fn find(&self, app: &App, kind: PathKind) -> Option<String> {
        let game = self.config.game();
        let (found, exists): (String, fn(&Path) -> bool) = match kind {
            PathKind::Data => (detect_data_folder(game), Path::is_dir),
            PathKind::Binary => (detect_binary(game), Path::is_file),
            PathKind::Workshop => (detect_workshop(game, &field(app, PathKind::Binary)), Path::is_dir),
        };
        exists(Path::new(&found)).then_some(found)
    }

    fn detect(&mut self, app: &App, kind: PathKind) {
        match self.find(app, kind) {
            Some(found) => {
                set_field(app, kind, &found);
                self.set_settings_status(app, &format!("Found: {found}. Press Save Settings to keep it."));
            }
            None => {
                let what = match kind {
                    PathKind::Data => "data folder",
                    PathKind::Binary => "program",
                    PathKind::Workshop => "Steam Workshop folder",
                };
                let message = format!("Could not find the {} {what} on this PC.", self.config.game().name);
                self.message(app, "Not Found", &message, true);
            }
        }
    }

    fn detect_all(&mut self, app: &App) {
        // In this order, since the Workshop search uses the program just found
        let lines = [(PathKind::Data, "Data"), (PathKind::Binary, "Program"), (PathKind::Workshop, "Workshop")].map(|(kind, name)| {
            let found = self.find(app, kind);
            if let Some(found) = &found {
                set_field(app, kind, found);
            }
            format!("{name}: {}", if found.is_some() { "Found" } else { "Not found" })
        });
        self.message(app, "Auto-Detection Complete", &format!("{}\n\nPress Save Settings to keep these.", lines.join("\n")), false);
    }

    fn save_settings(&mut self, app: &App) {
        // Unsaved edits go to the folder they were made for
        self.flush();
        let g = app.global::<ui::Settings>();
        let before = self.scan_target();
        let paths = GamePaths {
            data: g.get_data().into(),
            binary: g.get_binary().into(),
            workshop: g.get_workshop().into(),
            app_id: g.get_app_id().into(),
            launch_args: g.get_launch_args().into(),
            category_url: g.get_category_url().into(),
        };
        self.config.save_paths(&paths, &g.get_steam_user());
        self.refresh_shell(app);
        self.refresh_settings(app);
        self.set_settings_status(app, "Settings saved.");
        if self.scan_target() != before {
            self.start_scan(app);
        }
    }

    // ---------------------------------------------------------------- cache

    fn measure_cache(&self) {
        let folders = cache_folders(&self.app_data);
        std::thread::spawn(move || {
            let bytes: u64 = folders.iter().flat_map(|f| cached_files(f)).filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
            let text = format!("Current cache size: {:.1} MB", bytes as f64 / 1_048_576.0);
            let _ = slint::invoke_from_event_loop(move || {
                with(|_, app| app.global::<ui::Settings>().set_cache_size(text.into()));
            });
        });
    }

    pub fn clear_cache(&mut self, app: &App) {
        if self.job.running || self.downloads.unfinished() {
            // It would delete the files being downloaded or installed
            return self.message(app, "Cache Not Cleared", "Wait until your downloads are installed, or cancel them, then try again.", true);
        }
        for folder in cache_folders(&self.app_data) {
            for file in cached_files(&folder) {
                let _ = fs::remove_file(file);
            }
            remove_empty_folders(&folder);
        }
        self.measure_cache();
        self.message(app, "Cache Cleared", "The thumbnail cache and temporary files were cleared.", false);
    }
}

fn cache_folders(app_data: &Path) -> [PathBuf; 2] {
    [".cache", "temp_extract"].map(|f| app_data.join(f))
}

/// All files below `folder`, without following links to other places.
fn cached_files(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(t) if t.is_dir() => files.extend(cached_files(&entry.path())),
            Ok(t) if t.is_file() => files.push(entry.path()),
            _ => {}
        }
    }
    files
}

fn remove_empty_folders(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_folders(&entry.path());
            let _ = fs::remove_dir(entry.path());
        }
    }
}
