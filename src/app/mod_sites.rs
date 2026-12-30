//! The mod websites, each in a tab of its own. `site_list.rs` lists their mods; this shows the site itself.
//! The browser process shows it inside this window, so this side tells it where, and hides it while a dialog is open.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use antinomy::browser::origin;
use antinomy::games::Game;
use antinomy::sites::{self, ModSite, SITES, WORKSHOP};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, VecModel};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::ui::{self, App, Shell, SiteGo, SiteTab, SiteTick, Tab};
use super::{files, with, State};

/// A site that was opened, and what its downloads are for.
pub struct OpenSite {
    pub site: &'static ModSite,
    pub game: &'static Game,
    pub mod_dir: PathBuf,
    /// It was last opened for one download, not to look around.
    for_download: bool,
}

/// What the browser last said about a site.
#[derive(Default, Clone)]
struct Page {
    url: String,
    loading: bool,
    back: bool,
    forward: bool,
    problem: String,
}

#[derive(Default)]
pub struct ModSites {
    pub open: HashMap<&'static str, OpenSite>,
    pages: HashMap<&'static str, Page>,
    /// Where the page goes in this window, in pixels.
    #[cfg(windows)]
    area: [i32; 4],
    /// Whether a site's tab is open with nothing in front of it.
    shown: bool,
    /// What the browser was last told to show.
    told: Option<Value>,
}

pub fn wire(app: &App) {
    let g = app.global::<ui::Sites>();
    g.on_open(|id| {
        with(|s, app| {
            if let Some(site) = sites::site(&id) {
                // Pressing the tab that is open already goes back to its list
                if app.global::<Shell>().get_tab() == Tab::Site && current(app).is_some_and(|c| c.id == site.id) && s.on_website(site) {
                    return s.back_to_list(app, site);
                }
                s.show_site(app, site);
            }
        });
    });
    g.on_try_again(|| {
        with(|s, app| {
            if let Some(site) = current(app) {
                s.show_site(app, site);
            }
        });
    });
    g.on_go(|to| {
        with(|s, app| s.site_go(app, to));
    });
    // These two come while the window is being laid out, so they wait until that is done
    #[cfg(windows)]
    g.on_placed(|x, y, width, height| {
        let _ = slint::invoke_from_event_loop(move || {
            with(|s, app| {
                let scale = app.window().scale_factor();
                let [left, top, right, bottom] = [x, y, x + width, y + height].map(|v| (v * scale).round() as i32);
                s.mod_sites.area = [left, top, right - left, bottom - top];
                s.place_site(app);
            });
        });
    });
    g.on_show(|shown| {
        let _ = slint::invoke_from_event_loop(move || {
            with(|s, app| {
                s.mod_sites.shown = shown;
                s.place_site(app);
            });
        });
    });
    app.global::<ui::Settings>().on_set_site(|id, on| {
        with(|s, app| {
            s.config.set_site(&id, on);
            if let Some(site) = sites::site(&id).filter(|_| !on) {
                if s.mod_sites.open.remove(site.id).is_some() {
                    s.tell_open_site(&json!({ "do": "site-go", "site": site.id, "to": "off" }));
                }
            }
            s.refresh_shell(app);
            app.global::<ui::Settings>().set_sites(s.site_ticks());
        });
    });
}

pub fn current(app: &App) -> Option<&'static ModSite> {
    sites::site(&app.global::<ui::Sites>().get_current())
}

fn trial_site() -> Option<String> {
    #[cfg(any(test, feature = "headless"))]
    {
        std::env::var("ANTINOMY_TRIAL_SITE").ok()
    }
    #[cfg(not(any(test, feature = "headless")))]
    {
        None
    }
}

/// `ANTINOMY_TRIAL_SITE` stands in for every site in tests, also for a page of one.
pub fn trial_page(page: &str) -> String {
    match trial_site() {
        Some(test) => format!("{}{}", origin(&test), &page[origin(page).len()..]),
        None => page.to_owned(),
    }
}

/// This window, for the browser to put the site in. 0 in tests and on Linux, where sites open in their own window.
#[cfg(windows)]
fn handle(app: &App) -> isize {
    let window = app.window().window_handle();
    let handle = window.window_handle().map(|h| h.as_raw());
    match handle {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

#[cfg(not(windows))]
fn handle(_app: &App) -> isize {
    0
}

impl State {
    /// Lists the tabs of the sites that are on and have the selected game.
    pub fn refresh_sites(&self, app: &App) {
        let game = self.config.game();
        let tabs = SITES.iter().filter(|s| self.config.site_on(s.id) && s.page(game.id).is_some());
        let tabs = tabs.map(|s| SiteTab { id: s.id.into(), name: s.name.into() });
        app.global::<ui::Sites>().set_tabs(ModelRc::new(VecModel::from_iter(tabs)));
    }

    /// Whether the open tab is a site that isn't in the top bar anymore.
    pub fn site_tab_gone(&self, app: &App) -> bool {
        app.global::<Shell>().get_tab() == Tab::Site
            && !current(app).is_some_and(|s| self.config.site_on(s.id) && s.page(self.config.game().id).is_some())
    }

    /// Every tab for getting mods, with a tick if it is on.
    pub fn site_ticks(&self) -> ModelRc<SiteTick> {
        let workshop = SiteTick { id: WORKSHOP.into(), name: "Steam Workshop".into(), on: self.config.site_on(WORKSHOP) };
        let sites = SITES.iter().map(|s| SiteTick { id: s.id.into(), name: s.name.into(), on: self.config.site_on(s.id) });
        ModelRc::new(VecModel::from_iter(std::iter::once(workshop).chain(sites)))
    }

    /// Goes to a site's tab. It is still as the person left it, unless that was for another game.
    pub fn show_site(&mut self, app: &App, site: &'static ModSite) {
        self.choose_site(app, site);
        app.global::<Shell>().set_tab(Tab::Site);
        let website = self.on_website(site);
        app.global::<ui::Sites>().set_website(website);
        if !website {
            self.open_site_list(app, site);
            return self.place_site(app);
        }
        let same = self.mod_sites.open.get(site.id).is_some_and(|o| o.game.id == self.config.game().id);
        match self.config.mod_folder() {
            Some(mod_dir) if same => self.mod_sites.open.get_mut(site.id).expect("just checked").mod_dir = mod_dir,
            _ => self.load_site(app, site, None),
        }
        self.refresh_site(app);
        self.place_site(app);
    }

    /// Shows the app's list of a site's mods instead of the site itself, which stays as it is.
    pub fn back_to_list(&mut self, app: &App, site: &'static ModSite) {
        self.set_website(site, false);
        if current(app).is_some_and(|c| c.id == site.id) {
            app.global::<ui::Sites>().set_website(false);
            if app.global::<Shell>().get_tab() == Tab::Site {
                self.open_site_list(app, site);
            }
            self.place_site(app);
        }
    }

    /// Shows the site itself: as it was left, or at its own list if it was only opened for a download.
    pub fn go_to_website(&mut self, app: &App, site: &'static ModSite) {
        self.set_website(site, true);
        if self.mod_sites.open.get(site.id).is_some_and(|o| o.for_download) {
            self.forget_wanted(site);
            self.load_site(app, site, None);
        }
        self.show_site(app, site);
    }

    /// Opens a site at its list of mods for the selected game, or at `page`.
    pub fn load_site(&mut self, app: &App, site: &'static ModSite, page: Option<&str>) {
        let problem = self.try_load_site(app, site, page).err().unwrap_or_default();
        if !problem.is_empty() {
            self.mod_sites.open.remove(site.id);
        }
        self.mod_sites.pages.insert(site.id, Page { loading: problem.is_empty(), problem, ..Page::default() });
        self.refresh_site(app);
    }

    fn try_load_site(&mut self, app: &App, site: &'static ModSite, page: Option<&str>) -> Result<(), String> {
        let game = self.config.game();
        let mod_dir = self.config.mod_folder().ok_or("The game data folder is not set. Choose it in Settings.")?;
        let list = trial_site().or_else(|| site.page(game.id).map(str::to_owned));
        let for_download = page.is_some() && self.wanted_id(site).is_some();
        let url = page.map(trial_page).or(list).ok_or_else(|| format!("{} has no mods for {}.", site.name, game.name))?;
        let folder = self.new_site_folder();
        fs::create_dir_all(&folder).map_err(|e| format!("The download folder could not be created: {e}"))?;
        self.tell_site(&json!({ "do": "site", "site": site.id, "url": url, "folder": folder, "window": handle(app) }))?;
        self.mod_sites.open.insert(site.id, OpenSite { site, game, mod_dir, for_download });
        Ok(())
    }

    /// Tells the browser where to show which site, if that changed.
    fn place_site(&mut self, app: &App) {
        if self.mod_sites.open.is_empty() {
            self.mod_sites.told = None;
            return;
        }
        let shown = self.mod_sites.shown && app.global::<Shell>().get_tab() == Tab::Site;
        let site = current(app).filter(|s| shown && self.mod_sites.open.contains_key(s.id));
        #[cfg(windows)]
        let at = site.map(|_| self.mod_sites.area);
        #[cfg(not(windows))]
        let at: Option<[i32; 4]> = None;
        let command = json!({ "do": "site-show", "site": site.map(|s| s.id), "at": at });
        if self.mod_sites.told.as_ref() == Some(&command) {
            return;
        }
        #[cfg(windows)]
        if site.is_none() {
            // The keyboard goes back to this window, for the dialog or tab that is open now
            let window = HWND(handle(app) as _);
            if !window.is_invalid() && unsafe { GetForegroundWindow() } == window {
                let _ = unsafe { SetFocus(Some(window)) };
            }
        }
        self.tell_open_site(&command);
        self.mod_sites.told = Some(command);
    }

    fn site_go(&mut self, app: &App, to: SiteGo) {
        let Some(site) = current(app) else { return };
        let to = match to {
            SiteGo::Back => "back",
            SiteGo::Forward => "forward",
            SiteGo::Reload if self.mod_sites.open.contains_key(site.id) => "reload",
            SiteGo::Mods => return self.back_to_list(app, site),
            SiteGo::Reload => {
                self.load_site(app, site, None);
                return self.place_site(app);
            }
            SiteGo::Browser => {
                let page = self.mod_sites.pages.get(site.id).map(|p| p.url.clone()).filter(|u| u.starts_with("http"));
                let list = || site.page(self.config.game().id).map(str::to_owned);
                return page.or_else(list).iter().for_each(|url| files::open_link(url));
            }
        };
        self.tell_open_site(&json!({ "do": "site-go", "site": site.id, "to": to }));
    }

    /// The toolbar above the site.
    fn refresh_site(&self, app: &App) {
        let Some(site) = current(app) else { return };
        let page = self.mod_sites.pages.get(site.id).cloned().unwrap_or_default();
        let g = app.global::<ui::Sites>();
        let url = if page.url.starts_with("http") { page.url.as_str() } else { site.page(self.config.game().id).unwrap_or("") };
        g.set_host(origin(url).trim_start_matches("https://").trim_start_matches("www.").into());
        let guide = self.guide(site, &page.url);
        let about = format!("{} It is installed for {}.", site.about, self.config.game().code);
        g.set_about(if guide.is_empty() { about } else { String::new() }.into());
        g.set_guide(guide.into());
        g.set_loading(page.loading);
        g.set_can_back(page.back);
        g.set_can_forward(page.forward);
        g.set_problem(page.problem.into());
    }

    /// The browser reports where the person is on a site, or that it could not be shown.
    pub fn site_page_said(&mut self, app: &App, event: &Value) {
        let Some(site) = event["site"].as_str().and_then(sites::site) else { return };
        let problem = event["text"].as_str().unwrap_or("").to_owned();
        if event["event"] == "site-closed" {
            self.mod_sites.open.remove(site.id);
            self.mod_sites.told = None;
            #[cfg(not(windows))]
            if problem.is_empty() {
                self.back_to_list(app, site);
            }
        }
        let is = |key: &str| event[key] == true;
        let page = Page { url: event["url"].as_str().unwrap_or("").into(), loading: is("loading"), back: is("back"), forward: is("forward"), problem };
        let (url, loading) = (page.url.clone(), page.loading);
        self.mod_sites.pages.insert(site.id, page);
        self.follow_wanted(app, site, &url, loading);
        self.refresh_site(app);
    }

    /// The browser process is gone, and with it every site.
    pub fn sites_lost(&mut self, app: &App, why: &str) {
        for (id, _) in self.mod_sites.open.drain() {
            self.mod_sites.pages.insert(id, Page { problem: why.to_owned(), ..Page::default() });
        }
        self.mod_sites.told = None;
        self.refresh_site(app);
    }
}
