//! The app's own lists and mod pages for the mod websites, and getting a mod from one of them. The site
//! itself is only opened for the download, at the right page, and closed again once that has begun.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use antinomy::browser::origin;
use antinomy::category::Card;
use antinomy::listing::{self, About, Entry};
use antinomy::scan::{ModInfo, Source};
use antinomy::signature;
use antinomy::sites::ModSite;
use antinomy::steam::{date, short_count};
use antinomy::{paths::normpath, pyjson::text_or_empty};
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel};

use super::downloads::{Order, Stage};
use super::mod_sites::current;
use super::ui::{self, App, PageOf, Shell, Tab, WebCard, WebFile, WebStatus};
use super::web::{join, version_text};
use super::webpics::{Place, Size};
use super::workshop::grouped;
use super::{files, in_background, show_rows, with, State};

/// The list of one site, as the person left it.
#[derive(Default)]
struct List {
    items: Vec<Entry>,
    known: HashSet<String>,
    /// The next page to load.
    page: u64,
    total: u64,
    more: bool,
    loading: bool,
    asked: bool,
    /// Answers for an older list are ignored.
    run: u64,
    error: String,
    /// What was searched for, which the box may no longer say.
    searched: String,
    /// What the controls said when another site was opened.
    query: SharedString,
    sort: i32,
    scroll: f32,
    /// The site itself is open instead.
    website: bool,
}

/// A download the person still has to start, or confirm, on the site.
struct Wanted {
    order: Order,
    game: &'static str,
    /// Where it was opened, which differs from the order's address in tests.
    page: String,
    /// The site sent the person elsewhere, usually to sign in.
    away: bool,
    /// It was opened a second time after that.
    again: bool,
}

/// An installed mod from a site.
struct Here {
    file: String,
    /// The version the site had then, if known.
    version: String,
}

#[derive(Default)]
pub struct SiteLists {
    lists: HashMap<&'static str, List>,
    last_run: u64,
    /// Installed mods, by site and the mod's number there.
    here: HashMap<(&'static str, String), Vec<Here>>,
    about: HashMap<String, Arc<About>>,
    open: Option<(&'static ModSite, Entry)>,
    /// Whose files are being looked up for a download.
    looking: HashSet<String>,
    wanted: HashMap<&'static str, Wanted>,
    cards: Rc<VecModel<WebCard>>,
    files: Rc<VecModel<WebFile>>,
}

pub fn wire(app: &App) {
    let g = app.global::<ui::Sites>();
    g.on_search(|| {
        with(|s, app| s.search_site(app));
    });
    g.on_load_again(|| {
        with(|s, app| {
            s.web_pics.retry_failed();
            let Some(site) = current(app) else { return };
            let list = s.site_lists.lists.entry(site.id).or_default();
            if !list.error.is_empty() && !list.items.is_empty() {
                return s.load_site_list(app, site);
            }
            s.site_lists.about.clear();
            s.start_site_list(app, site);
        });
    });
    g.on_near_end(|| {
        with(|s, app| s.site_near_end(app));
    });
    g.on_go_to_website(|| {
        with(|s, app| {
            if let Some(site) = current(app) {
                s.go_to_website(app, site);
            }
        });
    });
    g.on_open_page(|i| {
        with(|s, app| {
            if let Some((site, entry)) = s.shown_entry(app, i) {
                s.open_entry(app, site, entry);
            }
        });
    });
    g.on_download(|i| {
        with(|s, app| {
            if let Some((site, entry)) = s.shown_entry(app, i) {
                s.download_entry(app, site, entry);
            }
        });
    });
    g.on_download_file(|i| {
        with(|s, app| {
            let Some((site, entry)) = s.site_lists.open.clone() else { return };
            let file = s.site_lists.about.get(&entry.url).and_then(|a| a.files.get(i as usize).cloned());
            if let Some(file) = file {
                s.want_download(app, site, order(&entry, &file.url, &file.name));
            }
        });
    });
    g.on_uninstall(|i| {
        with(|s, app| {
            if let Some((site, entry)) = s.shown_entry(app, i) {
                s.uninstall_entry(app, site, &entry);
            }
        });
    });
    with(|s, app| {
        let g = app.global::<ui::Sites>();
        g.set_cards(ModelRc::from(s.site_lists.cards.clone()));
        g.set_files(ModelRc::from(s.site_lists.files.clone()));
    });
}

fn order(entry: &Entry, url: &str, file: &str) -> Order {
    let card = Card {
        mod_id: entry.id.clone(),
        title: entry.title.clone(),
        author: entry.author.clone(),
        version: entry.version.clone(),
        url: entry.url.clone(),
        thumbnail: entry.thumbnail.clone(),
        ..Card::default()
    };
    Order { card, version: entry.version.clone(), url: url.to_owned(), file: file.to_owned(), replace_all: false }
}

fn notice(app: &App, text: &str) {
    app.global::<ui::Sites>().set_notice(text.into());
}

impl State {
    /// Whether a site's tab shows the site itself.
    pub fn on_website(&self, site: &ModSite) -> bool {
        self.site_lists.lists.get(site.id).is_some_and(|l| l.website)
    }

    pub fn set_website(&mut self, site: &ModSite, on: bool) {
        self.site_lists.lists.entry(site.id).or_default().website = on;
    }

    /// Makes `site` the one whose tab is open, and brings back what its controls said.
    pub fn choose_site(&mut self, app: &App, site: &'static ModSite) {
        let g = app.global::<ui::Sites>();
        let before = current(app);
        if before.is_some_and(|b| b.id == site.id) {
            return;
        }
        if app.global::<ui::Page>().get_of() == PageOf::Site {
            self.close_page(app);
        }
        if let Some(before) = before {
            let list = self.site_lists.lists.entry(before.id).or_default();
            (list.query, list.sort, list.scroll) = (g.get_query(), g.get_sort(), g.get_scroll());
        }
        let list = self.site_lists.lists.entry(site.id).or_default();
        let (query, sort, scroll) = (list.query.clone(), list.sort, list.scroll);
        g.set_current(site.id.into());
        g.set_name(site.name.into());
        g.set_sorts(ModelRc::new(VecModel::from_iter(listing::sorts(site).iter().map(|s| SharedString::from(*s)))));
        g.set_has_files(!site.one_file && site.id != "moddb");
        g.set_search_there(listing::search_page(site, self.config.game().id, "").is_some());
        g.set_query(query);
        g.set_sort(sort);
        notice(app, "");
        self.refresh_site_list(app);
        g.set_scroll(scroll);
    }

    /// Loads a site's list the first time it is looked at.
    pub fn open_site_list(&mut self, app: &App, site: &'static ModSite) {
        if self.site_lists.lists.get(site.id).is_some_and(|l| l.asked) {
            return self.refresh_site_list(app);
        }
        self.start_site_list(app, site);
    }

    /// Forgets the lists when another game is chosen.
    pub fn site_game_changed(&mut self, app: &App) {
        let k = &mut self.site_lists;
        k.lists.clear();
        k.wanted.clear();
        k.looking.clear();
        k.here.clear();
        if app.global::<ui::Page>().get_of() == PageOf::Site {
            self.close_page(app);
        }
        let g = app.global::<ui::Sites>();
        g.set_query("".into());
        g.set_sort(0);
        g.set_scroll(0.0);
        g.set_website(false);
        notice(app, "");
        self.refresh_site_list(app);
    }

    // ---------------------------------------------------------------- loading

    fn search_site(&mut self, app: &App) {
        let Some(site) = current(app) else { return };
        let query = app.global::<ui::Sites>().get_query();
        match listing::search_page(site, self.config.game().id, &query) {
            Some(_) if query.trim().is_empty() => {}
            Some(page) => {
                self.site_lists.wanted.remove(site.id);
                self.set_website(site, true);
                self.load_site(app, site, Some(&page));
                self.show_site(app, site);
            }
            None => self.start_site_list(app, site),
        }
    }

    fn start_site_list(&mut self, app: &App, site: &'static ModSite) {
        let g = app.global::<ui::Sites>();
        self.site_lists.last_run += 1;
        let run = self.site_lists.last_run;
        let list = self.site_lists.lists.entry(site.id).or_default();
        let searched = if g.get_search_there() { String::new() } else { g.get_query().trim().to_owned() };
        *list = List { run, searched, asked: true, website: list.website, ..List::default() };
        g.set_scroll(0.0);
        notice(app, "");
        self.load_site_list(app, site);
    }

    /// Asks for the page after the last one.
    fn load_site_list(&mut self, app: &App, site: &'static ModSite) {
        let sort = app.global::<ui::Sites>().get_sort().max(0) as usize;
        let game = self.config.game().id;
        let Some(list) = self.site_lists.lists.get_mut(site.id).filter(|l| !l.loading) else { return };
        list.loading = true;
        list.error.clear();
        let (run, page, searched) = (list.run, list.page, list.searched.clone());
        self.refresh_site_list(app);
        in_background(
            move || listing::browse(site, game, page, sort, &searched),
            move |s, app, result| {
                let Some(list) = s.site_lists.lists.get_mut(site.id).filter(|l| l.run == run) else { return };
                list.loading = false;
                match result {
                    Ok(answer) => {
                        (list.page, list.total, list.more) = (page + 1, answer.total, answer.more);
                        // Mods move between pages while people browse
                        let known = &mut list.known;
                        list.items.extend(answer.items.into_iter().filter(|e| known.insert(e.id.clone())));
                    }
                    Err(e) => list.error = e,
                }
                s.refresh_site_list(app);
            },
        );
    }

    fn site_near_end(&mut self, app: &App) {
        let Some(site) = current(app) else { return };
        if self.site_lists.lists.get(site.id).is_some_and(|l| l.more && l.error.is_empty() && !l.website) {
            self.load_site_list(app, site);
        }
    }

    // ---------------------------------------------------------------- the list

    /// Finds the installed mods that came from the sites.
    pub fn find_site_mods(&mut self, app: &App) {
        let mut here: HashMap<_, Vec<Here>> = HashMap::new();
        for m in self.library.mods() {
            let Source::Site(site) = m.source else { continue };
            let Some(about) = m.content_folder.as_ref().and_then(|f| signature::read(f)) else { continue };
            let text = |key: &str| about.get(key).map(text_or_empty).unwrap_or_default();
            let id = Some(text("mod_id")).filter(|id| !id.is_empty()).or_else(|| site.mod_id(&text("url")));
            if let Some(id) = id {
                here.entry((site.id, id)).or_default().push(Here { file: m.filename.clone(), version: text("site_version") });
            }
        }
        self.site_lists.here = here;
        self.refresh_site_list(app);
    }

    fn site_mods(&self, site: &ModSite, id: &str) -> &[Here] {
        self.site_lists.here.get(&(site.id, id.to_owned())).map_or(&[], Vec::as_slice)
    }

    fn refresh_site_list(&mut self, app: &App) {
        let Some(site) = current(app) else { return };
        let g = app.global::<ui::Sites>();
        let empty = List::default();
        let list = self.site_lists.lists.get(site.id).unwrap_or(&empty);
        let count = list.items.len();
        g.set_list_loading(list.loading);
        g.set_error(list.error.as_str().into());
        g.set_count(if count == 0 {
            if list.loading { "Loading mods…".into() } else { "".into() }
        } else if site.id == "moddb" {
            format!("The newest files for {}. ModDB gives apps no more than these; search for the rest, or go to its website.", self.config.game().name)
        } else {
            format!("{} mod{}{}", grouped(list.total), if list.total == 1 { "" } else { "s" }, if list.loading { "  •  Loading more…" } else { "" })
        }.into());
        g.set_empty_text(if list.loading || !list.asked {
            format!("Loading mods from {}…", site.name)
        } else if list.searched.is_empty() {
            format!("{} has no mods for {} here yet.", site.name, self.config.game().name)
        } else {
            format!("No mods on {} match your search.", site.name)
        }.into());

        let rows = list.items.iter().enumerate().map(|(i, e)| self.entry_card(i as i32, site, e)).collect();
        let (loading, looked_at) = (list.loading, app.global::<Shell>().get_tab() == Tab::Site);
        let pictures: Vec<String> = if looked_at { list.items.iter().map(|e| e.thumbnail.clone()).collect() } else { Vec::new() };
        show_rows(&self.site_lists.cards, rows);
        for picture in pictures {
            self.want_pic(app, &picture, Size::Card, Place::Web);
        }
        self.refresh_entry_page(app);

        // The new cards may not fill the window, and then there is nothing to scroll
        if !loading {
            Timer::single_shot(Duration::from_millis(120), || {
                with(|s, app| {
                    if app.global::<ui::Sites>().get_at_end() && app.global::<Shell>().get_tab() == Tab::Site {
                        s.site_near_end(app);
                    }
                });
            });
        }
    }

    fn entry_card(&self, id: i32, site: &'static ModSite, e: &Entry) -> WebCard {
        let version = version_text(&e.version);
        let downloads = if e.downloads > 0 { format!("⬇ {}", short_count(e.downloads)) } else { String::new() };
        let thumb = self.web_pics.get(&e.thumbnail, Size::Card);
        let (working, part, problem) = self.entry_progress(site, e);
        let here = self.site_mods(site, &e.id);
        let updated = |h: &Here| !h.version.is_empty() && !e.version.is_empty() && h.version != e.version;
        // On ModDB each file has a page of its own, so there is nothing else to say
        let by = if site.id == "moddb" { e.summary.lines().next().unwrap_or("").to_owned() } else { join(&[&version, &e.author]) };
        WebCard {
            id,
            title: e.title.as_str().into(),
            by: by.into(),
            about: join(&[&downloads, &date(e.updated)]).into(),
            tag: version.into(),
            status: match here {
                [] => WebStatus::New,
                all if all.iter().any(updated) => WebStatus::Update,
                _ => WebStatus::Installed,
            },
            local: false,
            has_thumb: thumb.is_some(),
            thumb: thumb.unwrap_or_default(),
            working,
            part,
            problem,
        }
    }

    /// What is being done for a mod right now, how far it is, and why its last download failed.
    fn entry_progress(&self, site: &'static ModSite, e: &Entry) -> (SharedString, f32, SharedString) {
        if self.site_lists.looking.contains(&e.url) {
            return ("Looking for its files…".into(), 0.0, "".into());
        }
        let Some(t) = self.downloads.of_site(site, self.config.game().id, &e.id) else { return Default::default() };
        let (working, part) = t.working();
        (working.into(), part, if t.stage == Stage::Failed { t.note.as_str().into() } else { "".into() })
    }

    /// Updates only the cards and files that show a download.
    pub fn refresh_site_progress(&mut self, app: &App) {
        let Some(site) = current(app) else { return };
        let Some(list) = self.site_lists.lists.get(site.id) else { return };
        for (i, (mut row, e)) in self.site_lists.cards.iter().zip(&list.items).enumerate() {
            let now = self.entry_progress(site, e);
            if (&row.working, row.part, &row.problem) != (&now.0, now.1, &now.2) {
                (row.working, row.part, row.problem) = now;
                self.site_lists.cards.set_row_data(i, row);
            }
        }
        self.refresh_entry_page(app);
    }

    pub fn site_picture_ready(&mut self, app: &App, url: &str) {
        let (Some(site), Some(picture)) = (current(app), self.web_pics.get(url, Size::Card)) else { return };
        let Some(list) = self.site_lists.lists.get(site.id) else { return };
        for (i, (mut row, _)) in self.site_lists.cards.iter().zip(&list.items).enumerate().filter(|(_, (_, e))| e.thumbnail == url) {
            (row.thumb, row.has_thumb) = (picture.clone(), true);
            self.site_lists.cards.set_row_data(i, row);
        }
    }

    /// The mod behind a button: one in the list, or the open page's.
    fn shown_entry(&self, app: &App, i: i32) -> Option<(&'static ModSite, Entry)> {
        if app.global::<ui::Page>().get_of() == PageOf::Site {
            return self.site_lists.open.clone();
        }
        let site = current(app)?;
        Some((site, self.site_lists.lists.get(site.id)?.items.get(i as usize)?.clone()))
    }

    // ---------------------------------------------------------------- a mod's page

    fn open_entry(&mut self, app: &App, site: &'static ModSite, entry: Entry) {
        self.open_page(app, PageOf::Site, &entry.title);
        self.site_lists.open = Some((site, entry.clone()));
        notice(app, "");
        self.refresh_entry_page(app);
        if let Some(about) = self.site_lists.about.get(&entry.url).cloned() {
            return self.fill_page(app, &about.pictures, &about.blocks, Place::Web);
        }
        in_background(
            move || {
                let about = listing::about(site, &entry);
                (entry, about)
            },
            |s, app, (entry, about)| {
                let about = about.map(Arc::new);
                if let Ok(about) = &about {
                    s.site_lists.about.insert(entry.url.clone(), about.clone());
                }
                if s.site_lists.open.as_ref().is_none_or(|(_, open)| open.url != entry.url) {
                    return;
                }
                match about {
                    Ok(about) => {
                        s.refresh_entry_page(app);
                        s.fill_page(app, &about.pictures, &about.blocks, Place::Web);
                    }
                    Err(e) => {
                        let picture: Vec<String> = Some(entry.picture).into_iter().filter(|p| !p.is_empty()).collect();
                        s.fill_page(app, &picture, &[], Place::Web);
                        s.page_failed(app, &e);
                    }
                }
            },
        );
    }

    pub fn reopen_entry(&mut self, app: &App) {
        if let Some((site, entry)) = self.site_lists.open.clone() {
            self.open_entry(app, site, entry);
        }
    }

    pub fn open_entry_in_browser(&self) {
        if let Some((_, entry)) = &self.site_lists.open {
            files::open_link(&entry.url);
        }
    }

    pub fn forget_open_entry(&mut self, app: &App) {
        if self.site_lists.open.take().is_some() {
            self.site_lists.files.set_vec(Vec::new());
            notice(app, "");
        }
    }

    fn refresh_entry_page(&self, app: &App) {
        let Some((site, e)) = &self.site_lists.open else { return };
        let g = app.global::<ui::Sites>();
        let row = self.entry_card(0, site, e);
        if g.get_page() != row {
            g.set_page(row);
        }
        let about = self.site_lists.about.get(&e.url);
        let state = |url: &str| match self.downloads.of_file(url).map(|t| t.stage) {
            Some(Stage::Queued | Stage::Downloading) => "Downloading…",
            Some(Stage::Paused) => "Paused",
            Some(Stage::Installing) => "Installing…",
            _ => "",
        };
        let files = about.map(|a| a.files.iter()).into_iter().flatten();
        let files = files.map(|f| WebFile { name: f.name.as_str().into(), about: f.about.as_str().into(), mega: false, state: state(&f.url).into() });
        show_rows(&self.site_lists.files, files.collect());

        let folders = self.site_mods(site, &e.id).iter().filter_map(|h| self.library.get(&h.file)?.content_folder.as_ref());
        let folders: Vec<String> = folders.map(|f| normpath(&f.to_string_lossy())).collect();
        let facts = [
            ("Source", site.name.to_owned()),
            ("Author", e.author.clone()),
            ("Version", e.version.clone()),
            ("Game version", e.game_version.clone()),
            (if site.id == "paradox_mods" { "Subscribers" } else { "Downloads" }, if e.downloads > 0 { grouped(e.downloads) } else { String::new() }),
            ("Updated", date(e.updated)),
            ("Size", listing::size_text(e.size)),
            ("Tags", e.tags.join(", ")),
            ("Needs", about.map(|a| a.needs.join(", ")).unwrap_or_default()),
            ("Folder", folders.join("\n")),
        ];
        self.show_facts(facts);
    }

    fn uninstall_entry(&mut self, app: &App, site: &ModSite, entry: &Entry) {
        let mods: Vec<ModInfo> = self.site_mods(site, &entry.id).iter().filter_map(|h| self.library.get(&h.file).cloned()).collect();
        match &mods[..] {
            [] => {}
            [one] => self.ask_uninstall(app, one),
            many => {
                let names: Vec<String> = many.iter().map(|m| format!("•  {}", m.name)).collect();
                let text = format!("These mods were installed from its page:\n\n{}\n\nUninstall the ones you don't want under Installed Mods.", names.join("\n"));
                self.message(app, "More Than One Mod", &text, false);
            }
        }
    }

    // ---------------------------------------------------------------- getting a mod

    /// Goes on to the site if it is clear which file is meant, and lets the person choose if not.
    fn download_entry(&mut self, app: &App, site: &'static ModSite, entry: Entry) {
        if !app.global::<ui::Sites>().get_has_files() {
            let page = listing::download_page(site, &entry);
            return self.want_download(app, site, order(&entry, &page, ""));
        }
        if let Some(about) = self.site_lists.about.get(&entry.url).cloned() {
            let main: Vec<_> = about.files.iter().filter(|f| f.main).collect();
            if let [one] = main[..] {
                return self.want_download(app, site, order(&entry, &one.url, &one.name));
            }
            let open = self.site_lists.open.as_ref().is_some_and(|(_, o)| o.url == entry.url);
            if !open {
                self.open_entry(app, site, entry);
            }
            return notice(app, if about.files.is_empty() {
                "This mod has no files to download right now."
            } else {
                "This mod has more than one file. Choose the one you want below."
            });
        }
        if !self.site_lists.looking.insert(entry.url.clone()) {
            return;
        }
        notice(app, "");
        self.refresh_site_progress(app);
        in_background(
            move || {
                let about = listing::about(site, &entry);
                (entry, about)
            },
            move |s, app, (entry, about)| {
                // Not if the person went elsewhere meanwhile
                let wanted = s.site_lists.looking.remove(&entry.url)
                    && app.global::<Shell>().get_tab() == Tab::Site
                    && current(app).is_some_and(|c| c.id == site.id)
                    && !s.on_website(site);
                match about {
                    Ok(about) => {
                        s.site_lists.about.insert(entry.url.clone(), Arc::new(about));
                        s.refresh_site_progress(app);
                        if wanted {
                            s.download_entry(app, site, entry);
                        }
                    }
                    Err(e) => {
                        s.refresh_site_progress(app);
                        if wanted {
                            notice(app, &e);
                        }
                    }
                }
            },
        );
    }

    /// Opens the page where a download starts. What the site asks of the person is left to them.
    pub fn want_download(&mut self, app: &App, site: &'static ModSite, order: Order) {
        if self.downloads.of_file(&order.url).is_some_and(|t| t.stage.unfinished()) {
            return notice(app, &format!("'{}' is already downloading.", order.card.title));
        }
        notice(app, "");
        let (url, game) = (order.url.clone(), self.config.game().id);
        let page = super::mod_sites::trial_page(&url);
        self.site_lists.wanted.insert(site.id, Wanted { order, game, page, away: false, again: false });
        self.set_website(site, true);
        self.load_site(app, site, Some(&url));
        self.show_site(app, site);
    }

    /// The mod whose Download button is to be pressed on the site.
    pub fn wanted_id(&self, site: &ModSite) -> Option<String> {
        self.site_lists.wanted.get(site.id).map(|w| w.order.card.mod_id.clone())
    }

    /// What is left to do on the site, while it shows the wanted mod or asks for a sign-in.
    pub fn guide(&self, site: &ModSite, url: &str) -> String {
        let Some(w) = self.site_lists.wanted.get(site.id) else { return String::new() };
        let elsewhere = url.starts_with("http") && origin(url) == origin(&w.page) && site.mod_id(url).as_deref() != Some(&w.order.card.mod_id);
        if elsewhere { String::new() } else { format!("{}: {}", w.order.card.title, site.to_download) }
    }

    /// Goes back to the wanted mod if signing in ended on another page of the site.
    pub fn follow_wanted(&mut self, app: &App, site: &'static ModSite, url: &str, loading: bool) {
        let Some(w) = self.site_lists.wanted.get_mut(site.id).filter(|_| url.starts_with("http")) else { return };
        if origin(url) != origin(&w.page) {
            w.away = true;
        } else if site.mod_id(url).as_deref() == Some(&w.order.card.mod_id) {
            w.away = false;
        } else if w.away && !w.again && !loading && !url.contains("auth") {
            w.again = true;
            let page = w.order.url.clone();
            self.load_site(app, site, Some(&page));
        }
    }

    /// A download began on a site. Returns what it is for if it is the wanted one, and goes back to the list.
    pub fn take_wanted(&mut self, app: &App, site: &'static ModSite, game: &str, page: &str) -> Option<Order> {
        let w = self.site_lists.wanted.get(site.id)?;
        if w.game != game || site.mod_id(page).as_deref() != Some(&w.order.card.mod_id) {
            return None;
        }
        let order = self.site_lists.wanted.remove(site.id)?.order;
        self.back_to_list(app, site);
        Some(order)
    }

    pub fn forget_wanted(&mut self, site: &ModSite) {
        self.site_lists.wanted.remove(site.id);
    }

    /// What to record in the folder of a mod from a site, besides its page.
    pub fn site_origin(site: &ModSite, game: &str, order: &Order) -> serde_json::Map<String, serde_json::Value> {
        let mut origin = site.signature(game, &order.card.url);
        for (key, value) in [("mod_id", &order.card.mod_id), ("site_version", &order.version)] {
            if !value.is_empty() {
                origin.insert(key.into(), json!(value));
            }
        }
        origin
    }
}
