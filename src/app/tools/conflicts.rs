//! The conflict scanner: what mods overwrite, how the versions differ, and making a compatch.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use antinomy::conflicts::{self, FileConflict, ObjectConflict, Replaced, Severity, Version};
use antinomy::diff::{self, Kind};
use antinomy::textfiles::{base_name, read_lines, same_contents};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{count, strings};
use crate::app::dialogs::Pending;
use crate::app::ui::{self, App, ConflictMode, ConflictRow, DiffKind, DiffRow, Tone, Tool};
use crate::app::{files, show_rows, with, State};

/// The result of one kind of scan.
struct Found<T> {
    all: Arc<Vec<T>>,
    /// The enabled mods at that time, or `None` before the first scan.
    of: Option<Vec<String>>,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Self { all: Arc::default(), of: None }
    }
}

#[derive(Default)]
pub struct Conflicts {
    files: Found<FileConflict>,
    objects: Found<ObjectConflict>,
    replaced: Found<Replaced>,
    selected: Option<usize>,
    /// Goes up with every diff asked for, so only the last one is shown.
    diff: u32,
    rows: Rc<VecModel<ConflictRow>>,
    lines: Rc<VecModel<DiffRow>>,
}

pub fn wire(app: &App) {
    let c = app.global::<ui::Conflicts>();
    c.on_set_mode(|mode| {
        with(|s, app| {
            app.global::<ui::Conflicts>().set_mode(mode);
            app.global::<ui::Conflicts>().set_scroll(0.0);
            s.tools.conflicts.selected = None;
            // What the other scan found
            s.tools.status[Tool::Conflicts as usize] = None;
            s.refresh_tools(app);
        });
    });
    c.on_scan(|| {
        with(|s, app| s.scan_conflicts(app));
    });
    c.on_refresh(|| {
        with(|s, app| s.refresh_conflicts(app));
    });
    c.on_choose(|i| {
        with(|s, app| s.choose_conflict(app, i as usize));
    });
    c.on_show_diff(|| {
        with(|s, app| s.show_diff(app));
    });
    c.on_open_both(|| {
        with(|s, app| {
            let Some(both) = s.compared(app) else { return };
            for side in [&both.left, &both.right] {
                files::show_file(&side.path);
            }
            s.tool_status(app, Tool::Conflicts, "Opened both files in Explorer.", Tone::Good);
        });
    });
    c.on_make_compatch(|| {
        with(|s, app| s.ask_compatch(app));
    });
}

/// One side of a comparison.
struct Side {
    path: PathBuf,
    name: String,
    /// Only these lines of the file, for an object.
    part: Option<conflicts::Definition>,
}

struct Both {
    title: String,
    left: Side,
    right: Side,
}

enum Comparison {
    Lines(Vec<DiffRow>),
    Note(String),
}

impl Both {
    fn compare(&self, side_by_side: bool) -> Comparison {
        let read = |s: &Side| s.part.as_ref().map_or_else(|| read_lines(&s.path), |d| Some(d.lines()));
        let (Some(a), Some(b)) = (read(&self.left), read(&self.right)) else {
            let size = |s: &Side| std::fs::metadata(&s.path).map_or("missing".to_owned(), |m| format!("{} bytes", m.len()));
            let verdict = match same_contents(&self.left.path, &self.right.path) {
                Some(true) => "These files are not text, and they are identical.",
                Some(false) => "These files are not text, and they differ.",
                None => "At least one of these files can't be read any more. Scan again.",
            };
            return Comparison::Note(format!(
                "{verdict}\n\n{}: {}\n{}: {}", self.left.name, size(&self.left), self.right.name, size(&self.right)
            ));
        };
        let rows = if a == b {
            return Comparison::Note("Both versions have the same text.".to_owned());
        } else if side_by_side {
            diff::side_by_side(&a, &b)
        } else {
            diff::unified(&a, &b)
        };
        Comparison::Lines(rows.into_iter().map(diff_row).collect())
    }
}

fn diff_row(r: diff::Row) -> DiffRow {
    let number = |n: Option<usize>| n.map(|n| n.to_string()).unwrap_or_default().into();
    // Some files put everything on one line, which would take minutes to lay out
    let text = |t: String| {
        let mut shown: String = t.replace('\t', "    ").chars().take(1000).collect();
        if t.len() > 4000 {
            shown.push('…');
        }
        shown.into()
    };
    DiffRow {
        kind: match r.kind {
            Kind::Same => DiffKind::Same,
            Kind::Removed => DiffKind::Removed,
            Kind::Added => DiffKind::Added,
            Kind::Changed => DiffKind::Changed,
            Kind::Note => DiffKind::Note,
        },
        left_number: number(r.left_number),
        left: text(r.left),
        right_number: number(r.right_number),
        right: text(r.right),
    }
}

fn named(order: usize, name: &str) -> String {
    format!("#{order} {name}")
}

/// A result as the list needs it.
struct Item {
    identical: bool,
    severity: Option<Severity>,
    searched: String,
    row: ConflictRow,
}

fn file_item(c: &FileConflict) -> Item {
    let names: Vec<&str> = c.versions.iter().map(|v| v.mod_name.as_str()).collect();
    let (folder, name) = c.rel.rsplit_once('/').unwrap_or(("", &c.rel));
    let (badge, tone) = match c.severity {
        _ if c.identical => ("IDENTICAL", Tone::Plain),
        Severity::High => ("HIGH", Tone::Bad),
        Severity::Medium => ("MEDIUM", Tone::Warn),
        Severity::Low => ("LOW", Tone::Accent),
    };
    let winner = c.winner();
    Item {
        identical: c.identical,
        severity: Some(c.severity),
        searched: format!("{} {}", c.rel, names.join(" ")),
        row: ConflictRow {
            id: 0,
            badge: badge.into(),
            tone,
            title: name.into(),
            side: count(c.versions.len(), "mod").into(),
            detail: format!("{folder}  •  {} wins", named(winner.order, &winner.mod_name)).trim_start_matches([' ', '•']).into(),
        },
    }
}

fn object_item(c: &ObjectConflict) -> Item {
    let places: Vec<String> = c
        .definitions
        .iter()
        .map(|d| format!("{} ({}:{})", named(d.order, &d.mod_name), base_name(&d.rel), d.first))
        .collect();
    let mods: HashSet<&str> = c.definitions.iter().map(|d| d.mod_file.as_str()).collect();
    let files: Vec<&str> = c.definitions.iter().map(|d| d.rel.as_str()).collect();
    Item {
        identical: c.identical,
        severity: None,
        searched: format!("{} {} {} {}", c.key, c.folder, places.join(" "), files.join(" ")),
        row: ConflictRow {
            id: 0,
            badge: if c.identical { "IDENTICAL" } else { "OBJECT" }.into(),
            tone: if c.identical { Tone::Plain } else { Tone::Purple },
            title: c.key.as_str().into(),
            side: count(mods.len(), "mod").into(),
            detail: format!("{}  •  likely {}  •  {}", c.folder, c.definitions[c.likely_winner()].mod_name, places.join(", ")).into(),
        },
    }
}

fn replaced_item(r: &Replaced) -> Item {
    let (badge, tone, note) = if r.identical {
        ("UNCHANGED", Tone::Plain, "Same as the game's")
    } else if r.game_is_newer {
        ("GAME NEWER", Tone::Warn, "The game's changed later, so this may be outdated")
    } else {
        ("REPLACES", Tone::Accent, "Replaces the game's")
    };
    let (folder, name) = r.rel.rsplit_once('/').unwrap_or(("", &r.rel));
    Item {
        identical: r.identical,
        severity: None,
        searched: format!("{} {}", r.rel, r.mod_name),
        row: ConflictRow {
            id: 0,
            badge: badge.into(),
            tone,
            title: name.into(),
            side: "".into(),
            detail: format!("{}  •  {note}  •  {folder}", named(r.order, &r.mod_name)).into(),
        },
    }
}

impl State {
    pub fn fill_conflicts(&self, app: &App) {
        let c = app.global::<ui::Conflicts>();
        c.set_rows(ModelRc::from(self.tools.conflicts.rows.clone()));
        c.set_diff(ModelRc::from(self.tools.conflicts.lines.clone()));
    }

    pub fn reset_conflicts(&mut self, app: &App) {
        let t = &mut self.tools.conflicts;
        (t.files, t.objects, t.replaced, t.selected) = Default::default();
        let c = app.global::<ui::Conflicts>();
        c.set_scanning(false);
        c.set_query("".into());
        c.set_severity(0);
        self.refresh_conflicts(app);
    }

    fn scan_conflicts(&mut self, app: &App) {
        let c = app.global::<ui::Conflicts>();
        if c.get_scanning() {
            return;
        }
        let (of, mods) = (self.editor.playsets.enabled(), self.enabled_mods());
        let checked = count(mods.len(), "enabled mod");
        let playset = self.editor.playsets.active().to_owned();
        let mode = c.get_mode();
        let game_files = conflicts::game_files(&self.config.paths().binary);
        let text = match (mode, &game_files) {
            (ConflictMode::Files, _) => format!("Comparing the files of {checked} in '{playset}'…"),
            (ConflictMode::Objects, _) => format!("Reading the objects of {checked} in '{playset}'…"),
            (ConflictMode::Game, Some(folder)) => format!("Comparing {checked} with the game's files in {}…", folder.display()),
            (ConflictMode::Game, None) => {
                let text = "The game's files were not found. Choose the game program in Settings; it shows where they are.";
                return self.tool_status(app, Tool::Conflicts, text, Tone::Bad);
            }
        };
        self.tool_status(app, Tool::Conflicts, text, Tone::Plain);
        c.set_scanning(true);

        /// What a scan returns, by mode.
        enum Result {
            Files(Vec<FileConflict>),
            Objects(Vec<ObjectConflict>),
            Game(Vec<Replaced>),
        }
        self.tool_work(
            move || match mode {
                ConflictMode::Files => Result::Files(conflicts::scan_files(&mods)),
                ConflictMode::Objects => Result::Objects(conflicts::scan_objects(&mods)),
                ConflictMode::Game => Result::Game(game_files.map_or(Vec::new(), |g| conflicts::scan_replaced(&mods, &g))),
            },
            move |s, app, result| {
                app.global::<ui::Conflicts>().set_scanning(false);
                let t = &mut s.tools.conflicts;
                let text = match result {
                    Err(e) => return s.tool_status(app, Tool::Conflicts, e, Tone::Bad),
                    Ok(Result::Files(all)) => {
                        let same = all.iter().filter(|c| c.identical).count();
                        let real = all.len() - same;
                        t.files = Found { all: Arc::new(all), of: Some(of) };
                        let copies = if same > 0 { format!(", and {same} that are identical") } else { String::new() };
                        format!("Found {}{copies}, across {checked} in '{playset}'.", count(real, "real conflict"))
                    }
                    Ok(Result::Objects(all)) => {
                        let same = all.iter().filter(|c| c.identical).count();
                        let real = all.len() - same;
                        t.objects = Found { all: Arc::new(all), of: Some(of) };
                        let copies = if same > 0 { format!(", and {same} defined identically") } else { String::new() };
                        format!("Found {} that several mods define differently{copies}.", count(real, "object"))
                    }
                    Ok(Result::Game(all)) => {
                        let changed = all.iter().filter(|r| !r.identical).count();
                        let newer = all.iter().filter(|r| !r.identical && r.game_is_newer).count();
                        t.replaced = Found { all: Arc::new(all), of: Some(of) };
                        let old = if newer > 0 { format!(" {newer} may be outdated, as the game's file is newer.") } else { String::new() };
                        format!("{} replace the game's own.{old}", count(changed, "mod file"))
                    }
                };
                if app.global::<ui::Conflicts>().get_mode() == mode {
                    s.tools.conflicts.selected = None;
                }
                s.refresh_conflicts(app);
                s.tool_status(app, Tool::Conflicts, text, Tone::Good);
            },
        );
    }

    pub fn refresh_conflicts(&mut self, app: &App) {
        let c = app.global::<ui::Conflicts>();
        let mode = c.get_mode();
        let t = &self.tools.conflicts;
        let (items, of): (Vec<Item>, _) = match mode {
            ConflictMode::Files => (t.files.all.iter().map(file_item).collect(), &t.files.of),
            ConflictMode::Objects => (t.objects.all.iter().map(object_item).collect(), &t.objects.of),
            ConflictMode::Game => (t.replaced.all.iter().map(replaced_item).collect(), &t.replaced.of),
        };
        c.set_can_patch(mode == ConflictMode::Files && items.iter().any(|i| !i.identical));
        let same = items.iter().filter(|i| i.identical).count();
        c.set_identical_label(
            format!("{} ({same})", if mode == ConflictMode::Game { "Show unchanged" } else { "Show identical" }).into(),
        );

        let show_same = c.get_show_identical();
        let pool: Vec<(usize, Item)> = items.into_iter().enumerate().filter(|(_, i)| show_same || !i.identical).collect();
        let levels = [Severity::High, Severity::Medium, Severity::Low];
        let of_level = |l: Severity| pool.iter().filter(|(_, i)| i.severity == Some(l)).count();
        c.set_severity_labels(strings([
            format!("All ({})", pool.len()),
            format!("High ({})", of_level(levels[0])),
            format!("Medium ({})", of_level(levels[1])),
            format!("Low ({})", of_level(levels[2])),
        ]));

        let level = (mode == ConflictMode::Files).then(|| levels.get((c.get_severity() - 1) as usize)).flatten();
        let query = c.get_query().trim().to_lowercase();
        let total = pool.len();
        let rows: Vec<ConflictRow> = pool
            .into_iter()
            .filter(|(_, i)| level.is_none_or(|l| i.severity == Some(*l)))
            .filter(|(_, i)| query.is_empty() || i.searched.to_lowercase().contains(&query))
            .map(|(id, i)| ConflictRow { id: id as i32, ..i.row })
            .collect();

        let playset = self.editor.playsets.active();
        let outdated = of.as_ref().is_some_and(|of| *of != self.editor.playsets.enabled());
        let text = if of.is_none() {
            match mode {
                ConflictMode::Files => "Not scanned yet. Press Scan Conflicts to find files that several enabled mods overwrite.",
                ConflictMode::Objects => "Not scanned yet. Finds traits, decisions and other objects that several mods define in different files.",
                ConflictMode::Game => "Not compared yet. Lists the mod files that replace the game's own.",
            }
            .to_owned()
        } else {
            let hidden = if same > 0 && !show_same { format!(" ({same} identical hidden)") } else { String::new() };
            let warning = if outdated { "The load order changed since this scan. Scan again to update.\n" } else { "" };
            format!("{warning}Showing {} of {total} in '{playset}'{hidden}", rows.len())
        };
        c.set_summary(text.into());
        c.set_outdated(outdated);

        let kept = self.tools.conflicts.selected.filter(|i| rows.iter().any(|r| r.id as usize == *i));
        let first = rows.first().map(|r| r.id as usize);
        show_rows(&self.tools.conflicts.rows, rows);
        match (kept, first) {
            (Some(_), _) => {}
            (None, Some(first)) => self.choose_conflict(app, first),
            (None, None) => {
                self.tools.conflicts.selected = None;
                self.tools.conflicts.diff += 1;
                self.tools.conflicts.lines.set_vec(Vec::new());
                c.set_selected(-1);
                c.set_others(ModelRc::default());
                c.set_title("Nothing selected".into());
                c.set_note(
                    "Differences between the versions appear here. Red lines are lost from the overridden mod; green lines come from \
                     the one that wins."
                        .into(),
                );
            }
        }
    }

    fn choose_conflict(&mut self, app: &App, i: usize) {
        let t = &mut self.tools.conflicts;
        t.selected = Some(i);
        let c = app.global::<ui::Conflicts>();
        c.set_selected(i as i32);
        let label = |v: &Version| {
            format!("{}{}", named(v.order, &v.mod_name), if v.same_as_winner { "  (same as the winner)" } else { "" })
        };
        // First show the closest one that makes a difference
        let (others, first) = match c.get_mode() {
            ConflictMode::Files => t.files.all.get(i).map(|f| {
                let all = f.overridden();
                (all.iter().map(label).collect::<Vec<_>>(), all.iter().rposition(|v| !v.same_as_winner).unwrap_or(all.len() - 1))
            }),
            ConflictMode::Objects => t.objects.all.get(i).map(|o| {
                let name = |d: &conflicts::Definition| format!("{} ({})", named(d.order, &d.mod_name), base_name(&d.rel));
                (losers(o).map(name).collect(), 0)
            }),
            ConflictMode::Game => None,
        }
        .unwrap_or_default();
        c.set_others(strings::<String>(others));
        c.set_other(first as i32);
        self.show_diff(app);
    }

    /// The two versions chosen to be compared.
    fn compared(&self, app: &App) -> Option<Both> {
        let c = app.global::<ui::Conflicts>();
        let t = &self.tools.conflicts;
        let (i, other) = (t.selected?, c.get_other().max(0) as usize);
        let both = |title: &str, left: Side, right: Side, wins: &str| Both {
            title: format!("{title}  —  {}  vs  {} ({wins})", left.name, right.name),
            left,
            right,
        };
        Some(match c.get_mode() {
            ConflictMode::Files => {
                let f = t.files.all.get(i)?;
                let side = |v: &Version| Side { path: v.path.clone(), name: named(v.order, &v.mod_name), part: None };
                both(&f.rel, side(f.overridden().get(other)?), side(f.winner()), "winner")
            }
            ConflictMode::Objects => {
                let o = t.objects.all.get(i)?;
                let side = |d: &conflicts::Definition| Side {
                    path: d.path.clone(),
                    name: named(d.order, &d.mod_name),
                    part: Some(d.clone()),
                };
                let winner = side(&o.definitions[o.likely_winner()]);
                both(&format!("{} in {}", o.key, o.folder), side(losers(o).nth(other)?), winner, "likely winner")
            }
            ConflictMode::Game => {
                let r = t.replaced.all.get(i)?;
                let game = Side { path: r.game_path.clone(), name: "the game's file".to_owned(), part: None };
                both(&r.rel, game, Side { path: r.path.clone(), name: named(r.order, &r.mod_name), part: None }, "used")
            }
        })
    }

    fn show_diff(&mut self, app: &App) {
        let Some(both) = self.compared(app) else { return };
        let c = app.global::<ui::Conflicts>();
        c.set_title(both.title.as_str().into());
        self.tools.conflicts.diff += 1;
        let (diff, side_by_side) = (self.tools.conflicts.diff, c.get_side_by_side());
        self.tool_work(
            move || both.compare(side_by_side),
            move |s, app, result| {
                if s.tools.conflicts.diff != diff {
                    return;
                }
                let (lines, note) = match result {
                    Ok(Comparison::Lines(lines)) => (lines, String::new()),
                    Ok(Comparison::Note(note)) | Err(note) => (Vec::new(), note),
                };
                let c = app.global::<ui::Conflicts>();
                c.set_diff_scroll(0.0);
                c.set_note(note.into());
                s.tools.conflicts.lines.set_vec(lines);
            },
        );
    }

    // ---------------------------------------------------------------- compatch

    fn ask_compatch(&mut self, app: &App) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let playset = self.editor.playsets.active().to_owned();
        let slug = conflicts::compatch_name(&playset);
        let files = self.tools.conflicts.files.all.iter().filter(|c| !c.identical).count();
        let how = if conflicts::game_files(&self.config.paths().binary).is_some() {
            "Text files that the mods changed in different places are merged, using the game's original. The rest start as copies of \
             the current winner, for you to merge by hand."
        } else {
            "The files start as copies of the current winners, for you to merge by hand. Choose the game program in Settings to have \
             changes in different places merged automatically."
        };
        let exists = mod_dir.join(&slug).exists();
        let (title, start) = if exists {
            let start = format!(
                "mod/{slug} already exists. The clashing files in it are written again, so anything you merged by hand in them is lost."
            );
            ("Make the Compatch Again?", start)
        } else {
            let start = format!(
                "Create mod/{slug} with the {} and add it, enabled, to the bottom of the playset '{playset}'?",
                count(files, "clashing file")
            );
            ("Generate Compatch", start)
        };
        let confirm = if exists { "Write It Again" } else { "Create Compatch" };
        self.ask(app, Pending::Compatch(playset), title, &format!("{start}\n\n{how}"), confirm);
        app.global::<ui::Dialogs>().set_danger(exists);
    }

    pub fn make_compatch(&mut self, app: &App, playset: String) {
        let Some(mod_dir) = self.config.mod_folder() else { return };
        let game = self.config.game().id;
        let game_files = conflicts::game_files(&self.config.paths().binary);
        let found = self.tools.conflicts.files.all.clone();
        self.tool_status(app, Tool::Conflicts, "Creating the compatch…", Tone::Plain);
        let name = playset.clone();
        self.start_job(
            app,
            "Creating a compatch…",
            move || conflicts::make_compatch(&name, &found, &mod_dir, game, game_files.as_deref()),
            move |s, app, result| {
                let made = match result {
                    Ok(made) => made,
                    Err(e) => {
                        s.mods_status(app, &e, true);
                        s.tool_status(app, Tool::Conflicts, e.as_str(), Tone::Bad);
                        return s.message(app, "No Compatch Created", &e, true);
                    }
                };
                let same_place = s.config.game().id == game && s.editor.playsets.active() == playset;
                if same_place {
                    // At the bottom, where it wins
                    s.editor.playsets.remove(&HashSet::from([made.mod_file.clone()]));
                    let _ = s.editor.add(&[made.mod_file.clone()]);
                    s.mark_changed(app);
                    s.flush();
                    s.refresh_playsets(app);
                }
                let files = made.merged.len() + made.by_hand.len();
                let text = format!(
                    "Created '{}' with {}: {} merged, {} to merge by hand.",
                    made.name, count(files, "file"), made.merged.len(), made.by_hand.len()
                );
                s.mods_status(app, &text, false);
                s.tool_status(app, Tool::Conflicts, text.as_str(), Tone::Good);
                let shown = made.by_hand.iter().take(8).map(|f| format!("•  {f}")).collect::<Vec<_>>().join("\n");
                let more = if made.by_hand.len() > 8 { format!("\n…and {} more", made.by_hand.len() - 8) } else { String::new() };
                let by_hand = if shown.is_empty() { String::new() } else { format!("\n\nTo merge by hand:\n{shown}{more}") };
                let place = if same_place {
                    format!("It is at the bottom of the playset '{playset}', and on.")
                } else {
                    format!("It was not added to '{playset}', because another playset is open now.")
                };
                s.message(app, "Compatch Created", &format!("{text}\n\nFolder: mod/{}\n{place}{by_hand}", made.mod_file.trim_end_matches(".mod")), false);
            },
        );
    }
}

/// Every definition but the likely winner.
fn losers(o: &ObjectConflict) -> impl Iterator<Item = &conflicts::Definition> {
    let winner = o.likely_winner();
    o.definitions.iter().enumerate().filter(move |(i, _)| *i != winner).map(|(_, d)| d)
}
