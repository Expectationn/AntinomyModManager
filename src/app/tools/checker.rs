//! The validator: checking mods, fixing what can be fixed, and packing a release.

use std::rc::Rc;

use antinomy::release::{self, Verdict};
use antinomy::scan::ModInfo;
use antinomy::validate::{self, Report};
use antinomy::{conflicts, creator, loc};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::count;
use crate::app::ui::{self, App, CheckCard, ReportKind, ReportRow, Tone, Tool};
use crate::app::{files, with, State};

#[derive(Default)]
pub struct Checker {
    /// The last mod scanned, and what was found.
    report: Option<(ModInfo, Report)>,
    rows: Rc<VecModel<ReportRow>>,
    /// Goes up with every check, so a slower earlier one can't replace its result.
    check: u32,
}

const CARDS: [(&str, &str, Tone); 4] = [
    ("Localization encoding", "All in order", Tone::Bad),
    ("Braces", "All balanced", Tone::Bad),
    ("Descriptor", "In order", Tone::Warn),
    ("Missing texts", "All defined", Tone::Warn),
];

pub fn wire(app: &App) {
    let c = app.global::<ui::Checker>();
    c.on_scan(|| {
        with(|s, app| s.check_mod(app, None));
    });
    c.on_fix(|| {
        with(|s, app| s.fix_encoding(app));
    });
    c.on_add_texts(|| {
        with(|s, app| s.add_missing_texts(app));
    });
    c.on_check_playset(|| {
        with(|s, app| s.check_playset(app));
    });
    c.on_check_release(|| {
        with(|s, app| s.check_release(app));
    });
    c.on_open_mod(|file| {
        with(|s, app| {
            s.choose_tool_mod(app, &file);
            s.check_mod(app, None);
        });
    });
    c.on_open_file(|file| {
        with(|s, app| {
            let Some((m, _)) = &s.tools.checker.report else { return };
            let opened = release::file_in(m, &file).is_some_and(|p| files::open_file(&p));
            let (text, tone) = if opened {
                (format!("Opened {file}."), Tone::Good)
            } else {
                (format!("{file} could not be opened."), Tone::Bad)
            };
            s.tool_status(app, Tool::Checker, text, tone);
        });
    });
    c.on_package(save_package);
}

/// Asks where to save the package of the chosen mod, then packs it.
fn save_package() {
    let Some(Some((m, slug))) = with(|s, _| s.tool_mod().and_then(|m| release::slug(&m).map(|slug| (m, slug)))) else { return };
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Save Release Package")
        .add_filter("Zip archive", &["zip"])
        .set_file_name(format!("{slug}_{}.zip", m.version.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_")));
    if let Some(desktop) = dirs::desktop_dir() {
        dialog = dialog.set_directory(desktop);
    }
    let dialog = with(|_, app| dialog.clone().set_parent(&app.window().window_handle())).unwrap_or(dialog);
    let _ = slint::spawn_local(async move {
        let Some(file) = dialog.save_file().await else { return };
        with(|s, app| {
            let to = file.path().to_path_buf();
            app.global::<ui::Checker>().set_busy(true);
            s.tool_status(app, Tool::Checker, format!("Packing '{}'…", m.name), Tone::Plain);
            s.tool_work(
                move || release::package(&m, &to).map(|n| (n, to)),
                |s, app, result| {
                    app.global::<ui::Checker>().set_busy(false);
                    match result.and_then(|r| r) {
                        Ok((n, to)) => {
                            s.tool_status(app, Tool::Checker, format!("Packed {} into {}", count(n, "file"), to.display()), Tone::Good);
                            files::show_file(&to);
                        }
                        Err(e) => s.tool_status(app, Tool::Checker, e, Tone::Bad),
                    }
                },
            );
        });
    });
}

fn row(kind: ReportKind, text: impl Into<slint::SharedString>, tone: Tone) -> ReportRow {
    ReportRow { kind, text: text.into(), tone, file: "".into(), place: "".into(), counts: ModelRc::default() }
}

impl State {
    pub fn fill_checker(&self, app: &App) {
        app.global::<ui::Checker>().set_rows(ModelRc::from(self.tools.checker.rows.clone()));
    }

    pub fn forget_report(&mut self, app: &App) {
        self.tools.checker.report = None;
        self.tools.checker.check += 1;
        let c = app.global::<ui::Checker>();
        c.set_busy(false);
        self.show_cards(app, None);
        let hint = "Choose a mod and press Scan Mod to check its localization, braces, descriptor and texts.";
        self.show_report(app, vec![row(ReportKind::Text, hint, Tone::Plain)]);
    }

    fn show_report(&mut self, app: &App, rows: Vec<ReportRow>) {
        app.global::<ui::Checker>().set_scroll(0.0);
        self.tools.checker.rows.set_vec(rows);
    }

    fn show_cards(&self, app: &App, report: Option<&Report>) {
        let c = app.global::<ui::Checker>();
        c.set_can_add_texts(report.is_some_and(|r| !r.missing_keys.is_empty()));
        let cards = CARDS.iter().enumerate().map(|(i, (title, fine, tone))| {
            let (value, tone) = match report.map(|r| r.groups()[i].len()) {
                None => ("Not scanned".to_owned(), Tone::Plain),
                Some(0) => ((*fine).to_owned(), Tone::Good),
                Some(n) => (count(n, "issue"), *tone),
            };
            CheckCard { title: (*title).into(), value: value.into(), tone }
        });
        c.set_cards(ModelRc::new(VecModel::from_iter(cards)));
    }

    /// Starts a check, and returns the number that says whether its result is still wanted.
    fn start_check(&mut self, app: &App, text: String) -> u32 {
        self.tools.checker.check += 1;
        app.global::<ui::Checker>().set_busy(true);
        self.tool_status(app, Tool::Checker, text, Tone::Plain);
        self.tools.checker.check
    }

    /// Checks the chosen mod. `after` says what was changed just before.
    fn check_mod(&mut self, app: &App, after: Option<String>) {
        let Some(m) = self.tool_mod() else { return };
        let check = self.start_check(app, format!("Checking '{}'…", m.name));
        self.tool_work(
            move || {
                let report = validate::check(&m);
                (m, report)
            },
            move |s, app, result| {
                if s.tools.checker.check != check {
                    return;
                }
                app.global::<ui::Checker>().set_busy(false);
                let (m, report) = match result {
                    Ok(r) => r,
                    Err(e) => return s.tool_status(app, Tool::Checker, e, Tone::Bad),
                };
                s.show_cards(app, Some(&report));
                let mut rows = Vec::new();
                for ((title, _, tone), issues) in CARDS.iter().zip(report.groups()) {
                    let tone = if issues.is_empty() { Tone::Good } else { *tone };
                    rows.push(row(ReportKind::Heading, format!("{title} ({})", issues.len()), tone));
                    if issues.is_empty() {
                        rows.push(row(ReportKind::Text, "No problems found.", Tone::Good));
                    }
                    rows.extend(issues.iter().map(|i| ReportRow {
                        file: i.file.as_str().into(),
                        place: format!("{}:{}", i.file, i.line).into(),
                        ..row(ReportKind::Issue, i.message.as_str(), tone)
                    }));
                }
                s.show_report(app, rows);
                let text = format!("Checked {} of '{}': {}.", count(report.files, "file"), m.name, count(report.total(), "issue"));
                let text = after.map_or(text.clone(), |a| format!("{a} {text}"));
                s.tool_status(app, Tool::Checker, text, Tone::Good);
                s.tools.checker.report = Some((m, report));
            },
        );
    }

    fn check_playset(&mut self, app: &App) {
        let mods = self.enabled_mods();
        if mods.is_empty() {
            return self.tool_status(app, Tool::Checker, "The active playset has no enabled mods to check.", Tone::Bad);
        }
        let playset = self.editor.playsets.active().to_owned();
        let check = self.start_check(app, format!("Checking {} in '{playset}'…", count(mods.len(), "enabled mod")));
        self.tool_work(
            move || {
                let mut all: Vec<(ModInfo, [i32; 4])> = mods
                    .into_iter()
                    .map(|m| {
                        let counts = validate::check(&m).groups().map(|g| g.len() as i32);
                        (m, counts)
                    })
                    .collect();
                all.sort_by_cached_key(|(m, counts)| (-counts.iter().sum::<i32>(), m.name.to_lowercase()));
                all
            },
            move |s, app, result| {
                if s.tools.checker.check != check {
                    return;
                }
                app.global::<ui::Checker>().set_busy(false);
                let all = match result {
                    Ok(all) => all,
                    Err(e) => return s.tool_status(app, Tool::Checker, e, Tone::Bad),
                };
                let bad = all.iter().filter(|(_, counts)| counts.iter().any(|n| *n > 0)).count();
                let mut rows = vec![
                    row(ReportKind::Heading, format!("Playset '{playset}'"), Tone::Accent),
                    row(ReportKind::Playset, "Mod", Tone::Plain),
                ];
                rows.extend(all.iter().map(|(m, counts)| ReportRow {
                    file: m.filename.as_str().into(),
                    counts: ModelRc::from(*counts),
                    ..row(ReportKind::Playset, m.name.as_str(), Tone::Plain)
                }));
                s.tools.checker.report = None;
                s.show_cards(app, None);
                s.show_report(app, rows);
                let text = format!("Checked {}: {bad} with issues. Click a mod to see its report.", count(all.len(), "mod"));
                s.tool_status(app, Tool::Checker, text, Tone::Good);
            },
        );
    }

    fn check_release(&mut self, app: &App) {
        let Some(m) = self.tool_mod() else { return };
        let check = self.start_check(app, format!("Checking whether '{}' is ready to share…", m.name));
        let name = m.name.clone();
        self.tool_work(
            move || release::check(&m),
            move |s, app, result| {
                if s.tools.checker.check != check {
                    return;
                }
                app.global::<ui::Checker>().set_busy(false);
                let found = match result {
                    Ok(found) => found,
                    Err(e) => return s.tool_status(app, Tool::Checker, e, Tone::Bad),
                };
                let blocked = found.iter().any(|(v, _)| *v == Verdict::Error);
                let mut rows = vec![row(ReportKind::Heading, format!("Release check: {name}"), if blocked { Tone::Bad } else { Tone::Good })];
                rows.extend(found.iter().map(|(verdict, text)| match verdict {
                    Verdict::Error => row(ReportKind::Text, format!("Error: {text}"), Tone::Bad),
                    Verdict::Warning => row(ReportKind::Text, format!("Warning: {text}"), Tone::Warn),
                    Verdict::Ok => row(ReportKind::Text, format!("OK: {text}"), Tone::Good),
                }));
                if !blocked {
                    rows.push(row(ReportKind::Package, "Holds the mod's folder and its .mod file, without development files", Tone::Plain));
                }
                s.tools.checker.report = None;
                s.show_cards(app, None);
                s.show_report(app, rows);
                let (text, tone) = if blocked {
                    ("Fix the errors before sharing this mod.", Tone::Bad)
                } else {
                    ("The mod can be shared.", Tone::Good)
                };
                s.tool_status(app, Tool::Checker, text, tone);
            },
        );
    }

    /// Shows how a change to the chosen mod went, then checks it again.
    fn mod_changed(&mut self, app: &App, game: &str, file: &str, result: Result<String, String>) {
        let failed = result.is_err();
        let text = result.unwrap_or_else(|e| e);
        self.mods_status(app, &text, failed);
        if self.config.game().id != game {
            return;
        }
        if failed {
            self.tool_status(app, Tool::Checker, text.as_str(), Tone::Bad);
            self.message(app, "Not Changed", &text, true);
        } else if self.tools.mod_file.as_deref() == Some(file) {
            self.tool_status(app, Tool::Checker, text.as_str(), Tone::Good);
            self.check_mod(app, Some(text));
        }
    }

    fn fix_encoding(&mut self, app: &App) {
        let Some(m) = self.tool_mod() else { return };
        let (game, file) = (self.config.game().id, m.filename.clone());
        self.start_job(
            app,
            &format!("Fixing the localization of '{}'…", m.name),
            move || {
                let folder = conflicts::folder_of(&m).ok_or("The mod's folder does not exist any more.")?;
                let fixed = validate::fix_localization(folder)?;
                Ok(match fixed.len() {
                    0 => "Every .yml file already had the right encoding.".to_owned(),
                    n => format!("Fixed {}.", count(n, ".yml file")),
                })
            },
            move |s, app, result| s.mod_changed(app, game, &file, result),
        );
    }

    fn add_missing_texts(&mut self, app: &App) {
        let Some((m, report)) = &self.tools.checker.report else { return };
        let keys = validate::placeholders(report);
        let (m, game) = (m.clone(), self.config.game().id);
        let file = m.filename.clone();
        self.start_job(
            app,
            &format!("Adding texts to '{}'…", m.name),
            move || {
                let folder = conflicts::folder_of(&m).ok_or("The mod's folder does not exist any more.")?;
                let to = loc::file_for(folder, game, &format!("{}_missing", creator::slugify(&m.name)), "english");
                let added = loc::add_keys(&to, "english", &keys)?;
                Ok(format!("Added {} to {}.", count(added, "placeholder text"), to.file_name().unwrap_or_default().to_string_lossy()))
            },
            move |s, app, result| s.mod_changed(app, game, &file, result),
        );
    }
}
