//! The LoversLab page: the list of mods, one mod's own page, and choosing files to download.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use antinomy::category::{self, has_next_page, page_url, parse_category, parse_search, search_error, search_url, Card, CATEGORIES, SITE};
use antinomy::mega;
use antinomy::modpage::{self, DownloadPage, FileOption, ModPage};
use antinomy::records::{self, Records, Status};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel};

use super::dialogs::Pending;
use super::downloads::{Order, Stage};
use super::jobs::with_mod_folder;
use super::ui::{self, App, DialogKind, PageOf, WebCard, WebFile, WebStatus};
use super::webpics::{Place, Size};
use super::{in_background, show_rows, with, State};

/// In the order of the list on the page.
const SORTS: [&str; 4] = ["file_updated", "file_submitted", "file_downloads", "file_rating"];

/// Something in the list.
#[derive(Clone)]
enum Shown {
    Card(Card),
    /// An installed mod that is not from LoversLab, by its `.mod` file.
    Local(String),
}

#[derive(Default)]
pub struct Web {
    /// The address that showed mods, once one did.
    category: Option<String>,
    cards: Vec<Card>,
    known: HashSet<String>,
    /// The last page in the list.
    page: usize,
    ended: bool,
    loading: bool,
    /// The page after the last one, loaded before it is needed.
    ahead: Option<Vec<Card>>,
    /// The list's end was reached, so show the next page as soon as it is here.
    wants_more: bool,
    /// Active server-side search query on LoversLab; empty while browsing the category list.
    searched: String,
    search_cards: Vec<Card>,
    search_known: HashSet<String>,
    search_page: usize,
    search_ended: bool,
    /// Answers for an older list are ignored.
    run: u64,
    shown: Vec<Shown>,
    pub records: Option<Records>,
    records_problem: Option<String>,

    pages: HashMap<String, Arc<ModPage>>,
    pub open: Option<Card>,
    /// Mods whose files are being looked for after a click on Download.
    finding: HashSet<String>,
    files: Option<Files>,
    /// LoversLab gets turned on once the person turns out to be signed in.
    turning_on: bool,
}

/// The files offered on a mod's page or in the box to choose from.
struct Files {
    card: Card,
    version: String,
    options: Vec<FileOption>,
}

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    /// Download the only file, or ask which one.
    Download,
    /// Show all files in a box.
    Choose,
    /// Show them on the mod's page.
    Page,
}

/// Points at a local page in tests, and is then the only address used.
fn test_category() -> Option<String> {
    #[cfg(any(test, feature = "headless"))]
    {
        std::env::var("ANTINOMY_TRIAL_CATEGORY").ok()
    }
    #[cfg(not(any(test, feature = "headless")))]
    {
        None
    }
}

pub fn wire(app: &App) {
    let w = app.global::<ui::Web>();
    w.on_sign_in(|| {
        with(|s, app| s.sign_in(app));
    });
    w.on_reload(|| {
        with(|s, app| {
            if s.web.searched.is_empty() {
                s.load_list(app);
            } else {
                let query = s.web.searched.clone();
                s.start_search(app, query);
            }
        });
    });
    w.on_search(|| {
        with(|s, app| s.search_web(app));
    });
    w.on_query_edited(|| {
        with(|s, app| s.web_query_edited(app));
    });
    w.on_refresh(|| {
        with(|s, app| {
            app.global::<ui::Web>().set_scroll(0.0);
            s.refresh_web(app);
        });
    });
    w.on_near_end(|| {
        with(|s, app| s.near_end(app));
    });
    w.on_load_more(|| {
        with(|s, app| {
            if !s.web.searched.is_empty() {
                s.load_search_page(app);
            } else if s.web.cards.is_empty() {
                s.load_list(app);
            } else {
                s.load_more(app);
            }
        });
    });
    w.on_open_page(|i| {
        with(|s, app| {
            if let Some(card) = s.shown_card(app, i) {
                s.open_mod_page(app, card);
            }
        });
    });
    w.on_download(|i| {
        with(|s, app| {
            if let Some(card) = s.shown_card(app, i) {
                s.find_files(app, card, Purpose::Download);
            }
        });
    });
    w.on_show_files(|i| {
        with(|s, app| {
            if let Some(card) = s.shown_card(app, i) {
                s.find_files(app, card, Purpose::Choose);
            }
        });
    });
    w.on_retry_files(|| {
        with(|s, app| {
            if let Some(card) = s.web.files.as_ref().map(|f| f.card.clone()) {
                let on_page = s.web.open.is_some();
                s.find_files(app, card, if on_page { Purpose::Page } else { Purpose::Choose });
            }
        });
    });
    w.on_download_file(|i| {
        with(|s, app| s.download_file(app, i as usize));
    });
    w.on_uninstall(|i| {
        with(|s, app| s.ask_uninstall_shown(app, i));
    });
}

impl State {
    /// The address the browser process starts at.
    pub fn first_category(&self) -> String {
        test_category()
            .or_else(|| self.web.category.clone())
            .or_else(|| Some(self.config.paths().category_url).filter(|u| u.starts_with("https://")))
            .unwrap_or_else(|| CATEGORIES[0].to_owned())
    }

    pub fn site_needs_person(&mut self, app: &App, text: &str) {
        app.global::<ui::Web>().set_attention(text.into());
    }

    fn sign_in(&mut self, app: &App) {
        let result = self.tell_site(&json!({ "do": "sign-in" }));
        app.global::<ui::Web>().set_signing_in(result.is_ok());
        if let Err(e) = result {
            self.set_turning_on(app, false);
            self.message(app, "Sign-In Could Not Open", &e, true);
        }
    }

    fn set_turning_on(&mut self, app: &App, on: bool) {
        self.web.turning_on = on;
        app.global::<ui::Settings>().set_adult_turning_on(on);
    }

    /// Turns LoversLab on if the person is signed in there, or else after they sign in.
    pub fn turn_on_adult(&mut self, app: &App) {
        if self.web.turning_on {
            return;
        }
        self.set_turning_on(app, true);
        let url = self.first_category();
        self.get_page(app, &url, |s, app, result| match result {
            Ok(page) => {
                let html = page["html"].as_str().unwrap_or("").to_owned();
                in_background(
                    move || category::user(&html).is_some(),
                    |s, app, signed_in| {
                        if signed_in {
                            s.sign_in_ended(app, true, "");
                        } else {
                            s.sign_in(app);
                        }
                    },
                );
            }
            Err(e) => {
                s.set_turning_on(app, false);
                s.message(app, "LoversLab Not Turned On", &e, true);
            }
        });
    }

    pub fn sign_in_ended(&mut self, app: &App, ok: bool, why: &str) {
        app.global::<ui::Web>().set_signing_in(false);
        if self.web.turning_on {
            self.set_turning_on(app, false);
            if !ok {
                let why = if why.is_empty() { "You need to sign in with a LoversLab account to turn it on." } else { why };
                return self.message(app, "LoversLab Not Turned On", why, true);
            }
            self.set_adult_browser(app, true);
        }
        if ok {
            self.web.pages.clear(); // they may show more now
            self.web_pics.retry_failed();
            self.load_list(app);
        } else if !why.is_empty() {
            self.message(app, "Not Signed In", why, true);
        }
    }

    // ---------------------------------------------------------------- the list

    /// Loads the first page when the tab is opened for the first time.
    pub fn open_web(&mut self, app: &App) {
        if self.web.run == 0 {
            self.load_list(app);
        }
    }

    fn load_list(&mut self, app: &App) {
        let w = &mut self.web;
        w.run += 1;
        w.searched.clear();
        w.search_cards.clear();
        w.search_known.clear();
        (w.search_page, w.search_ended) = (0, false);
        w.cards.clear();
        w.known.clear();
        (w.page, w.ended, w.loading, w.ahead, w.wants_more) = (0, false, true, None, false);
        app.global::<ui::Web>().set_error("".into());
        app.global::<ui::Web>().set_needs_account(false);
        app.global::<ui::Web>().set_scroll(0.0);
        let mut addresses: VecDeque<String> = match (test_category(), &self.web.category) {
            (Some(only), _) => [only].into(),
            (None, Some(known)) => [known.clone()].into(),
            (None, None) => {
                let mut all = VecDeque::from([self.config.paths().category_url]);
                all.extend(CATEGORIES.map(str::to_owned));
                all.retain(|a| a.starts_with("https://"));
                all
            }
        };
        let mut seen = HashSet::new();
        addresses.retain(|a| seen.insert(a.trim_end_matches('/').to_owned()));
        self.refresh_web(app);
        self.try_category(app, addresses, test_category().is_none());
    }

    /// Loads the first page from the first address that shows mods.
    fn try_category(&mut self, app: &App, mut addresses: VecDeque<String>, look_further: bool) {
        let run = self.web.run;
        let Some(address) = addresses.pop_front() else {
            if !look_further {
                return self.list_failed(app, run, "No mods were found on LoversLab. Try again later.");
            }
            // The category may have moved, so look for it in the list of all of them
            return self.get_page(app, &format!("{SITE}/files/"), move |s, app, result| {
                let found = result.ok().and_then(|page| category::find_category(page["html"].as_str().unwrap_or("")));
                if s.web.run == run {
                    s.try_category(app, found.into_iter().collect(), false);
                }
            });
        };
        let url = page_url(&address, 1, self.sort(app));
        self.get_page(app, &url, move |s, app, result| {
            let page = match result {
                Ok(page) => page,
                Err(e) => return s.list_failed(app, run, &e),
            };
            let html = page["html"].as_str().unwrap_or("").to_owned();
            in_background(
                move || (parse_category(&html), category::user(&html)),
                move |s, app, (cards, user)| {
                    if s.web.run != run {
                        return;
                    }
                    let w = app.global::<ui::Web>();
                    w.set_signed_in(user.is_some());
                    w.set_session(match user.as_deref() {
                        None => "Not signed in".into(),
                        Some("") => "Signed in".into(),
                        Some(name) => format!("Signed in as {name}").into(),
                    });
                    if user.is_none() {
                        return s.account_needed(app);
                    }
                    if cards.is_empty() {
                        return s.try_category(app, addresses, look_further);
                    }
                    s.web.category = Some(address);
                    s.add_cards(app, cards);
                },
            );
        });
    }

    fn sort(&self, app: &App) -> &'static str {
        SORTS[(app.global::<ui::Web>().get_sort().max(0) as usize).min(SORTS.len() - 1)]
    }

    /// Shows no mods to someone who isn't signed in.
    fn account_needed(&mut self, app: &App) {
        let w = &mut self.web;
        w.cards.clear();
        w.known.clear();
        w.search_cards.clear();
        w.search_known.clear();
        w.search_ended = true;
        w.pages.clear();
        w.ahead = None;
        w.ended = true;
        let g = app.global::<ui::Web>();
        g.set_signed_in(false);
        g.set_session("Not signed in".into());
        g.set_needs_account(true);
        self.list_failed(app, self.web.run, "Sign in with your LoversLab account to see its mods.");
    }

    fn list_failed(&mut self, app: &App, run: u64, why: &str) {
        if self.web.run == run {
            self.web.loading = false;
            self.web.wants_more = false;
            app.global::<ui::Web>().set_error(why.into());
            self.refresh_web(app);
        }
    }

    fn add_cards(&mut self, app: &App, cards: Vec<Card>) {
        let w = &mut self.web;
        w.loading = false;
        w.wants_more = false;
        w.page += 1;
        let before = w.cards.len();
        w.cards.extend(cards.into_iter().filter(|c| w.known.insert(c.mod_id.clone())));
        // Past the end, the site shows its last page again
        w.ended = w.cards.len() == before;
        self.refresh_web(app);
        self.refresh_records();
        if !self.web.ended {
            self.load_ahead(app);
        }
    }

    /// Fetches the page after the last one shown.
    fn load_ahead(&mut self, app: &App) {
        let Some(address) = test_category().or_else(|| self.web.category.clone()) else { return };
        self.web.loading = true;
        let run = self.web.run;
        let url = page_url(&address, self.web.page + 1, self.sort(app));
        self.get_page(app, &url, move |s, app, result| {
            let page = match result {
                Ok(page) => page,
                Err(e) => return s.list_failed(app, run, &e),
            };
            let html = page["html"].as_str().unwrap_or("").to_owned();
            in_background(
                move || (parse_category(&html), category::user(&html)),
                move |s, app, (cards, user)| {
                    if s.web.run != run {
                        return;
                    }
                    if user.is_none() {
                        return s.account_needed(app);
                    }
                    s.web.loading = false;
                    if s.web.wants_more {
                        return s.add_cards(app, cards);
                    }
                    s.web.ended = cards.iter().all(|c| s.web.known.contains(&c.mod_id));
                    s.web.ahead = (!s.web.ended).then_some(cards);
                    s.refresh_web(app);
                },
            );
        });
    }

    fn search_web(&mut self, app: &App) {
        let g = app.global::<ui::Web>();
        if g.get_filter() == 2 {
            g.set_scroll(0.0);
            return self.refresh_web(app);
        }
        let query = g.get_query().trim().to_owned();
        if query.is_empty() {
            return self.clear_search(app);
        }
        if g.get_filter() != 0 {
            g.set_filter(0);
        }
        self.start_search(app, query);
    }

    fn web_query_edited(&mut self, app: &App) {
        let g = app.global::<ui::Web>();
        if g.get_filter() == 2 {
            g.set_scroll(0.0);
            return self.refresh_web(app);
        }
        if g.get_query().trim().is_empty() && !self.web.searched.is_empty() {
            self.clear_search(app);
        }
    }

    fn clear_search(&mut self, app: &App) {
        let w = &mut self.web;
        w.run += 1;
        w.searched.clear();
        w.search_cards.clear();
        w.search_known.clear();
        (w.search_page, w.search_ended, w.loading, w.wants_more) = (0, false, false, false);
        let g = app.global::<ui::Web>();
        g.set_error("".into());
        g.set_scroll(0.0);
        if self.web.cards.is_empty() {
            self.load_list(app);
        } else {
            self.refresh_web(app);
            if !self.web.ended && self.web.ahead.is_none() {
                self.load_ahead(app);
            }
        }
    }

    fn start_search(&mut self, app: &App, query: String) {
        let w = &mut self.web;
        w.run += 1;
        w.searched = query;
        w.search_cards.clear();
        w.search_known.clear();
        (w.search_page, w.search_ended, w.loading, w.wants_more) = (0, false, false, false);
        let g = app.global::<ui::Web>();
        g.set_error("".into());
        g.set_needs_account(false);
        g.set_scroll(0.0);
        self.load_search_page(app);
    }

    /// Fetches the next page of server-side search results from LoversLab (never pre-fetched, to respect flood control).
    fn load_search_page(&mut self, app: &App) {
        if self.web.loading || self.web.search_ended || self.web.searched.is_empty() {
            return;
        }
        let address = test_category()
            .or_else(|| self.web.category.clone())
            .unwrap_or_else(|| self.first_category());
        self.web.loading = true;
        app.global::<ui::Web>().set_error("".into());
        let run = self.web.run;
        let next_page = self.web.search_page + 1;
        let url = search_url(&address, &self.web.searched, next_page);
        self.refresh_web(app);
        self.get_page(app, &url, move |s, app, result| {
            let page = match result {
                Ok(page) => page,
                Err(e) => return s.list_failed(app, run, &e),
            };
            let html = page["html"].as_str().unwrap_or("").to_owned();
            in_background(
                move || {
                    let cards = parse_search(&html);
                    let user = category::user(&html);
                    let more = has_next_page(&html);
                    let problem = if cards.is_empty() { search_error(&html) } else { None };
                    (cards, user, more, problem)
                },
                move |s, app, (cards, user, more, problem)| {
                    if s.web.run != run {
                        return;
                    }
                    let w = app.global::<ui::Web>();
                    w.set_signed_in(user.is_some());
                    w.set_session(match user.as_deref() {
                        None => "Not signed in".into(),
                        Some("") => "Signed in".into(),
                        Some(name) => format!("Signed in as {name}").into(),
                    });
                    if user.is_none() {
                        return s.account_needed(app);
                    }
                    if let Some(problem) = problem {
                        return s.list_failed(app, run, &problem);
                    }
                    let web = &mut s.web;
                    web.loading = false;
                    web.search_page = next_page;
                    let before = web.search_cards.len();
                    web.search_cards
                        .extend(cards.into_iter().filter(|c| web.search_known.insert(c.mod_id.clone())));
                    // If server title search found nothing on page 1, also check already-loaded mods (e.g. author search).
                    if next_page == 1 && web.search_cards.is_empty() {
                        let q = web.searched.to_lowercase();
                        for c in &web.cards {
                            if format!("{}\n{}\n{}", c.title, c.author, c.version).to_lowercase().contains(&q)
                                && web.search_known.insert(c.mod_id.clone())
                            {
                                web.search_cards.push(c.clone());
                            }
                        }
                    }
                    web.search_ended = !more || (next_page > 1 && web.search_cards.len() == before);
                    s.refresh_web(app);
                    s.refresh_records();
                },
            );
        });
    }

    /// Scrolling automatically loads the next page in both browse and server-side search modes.
    fn near_end(&mut self, app: &App) {
        let w = app.global::<ui::Web>();
        if w.get_filter() != 0 || !w.get_error().is_empty() {
            return;
        }
        if !self.web.searched.is_empty() {
            if !self.web.search_cards.is_empty() && !self.web.search_ended {
                self.load_search_page(app);
            }
        } else if !self.web.cards.is_empty() {
            self.load_more(app);
        }
    }

    fn load_more(&mut self, app: &App) {
        if self.web.ended || self.web.cards.is_empty() {
            return;
        }
        app.global::<ui::Web>().set_error("".into());
        if let Some(cards) = self.web.ahead.take() {
            return self.add_cards(app, cards);
        }
        self.web.wants_more = true;
        if !self.web.loading {
            self.load_ahead(app);
        }
        self.refresh_web(app);
    }

    /// Reads the records again and matches them with the mods on disk and in the list.
    pub fn refresh_records(&mut self) {
        let Some(mod_dir) = self.config.mod_folder().filter(|_| self.config.game().id == "ck3" && self.scanned) else { return };
        let mut cards = self.web.cards.clone();
        for c in &self.web.search_cards {
            if !self.web.known.contains(&c.mod_id) {
                cards.push(c.clone());
            }
        }
        let (app_data, library) = (self.app_data.clone(), self.library.clone());
        let save = self.saver.enabled;
        in_background(
            move || {
                with_mod_folder(|| {
                    let mut records = Records::load(&app_data, "ck3")?;
                    if save {
                        records.sync_with_disk(&mod_dir)?;
                        records.match_local(library.mods().iter(), &cards)?;
                    }
                    Ok(records)
                })
            },
            |s, app, result: Result<Records, String>| {
                match result {
                    Ok(records) => (s.web.records, s.web.records_problem) = (Some(records), None),
                    Err(e) => (s.web.records, s.web.records_problem) = (None, Some(e)),
                }
                s.refresh_web(app);
            },
        );
    }

    fn status_of(&self, card: &Card) -> Status {
        self.web.records.as_ref().map_or(Status::NotInstalled, |r| r.status(card))
    }

    /// Fills the list for the chosen filter and search.
    pub fn refresh_web(&mut self, app: &App) {
        let w = app.global::<ui::Web>();
        let browse_statuses: Vec<Status> = self.web.cards.iter().map(|c| self.status_of(c)).collect();
        let updates = browse_statuses.iter().filter(|s| **s == Status::UpdateAvailable).count();
        let query = w.get_query().trim().to_lowercase();
        let found = |c: &Card| {
            query.is_empty() || format!("{}\n{}\n{}", c.title, c.author, c.version).to_lowercase().contains(&query)
        };

        let mut installed: Vec<(String, Shown)> =
            self.web.cards.iter().zip(&browse_statuses).filter(|(_, s)| **s != Status::NotInstalled).map(|(c, _)| c.clone()).map(by_title).collect();
        if let Some(records) = &self.web.records {
            installed.extend(records.cards().into_iter().filter(|c| !self.web.known.contains(&c.mod_id)).map(by_title));
            let local = records.local_only(self.library.mods().iter());
            installed.extend(local.into_iter().map(|m| (m.name.to_lowercase(), Shown::Local(m.filename.clone()))));
        }
        let installed_count = installed.len();
        let filter = w.get_filter();
        let searching = filter == 0 && !self.web.searched.is_empty();
        self.web.shown = if filter == 2 {
            installed.sort_by(|a, b| a.0.cmp(&b.0));
            let matches = |s: &Shown| match s {
                Shown::Card(c) => found(c),
                Shown::Local(file) => self.library.get(file).is_some_and(|m| super::mods::matches(m, &query)),
            };
            installed.into_iter().map(|(_, s)| s).filter(matches).collect()
        } else if searching {
            let hide = w.get_hide_installed();
            self.web
                .search_cards
                .iter()
                .filter(|c| !hide || self.status_of(c) == Status::NotInstalled)
                .map(|c| Shown::Card(c.clone()))
                .collect()
        } else {
            let hide = w.get_hide_installed() && filter == 0;
            let wanted = |s: Status| if filter == 1 { s == Status::UpdateAvailable } else { !hide || s == Status::NotInstalled };
            let cards = self.web.cards.iter().zip(&browse_statuses);
            cards.filter(|(_, s)| wanted(**s)).map(|(c, _)| Shown::Card(c.clone())).collect()
        };

        let pictures: Vec<String> = self.web.shown.iter().filter_map(|s| match s {
            Shown::Card(c) => Some(c.thumbnail.clone()),
            Shown::Local(_) => None,
        }).collect();
        for url in pictures {
            self.want_web_pic(app, &url, Size::Card);
        }
        let rows = self.web.shown.iter().enumerate().map(|(i, s)| self.web_card(i as i32, s)).collect();
        show_rows(&self.web_rows, rows);

        let labels = ["All".to_owned(), format!("Updates ({updates})"), format!("Installed ({installed_count})")];
        w.set_filter_labels(ModelRc::new(VecModel::from_iter(labels.map(SharedString::from))));
        let count = self.web.shown.len();
        let more = if searching {
            !self.web.search_ended && !self.web.search_cards.is_empty()
        } else {
            !self.web.ended && !self.web.cards.is_empty()
        };
        w.set_count(match &self.web.records_problem {
            Some(e) => e.as_str().into(),
            None if filter == 2 => format!("{count} installed").into(),
            None if searching && self.web.loading && self.web.search_cards.is_empty() => "Searching…".into(),
            None if !searching && self.web.loading && self.web.cards.is_empty() => "Loading mods…".into(),
            None => format!("{count}{} mod{}", if more && filter == 0 { "+" } else { "" }, if count == 1 { "" } else { "s" }).into(),
        });
        w.set_empty_text(if filter == 2 {
            if query.is_empty() { "No installed mods yet.\nMods you download here appear in this list, with those already in your mod folder." } else { "No installed mods match your search." }
        } else if searching {
            if self.web.loading { "Searching LoversLab…" } else { "No mods found on LoversLab for this search." }
        } else if self.web.cards.is_empty() {
            "Loading mods from LoversLab…"
        } else if filter == 1 {
            "None of the loaded mods has an update."
        } else {
            "No mods to show."
        }.into());
        w.set_loading(self.web.loading && (searching || self.web.wants_more || self.web.cards.is_empty()));
        w.set_has_more(more);
        self.refresh_page_card(app);

        // The new cards may not fill the window, and then there is nothing to scroll (skip in search mode to avoid flood control)
        Timer::single_shot(Duration::from_millis(120), || {
            with(|s, app| {
                if s.web.searched.is_empty()
                    && app.global::<ui::Web>().get_at_end()
                    && app.global::<ui::Shell>().get_tab() == ui::Tab::Adult
                    && !s.web.wants_more
                {
                    s.near_end(app);
                }
            });
        });
    }

    fn web_card(&self, id: i32, shown: &Shown) -> WebCard {
        let card = match shown {
            Shown::Card(card) => card,
            Shown::Local(file) => {
                let info = self.library.get(file);
                let thumb = self.thumbs.get(info);
                return WebCard {
                    id,
                    title: info.map_or(file.as_str(), |m| &m.name).into(),
                    by: "Installed locally".into(),
                    about: info.map(|m| version_text(&m.version)).unwrap_or_default().into(),
                    tag: "LOCAL".into(),
                    status: WebStatus::Installed,
                    local: true,
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                    ..Default::default()
                };
            }
        };
        let version = version_text(&card.version);
        let author = if card.author == "Unknown" { "" } else { &card.author };
        let downloads = Some(&card.downloads).filter(|d| !matches!(d.as_str(), "" | "0")).map(|d| format!("⬇ {d}"));
        let thumb = self.web_pics.get(&card.thumbnail, Size::Card);
        let (working, part) = self.working(&card.mod_id);
        WebCard {
            id,
            title: card.title.as_str().into(),
            by: join(&[&version, author]).into(),
            about: join(&[downloads.as_deref().unwrap_or(""), &card.updated]).into(),
            tag: version.into(),
            status: match self.status_of(card) {
                Status::NotInstalled => WebStatus::New,
                Status::Installed => WebStatus::Installed,
                Status::UpdateAvailable => WebStatus::Update,
            },
            local: false,
            has_thumb: thumb.is_some(),
            thumb: thumb.unwrap_or_default(),
            working: working.into(),
            part,
            problem: self.problem(&card.mod_id),
        }
    }

    /// Why a mod's last download failed, until it is tried again or taken off the Downloads list.
    fn problem(&self, mod_id: &str) -> SharedString {
        self.downloads.of("ck3", mod_id).filter(|t| t.stage == Stage::Failed).map(|t| t.note.as_str().into()).unwrap_or_default()
    }

    /// What is being done for a mod right now, and how far it is.
    fn working(&self, mod_id: &str) -> (String, f32) {
        if self.web.finding.contains(mod_id) {
            return ("Looking for its files…".into(), 0.0);
        }
        let Some(t) = self.downloads.of("ck3", mod_id) else { return Default::default() };
        t.working()
    }

    /// Updates only the cards and files that show a download.
    pub fn refresh_web_progress(&mut self, app: &App) {
        for (i, mut row) in self.web_rows.iter().enumerate() {
            let Some(Shown::Card(card)) = self.web.shown.get(i) else { continue };
            let (working, part) = self.working(&card.mod_id);
            let problem = self.problem(&card.mod_id);
            if row.working != working.as_str() || row.part != part || row.problem != problem {
                (row.working, row.part, row.problem) = (working.into(), part, problem);
                self.web_rows.set_row_data(i, row);
            }
        }
        self.refresh_page_card(app);
        self.refresh_files(app);
    }

    /// Shows a picture that finished loading.
    pub fn web_picture_ready(&mut self, url: &str) {
        let Some(picture) = self.web_pics.get(url, Size::Card) else { return };
        for (i, mut row) in self.web_rows.iter().enumerate() {
            if matches!(self.web.shown.get(i), Some(Shown::Card(c)) if c.thumbnail == url) {
                (row.thumb, row.has_thumb) = (picture.clone(), true);
                self.web_rows.set_row_data(i, row);
            }
        }
    }

    /// The card behind a button: one in the list, or the open page's.
    fn shown_card(&self, app: &App, i: i32) -> Option<Card> {
        if app.global::<ui::Page>().get_of() == PageOf::Adult {
            return self.web.open.clone();
        }
        match self.web.shown.get(i as usize)? {
            Shown::Card(card) => Some(card.clone()),
            Shown::Local(_) => None,
        }
    }

    // ---------------------------------------------------------------- a mod's page

    pub fn open_mod_page(&mut self, app: &App, card: Card) {
        self.open_page(app, PageOf::Adult, &card.title);
        self.web.open = Some(card.clone());
        self.refresh_page_card(app);
        self.find_files(app, card.clone(), Purpose::Page);
        let id = card.mod_id.clone();
        self.mod_page(app, card, move |s, app, result| {
            if s.web.open.as_ref().is_none_or(|c| c.mod_id != id) {
                return;
            }
            match result {
                Ok(page) => {
                    s.fill_page(app, &page.screenshots, &page.blocks, Place::Browser);
                    s.refresh_page_card(app);
                }
                Err(e) => s.page_failed(app, &e),
            }
        });
    }

    /// Lets go of the open page's mod.
    pub fn forget_open_mod(&mut self) {
        self.web.open = None;
        self.web.files = None;
    }

    /// A mod's page, from this session's earlier visit or the site.
    fn mod_page(&mut self, app: &App, card: Card, then: impl FnOnce(&mut State, &App, Result<Arc<ModPage>, String>) + 'static) {
        if let Some(page) = self.web.pages.get(&card.mod_id).cloned() {
            return then(self, app, Ok(page));
        }
        // Both the page and its files ask for it, so later ones wait for the first
        let waiting = self.page_waiters.entry(card.mod_id.clone()).or_default();
        waiting.push(Box::new(then));
        if waiting.len() > 1 {
            return;
        }
        self.get_page(app, &card.url.clone(), move |s, app, result| {
            let page = match result {
                Ok(page) if page["status"].as_u64().unwrap_or(200) < 400 => page,
                Ok(page) => {
                    let e = format!("LoversLab did not show this mod's page (HTTP {}). Try signing in.", page["status"]);
                    return s.mod_page_ready(app, &card.mod_id, Err(e));
                }
                Err(e) => return s.mod_page_ready(app, &card.mod_id, Err(e)),
            };
            let html = page["html"].as_str().unwrap_or("").to_owned();
            in_background(
                move || (Arc::new(modpage::parse(&html, &card.title)), card.mod_id),
                |s, app, (page, id)| s.mod_page_ready(app, &id, Ok(page)),
            );
        });
    }

    fn mod_page_ready(&mut self, app: &App, id: &str, result: Result<Arc<ModPage>, String>) {
        if let Ok(page) = &result {
            self.web.pages.insert(id.to_owned(), page.clone());
        }
        for then in self.page_waiters.remove(id).unwrap_or_default() {
            then(self, app, result.clone());
        }
    }

    /// Keeps the open page's buttons and facts in step with the records and downloads.
    fn refresh_page_card(&mut self, app: &App) {
        let Some(card) = self.web.open.clone() else { return };
        let w = app.global::<ui::Web>();
        let row = self.web_card(0, &Shown::Card(card.clone()));
        if w.get_page() != row {
            w.set_page(row);
        }
        let page_version = self.web.pages.get(&card.mod_id).map(|p| p.version.clone()).unwrap_or_default();
        let record = self.web.records.as_ref().and_then(|r| r.get(&card.mod_id));
        let text = |key: &str| record.and_then(|r| r[key].as_str()).unwrap_or("").to_owned();
        let on_site = version_text(if page_version.is_empty() { &card.version } else { &page_version });
        let facts = [
            ("Author", if card.author == "Unknown" { String::new() } else { card.author.clone() }),
            ("Version", on_site),
            ("Updated", card.updated.clone()),
            ("Downloads", if card.downloads == "0" { String::new() } else { card.downloads.clone() }),
            ("Installed version", if record.is_some() { Some(version_text(&text("version"))).filter(|v| !v.is_empty()).unwrap_or("Unknown".into()) } else { String::new() }),
            ("Installed in", record.map(|r| records::components(r).iter().filter_map(|c| c["folder"].as_str().filter(|f| !f.is_empty())).map(|f| format!("mod/{f}")).collect::<Vec<_>>().join("\n")).unwrap_or_default()),
        ];
        self.show_facts(facts);
    }

    // ---------------------------------------------------------------- choosing and downloading files

    /// Finds out which files a mod offers, then does what `purpose` says.
    fn find_files(&mut self, app: &App, card: Card, purpose: Purpose) {
        let w = app.global::<ui::Web>();
        if purpose == Purpose::Download {
            if self.web.files.as_ref().is_some_and(|f| f.card.mod_id == card.mod_id && !f.options.is_empty()) {
                return self.files_found(app, purpose);
            }
            if !self.web.finding.insert(card.mod_id.clone()) {
                return;
            }
            self.refresh_web_progress(app);
        } else {
            self.web.files = Some(Files { card: card.clone(), version: String::new(), options: Vec::new() });
            w.set_files_loading(true);
            w.set_files_error("".into());
            self.refresh_files(app);
            if purpose == Purpose::Choose {
                self.show_files_box(app, &card.title);
            }
        }
        self.mod_page(app, card.clone(), move |s, app, page| {
            let page = match page {
                Ok(page) => page,
                Err(e) => return s.no_files(app, &card, purpose, &e),
            };
            let url = modpage::download_page_url(&card.url);
            s.get_page(app, &url, move |s, app, result| {
                let answer = match result {
                    Ok(a) => a,
                    Err(e) => return s.no_files(app, &card, purpose, &e),
                };
                let text = |key: &str| answer[key].as_str().unwrap_or("").to_owned();
                let is_file = answer["file"] == Value::Bool(true);
                let answer = DownloadPage { url: text("url"), html: text("html"), file: is_file.then(|| text("disposition")) };
                in_background(
                    move || {
                        let options = modpage::options(&card.url, &card.title, &page, &answer);
                        (card, page.version.clone(), options)
                    },
                    move |s, app, (card, version, options)| match options {
                        Err(e) => s.no_files(app, &card, purpose, &e),
                        Ok(options) => {
                            s.web.finding.remove(&card.mod_id);
                            let still_wanted = s.web.files.as_ref().is_none_or(|f| f.card.mod_id == card.mod_id);
                            if purpose == Purpose::Download && !still_wanted && options.len() == 1 {
                                // Another mod's files are on screen, and this one needs no choice
                                let _ = s.queue(app, &card, &version, &options, 0);
                                return s.refresh_web_progress(app);
                            }
                            if purpose == Purpose::Download && !still_wanted && s.web.open.is_some() {
                                // The open page keeps its own files
                                let message = format!("'{}' has several files. Open its page to choose which one to download.", card.title);
                                s.message(app, "Choose a File", &message, false);
                                return s.refresh_web_progress(app);
                            }
                            if purpose != Purpose::Download && (!still_wanted || s.web.files.is_none()) {
                                return;
                            }
                            s.web.files = Some(Files { card, version, options });
                            s.name_mega_files();
                            s.files_found(app, purpose);
                        }
                    },
                );
            });
        });
    }

    fn no_files(&mut self, app: &App, card: &Card, purpose: Purpose, why: &str) {
        self.web.finding.remove(&card.mod_id);
        if purpose == Purpose::Download {
            self.message(app, &format!("'{}' Was Not Downloaded", card.title), why, true);
        } else if self.web.files.as_ref().is_some_and(|f| f.card.mod_id == card.mod_id) {
            app.global::<ui::Web>().set_files_loading(false);
            app.global::<ui::Web>().set_files_error(why.into());
        }
        self.refresh_web_progress(app);
    }

    fn files_found(&mut self, app: &App, purpose: Purpose) {
        let w = app.global::<ui::Web>();
        w.set_files_loading(false);
        w.set_files_error("".into());
        self.refresh_web_progress(app);
        let Some(f) = &self.web.files else { return };
        if purpose != Purpose::Download {
            return;
        }
        if f.options.len() == 1 {
            self.download_file(app, 0);
            if self.web.open.is_none() {
                self.web.files = None;
            }
        } else {
            let title = f.card.title.clone();
            self.show_files_box(app, &title);
        }
    }

    fn show_files_box(&mut self, app: &App, title: &str) {
        self.message(app, title, "", false);
        app.global::<ui::Dialogs>().set_kind(DialogKind::Files);
    }

    fn download_file(&mut self, app: &App, i: usize) {
        let Some(f) = self.web.files.take() else { return };
        let result = if i < f.options.len() { self.queue(app, &f.card, &f.version, &f.options, i) } else { Ok(()) };
        self.web.files = Some(f);
        if let Err(e) = result {
            self.message(app, "Not Downloaded", &e, true);
        }
        self.refresh_files(app);
    }

    fn queue(&mut self, app: &App, card: &Card, version: &str, options: &[FileOption], i: usize) -> Result<(), String> {
        let order = Order {
            card: card.clone(),
            version: version.to_owned(),
            url: options[i].url.clone(),
            file: if options.len() > 1 { options[i].name.clone() } else { String::new() },
            replace_all: modpage::is_one_mod(options),
        };
        self.queue_download(app, order)
    }

    /// MEGA links don't say what they lead to, so ask MEGA for the names and sizes.
    fn name_mega_files(&mut self) {
        let Some(f) = &self.web.files else { return };
        for url in f.options.iter().map(|o| o.url.clone()).filter(|u| mega::is_mega(u) && !mega::is_folder(u)) {
            in_background(
                move || (mega::info(&url, Duration::from_secs(8)), url),
                |s, app, (info, url)| {
                    let Ok(info) = info else { return };
                    let options = s.web.files.iter_mut().flat_map(|f| &mut f.options);
                    for o in options.filter(|o| o.url == url) {
                        o.name = info.name.clone();
                        o.about = format!("MEGA.nz • {:.1} MB", info.size as f64 / 1_048_576.0);
                    }
                    s.refresh_files(app);
                },
            );
        }
    }

    fn refresh_files(&mut self, app: &App) {
        let options = self.web.files.as_ref().map_or(&[][..], |f| &f.options);
        let rows: Vec<WebFile> = options
            .iter()
            .map(|o| WebFile {
                name: o.name.as_str().into(),
                about: o.about.as_str().into(),
                mega: mega::is_mega(&o.url),
                state: match self.downloads.of_file(&o.url).map(|t| t.stage) {
                    Some(Stage::Queued) => "✔ Queued",
                    Some(Stage::Downloading) => "Downloading…",
                    Some(Stage::Paused) => "Paused",
                    Some(Stage::Installing) => "Installing…",
                    Some(Stage::Done) => "✔ Installed",
                    Some(Stage::Failed | Stage::Cancelled) | None => "",
                }.into(),
            })
            .collect();
        show_rows(&self.file_rows, rows);
        let _ = app;
    }

    // ---------------------------------------------------------------- uninstalling

    fn ask_uninstall_shown(&mut self, app: &App, i: i32) {
        let Some(card) = self.shown_card(app, i) else {
            if let Some(Shown::Local(file)) = self.web.shown.get(i as usize) {
                if let Some(m) = self.library.get(file).cloned() {
                    self.ask_uninstall(app, &m);
                }
            }
            return;
        };
        let Some(record) = self.web.records.as_ref().and_then(|r| r.get(&card.mod_id)) else { return };
        let folders: Vec<String> = records::components(record)
            .iter()
            .map(|c| [&c["folder"], &c["mod_file"]].iter().filter_map(|v| v.as_str()).find(|v| !v.is_empty()).unwrap_or("").to_owned())
            .filter(|f| !f.is_empty())
            .collect();
        let what = match &folders[..] {
            [_] | [] => "Its files will be deleted from your drive, and it will be removed from all playsets.".to_owned(),
            many => format!(
                "These {} mods were installed from its page. All of them will be deleted from your drive and removed from all playsets:\n\n{}",
                many.len(),
                many.iter().map(|f| format!("•  {f}")).collect::<Vec<_>>().join("\n")
            ),
        };
        let message = format!("Uninstall '{}'?\n\n{what}\n\nThis can't be undone.", card.title);
        self.ask(app, Pending::UninstallPage(card.mod_id, card.title), "Uninstall Mod", &message, "Uninstall");
    }

    pub fn uninstall_page(&mut self, app: &App, id: String, title: String) {
        if self.downloads.of("ck3", &id).is_some_and(|t| t.stage == Stage::Installing) {
            return self.message(app, "Not Uninstalled", "This mod is being installed right now. Wait until that is done.", true);
        }
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let app_data = self.app_data.clone();
        self.start_job(
            app,
            &format!("Uninstalling '{title}'…"),
            move || Records::load(&app_data, "ck3")?.uninstall(&id, &mod_dir),
            move |s, app, result| {
                let (gone, left) = match result {
                    Ok(done) => done,
                    Err(e) => (Vec::new(), vec![e]),
                };
                if !gone.is_empty() {
                    for file in &gone {
                        s.editor.playsets.remove_everywhere("ck3", file);
                    }
                    s.mark_changed(app);
                    s.flush();
                    s.refresh_playsets(app);
                }
                if left.is_empty() {
                    s.mods_status(app, &format!("Uninstalled '{title}' and removed it from all playsets."), false);
                } else {
                    s.mods_status(app, &format!("'{title}' was not completely uninstalled."), true);
                    s.message(app, "Not Completely Uninstalled", &left.join("\n\n"), true);
                }
            },
        );
    }
}

fn by_title(card: Card) -> (String, Shown) {
    (card.title.to_lowercase(), Shown::Card(card))
}

pub fn join(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("  •  ")
}

/// "v1.2" for "1.2", and nothing for a version that says nothing.
pub fn version_text(version: &str) -> String {
    let v = version.trim();
    match v.to_lowercase().as_str() {
        "" | "latest" | "n/a" | "unknown" | "any" => String::new(),
        _ if v.starts_with(|c: char| c.is_ascii_digit()) => format!("v{v}"),
        _ => v.to_owned(),
    }
}
