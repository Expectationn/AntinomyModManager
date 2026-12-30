//! The window: what each control does, and keeping the screens in step with the data.

mod dialogs;
mod downloads;
mod files;
mod icons;
mod jobs;
mod mod_sites;
mod mods;
mod page;
mod playsets;
mod saving;
mod settings;
mod site;
mod site_list;
mod thumbs;
mod tools;
mod updates;
mod web;
mod webpics;
mod workshop;

pub mod ui {
    slint::include_modules!();
}

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use antinomy::config::Config;
use antinomy::editor::Editor;
use antinomy::games::{self, GAMES};
use antinomy::modpage::ModPage;
use antinomy::playsets::Playsets;
use antinomy::scan::{full_scan, Library, ScanTarget};
use antinomy::sites::{self, WORKSHOP};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel, Weak};

use ui::{App, GameButton, GameTick, Shell, Tab};

pub use files::{app_data_dir, browser_dir};

type PageWaiter = Box<dyn FnOnce(&mut State, &App, Result<Arc<ModPage>, String>)>;

/// Everything the window works with. Only the window's own thread touches it.
pub struct State {
    app: Weak<App>,
    app_data: PathBuf,
    config: Config,
    editor: Editor,
    library: Arc<Library>,
    /// False until the selected game's mods were read; nothing counts as missing before that.
    scanned: bool,
    scan: Scan,
    job: jobs::Job,
    saver: saving::Saver,
    thumbs: thumbs::Thumbs,
    pending: Option<dialogs::Pending>,
    picks: dialogs::Picks,
    playset_rows: Rc<VecModel<ui::PlaysetRow>>,
    mod_rows: Rc<VecModel<ui::ModRow>>,
    pick_rows: Rc<VecModel<ui::PickRow>>,
    site: site::Site,
    web: web::Web,
    web_pics: webpics::WebPics,
    /// Who asked for a mod's page that is still loading, by mod.
    page_waiters: HashMap<String, Vec<PageWaiter>>,
    downloads: downloads::Downloads,
    mod_sites: mod_sites::ModSites,
    site_lists: site_list::SiteLists,
    web_rows: Rc<VecModel<ui::WebCard>>,
    file_rows: Rc<VecModel<ui::WebFile>>,
    page: page::Page,
    workshop: workshop::Workshop,
    tools: tools::Tools,
    updates: updates::Updates,
    work_rows: Rc<VecModel<ui::WorkCard>>,
    download_rows: Rc<VecModel<ui::DownloadRow>>,
}

#[derive(Default)]
struct Scan {
    running: bool,
    /// Another scan was asked for meanwhile.
    again: bool,
    then_add_mods: bool,
    /// Asked for with the Rescan button, so say when it is done.
    announce: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `f` with the state and the window. Does nothing once the window is gone.
pub fn with<R>(f: impl FnOnce(&mut State, &App) -> R) -> Option<R> {
    STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let app = state.app.upgrade()?;
        Some(f(state, &app))
    })
}

/// Runs `work` off the window's thread, then `then` on it.
pub fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut State, &App, T) + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = work();
        let _ = slint::invoke_from_event_loop(move || {
            with(|s, app| then(s, app, result));
        });
    });
}

/// Creates the window and fills it. With `sample`, shows that many made-up mods and saves nothing.
pub fn open(sample: Option<usize>) -> Result<App, slint::PlatformError> {
    let app = App::new()?;
    let app_data = app_data_dir();
    let config = Config::load(&app_data);
    let game = config.game().id;
    let playsets = Playsets::load(&app_data, game, config.load_order_file().as_deref());
    let problem = [&config.problem, &playsets.problem].into_iter().flatten().cloned().collect::<Vec<_>>().join("\n\n");

    if sample.is_none() {
        downloads::clean(&app_data);
    }
    let state = State {
        app: app.as_weak(),
        editor: Editor::new(playsets, game),
        config,
        library: Arc::default(),
        scanned: false,
        scan: Scan::default(),
        job: jobs::Job::default(),
        saver: saving::Saver::start(app.as_weak(), sample.is_none()),
        thumbs: thumbs::Thumbs::default(),
        pending: None,
        picks: dialogs::Picks::default(),
        playset_rows: Rc::default(),
        mod_rows: Rc::default(),
        pick_rows: Rc::default(),
        site: site::Site::default(),
        web: web::Web::default(),
        web_pics: webpics::WebPics::new(&app_data),
        page_waiters: HashMap::new(),
        downloads: downloads::Downloads::default(),
        mod_sites: mod_sites::ModSites::default(),
        site_lists: site_list::SiteLists::default(),
        web_rows: Rc::default(),
        file_rows: Rc::default(),
        page: page::Page::default(),
        workshop: workshop::Workshop::default(),
        tools: tools::Tools::default(),
        updates: updates::Updates::default(),
        work_rows: Rc::default(),
        download_rows: Rc::default(),
        app_data,
    };
    STATE.set(Some(state));

    wire(&app);
    playsets::wire(&app);
    mods::wire(&app);
    jobs::wire(&app);
    settings::wire(&app);
    mod_sites::wire(&app);
    site_list::wire(&app);
    dialogs::wire(&app);
    page::wire(&app);
    web::wire(&app);
    workshop::wire(&app);
    downloads::wire(&app);
    tools::wire(&app);
    updates::wire(&app);

    with(|s, app| {
        app.global::<ui::Playsets>().set_rows(ModelRc::from(s.playset_rows.clone()));
        app.global::<ui::Mods>().set_rows(ModelRc::from(s.mod_rows.clone()));
        app.global::<ui::Dialogs>().set_picks(ModelRc::from(s.pick_rows.clone()));
        let web = app.global::<ui::Web>();
        web.set_cards(ModelRc::from(s.web_rows.clone()));
        web.set_files(ModelRc::from(s.file_rows.clone()));
        app.global::<ui::Downloads>().set_rows(ModelRc::from(s.download_rows.clone()));
        s.refresh_shell(app);
        s.refresh_playsets(app);
        s.refresh_settings(app);
        match sample {
            Some(count) => s.use_samples(app, count),
            None => {
                s.start_scan(app);
                s.start_updates(app);
            }
        }
        if !problem.is_empty() {
            s.message(app, "A File Could Not Be Read", &problem, true);
        }
    });
    Ok(app)
}

/// Finishes saving. Call after the window closed.
pub fn close() {
    STATE.with_borrow_mut(|state| {
        if let Some(mut s) = state.take() {
            s.flush();
            s.saver.finish();
            s.site.stop();
            s.downloads.stop_steamcmd();
        }
    });
}

fn wire(app: &App) {
    let shell = app.global::<Shell>();
    shell.on_switch_game(|id| {
        with(|s, app| s.switch_game(app, games::game(&id).id));
    });
    shell.on_choose_games(|| {
        with(|s, app| s.ask_games(app));
    });
    shell.on_tab_opened(|tab| {
        with(|s, app| match tab {
            Tab::Mods => s.start_scan(app),
            Tab::Settings => s.refresh_settings(app),
            Tab::Workshop => {
                s.start_scan(app);
                s.refresh_workshop(app);
                s.open_workshop(app);
            }
            Tab::Tools => {
                s.start_scan(app);
                s.open_tools(app);
            }
            Tab::Adult => s.open_web(app),
            _ => {}
        });
    });
}

impl State {
    /// Everything around the pages: sidebar, header, tabs and the launch button.
    fn refresh_shell(&mut self, app: &App) {
        let shell = app.global::<Shell>();
        let active = self.config.game();
        let visible = self.config.visible_games();
        let buttons: Vec<GameButton> = GAMES
            .iter()
            // The selected game stays in the sidebar even if it was hidden
            .filter(|g| g.id == active.id || visible.iter().any(|v| v == g.id))
            .map(|g| {
                let icon = icons::game_icon(&self.config.paths_of(g).binary);
                GameButton {
                    id: g.id.into(),
                    code: g.code.into(),
                    name: g.name.into(),
                    has_icon: icon.is_some(),
                    icon: icon.unwrap_or_default(),
                    accent: color(g.accent),
                    active: g.id == active.id,
                }
            })
            .collect();
        shell.set_games(ModelRc::new(VecModel::from(buttons)));
        shell.set_game_name(active.name.into());
        shell.set_game_code(active.code.into());
        shell.set_app_id(self.config.paths().app_id.into());
        shell.set_accent(color(active.accent));
        let adult = active.id == "ck3" && self.config.adult_browser();
        shell.set_adult_tab(adult);
        let workshop = self.config.site_on(WORKSHOP);
        shell.set_workshop_tab(workshop);
        self.refresh_sites(app);
        let gone = match shell.get_tab() {
            Tab::Adult => !adult,
            Tab::Workshop => !workshop,
            _ => self.site_tab_gone(app),
        };
        if gone {
            shell.set_tab(Tab::Playsets);
        }
        let playsets = app.global::<ui::Playsets>();
        playsets.set_launch_text(format!("Launch {}", active.code).into());
        playsets.set_debug_mode(self.config.debug_mode());
        self.report_problems(app);
    }

    /// The games with a tick for each one shown in the sidebar.
    fn game_ticks(&self) -> ModelRc<GameTick> {
        let visible = self.config.visible_games();
        ModelRc::new(VecModel::from_iter(GAMES.iter().map(|g| GameTick {
            id: g.id.into(),
            code: g.code.into(),
            name: g.name.into(),
            visible: visible.iter().any(|v| v == g.id),
        })))
    }

    fn show_game(&mut self, app: &App, id: &str, visible: bool) {
        self.config.set_game_visible(id, visible);
        self.refresh_shell(app);
        app.global::<ui::Settings>().set_games(self.game_ticks());
        app.global::<ui::Dialogs>().set_games(self.game_ticks());
    }

    fn switch_game(&mut self, app: &App, id: &'static str) {
        if id == self.config.game().id {
            return;
        }
        self.flush();
        self.config.set_game(id);
        self.editor.playsets.switch_game(id, self.config.load_order_file().as_deref());
        self.editor.game = id;
        self.editor.clear_selection();
        self.library = Arc::default();
        self.scanned = false;
        self.set_status(app, "Ready", false);
        self.mods_status(app, "Ready", false);
        self.refresh_shell(app);
        self.refresh_playsets(app);
        self.refresh_mods(app);
        self.refresh_settings(app);
        self.workshop_game_changed(app);
        self.site_game_changed(app);
        self.tools_game_changed(app);
        if app.global::<Shell>().get_tab() == Tab::Site {
            if let Some(site) = sites::site(&app.global::<ui::Sites>().get_current()) {
                self.show_site(app, site);
            }
        }
        self.start_scan(app);
    }

    // ---------------------------------------------------------------- scanning

    fn scan_target(&self) -> Option<ScanTarget> {
        let paths = self.config.paths();
        Some(ScanTarget {
            game: self.config.game().id,
            mod_dir: self.config.mod_folder()?,
            workshop_dir: paths.workshop,
            steam_app_id: paths.app_id,
            app_data: self.app_data.clone(),
        })
    }

    /// Reads the mod folder in the background. Requests during a scan become one more scan.
    fn start_scan(&mut self, app: &App) {
        if self.scan.running {
            self.scan.again = true;
            return;
        }
        let Some(target) = self.scan_target() else {
            self.scanned = true;
            self.refresh_playsets(app);
            self.refresh_mods(app);
            let text = "The game data folder is not set. Choose it in Settings.";
            self.mods_status(app, text, true);
            return self.set_status(app, text, true);
        };
        self.scan.running = true;
        app.global::<Shell>().set_scanning(true);
        std::thread::spawn(move || {
            let library = jobs::with_mod_folder(|| full_scan(&target));
            let _ = slint::invoke_from_event_loop(move || {
                with(|s, app| s.scan_finished(app, &target, library));
            });
        });
    }

    fn scan_finished(&mut self, app: &App, target: &ScanTarget, library: Library) {
        self.scan.running = false;
        let again = std::mem::take(&mut self.scan.again);
        if self.scan_target().as_ref() == Some(target) {
            self.use_library(app, library);
        }
        if again || !self.scanned {
            return self.start_scan(app);
        }
        app.global::<Shell>().set_scanning(false);
        if std::mem::take(&mut self.scan.announce) {
            self.mods_status(app, "The list is up to date.", false);
        }
        if std::mem::take(&mut self.scan.then_add_mods) {
            self.ask_add_mods(app);
        }
    }

    fn use_library(&mut self, app: &App, library: Library) {
        self.library = Arc::new(library);
        self.scanned = true;
        let before = self.editor.playsets.text();
        self.editor.playsets.remove_repeats();
        if self.editor.playsets.text() != before {
            self.mark_changed(app);
        }
        self.thumbs.load(&self.library);
        self.refresh_playsets(app);
        self.refresh_mods(app);
        self.refresh_workshop(app);
        self.find_site_mods(app);
        self.refresh_tools(app);
        self.refresh_records();
    }

    /// Fills the lists with copies of real mods, to time long lists.
    fn use_samples(&mut self, app: &App, count: usize) {
        let Some(target) = self.scan_target() else { return };
        let real = full_scan(&target);
        if count == 0 || real.mods().is_empty() {
            return self.use_library(app, real);
        }
        let mods: Vec<_> = (0..count)
            .map(|i| {
                let mut m = real.mods()[i % real.mods().len()].clone();
                m.name = format!("{} {i}", m.name);
                m.filename = format!("{i}_{}", m.filename);
                m
            })
            .collect();
        self.editor.playsets.set_mods(Vec::new());
        self.editor.playsets.add(&mods.iter().map(|m| m.filename.clone()).collect::<Vec<_>>());
        self.use_library(app, Library::new(mods));
    }
}

fn color(rgb: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | rgb)
}

/// Makes a list show `rows`, touching only those that differ, so scrolling and hovering carry on.
fn show_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if rows.is_empty() || model.row_count() == 0 {
        return model.set_vec(rows);
    }
    for i in (rows.len()..model.row_count()).rev() {
        model.remove(i);
    }
    let existing = model.row_count();
    for (i, row) in rows.into_iter().enumerate() {
        if i >= existing {
            model.push(row);
        } else if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}
