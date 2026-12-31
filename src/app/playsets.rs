//! The Playsets & Load Order page.

use std::path::Path;

use antinomy::editor::{Filter, Outcome};
use antinomy::freeze;
use antinomy::load_order;
use antinomy::paths::{normpath, without_extension};
use antinomy::scan::ModInfo;
use slint::{ComponentHandle, DataTransfer, Model, ModelRc, SharedString, VecModel};

use super::dialogs::Pending;
use super::ui::{self, App, Edge, PlaysetRow};
use super::{files, show_rows, with, State};

pub fn wire(app: &App) {
    let p = app.global::<ui::Playsets>();
    p.set_drag_data(DataTransfer::from(SharedString::from("Antinomy load order")));

    p.on_choose(|i| {
        with(|s, app| s.choose_playset(app, i as usize));
    });
    p.on_create(|| {
        with(|s, app| s.ask_name(app, Pending::Create, "New Playset", "Enter a name for the new playset:", "", "Create"));
    });
    p.on_duplicate(|| {
        with(|s, app| {
            let name = s.editor.playsets.active().to_owned();
            let (message, suggestion) = (format!("Duplicate '{name}' as:"), format!("{name} (Copy)"));
            s.ask_name(app, Pending::Duplicate(name), "Duplicate Playset", &message, &suggestion, "Duplicate");
        });
    });
    p.on_rename(|| {
        with(|s, app| {
            let name = s.editor.playsets.active().to_owned();
            if name == "Default" {
                return s.message(app, "Cannot Rename", "The 'Default' playset cannot be renamed.", true);
            }
            s.ask_name(app, Pending::Rename(name.clone()), "Rename Playset", &format!("Rename '{name}' to:"), &name, "Rename");
        });
    });
    p.on_delete(|| {
        with(|s, app| {
            let name = s.editor.playsets.active().to_owned();
            if name == "Default" {
                return s.message(app, "Cannot Delete", "The 'Default' playset cannot be deleted.", true);
            }
            let message = format!("Are you sure you want to delete '{name}'? This can't be undone. Your mods stay installed.");
            s.ask(app, Pending::Delete(name), "Delete Playset", &message, "Delete");
        });
    });
    p.on_import_file(|| {
        let dialog = file_dialog().set_title("Import Playset JSON");
        let _ = slint::spawn_local(async move {
            let Some(file) = dialog.pick_file().await else { return };
            with(|s, app| {
                s.flush();
                let library = s.library.clone();
                let result = s.editor.playsets.import(file.path(), &library);
                let imported = result.is_ok();
                s.report_file(app, "Import Playset", result);
                if imported {
                    s.active_changed(app);
                }
            });
        });
    });
    p.on_export_file(|| {
        let Some(name) = with(|s, _| s.editor.playsets.active().to_owned()) else { return };
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || "-_ ".contains(c) { c } else { '_' }).collect();
        let safe = if safe.trim().is_empty() { "playset" } else { safe.trim() };
        let dialog = file_dialog().set_title(format!("Export Playset '{name}'")).set_file_name(format!("{safe}.json"));
        let _ = slint::spawn_local(async move {
            let Some(file) = dialog.save_file().await else { return };
            with(|s, app| {
                let result = s.editor.playsets.export(file.path(), &s.library);
                s.report_file(app, "Export Playset", result);
            });
        });
    });
    p.on_freeze_playset(|| {
        with(|s, app| {
            let enabled = s.editor.playsets.enabled();
            s.ask_freeze(app, &enabled, false);
        });
    });
    p.on_unfreeze_playset(|| {
        with(|s, app| {
            let all: Vec<String> = s.editor.playsets.mods().iter().map(|m| antinomy::playsets::filename(m).to_owned()).collect();
            s.ask_unfreeze(app, &all, false);
        });
    });
    p.on_add_mods(|| {
        with(|s, app| {
            // Look again first, so mods just copied into the folder are offered too
            s.scan.then_add_mods = true;
            s.start_scan(app);
        });
    });

    p.on_search(|text| {
        with(|s, app| {
            s.editor.query = text.trim().to_lowercase();
            s.refresh_playsets(app);
        });
    });
    p.on_set_filter(|i| {
        with(|s, app| {
            s.editor.filter = [Filter::All, Filter::Enabled, Filter::Disabled][i as usize];
            s.refresh_playsets(app);
        });
    });
    p.on_enable_all(|on| edit(move |s| changed(s.editor.enable_all(on))));
    p.on_undo(|| edit(|s| s.editor.step(true)));
    p.on_redo(|| edit(|s| s.editor.step(false)));

    p.on_click_row(|file, ctrl, shift| {
        with(|s, app| {
            s.editor.click(&file, ctrl, shift, &s.library.clone());
            s.refresh_playsets(app);
        });
    });
    p.on_enable(|file, on| edit(move |s| changed(s.editor.enable(&file, on, &s.library.clone()))));
    p.on_move_row(|file, to| {
        edit(move |s| {
            let library = s.library.clone();
            match to {
                Edge::Up | Edge::Down => s.editor.move_one(&file, to == Edge::Up, &library),
                Edge::Top | Edge::Bottom => s.editor.to_edge(&[file.into()], to == Edge::Top, &library),
            }
        })
    });
    p.on_open_folder(|file| {
        with(|s, _| open_mod_folder(s.library.get(&file)));
    });
    p.on_remove_row(|file| {
        with(|s, app| s.ask_remove(app, vec![file.into()]));
    });

    p.on_begin_drag(|file| {
        with(|s, app| {
            s.editor.start_drag(&file);
            let label = s.editor.move_label(&s.editor.selection(), &s.library);
            app.global::<ui::Playsets>().set_drag_label(label.into());
            s.refresh_playsets(app);
        });
    });
    p.on_can_drop(|slot| with(|s, _| s.editor.can_drop(slot as usize, &s.library)).unwrap_or(false));
    p.on_drop(|slot| edit(move |s| s.editor.drop_at(slot as usize, &s.library.clone())));

    p.on_clear_selection(|| {
        with(|s, app| {
            s.editor.clear_selection();
            s.refresh_playsets(app);
        });
    });
    p.on_select_all(|| {
        with(|s, app| {
            s.editor.select_all(&s.library.clone());
            s.refresh_playsets(app);
        });
    });
    p.on_enable_selected(|on| edit(move |s| changed(s.editor.enable_selected(on))));
    p.on_toggle_selected(|| edit(|s| changed(s.editor.toggle_selected())));
    p.on_freeze_selected(|| {
        with(|s, app| {
            let files = s.editor.selection();
            s.ask_freeze(app, &files, true);
        });
    });
    p.on_unfreeze_selected(|| {
        with(|s, app| {
            let files = s.editor.selection();
            s.ask_unfreeze(app, &files, true);
        });
    });
    p.on_remove_selected(|| {
        with(|s, app| s.ask_remove(app, s.editor.selection()));
    });
    p.on_move_selected(|to| {
        let reveal = edit_and(move |s| {
            let library = s.library.clone();
            match to {
                Edge::Up | Edge::Down => s.editor.nudge(to == Edge::Up, &library),
                Edge::Top | Edge::Bottom => (s.editor.selection_to_edge(to == Edge::Top, &library), None),
            }
        });
        reveal_row(reveal.flatten());
    });
    p.on_move_cursor(|down, extend| {
        let row = with(|s, app| {
            let row = s.editor.move_cursor(down, extend, &s.library.clone());
            s.refresh_playsets(app);
            row
        });
        reveal_row(row.flatten());
    });

    p.on_save_now(|| {
        with(|s, app| {
            s.mark_changed(app);
            s.flush();
            s.set_status(app, "Saved the playsets and the load order.", false);
        });
    });
    p.on_open_logs(|| {
        with(|s, app| s.show_logs(app));
    });
    p.on_set_debug(|on| {
        with(|s, app| {
            s.config.set_debug_mode(on);
            s.refresh_shell(app);
            let state = if on { "enabled (-debug_mode)" } else { "disabled" };
            s.set_status(app, &format!("Debug Mode {state} for {}.", s.config.game().code), false);
        });
    });
    p.on_launch(|| {
        with(|s, app| s.launch(app));
    });
}

fn file_dialog() -> rfd::AsyncFileDialog {
    let dialog = rfd::AsyncFileDialog::new().add_filter("Playset JSON", &["json"]).add_filter("All Files", &["*"]);
    with(|_, app| dialog.clone().set_parent(&app.window().window_handle())).unwrap_or(dialog)
}

fn changed(yes: bool) -> Outcome {
    yes.then(|| Ok(String::new()))
}

/// Runs one edit, then shows and saves the result.
fn edit(change: impl FnOnce(&mut State) -> Outcome) {
    edit_and(|s| (change(s), ()));
}

fn edit_and<R>(change: impl FnOnce(&mut State) -> (Outcome, R)) -> Option<R> {
    with(|s, app| {
        let before = s.editor.playsets.mods().to_vec();
        let (outcome, extra) = change(s);
        if let Some(result) = outcome {
            let (text, failed) = result.map_or_else(|e| (e, true), |t| (t, false));
            if !text.is_empty() {
                s.set_status(app, &text, failed);
            }
        }
        if s.editor.playsets.mods() != before {
            s.mark_changed(app);
        }
        s.refresh_playsets(app);
        extra
    })
}

/// Scrolls a row into view. Runs after the state is released, since scrolling calls back.
fn reveal_row(row: Option<usize>) {
    let Some(row) = row else { return };
    with(|_, app| {
        let p = app.global::<ui::Playsets>();
        p.set_reveal_row(row as i32);
        p.set_reveal_count(p.get_reveal_count() + 1);
    });
}

pub fn open_mod_folder(info: Option<&ModInfo>) {
    let Some(info) = info else { return };
    match info.content_folder.as_deref().filter(|f| f.is_dir()) {
        Some(folder) => files::open_folder(Path::new(&normpath(&folder.to_string_lossy()))),
        None => files::show_file(&info.full_path),
    }
}

impl State {
    pub fn set_status(&self, app: &App, text: &str, is_error: bool) {
        let p = app.global::<ui::Playsets>();
        p.set_status(text.into());
        p.set_status_error(is_error);
    }

    /// Shows how a file import or export went.
    fn report_file(&mut self, app: &App, title: &str, result: Result<String, String>) {
        let failed = result.is_err();
        let text = result.unwrap_or_else(|e| e);
        self.set_status(app, &text, failed);
        self.message(app, title, &text, failed);
    }

    pub fn refresh_playsets(&mut self, app: &App) {
        let library = self.library.clone();
        if self.scanned {
            self.editor.keep_visible_selected(&library);
        }
        let total = self.editor.counts().1;
        let rows: Vec<PlaysetRow> = self
            .editor
            .rows(&library)
            .iter()
            .map(|r| {
                let thumb = self.thumbs.get(r.info);
                PlaysetRow {
                    file: r.file.into(),
                    number: r.number as i32,
                    title: r.info.map_or(without_extension(r.file), |i| &i.name).into(),
                    meta: describe(r.file, r.info).into(),
                    enabled: r.enabled,
                    missing: self.scanned && !r.info.is_some_and(|i| i.is_path_valid),
                    frozen: r.info.is_some_and(|i| i.frozen_from.is_some()),
                    selected: r.selected,
                    first: r.number == 1,
                    last: r.number == total,
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            })
            .collect();
        let p = app.global::<ui::Playsets>();
        show_rows(&self.playset_rows, rows);
        let (enabled, total) = self.editor.counts();
        p.set_counts(format!("{enabled} of {total} enabled").into());
        p.set_empty_text(if total == 0 {
            "This playset has no mods yet. Press Add Mods to choose some from your drive."
        } else {
            "No mods in this playset match your search or filter."
        }.into());
        p.set_filter(self.editor.filter as i32);
        let has_frozen = self
            .editor
            .playsets
            .mods()
            .iter()
            .any(|m| self.library.get(antinomy::playsets::filename(m)).is_some_and(|i| i.frozen_from.is_some()));
        let selected_files = self.editor.selection();
        let selected_freezable = selected_files
            .iter()
            .any(|f| self.library.get(f).is_some_and(freeze::is_freezable));
        let selected_frozen = selected_files
            .iter()
            .any(|f| self.library.get(f).is_some_and(|i| i.frozen_from.is_some()));
        p.set_has_frozen(has_frozen);
        p.set_selected_freezable(selected_freezable);
        p.set_selected_frozen(selected_frozen);
        p.set_selected(self.editor.selected_count() as i32);

        let names = self.editor.playsets.names();
        let active = names.iter().position(|n| n == self.editor.playsets.active());
        if !p.get_names().iter().eq(names.iter().map(SharedString::from)) {
            p.set_names(ModelRc::new(VecModel::from_iter(names.iter().map(SharedString::from))));
        }
        p.set_active(active.map_or(-1, |i| i as i32));

        let (undo, redo) = self.editor.next_steps();
        p.set_can_undo(undo.is_some());
        p.set_can_redo(redo.is_some());
        p.set_undo_tip(undo.map_or("Nothing to undo".into(), |l| format!("Undo: {l} (Ctrl+Z)").into()));
        p.set_redo_tip(redo.map_or("Nothing to redo".into(), |l| format!("Redo: {l} (Ctrl+Y)").into()));
    }

    /// After another playset was selected, created, imported or deleted.
    pub fn active_changed(&mut self, app: &App) {
        self.editor.clear_selection();
        self.refresh_playsets(app);
        self.mark_changed(app);
    }

    fn choose_playset(&mut self, app: &App, index: usize) {
        let Some(name) = self.editor.playsets.names().get(index).cloned() else { return };
        if name == self.editor.playsets.active() {
            return;
        }
        // Unsaved edits belong to the previous playset
        self.flush();
        self.editor.playsets.set_active(&name);
        self.active_changed(app);
    }

    fn ask_remove(&mut self, app: &App, files: Vec<String>) {
        let cur = self.editor.playsets.active();
        let what = match files.as_slice() {
            [] => return,
            [one] => format!("'{}'", self.library.get(one).map_or(one.as_str(), |i| &i.name)),
            many => format!("{} selected mods", many.len()),
        };
        let message = format!(
            "Remove {what} from playset '{cur}'?\n\nThe files stay installed on your drive. You can undo this with Ctrl+Z."
        );
        self.ask(app, Pending::RemoveMods(files), "Remove from Playset", &message, "Remove");
    }

    pub fn remove_mods(&mut self, app: &App, files: &[String]) {
        if let Some(Ok(text)) = self.editor.remove(files, &self.library.clone()) {
            self.set_status(app, &text, false);
            self.mark_changed(app);
        }
        self.refresh_playsets(app);
    }

    fn ask_freeze(&mut self, app: &App, candidates: &[String], from_selection: bool) {
        if self.job.running {
            return;
        }
        if self.config.mod_folder().is_none() {
            return self.message(app, "Cannot Freeze", "The game data folder is not set. Choose it in Settings.", true);
        }
        let targets: Vec<&ModInfo> = candidates
            .iter()
            .filter_map(|f| self.library.get(f))
            .filter(|m| freeze::is_freezable(m))
            .collect();
        let playset = self.editor.playsets.active().to_owned();
        if targets.is_empty() {
            let msg = if from_selection {
                "None of the selected mods are live Steam Workshop mods.\n\nNon-Steam and frozen mods are already never auto-updated."
                    .to_owned()
            } else {
                format!(
                    "Every enabled mod in '{playset}' is already local or frozen.\n\n\
                     Antinomy never auto-updates non-Steam mods, so this playset is already protected from automatic updates."
                )
            };
            return self.message(app, "Already Protected", &msg, false);
        }
        let bytes: u64 = targets
            .iter()
            .filter_map(|m| m.content_folder.as_deref())
            .map(freeze::folder_size)
            .sum();
        let size = freeze::format_bytes(bytes);
        let n = targets.len();
        let what = if n == 1 {
            format!("'{}'", targets[0].name)
        } else if from_selection {
            format!("{n} selected Steam Workshop mods")
        } else {
            format!("{n} enabled Steam Workshop mods in '{playset}'")
        };
        let files: Vec<String> = targets.iter().map(|m| m.filename.clone()).collect();
        let message = format!(
            "Freeze {what} (~{size})?\n\n\
             Antinomy will copy their current files into local frozen snapshots and switch this playset to use them, \
             so Steam automatic updates won't break your campaign.\n\n\
             Your Steam Workshop subscriptions stay untouched, and you can Unfreeze anytime to switch back and reclaim disk space."
        );
        self.ask_confirm(app, Pending::Freeze(files), "Freeze Mods for Campaign", &message, "Freeze");
    }

    fn ask_unfreeze(&mut self, app: &App, candidates: &[String], from_selection: bool) {
        if self.job.running {
            return;
        }
        let targets: Vec<&ModInfo> = candidates
            .iter()
            .filter_map(|f| self.library.get(f))
            .filter(|m| m.frozen_from.is_some())
            .collect();
        if targets.is_empty() {
            return;
        }
        let used_elsewhere = self.editor.playsets.used_in_other_playsets();
        let bytes: u64 = targets
            .iter()
            .filter(|m| !used_elsewhere.contains(&m.filename.to_lowercase()))
            .filter_map(|m| m.content_folder.as_deref())
            .map(freeze::folder_size)
            .sum();
        let n = targets.len();
        let playset = self.editor.playsets.active().to_owned();
        let what = if n == 1 {
            format!("'{}'", targets[0].name)
        } else if from_selection {
            format!("{n} selected frozen mods")
        } else {
            format!("{n} frozen mods in '{playset}'")
        };
        let disk = if bytes > 0 {
            format!(" and delete unused local snapshots (freeing ~{})", freeze::format_bytes(bytes))
        } else {
            " (shared snapshots still used by other playsets will be kept)".to_owned()
        };
        let files: Vec<String> = targets.iter().map(|m| m.filename.clone()).collect();
        let message = format!(
            "Unfreeze {what}?\n\nThis switches the playset back to your live Steam Workshop mods{disk}."
        );
        self.ask(app, Pending::Unfreeze(files), "Unfreeze Mods", &message, "Unfreeze");
    }

    pub fn freeze_mods(&mut self, app: &App, files: Vec<String>) {
        let Some(mod_dir) = self.config.mod_folder() else {
            return self.message(app, "Freeze Failed", "The game data folder is not set. Choose it in Settings.", true);
        };
        let targets: Vec<ModInfo> = files
            .iter()
            .filter_map(|f| self.library.get(f))
            .filter(|m| freeze::is_freezable(m))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        let game = self.config.game().id;
        let playset = self.editor.playsets.active().to_owned();
        let playset_for_job = playset.clone();
        let status = format!("Freezing {} Workshop mod(s)…", targets.len());
        self.set_status(app, &status, false);
        self.start_job(
            app,
            &status,
            move || freeze::freeze_mods(&targets, game, &playset_for_job, &mod_dir),
            move |s, app, result| match result {
                Ok(done) => {
                    let swaps: Vec<(String, String)> = done
                        .frozen
                        .iter()
                        .map(|f| (f.original_file.clone(), f.frozen_file.clone()))
                        .collect();
                    if s.config.game().id == game && s.editor.playsets.active() == playset {
                        s.editor.playsets.replace_in_active(&swaps);
                        s.editor.clear_selection();
                        s.mark_changed(app);
                        s.flush();
                        s.refresh_playsets(app);
                    }
                    let msg = format!(
                        "Froze {} mod(s) ({}) — protected from Steam auto-updates.",
                        done.frozen.len(),
                        freeze::format_bytes(done.total_bytes)
                    );
                    s.set_status(app, &msg, false);
                    s.mods_status(app, &msg, false);
                }
                Err(e) => {
                    s.set_status(app, &e, true);
                    s.mods_status(app, &e, true);
                    s.message(app, "Freeze Failed", &e, true);
                }
            },
        );
    }

    pub fn unfreeze_mods(&mut self, app: &App, files: Vec<String>) {
        let Some(mod_dir) = self.config.mod_folder() else {
            return self.message(app, "Unfreeze Failed", "The game data folder is not set. Choose it in Settings.", true);
        };
        let targets: Vec<ModInfo> = files
            .iter()
            .filter_map(|f| self.library.get(f))
            .filter(|m| m.frozen_from.is_some())
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        let game = self.config.game().id;
        let playset = self.editor.playsets.active().to_owned();
        let used_elsewhere = self.editor.playsets.used_in_other_playsets();
        let status = format!("Unfreezing {} mod(s)…", targets.len());
        self.set_status(app, &status, false);
        self.start_job(
            app,
            &status,
            move || freeze::unfreeze_mods(&targets, &used_elsewhere, &mod_dir),
            move |s, app, result| match result {
                Ok(done) => {
                    if s.config.game().id == game && s.editor.playsets.active() == playset {
                        s.editor.playsets.replace_in_active(&done.restored);
                        s.editor.clear_selection();
                        s.mark_changed(app);
                        s.flush();
                        s.refresh_playsets(app);
                    }
                    let freed = if done.deleted_folders > 0 {
                        format!(" (freed {})", freeze::format_bytes(done.freed_bytes))
                    } else {
                        String::new()
                    };
                    let msg = format!("Unfroze {} mod(s){freed}.", done.restored.len());
                    s.set_status(app, &msg, false);
                    s.mods_status(app, &msg, false);
                    if !done.warnings.is_empty() {
                        s.message(
                            app,
                            "Unfrozen With Warnings",
                            &format!("{msg}\n\nSome snapshot files could not be deleted:\n{}", done.warnings.join("\n")),
                            true,
                        );
                    }
                }
                Err(e) => {
                    s.set_status(app, &e, true);
                    s.mods_status(app, &e, true);
                    s.message(app, "Unfreeze Failed", &e, true);
                }
            },
        );
    }

    fn launch(&mut self, app: &App) {
        self.flush_and_wait();
        let game = self.config.game();
        let paths = self.config.paths();
        let binary = normpath(&paths.binary);
        if paths.binary.is_empty() || !Path::new(&binary).is_file() {
            let message = format!("The {} program was not found:\n{binary}\n\nSet it in the Settings tab.", game.name);
            return self.message(app, "Game Not Found", &message, true);
        }
        let active = self.editor.playsets.active().to_owned();
        let result = load_order::apply_named(game, &paths.data, Some(&active), &self.editor.playsets.enabled(), &self.library)
            .and_then(|_| load_order::launch(game, &binary, &self.config.launch_arguments()));
        match result {
            Ok(text) => self.set_status(app, &text, false),
            Err(e) => {
                self.set_status(app, &e, true);
                self.message(app, "Launch Failed", &e, true);
            }
        }
    }
}

/// The small second line of a mod: version, game version, file and Workshop id.
pub fn describe(file: &str, info: Option<&ModInfo>) -> String {
    let mut parts = Vec::new();
    if let Some(i) = info {
        if !i.version.is_empty() && i.version != "N/A" {
            parts.push(format!("v{}", i.version));
        }
        if !i.supported_version.is_empty() && i.supported_version != "Any" {
            parts.push(format!("for {}", i.supported_version));
        }
    }
    parts.push(file.to_owned());
    if let Some(i) = info.filter(|i| !i.remote_file_id.is_empty()) {
        parts.push(format!("Workshop ID: {}", i.remote_file_id));
    }
    parts.join("  •  ")
}
