//! The localization page: adding texts to a mod, copying them to other languages, and finding unused ones.

use std::path::PathBuf;

use antinomy::scan::ModInfo;
use antinomy::textfiles::read_any;
use antinomy::{conflicts, creator, loc};
use slint::{ComponentHandle, ModelRc};

use super::{count, strings};
use crate::app::dialogs::Pending;
use crate::app::ui::{self, App, Tone, Tool};
use crate::app::{with, State};

pub fn wire(app: &App) {
    let t = app.global::<ui::Texts>();
    t.on_edited(|| {
        with(|s, app| s.refresh_texts(app));
    });
    t.on_write(|| {
        with(|s, app| s.write_texts(app));
    });
    t.on_sync(|| {
        with(|s, app| s.ask_sync(app));
    });
    t.on_find_unused(|| {
        with(|s, app| s.find_unused(app));
    });
}

fn language(app: &App) -> &'static str {
    loc::LANGUAGES[app.global::<ui::Texts>().get_language().clamp(0, 10) as usize]
}

fn show_results(app: &App, title: &str, tone: Tone, lines: Vec<String>) {
    let t = app.global::<ui::Texts>();
    t.set_result_title(title.into());
    t.set_result_tone(tone);
    t.set_results(strings(lines));
}

impl State {
    pub fn fill_texts(&self, app: &App) {
        app.global::<ui::Texts>().set_languages(strings(loc::LANGUAGES));
    }

    pub fn forget_texts(&mut self, app: &App) {
        let t = app.global::<ui::Texts>();
        t.set_busy(false);
        t.set_result_title("".into());
        t.set_results(ModelRc::default());
        self.refresh_texts(app);
    }

    /// The chosen mod and the file its texts are added to.
    fn texts_target(&self, app: &App) -> Option<(ModInfo, PathBuf)> {
        let m = self.tool_mod()?;
        let folder = conflicts::folder_of(&m)?;
        let file = loc::file_for(folder, self.config.game().id, &creator::slugify(&m.name), language(app));
        Some((m, file))
    }

    /// Says what the typed lines would add.
    pub fn refresh_texts(&mut self, app: &App) {
        let t = app.global::<ui::Texts>();
        let (keys, bad) = loc::parse_typed(&t.get_typed());
        let target = self.texts_target(app);
        let known = target.as_ref().map(|(_, file)| loc::keys_in(&read_any(file))).unwrap_or_default();
        let new = keys.keys().filter(|k| !known.contains(*k)).count();
        let mut parts = Vec::new();
        match &target {
            None if self.tools.mod_file.is_some() => parts.push("This mod's folder does not exist.".to_owned()),
            None => parts.push("Choose a mod to add texts to.".to_owned()),
            Some((m, file)) => {
                let above = m.content_folder.as_ref().and_then(|f| f.parent());
                let shown = above.and_then(|a| file.strip_prefix(a).ok()).unwrap_or(file);
                let state = if known.is_empty() { "new file".to_owned() } else { format!("{} already", count(known.len(), "key")) };
                parts.push(format!("{} ({state})", shown.display().to_string().replace('\\', "/")));
            }
        }
        parts.push(format!("{} to add", count(new, "new key")));
        if keys.len() > new {
            parts.push(format!("{} already there, which stay as they are", keys.len() - new));
        }
        if !bad.is_empty() {
            let lines: Vec<String> = bad.iter().take(8).map(usize::to_string).collect();
            let more = if bad.len() > 8 { "…" } else { "" };
            parts.push(format!("line {}{more} is left out: keys may only use letters, digits, _ . and -", lines.join(", ")));
        }
        t.set_preview(parts.join("   •   ").into());
        t.set_preview_warns(!bad.is_empty());
        t.set_can_write(target.is_some() && new > 0);
    }

    fn write_texts(&mut self, app: &App) {
        let Some((m, file)) = self.texts_target(app) else { return };
        let (keys, bad) = loc::parse_typed(&app.global::<ui::Texts>().get_typed());
        let (language, game) = (language(app), self.config.game().id);
        self.start_job(
            app,
            &format!("Adding texts to '{}'…", m.name),
            move || {
                let added = loc::add_keys(&file, language, &keys)?;
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let left_out = if bad.is_empty() { String::new() } else { format!(" {} left out.", count(bad.len(), "line")) };
                Ok(format!("Added {} to {name}.{left_out}", count(added, "text")))
            },
            move |s, app, result| s.texts_changed(app, game, result),
        );
    }

    fn texts_changed(&mut self, app: &App, game: &str, result: Result<String, String>) {
        let failed = result.is_err();
        let text = result.unwrap_or_else(|e| e);
        self.mods_status(app, &text, failed);
        if self.config.game().id != game {
            return;
        }
        self.refresh_texts(app);
        self.tool_status(app, Tool::Texts, text.as_str(), if failed { Tone::Bad } else { Tone::Good });
        if failed {
            self.message(app, "Not Changed", &text, true);
        }
    }

    fn ask_sync(&mut self, app: &App) {
        let Some((m, _)) = self.texts_target(app) else { return };
        let source = language(app);
        app.global::<ui::Texts>().set_busy(true);
        let folder = m.content_folder.clone().unwrap_or_default();
        self.tool_work(
            move || {
                let texts = loc::collect(&folder);
                (texts.get(source).map_or(0, |t| t.len()), loc::missing(&texts, source))
            },
            move |s, app, result| {
                app.global::<ui::Texts>().set_busy(false);
                let (all, lacking) = match result {
                    Ok(r) => r,
                    Err(e) => return s.tool_status(app, Tool::Texts, e, Tone::Bad),
                };
                if all == 0 {
                    let text = format!("The mod has no {source} texts to copy from.");
                    return s.tool_status(app, Tool::Texts, text, Tone::Bad);
                }
                if lacking.is_empty() {
                    let text = format!("Every other language already has all {} {source} texts.", all);
                    return s.tool_status(app, Tool::Texts, text, Tone::Good);
                }
                let list = lacking.iter().map(|(l, n)| format!("{l} ({n})")).collect::<Vec<_>>().join(", ");
                let message = format!(
                    "Copy the {source} texts that these languages of '{}' lack?\n\n{list}\n\nThe {source} text stands in until it is \
                     translated, so the game doesn't show raw keys.",
                    m.name
                );
                let targets = lacking.into_iter().map(|(l, _)| l).collect();
                s.ask(app, Pending::SyncTexts { file: m.filename, source, targets }, "Sync Languages", &message, "Sync");
                app.global::<ui::Dialogs>().set_danger(false);
            },
        );
    }

    pub fn sync_texts(&mut self, app: &App, file: &str, source: &'static str, targets: Vec<String>) {
        let Some(m) = self.library.get(file).cloned() else { return };
        let game = self.config.game().id;
        self.start_job(
            app,
            &format!("Copying texts of '{}'…", m.name),
            move || {
                let folder = conflicts::folder_of(&m).ok_or("The mod's folder does not exist any more.")?;
                loc::sync(folder, game, &creator::slugify(&m.name), source, &targets)
            },
            move |s, app, result| {
                if let (Ok(added), true) = (&result, s.config.game().id == game) {
                    let lines = added.iter().map(|(l, n)| format!("{l}: {} added", count(*n, "text"))).collect();
                    show_results(app, "Languages synced", Tone::Good, lines);
                }
                let text = result.map(|added| {
                    let total = added.iter().map(|(_, n)| n).sum();
                    format!("Copied {} to {}, to be translated.", count(total, "text"), count(added.len(), "language"))
                });
                s.texts_changed(app, game, text);
            },
        );
    }

    fn find_unused(&mut self, app: &App) {
        let Some((m, _)) = self.texts_target(app) else { return };
        let language = language(app);
        app.global::<ui::Texts>().set_busy(true);
        self.tool_status(app, Tool::Texts, format!("Looking for unused texts in '{}'…", m.name), Tone::Plain);
        let folder = m.content_folder.unwrap_or_default();
        self.tool_work(
            move || loc::unused(&folder, language),
            move |s, app, result| {
                app.global::<ui::Texts>().set_busy(false);
                match result {
                    Ok(unused) if unused.is_empty() => {
                        show_results(app, &format!("Every {language} key is mentioned somewhere in the mod."), Tone::Good, Vec::new());
                        s.tool_status(app, Tool::Texts, format!("No unused {language} keys found."), Tone::Good);
                    }
                    Ok(unused) => {
                        let found = count(unused.len(), &format!("{language} key"));
                        let title = format!(
                            "{found} not mentioned in the mod's scripts, interface or other texts. The game may still use some by itself, \
                             so check before deleting."
                        );
                        show_results(app, &title, Tone::Warn, unused.iter().map(|(k, f)| format!("{k}   ({f})")).collect());
                        s.tool_status(app, Tool::Texts, format!("Found {found} that may be unused."), Tone::Good);
                    }
                    Err(e) => s.tool_status(app, Tool::Texts, e, Tone::Bad),
                }
            },
        );
    }
}
