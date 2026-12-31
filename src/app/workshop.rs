//! The Steam Workshop page: the Workshop mods on this PC, browsing for more, and one mod's page.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use antinomy::category::Card;
use antinomy::description::{pictures, Block};
use antinomy::scan::{ModInfo, Source};
use antinomy::steam::{self, date, short_count, small_preview, Details, Found};
use antinomy::workshop::{self, Item};
use antinomy::{bbcode, paths::normpath};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel};

use super::ui::{self, App, PageOf, Tab, WorkCard, WorkState};
use super::web::join;
use super::webpics::{Place, Size};
use super::{files, in_background, show_rows, with, State};

/// Steam's names, in the order of the list on the page.
const SORTS: [&str; 4] = ["trend", "toprated", "totaluniquesubscribers", "mostrecent"];

/// A mod in the list, on its page or both.
#[derive(Clone)]
struct Shown {
    id: String,
    title: String,
    /// What Steam's list says about it.
    found: Option<Found>,
}

type Description = Arc<(Details, Vec<Block>)>;

#[derive(Default)]
pub struct Workshop {
    found: Vec<Found>,
    known: HashSet<String>,
    page: u64,
    pages: u64,
    total: u64,
    loading: bool,
    /// The list was asked for since the game was chosen.
    asked: bool,
    /// Answers for an older list are ignored.
    run: u64,
    /// What was searched for, which the box may no longer say.
    query: String,
    shown: Vec<Shown>,
    open: Option<Shown>,
    about: HashMap<String, Description>,
}

pub fn wire(app: &App) {
    let w = app.global::<ui::Workshop>();
    w.on_show_online(|online| {
        with(|s, app| {
            let w = app.global::<ui::Workshop>();
            w.set_online(online);
            w.set_scroll(0.0);
            s.workshop_status(app, "", false);
            s.refresh_workshop(app);
            s.open_workshop(app);
        });
    });
    w.on_refresh(|| {
        with(|s, app| {
            app.global::<ui::Workshop>().set_scroll(0.0);
            s.refresh_workshop(app);
        });
    });
    w.on_search(|| {
        with(|s, app| s.search_workshop(app));
    });
    w.on_near_end(|| {
        with(|s, app| s.workshop_near_end(app));
    });
    w.on_try_again(|| {
        with(|s, app| {
            s.web_pics.retry_failed();
            if s.workshop.found.is_empty() { s.search_workshop(app) } else { s.load_found(app) }
        });
    });
    w.on_open_page(|i| {
        with(|s, app| {
            if let Some(shown) = s.workshop.shown.get(i as usize).cloned() {
                s.open_item(app, shown);
            }
        });
    });
    w.on_subscribe(|i| {
        with(|s, app| {
            if let Some(shown) = s.shown_item(app, i) {
                s.subscribe_in_steam(app, &shown.id, &shown.title);
            }
        });
    });
    w.on_sync(|i| {
        with(|s, app| {
            if let Some(item) = s.shown_item(app, i).and_then(|shown| s.item_here(&shown.id).cloned()) {
                s.sync_item(app, item);
            }
        });
    });
    w.on_sync_all(|| {
        with(|s, app| s.sync_all_items(app));
    });
    w.on_open_folder(|i| {
        with(|s, app| {
            if let Some(item) = s.shown_item(app, i).and_then(|shown| s.item_here(&shown.id)) {
                files::open_folder(&item.folder);
            }
        });
    });
    w.on_open_steam(|i| {
        with(|s, app| {
            let shown = s.shown_item(app, i);
            s.open_item_in_browser(shown.map(|shown| shown.id));
        });
    });
    w.on_uninstall(|i| {
        with(|s, app| {
            let file = s.shown_item(app, i).and_then(|shown| s.item_here(&shown.id)).map(Item::filename);
            if let Some(m) = file.and_then(|f| s.mod_named(&f)) {
                s.ask_uninstall(app, &m);
            }
        });
    });
    w.on_steamcmd_download(|| {
        with(|s, app| s.order_from_steamcmd(app));
    });
    with(|s, app| app.global::<ui::Workshop>().set_cards(ModelRc::from(s.work_rows.clone())));
}

impl State {
    pub fn workshop_status(&self, app: &App, text: &str, is_error: bool) {
        let w = app.global::<ui::Workshop>();
        w.set_status(text.into());
        w.set_status_error(is_error);
    }

    /// Loads what the page needs when it is shown.
    pub fn open_workshop(&mut self, app: &App) {
        if app.global::<ui::Workshop>().get_online() && !self.workshop.asked {
            self.search_workshop(app);
        }
    }

    /// Forgets the list when another game is chosen.
    pub fn workshop_game_changed(&mut self, app: &App) {
        let old = std::mem::take(&mut self.workshop);
        self.workshop = Workshop { run: old.run + 1, about: old.about, ..Workshop::default() };
        if app.global::<ui::Page>().get_of() == PageOf::Workshop {
            self.close_page(app);
        }
        let w = app.global::<ui::Workshop>();
        w.set_scroll(0.0);
        w.set_error("".into());
        w.set_steamcmd_error("".into());
        self.workshop_status(app, "", false);
        self.refresh_workshop(app);
        if app.global::<ui::Shell>().get_tab() == Tab::Workshop {
            self.open_workshop(app);
        }
    }

    fn item_here(&self, id: &str) -> Option<&Item> {
        self.library.workshop.iter().find(|i| i.id == id)
    }

    /// An installed mod, or a Workshop mod that has no `.mod` file yet.
    pub fn mod_named(&self, file: &str) -> Option<ModInfo> {
        self.library.get(file).cloned().or_else(|| {
            let item = self.item_here(&workshop::id_of(file)?)?;
            Some(ModInfo {
                filename: file.to_owned(),
                name: item.title.clone(),
                version: item.version.clone(),
                path: String::new(),
                supported_version: item.supported_version.clone(),
                remote_file_id: item.id.clone(),
                archive: String::new(),
                full_path: item.mod_file.clone(),
                is_path_valid: true,
                picture: item.picture.clone(),
                thumbnail_path: item.thumbnail.clone(),
                content_folder: Some(item.folder.clone()),
                source: Source::Steam,
                frozen_from: None,
            })
        })
    }

    /// The mod behind a button: one in the list, or the open page's.
    fn shown_item(&self, app: &App, i: i32) -> Option<Shown> {
        if app.global::<ui::Page>().get_of() == PageOf::Workshop {
            return self.workshop.open.clone();
        }
        self.workshop.shown.get(i as usize).cloned()
    }

    // ---------------------------------------------------------------- browsing

    fn search_workshop(&mut self, app: &App) {
        let w = app.global::<ui::Workshop>();
        let k = &mut self.workshop;
        k.run += 1;
        k.found.clear();
        k.known.clear();
        (k.page, k.pages, k.total, k.asked, k.loading) = (0, 0, 0, true, false);
        k.query = w.get_online_query().trim().to_owned();
        w.set_scroll(0.0);
        self.load_found(app);
    }

    /// Asks Steam for the page after the last one.
    fn load_found(&mut self, app: &App) {
        if self.workshop.loading {
            return;
        }
        let w = app.global::<ui::Workshop>();
        w.set_error("".into());
        self.workshop.loading = true;
        let (run, page, query) = (self.workshop.run, self.workshop.page + 1, self.workshop.query.clone());
        let sort = SORTS[(w.get_online_sort().max(0) as usize).min(SORTS.len() - 1)];
        let app_id = self.config.paths().app_id;
        self.refresh_workshop(app);
        in_background(
            move || steam::browse(&app_id, page, sort, &query),
            move |s, app, result| {
                if s.workshop.run != run {
                    return;
                }
                s.workshop.loading = false;
                match result {
                    Ok(answer) => {
                        let k = &mut s.workshop;
                        (k.page, k.pages, k.total) = (page, answer.pages, answer.total);
                        if answer.items.is_empty() {
                            k.pages = page;
                        }
                        // Mods move between pages while people browse
                        k.found.extend(answer.items.into_iter().filter(|f| k.known.insert(f.id.clone())));
                    }
                    Err(e) => app.global::<ui::Workshop>().set_error(e.into()),
                }
                s.refresh_workshop(app);
            },
        );
    }

    fn workshop_near_end(&mut self, app: &App) {
        let w = app.global::<ui::Workshop>();
        if w.get_online() && w.get_error().is_empty() && self.workshop.page > 0 && self.workshop.page < self.workshop.pages {
            self.load_found(app);
        }
    }

    // ---------------------------------------------------------------- the list

    pub fn refresh_workshop(&mut self, app: &App) {
        let w = app.global::<ui::Workshop>();
        let online = w.get_online();
        let items = &self.library.workshop;
        let synced = items.iter().filter(|i| i.synced).count();
        self.workshop.shown = if online {
            self.workshop.found.iter().map(|f| Shown { id: f.id.clone(), title: f.title.clone(), found: Some(f.clone()) }).collect()
        } else {
            let query = w.get_query().trim().to_lowercase();
            let filter = w.get_filter();
            let mut here: Vec<&Item> = items
                .iter()
                .filter(|i| filter == 0 || i.synced == (filter == 1))
                .filter(|i| query.is_empty() || format!("{}\n{}\n{}", i.title, i.id, i.supported_version).to_lowercase().contains(&query))
                .collect();
            let number = |i: &Item| i.id.parse::<u64>().unwrap_or(0);
            match w.get_sort() {
                1 => here.reverse(),
                2 => here.sort_by_key(|i| number(i)),
                3 => here.sort_by_key(|i| std::cmp::Reverse(number(i))),
                4 => here.sort_by_key(|i| !i.synced),
                5 => here.sort_by_key(|i| i.synced),
                _ => {}
            }
            here.into_iter().map(|i| Shown { id: i.id.clone(), title: i.title.clone(), found: None }).collect()
        };

        // Pictures are only loaded once someone looks at the page
        if app.global::<ui::Shell>().get_tab() == Tab::Workshop {
            let pictures: Vec<_> = self.workshop.shown.iter().filter_map(|s| self.item_picture(s)).collect();
            for (picture, place) in pictures {
                self.want_pic(app, &picture, Size::Card, place);
            }
        }
        let rows = self.workshop.shown.iter().enumerate().map(|(i, s)| self.work_card(i as i32, s)).collect();
        show_rows(&self.work_rows, rows);

        let (all, count) = (self.library.workshop.len(), self.workshop.shown.len());
        let labels = ["All".to_owned(), format!("Synced ({synced})"), format!("Missing .mod ({})", all - synced)];
        w.set_filter_labels(ModelRc::new(VecModel::from_iter(labels.map(SharedString::from))));
        let folder = self.config.paths().workshop;
        w.set_problem(if folder.is_empty() { "The Steam Workshop folder is not set. Choose it in Settings." } else { "" }.into());
        w.set_loading(online && self.workshop.loading);
        w.set_count(if !online {
            format!("{count} mod{}", if count == 1 { "" } else { "s" })
        } else if self.workshop.page == 0 {
            if self.workshop.loading { "Loading mods…" } else { "No mods loaded" }.into()
        } else {
            format!("{} online mods", grouped(self.workshop.total))
        }.into());
        w.set_empty_text(if online {
            if self.workshop.loading || !self.workshop.asked { "Loading mods from the Steam Workshop…" } else { "No mods on the Workshop match your search." }
        } else if !self.scanned {
            "Reading your Workshop mods…"
        } else if all == 0 {
            "No Workshop mods on this PC yet.\nSubscribe to some under Browse Online. Steam downloads them while it is running."
        } else {
            "No Workshop mods match."
        }.into());
        if !online {
            w.set_error("".into());
        }
        self.refresh_item_page(app);

        // The new cards may not fill the window, and then there is nothing to scroll
        if online && !self.workshop.loading {
            Timer::single_shot(Duration::from_millis(120), || {
                with(|s, app| {
                    if app.global::<ui::Workshop>().get_at_end() && app.global::<ui::Shell>().get_tab() == Tab::Workshop {
                        s.workshop_near_end(app);
                    }
                });
            });
        }
    }

    /// The picture on a mod's card. Its own file is quicker than Steam's.
    fn item_picture(&self, shown: &Shown) -> Option<(String, Place)> {
        let file = self.item_here(&shown.id).and_then(|i| i.thumbnail.as_ref());
        if let Some(file) = file {
            return Some((file.to_string_lossy().into_owned(), Place::ThisPc));
        }
        let preview = shown.found.as_ref().map(|f| f.preview.as_str())?;
        (!preview.is_empty()).then(|| (small_preview(preview), Place::Web))
    }

    pub fn item_picture_ready(&mut self, url: &str) {
        let Some(picture) = self.web_pics.get(url, Size::Card) else { return };
        for (i, mut row) in self.work_rows.iter().enumerate().filter(|(_, row)| !row.has_thumb) {
            if self.workshop.shown.get(i).and_then(|s| self.item_picture(s)).is_some_and(|(p, _)| p == url) {
                (row.thumb, row.has_thumb) = (picture.clone(), true);
                self.work_rows.set_row_data(i, row);
            }
        }
    }

    fn work_card(&self, id: i32, shown: &Shown) -> WorkCard {
        let here = self.item_here(&shown.id);
        let thumb = self.item_picture(shown).and_then(|(p, _)| self.web_pics.get(&p, Size::Card));
        let number = format!("ID {}", shown.id);
        let (by, about, tag) = match (&shown.found, here) {
            (Some(f), _) => {
                let by = if f.author.is_empty() { String::new() } else { format!("by {}", f.author) };
                let subscribers = if f.subscriptions > 0 { format!("{} subscribers", short_count(f.subscriptions)) } else { String::new() };
                (join(&[&by, &number]), join(&[&subscribers, &date(f.updated)]), String::new())
            }
            (None, Some(i)) => {
                let game = Some(&i.supported_version).filter(|v| !matches!(v.as_str(), "" | "*" | "N/A" | "Any"));
                (number, game.map(|v| format!("For game version {v}")).unwrap_or_default(), super::web::version_text(&i.version))
            }
            (None, None) => (number, String::new(), String::new()),
        };
        WorkCard {
            id,
            title: here.filter(|_| shown.found.is_none()).map_or(&shown.title, |i| &i.title).into(),
            by: by.into(),
            about: about.into(),
            tag: tag.into(),
            state: match here {
                Some(i) if i.synced => WorkState::Installed,
                Some(_) => WorkState::Unsynced,
                None => WorkState::New,
            },
            has_thumb: thumb.is_some(),
            thumb: thumb.unwrap_or_default(),
        }
    }

    // ---------------------------------------------------------------- a mod's page

    fn open_item(&mut self, app: &App, shown: Shown) {
        self.workshop_status(app, "", false);
        self.open_page(app, PageOf::Workshop, &shown.title);
        self.workshop.open = Some(shown.clone());
        self.refresh_item_page(app);
        if let Some(about) = self.workshop.about.get(&shown.id).cloned() {
            return self.show_item(app, &about);
        }
        in_background(
            move || {
                let about = steam::details(&shown.id).map(|d| d.map(|d| Arc::new((d.clone(), bbcode::blocks(&d.description)))));
                (shown.id, about)
            },
            |s, app, (id, result)| {
                if let Ok(Some(about)) = &result {
                    s.workshop.about.insert(id.clone(), about.clone());
                }
                let Some(open) = s.workshop.open.clone().filter(|o| o.id == id) else { return };
                let why = match result {
                    Ok(Some(about)) => {
                        s.refresh_item_page(app);
                        return s.show_item(app, &about);
                    }
                    Ok(None) => "Steam does not show this mod. It may have been removed or hidden by its author.".to_owned(),
                    Err(e) => e,
                };
                // What is on this PC can still be shown
                if let Some((picture, place)) = s.item_picture(&open) {
                    s.fill_page(app, &[picture], &[], place);
                }
                s.page_failed(app, &why);
            },
        );
    }

    pub fn reopen_item(&mut self, app: &App) {
        if let Some(shown) = self.workshop.open.clone() {
            self.open_item(app, shown);
        }
    }

    pub fn forget_open_item(&mut self) {
        self.workshop.open = None;
    }

    /// Opens a mod's page on Steam, or with `None` that of the open one.
    pub fn open_item_in_browser(&self, id: Option<String>) {
        if let Some(id) = id.or_else(|| Some(self.workshop.open.as_ref()?.id.clone())) {
            files::open_link(&steam::item_page(&id));
        }
    }

    fn show_item(&mut self, app: &App, about: &(Details, Vec<Block>)) {
        let (details, blocks) = about;
        let open = self.workshop.open.clone();
        let own = open.filter(|_| details.preview.is_empty()).and_then(|o| self.item_picture(&o)).map(|(p, _)| p);
        let mut shots: Vec<String> = Vec::new();
        for picture in own.into_iter().chain([details.preview.clone()]).chain(pictures(blocks)).filter(|p| !p.is_empty()) {
            if !shots.contains(&picture) {
                shots.push(picture);
            }
        }
        self.fill_page(app, &shots, blocks, Place::Web);
    }

    fn refresh_item_page(&mut self, app: &App) {
        let Some(open) = self.workshop.open.clone() else { return };
        let w = app.global::<ui::Workshop>();
        let row = self.work_card(0, &open);
        if w.get_page() != row {
            w.set_page(row);
        }
        let here = self.item_here(&open.id);
        let details = self.workshop.about.get(&open.id).map(|a| &a.0);
        let from_here = |f: fn(&Item) -> String| here.map(f).unwrap_or_default();
        let subscribers = details.map(|d| d.subscriptions).or_else(|| open.found.as_ref().map(|f| f.subscriptions)).filter(|n| *n > 0);
        let facts = [
            ("Source", "Steam Workshop".to_owned()),
            ("Author", open.found.as_ref().map(|f| f.author.clone()).unwrap_or_default()),
            ("Version", from_here(|i| i.version.clone())),
            ("Game version", from_here(|i| i.supported_version.clone())),
            ("Status", from_here(|i| if i.synced { "Synced" } else { "Missing .mod: the game doesn't see it yet" }.to_owned())),
            ("Workshop ID", open.id.clone()),
            ("Subscribers", subscribers.map(grouped).unwrap_or_default()),
            ("Updated", details.map(|d| date(d.updated)).or_else(|| open.found.as_ref().map(|f| date(f.updated))).unwrap_or_default()),
            ("Size", details.filter(|d| d.size > 0).map(|d| format!("{:.1} MB", d.size as f64 / 1_048_576.0)).unwrap_or_default()),
            ("Tags", details.map(|d| &d.tags).or_else(|| open.found.as_ref().map(|f| &f.tags)).map(|t| t.join(", ")).unwrap_or_default()),
            ("Folder", from_here(|i| normpath(&i.folder.to_string_lossy()))),
        ];
        self.show_facts(facts);
    }

    // ---------------------------------------------------------------- subscribing

    /// Subscribing is done in Steam itself.
    fn subscribe_in_steam(&self, app: &App, id: &str, title: &str) {
        let place = if files::open_in_steam(id) { "in Steam" } else { "on its Steam page" };
        let text = format!("Press Subscribe {place} to get '{title}'. It appears in your mods once Steam has downloaded it.");
        self.workshop_status(app, &text, false);
    }

    pub fn unsubscribe_in_steam(&self, app: &App, id: &str, title: &str) {
        let place = if files::open_in_steam(id) { "in Steam" } else { "on its Steam page" };
        let text = format!("Unsubscribe from '{title}' {place}. If it stays in your mods once Steam has deleted its files, uninstall it here.");
        self.workshop_status(app, &text, false);
        self.mods_status(app, &text, false);
    }

    // ---------------------------------------------------------------- .mod files

    fn sync_item(&mut self, app: &App, item: Item) {
        let title = item.title.clone();
        self.start_job(
            app,
            &format!("Syncing '{title}'…"),
            move || {
                if let Some(folder) = item.mod_file.parent() {
                    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
                }
                workshop::regenerate(&item.id, &item.folder, &item.mod_file, &item.title).map_err(|e| e.to_string())
            },
            move |s, app, result| {
                let text = match &result {
                    Ok(()) => format!("Synced '{title}'. The game can see it now."),
                    Err(e) => format!("'{title}' was not synced: {e}"),
                };
                s.mods_status(app, &text, result.is_err());
                s.workshop_status(app, &text, result.is_err());
            },
        );
    }

    fn sync_all_items(&mut self, app: &App) {
        let Some(target) = self.scan_target() else {
            return self.workshop_status(app, "The game data folder is not set. Choose it in Settings.", true);
        };
        if target.workshop_dir.is_empty() || !PathBuf::from(&target.workshop_dir).is_dir() {
            return self.workshop_status(app, "The Steam Workshop folder was not found. Check it in Settings.", true);
        }
        self.start_job(
            app,
            "Syncing Workshop mods…",
            move || {
                std::fs::create_dir_all(&target.mod_dir).map_err(|e| e.to_string())?;
                let folders = workshop::folders(&target.workshop_dir, &target.app_data, &target.steam_app_id);
                let mut items = workshop::list(&folders, &target.mod_dir);
                workshop::sync(&mut items);
                Ok((items.iter().filter(|i| i.synced).count(), items.len()))
            },
            |s, app, result: Result<(usize, usize), String>| {
                let (text, failed) = match result {
                    Ok((done, all)) if done == all => (format!("All {all} Workshop mods are synced."), false),
                    Ok((done, all)) => (format!("{done} of {all} Workshop mods are synced. The others don't say what they are, so sync them one by one."), true),
                    Err(e) => (format!("The Workshop mods were not synced: {e}"), true),
                };
                s.mods_status(app, &text, failed);
                s.workshop_status(app, &text, failed);
            },
        );
    }

    // ---------------------------------------------------------------- SteamCMD

    fn order_from_steamcmd(&mut self, app: &App) {
        let w = app.global::<ui::Workshop>();
        if w.get_steamcmd_busy() {
            return;
        }
        let Some(id) = steam::id_in(&w.get_steamcmd_text()) else {
            return w.set_steamcmd_error("Enter the address of a Workshop mod, or its ID.".into());
        };
        w.set_steamcmd_error("".into());
        w.set_steamcmd_busy(true);
        let (app_id, game) = (self.config.paths().app_id, self.config.game().id);
        in_background(
            move || (steam::details(&id), id),
            move |s, app, (details, id)| {
                let w = app.global::<ui::Workshop>();
                w.set_steamcmd_busy(false);
                if s.config.game().id != game {
                    return;
                }
                // Without an answer SteamCMD may still get it
                let details = details.ok().flatten().unwrap_or_default();
                if !details.app_id.is_empty() && details.app_id != app_id {
                    return w.set_steamcmd_error(format!("'{}' is not a mod for {}.", details.title, s.config.game().name).into());
                }
                let title = if details.title.is_empty() { format!("Workshop Mod {id}") } else { details.title };
                let thumbnail = if details.preview.is_empty() { String::new() } else { small_preview(&details.preview) };
                let url = steam::item_page(&id);
                match s.queue_steamcmd(app, Card { mod_id: id, title: title.clone(), url, thumbnail, ..Card::default() }) {
                    Ok(()) => {
                        w.set_steamcmd_text("".into());
                        s.workshop_status(app, &format!("'{title}' was added to Downloads."), false);
                    }
                    Err(e) => w.set_steamcmd_error(e.into()),
                }
            },
        );
    }
}

/// "12,345"
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
