//! The Mods page: every installed mod, with search and filters.

use std::path::Path;

use antinomy::scan::{ModInfo, Source};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::playsets::{describe, open_mod_folder};
use super::ui::{self, App, ModRow};
use super::{files, show_rows, with, State};

pub fn wire(app: &App) {
    let m = app.global::<ui::Mods>();
    m.on_refresh(|| {
        with(|s, app| s.refresh_mods(app));
    });
    m.on_show_file(|i| {
        with(|s, _| {
            let Some(m) = s.library.mods().get(i as usize) else { return };
            files::show_file(&m.full_path);
        });
    });
    m.on_open_folder(|i| {
        with(|s, _| open_mod_folder(s.library.mods().get(i as usize)));
    });
}

pub fn source_name(source: Source) -> &'static str {
    match source {
        Source::Steam => "steam",
        Source::LoversLab => "loverslab",
        Source::Site(site) => site.name,
        Source::Local => "local",
    }
}

/// Whether a filter button shows a mod: All, 18+, Steam, Local, Other Sites.
pub fn passes(filter: i32, source: Source) -> bool {
    match filter {
        1 => source == Source::LoversLab,
        2 => source == Source::Steam,
        3 => source == Source::Local,
        4 => matches!(source, Source::Site(_)),
        _ => true,
    }
}

/// Whether a mod's name, file, version or Workshop id contains `query` (lower case).
pub fn matches(m: &ModInfo, query: &str) -> bool {
    query.is_empty()
        || format!("{} {} {} {}", m.name, m.filename, m.version, m.remote_file_id).to_lowercase().contains(query)
}

impl State {
    /// Mod indexes sorted by name.
    pub fn mods_by_name(&self) -> Vec<usize> {
        let mods = self.library.mods();
        let mut order: Vec<usize> = (0..mods.len()).collect();
        order.sort_by_cached_key(|&i| mods[i].name.to_lowercase());
        order
    }

    pub fn refresh_mods(&mut self, app: &App) {
        let page = app.global::<ui::Mods>();
        let mods = self.library.mods();
        let [ll, steam, local, sites] = [1, 2, 3, 4].map(|f| mods.iter().filter(|m| passes(f, m.source)).count());
        page.set_empty_text(if !self.scanned {
            "Reading your mod folder…"
        } else if mods.is_empty() {
            "No mods are installed for this game yet. Press Install Archive to add one."
        } else {
            "No installed mods match your search or filter."
        }.into());
        page.set_stats(format!("{} mod{} on this PC", mods.len(), if mods.len() == 1 { "" } else { "s" }).into());
        let mut labels = vec![
            format!("All ({})", mods.len()),
            format!("18+ Mods ({ll})"),
            format!("Steam Workshop ({steam})"),
            format!("Local ({local})"),
        ];
        if sites > 0 {
            labels.push(format!("Other Sites ({sites})"));
        } else if page.get_filter() == 4 {
            page.set_filter(0);
        }
        page.set_filter_labels(ModelRc::new(VecModel::from_iter(labels.into_iter().map(SharedString::from))));

        let filter = page.get_filter();
        let query = page.get_query().trim().to_lowercase();
        let rows = self
            .mods_by_name()
            .into_iter()
            .map(|i| (i, &mods[i]))
            .filter(|(_, m)| passes(filter, m.source) && matches(m, &query))
            .map(|(i, m)| {
                let thumb = self.thumbs.get(Some(m));
                let mut meta = describe(&m.filename, Some(m));
                // Only worth a mention if they are not in the game's mod folder
                if m.remote_file_id.is_empty() && Path::new(&m.path).is_absolute() {
                    meta.push_str(&format!("  •  {}", m.path));
                }
                ModRow {
                    id: i as i32,
                    title: m.name.as_str().into(),
                    meta: meta.into(),
                    source: source_name(m.source).into(),
                    valid: m.is_path_valid,
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            })
            .collect();
        show_rows(&self.mod_rows, rows);
    }

    /// Shows a preview picture that finished loading.
    pub fn thumb_ready(&mut self, _app: &App, path: &Path) {
        let library = self.library.clone();
        let has_it = |info: Option<&ModInfo>| info.is_some_and(|i| i.thumbnail_path.as_deref() == Some(path));
        for (i, mut row) in self.playset_rows.iter().enumerate() {
            if let Some(info) = library.get(&row.file).filter(|m| has_it(Some(m))) {
                row.thumb = self.thumbs.get(Some(info)).unwrap_or_default();
                row.has_thumb = true;
                self.playset_rows.set_row_data(i, row);
            }
        }
        for (i, mut row) in self.mod_rows.iter().enumerate() {
            if let Some(info) = library.mods().get(row.id as usize).filter(|m| has_it(Some(m))) {
                row.thumb = self.thumbs.get(Some(info)).unwrap_or_default();
                row.has_thumb = true;
                self.mod_rows.set_row_data(i, row);
            }
        }
        for (i, mut row) in self.pick_rows.iter().enumerate() {
            if let Some(info) = library.get(&row.file).filter(|m| has_it(Some(m))) {
                row.thumb = self.thumbs.get(Some(info)).unwrap_or_default();
                row.has_thumb = true;
                self.pick_rows.set_row_data(i, row);
            }
        }
    }
}
