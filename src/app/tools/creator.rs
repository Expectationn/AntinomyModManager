//! Creating a new mod.

use std::path::PathBuf;

use antinomy::creator::{self, Plan};
use antinomy::loc;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::app::ui::{self, App, Choice, Tone, Tool};
use crate::app::{files, with, State};

#[derive(Default)]
pub struct Creator {
    /// The folder name was typed, so it no longer follows the mod's name.
    own_folder: bool,
    /// The `.mod` file and folder of the last mod created.
    last: Option<(String, PathBuf)>,
}

pub fn wire(app: &App) {
    let c = app.global::<ui::Creator>();
    c.on_name_edited(|| {
        with(|s, app| {
            if !s.tools.creator.own_folder {
                let c = app.global::<ui::Creator>();
                let name = c.get_name();
                c.set_folder(if name.trim().is_empty() { "".into() } else { creator::slugify(&name).into() });
            }
            s.refresh_creator(app);
        });
    });
    c.on_folder_edited(|| {
        with(|s, app| {
            s.tools.creator.own_folder = !app.global::<ui::Creator>().get_folder().trim().is_empty();
            s.refresh_creator(app);
        });
    });
    c.on_set_tag(|i, on| {
        with(|_, app| tick(app.global::<ui::Creator>().get_tags(), i, on));
    });
    c.on_set_folder(|i, on| {
        with(|_, app| tick(app.global::<ui::Creator>().get_folders(), i, on));
    });
    c.on_create(|| {
        with(|s, app| s.create_mod(app));
    });
    c.on_open_folder(|| {
        with(|s, _| {
            if let Some((_, folder)) = s.tools.creator.last.as_ref().filter(|(_, f)| f.is_dir()) {
                files::open_folder(folder);
            }
        });
    });
    c.on_add_to_playset(|| {
        with(|s, app| {
            let Some((file, _)) = s.tools.creator.last.clone() else { return };
            if let Some(Ok(text)) = s.editor.add(&[file]) {
                s.mark_changed(app);
                s.refresh_playsets(app);
                s.tool_status(app, Tool::Creator, text, Tone::Good);
            }
        });
    });
}

fn tick(choices: ModelRc<Choice>, i: i32, on: bool) {
    if let Some(choice) = choices.row_data(i as usize) {
        choices.set_row_data(i as usize, Choice { on, ..choice });
    }
}

fn ticked(choices: ModelRc<Choice>) -> Vec<String> {
    choices.iter().filter(|c| c.on).map(|c| c.text.into()).collect()
}

impl State {
    pub fn reset_creator(&mut self, app: &App) {
        self.tools.creator.last = None;
        let game = self.config.game();
        let c = app.global::<ui::Creator>();
        c.set_heading(format!("Create a New {} Mod", game.name).into());
        let choices = |all: &[&str], on: fn(&str) -> bool| {
            ModelRc::new(VecModel::from_iter(all.iter().map(|t| Choice { text: (*t).into(), on: on(t) })))
        };
        if c.get_tags().row_count() == 0 {
            c.set_tags(choices(&creator::TAGS, |t| ["Gameplay", "Events"].contains(&t)));
        }
        c.set_folders(choices(creator::layout(game.id).folders, |_| true));
        c.set_result("".into());
        self.refresh_creator(app);
    }

    /// Shows what would be created, or what is still missing.
    pub fn refresh_creator(&mut self, app: &App) {
        let c = app.global::<ui::Creator>();
        let (name, folder) = (c.get_name(), c.get_folder());
        let problem = creator::problem(&name, &folder, self.config.mod_folder().as_deref());
        c.set_ready(problem.is_none());
        c.set_preview_tone(match &problem {
            None => Tone::Good,
            Some(_) if name.trim().is_empty() => Tone::Plain,
            Some(_) => Tone::Warn,
        });
        c.set_preview(
            problem
                .unwrap_or_else(|| {
                    let game = self.config.game().id;
                    let slug = creator::slugify(&folder);
                    let descriptor = if creator::layout(game).metadata.is_some() { ".metadata/metadata.json" } else { "descriptor.mod" };
                    format!("Will create mod/{slug}.mod and mod/{slug} with {descriptor}, thumbnail.png and {}", loc::folder(game, "english"))
                })
                .into(),
        );
    }

    fn create_mod(&mut self, app: &App) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let c = app.global::<ui::Creator>();
        let plan = Plan {
            name: c.get_name().into(),
            folder: c.get_folder().into(),
            version: c.get_version().into(),
            supported_version: c.get_supported_version().into(),
            tags: ticked(c.get_tags()),
            folders: ticked(c.get_folders()),
            starter: c.get_starter(),
        };
        let game = self.config.game().id;
        self.start_job(
            app,
            "Creating a mod…",
            move || creator::create(&plan, &mod_dir, game),
            move |s, app, result| match result {
                Ok(made) => {
                    let text = format!("Created '{}' in mod/{}.", made.name, made.mod_file.trim_end_matches(".mod"));
                    s.mods_status(app, &text, false);
                    if s.config.game().id != game {
                        return;
                    }
                    let file = made.localization.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let c = app.global::<ui::Creator>();
                    c.set_result(format!("{text} Its texts are in {}/{file}.", loc::folder(game, "english")).into());
                    s.tool_status(app, Tool::Creator, text, Tone::Good);
                    s.tools.creator.last = Some((made.mod_file, made.folder));
                    s.refresh_creator(app);
                }
                Err(e) => {
                    s.mods_status(app, &e, true);
                    s.tool_status(app, Tool::Creator, e.as_str(), Tone::Bad);
                    s.message(app, "No Mod Created", &e, true);
                }
            },
        );
    }
}
