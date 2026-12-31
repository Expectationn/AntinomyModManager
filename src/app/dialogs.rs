//! The box shown over the window: messages, questions, names, and choosing mods to add.

use std::collections::HashSet;

use slint::ComponentHandle;

use super::mods::{matches, passes, source_name};
use super::playsets::describe;
use super::ui::{self, App, DialogKind, PickRow};
use super::{show_rows, with, State};

/// What happens when the open dialog is accepted.
pub enum Pending {
    Create,
    Duplicate(String),
    Rename(String),
    Delete(String),
    RemoveMods(Vec<String>),
    AddInstalled(Vec<String>),
    Uninstall(String),
    /// Everything installed from a LoversLab page, by its id and title.
    UninstallPage(String, String),
    AddMods,
    Games,
    ClearCache,
    /// Install the new version of the app.
    Update,
    /// Turn on LoversLab, which only an adult may do.
    TurnOnAdult,
    /// Open a Workshop mod in Steam to unsubscribe there, by its id, title and `.mod` file.
    UnsubscribeInSteam { id: String, title: String, file: String },
    /// Bring the clashing files of this playset together.
    Compatch(String),
    ClearLog,
    /// The mod that the Mod Tools work on.
    ChooseMod,
    /// Copy the texts of one language of a mod to others.
    SyncTexts { file: String, source: &'static str, targets: Vec<String> },
    /// Freeze live Steam Workshop mods into local campaign snapshots.
    Freeze(Vec<String>),
    /// Unfreeze frozen local snapshots back to live Steam Workshop mods.
    Unfreeze(Vec<String>),
}

/// The Add Mods dialog's list.
#[derive(Default)]
pub struct Picks {
    /// Mods that aren't in the playset yet, by name.
    available: Vec<String>,
    picked: HashSet<String>,
}

pub fn wire(app: &App) {
    let d = app.global::<ui::Dialogs>();
    d.on_accept(|| {
        with(|s, app| s.accepted(app));
    });
    d.on_other(|| {
        with(|s, app| s.other_chosen(app));
    });
    d.on_pick(|file, on| {
        with(|s, app| {
            if matches!(s.pending, Some(Pending::ChooseMod)) {
                s.pending = None;
                app.global::<ui::Dialogs>().set_kind(DialogKind::None);
                return s.choose_tool_mod(app, &file);
            }
            if on {
                s.picks.picked.insert(file.into());
            } else {
                s.picks.picked.remove(file.as_str());
            }
            s.refresh_picks(app);
        });
    });
    d.on_pick_shown(|on| {
        with(|s, app| {
            if on {
                let shown = s.shown_picks(app);
                s.picks.picked.extend(shown);
            } else {
                s.picks.picked.clear();
            }
            s.refresh_picks(app);
        });
    });
    d.on_filter_picks(|i| {
        with(|s, app| {
            app.global::<ui::Dialogs>().set_pick_filter(i);
            s.refresh_picks(app);
        });
    });
    d.on_search_picks(|_| {
        with(|s, app| s.refresh_picks(app));
    });
    d.on_tick_game(|id, on| {
        with(|s, app| s.show_game(app, &id, on));
    });
}

impl State {
    fn open_dialog(&mut self, app: &App, kind: DialogKind, title: &str, message: &str, confirm: &str) {
        let d = app.global::<ui::Dialogs>();
        d.set_title(title.into());
        d.set_message(message.into());
        d.set_confirm_text(confirm.into());
        d.set_cancel_text("Cancel".into());
        d.set_other_text("".into());
        d.set_is_error(false);
        d.set_danger(false);
        d.set_kind(kind);
    }

    pub fn message(&mut self, app: &App, title: &str, message: &str, is_error: bool) {
        self.pending = None;
        self.open_dialog(app, DialogKind::Message, title, message, "OK");
        app.global::<ui::Dialogs>().set_is_error(is_error);
    }

    /// Asks before something that removes or deletes.
    pub fn ask(&mut self, app: &App, pending: Pending, title: &str, message: &str, confirm: &str) {
        self.pending = Some(pending);
        self.open_dialog(app, DialogKind::Confirm, title, message, confirm);
        app.global::<ui::Dialogs>().set_danger(true);
    }

    /// Asks before a non-destructive action (such as freezing a playset).
    pub fn ask_confirm(&mut self, app: &App, pending: Pending, title: &str, message: &str, confirm: &str) {
        self.pending = Some(pending);
        self.open_dialog(app, DialogKind::Confirm, title, message, confirm);
    }

    pub fn ask_name(&mut self, app: &App, pending: Pending, title: &str, message: &str, suggestion: &str, confirm: &str) {
        self.pending = Some(pending);
        app.global::<ui::Dialogs>().set_input(suggestion.into());
        self.open_dialog(app, DialogKind::Input, title, message, confirm);
    }

    pub fn ask_games(&mut self, app: &App) {
        self.pending = Some(Pending::Games);
        app.global::<ui::Dialogs>().set_games(self.game_ticks());
        self.open_dialog(app, DialogKind::Games, "Visible Games", "Choose which games are shown in the sidebar.", "Done");
    }

    pub fn ask_add_mods(&mut self, app: &App) {
        let present: HashSet<String> =
            self.editor.playsets.mods().iter().map(|m| antinomy::playsets::filename(m).to_owned()).collect();
        self.pending = Some(Pending::AddMods);
        self.offer_picks(app, |f| !present.contains(f));
        let title = format!("Add Mods to '{}'", self.editor.playsets.active());
        self.open_dialog(app, DialogKind::AddMods, &title, "", "Add Selected");
    }

    pub fn ask_choose_mod(&mut self, app: &App) {
        self.pending = Some(Pending::ChooseMod);
        self.offer_picks(app, |_| true);
        self.open_dialog(app, DialogKind::ChooseMod, "Choose a Mod", "", "");
    }

    /// Lists the installed mods that `wanted` accepts, by name.
    fn offer_picks(&mut self, app: &App, wanted: impl Fn(&String) -> bool) {
        let files = self.mods_by_name().into_iter().map(|i| self.library.mods()[i].filename.clone());
        self.picks = Picks { available: files.filter(wanted).collect(), picked: HashSet::new() };
        let d = app.global::<ui::Dialogs>();
        d.set_pick_query("".into());
        d.set_pick_filter(0);
        self.refresh_picks(app);
    }

    fn shown_picks(&self, app: &App) -> Vec<String> {
        let d = app.global::<ui::Dialogs>();
        let (filter, query) = (d.get_pick_filter(), d.get_pick_query().trim().to_lowercase());
        let shown = |f: &&String| {
            self.library.get(f).is_some_and(|m| passes(filter, m.source) && matches(m, &query))
        };
        self.picks.available.iter().filter(shown).cloned().collect()
    }

    fn refresh_picks(&mut self, app: &App) {
        let rows = self
            .shown_picks(app)
            .iter()
            .filter_map(|f| self.library.get(f))
            .map(|m| {
                let thumb = self.thumbs.get(Some(m));
                PickRow {
                    file: m.filename.as_str().into(),
                    title: m.name.as_str().into(),
                    meta: describe(&m.filename, Some(m)).into(),
                    source: source_name(m.source).into(),
                    picked: self.picks.picked.contains(&m.filename),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            })
            .collect();
        show_rows(&self.pick_rows, rows);
        app.global::<ui::Dialogs>().set_picked(self.picks.picked.len() as i32);
    }

    fn add_to_playset(&mut self, app: &App, files: &[String]) {
        if let Some(Ok(text)) = self.editor.add(files) {
            self.set_status(app, &text, false);
            self.mark_changed(app);
            self.refresh_playsets(app);
        }
    }

    /// The button beside the main one, such as not unsubscribing in Steam first.
    fn other_chosen(&mut self, app: &App) {
        app.global::<ui::Dialogs>().set_kind(DialogKind::None);
        match self.pending.take() {
            Some(Pending::UnsubscribeInSteam { file, .. }) => self.ask_delete_files_only(app, &file),
            Some(Pending::Update) => self.show_whats_new(),
            _ => {}
        }
    }

    fn accepted(&mut self, app: &App) {
        let d = app.global::<ui::Dialogs>();
        let name = d.get_input().trim().to_owned();
        d.set_kind(DialogKind::None);
        let taken = |name: &str| format!("Playset '{name}' already exists, or the name is empty.");
        match self.pending.take() {
            Some(Pending::Create) => {
                self.flush();
                if !self.editor.playsets.create(&name, None) {
                    return self.message(app, "Error", &taken(&name), true);
                }
                self.active_changed(app);
                self.set_status(app, &format!("Playset '{name}' created."), false);
            }
            Some(Pending::Duplicate(source)) => {
                self.flush();
                if !self.editor.playsets.create(&name, Some(&source)) {
                    return self.message(app, "Error", &taken(&name), true);
                }
                self.active_changed(app);
                self.set_status(app, &format!("Duplicated '{source}' as '{name}'."), false);
            }
            Some(Pending::Rename(old)) => {
                self.flush();
                if !self.editor.playsets.rename(&old, &name) {
                    return self.message(app, "Error", &taken(&name), true);
                }
                self.active_changed(app);
                self.set_status(app, &format!("Renamed playset to '{name}'."), false);
            }
            Some(Pending::Delete(name)) => {
                self.flush();
                if self.editor.playsets.delete(&name) {
                    self.active_changed(app);
                    self.set_status(app, &format!("Playset '{name}' deleted."), false);
                }
            }
            Some(Pending::RemoveMods(files)) => self.remove_mods(app, &files),
            Some(Pending::AddMods) => {
                let files: Vec<String> =
                    self.picks.available.iter().filter(|f| self.picks.picked.contains(*f)).cloned().collect();
                self.add_to_playset(app, &files);
            }
            Some(Pending::AddInstalled(files)) => self.add_to_playset(app, &files),
            Some(Pending::Uninstall(file)) => self.uninstall(app, &file),
            Some(Pending::UninstallPage(id, title)) => self.uninstall_page(app, id, title),
            Some(Pending::ClearCache) => self.clear_cache(app),
            Some(Pending::Update) => self.update(app),
            Some(Pending::TurnOnAdult) => self.turn_on_adult(app),
            Some(Pending::UnsubscribeInSteam { id, title, .. }) => self.unsubscribe_in_steam(app, &id, &title),
            Some(Pending::Compatch(playset)) => self.make_compatch(app, playset),
            Some(Pending::ClearLog) => self.clear_log(app),
            Some(Pending::Freeze(files)) => self.freeze_mods(app, files),
            Some(Pending::Unfreeze(files)) => self.unfreeze_mods(app, files),
            Some(Pending::SyncTexts { file, source, targets }) => self.sync_texts(app, &file, source, targets),
            Some(Pending::Games | Pending::ChooseMod) | None => {}
        }
    }
}
