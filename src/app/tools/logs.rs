//! The log viewer.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use antinomy::conflicts::Owners;
use antinomy::gamelog::{self, Entry, Level, FILES};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use super::{count, strings};
use crate::app::dialogs::Pending;
use crate::app::ui::{self, App, LogRow, Shell, Tab, Tone, Tool};
use crate::app::{files, show_rows, with, State};

/// An entry with what the filters need.
struct Line {
    entry: Entry,
    /// Its name in the list of seen entries.
    id: String,
    searched: String,
    /// The mod whose file it mentions.
    owner: Option<String>,
}

#[derive(Default)]
pub struct Logs {
    lines: Vec<Line>,
    seen: Option<HashSet<String>>,
    /// The mods in the filter, after "All mods". `None` is the game itself.
    owners: Vec<Option<String>>,
    /// When the file last changed, and its size.
    stamp: Option<(SystemTime, u64)>,
    /// Goes up with every read, so only the last one is shown.
    read: u32,
    reading: bool,
    timer: Timer,
    /// Remembers which mod has which file, for as long as the load order stays.
    known: Option<(Vec<String>, Owners)>,
    rows: Rc<VecModel<LogRow>>,
}

const EVERY: Duration = Duration::from_secs(2);

pub fn wire(app: &App) {
    let l = app.global::<ui::Logs>();
    l.on_reload(|| {
        with(|s, app| {
            app.global::<ui::Logs>().set_scroll(0.0);
            s.read_log(app, true);
        });
    });
    l.on_refresh(|| {
        with(|s, app| s.refresh_log(app));
    });
    l.on_set_live(|on| {
        with(|s, app| {
            app.global::<ui::Logs>().set_live(on);
            if !on {
                s.tools.logs.timer.stop();
                return s.tool_status(app, Tool::Logs, "The log is no longer updated by itself.", Tone::Plain);
            }
            s.tools.logs.timer.start(TimerMode::Repeated, EVERY, || {
                with(|s, app| {
                    let shown = app.global::<Shell>().get_tab() == Tab::Tools && app.global::<ui::Tools>().get_tool() == Tool::Logs;
                    if shown {
                        s.read_log(app, false);
                    }
                });
            });
            s.read_log(app, true);
            s.tool_status(app, Tool::Logs, "Looking for new entries every 2 seconds.", Tone::Good);
        });
    });
    l.on_open_folder(|| {
        with(|s, app| {
            let folder = s.config.logs_folder();
            if folder.is_dir() {
                files::open_folder(&folder);
            } else {
                s.tool_status(app, Tool::Logs, "The game has not written any logs yet.", Tone::Bad);
            }
        });
    });
    l.on_mark_seen(|| {
        with(|s, app| s.mark_log_seen(app));
    });
    l.on_clear(|| {
        with(|s, app| {
            if !s.log_file(app).is_file() {
                return s.tool_status(app, Tool::Logs, "There is no log to clear.", Tone::Plain);
            }
            let name = FILES[app.global::<ui::Logs>().get_file() as usize];
            let message = format!("Erase everything in {name}? This can't be undone. The game writes a new log the next time it runs.");
            s.ask(app, Pending::ClearLog, "Clear Log", &message, "Clear Log");
        });
    });
    l.on_open_ref(|line, i| {
        with(|s, app| s.open_log_ref(app, line as usize, i as usize));
    });
}

impl State {
    pub fn fill_logs(&self, app: &App) {
        let l = app.global::<ui::Logs>();
        l.set_files(strings(FILES));
        l.set_rows(ModelRc::from(self.tools.logs.rows.clone()));
    }

    pub fn reset_logs(&mut self, app: &App) {
        let t = &mut self.tools.logs;
        t.lines.clear();
        t.owners.clear();
        t.read += 1;
        (t.seen, t.stamp, t.known, t.reading) = (None, None, None, false);
        let l = app.global::<ui::Logs>();
        l.set_scroll(0.0);
        l.set_mods(strings(["All mods"]));
        l.set_of_mod(0);
        l.set_about("".into());
        self.refresh_log(app);
    }

    fn log_file(&self, app: &App) -> PathBuf {
        self.config.logs_folder().join(FILES[app.global::<ui::Logs>().get_file() as usize])
    }

    /// Reads the log in the background. Unless `always`, only if it changed since.
    pub fn read_log(&mut self, app: &App, always: bool) {
        let file = self.log_file(app);
        let stamp = fs::metadata(&file).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let t = &mut self.tools.logs;
        if !always && (t.reading || stamp == t.stamp) {
            return;
        }
        t.stamp = stamp;
        t.read += 1;
        t.reading = true;
        let read = t.read;
        let enabled = self.editor.playsets.enabled();
        let known = self.tools.logs.known.take().filter(|(of, _)| *of == enabled);
        let mut owners = known.map_or_else(|| Owners::new(self.enabled_mods()), |(_, owners)| owners);
        let (app_data, game) = (self.app_data.clone(), self.config.game().id);
        let name = FILES[app.global::<ui::Logs>().get_file() as usize];
        let shown = file.clone();
        self.tool_work(
            move || {
                let lines = gamelog::read(&file).map(|all| {
                    let line = |entry: Entry| Line {
                        id: gamelog::id(&entry.message),
                        searched: entry.message.replace('\\', "/").to_lowercase(),
                        owner: entry.refs.iter().find_map(|r| owners.find(&r.file).map(|(m, _)| m.name.clone())),
                        entry,
                    };
                    all.into_iter().map(line).collect::<Vec<_>>()
                });
                (lines, gamelog::seen(&app_data, game, name), owners)
            },
            move |s, app, result| {
                if s.tools.logs.read != read {
                    return;
                }
                s.tools.logs.reading = false;
                let (lines, seen, owners) = match result {
                    Ok(r) => r,
                    Err(e) => return s.tool_status(app, Tool::Logs, e, Tone::Bad),
                };
                s.tools.logs.known = Some((enabled, owners));
                s.tools.logs.seen = seen;
                let about = match lines {
                    Ok(lines) => {
                        let total: usize = lines.iter().map(|l| l.entry.count).sum();
                        s.tools.logs.lines = lines;
                        let different = count(s.tools.logs.lines.len(), "different entry").replace("entrys", "entries");
                        format!("{}  •  {different} from {}", shown.display(), count(total, "line"))
                    }
                    Err(e) => {
                        s.tools.logs.lines.clear();
                        if e.kind() == ErrorKind::NotFound {
                            format!("{} does not exist yet", shown.display())
                        } else {
                            format!("{} could not be read: {e}", shown.display())
                        }
                    }
                };
                app.global::<ui::Logs>().set_about(about.into());
                s.list_log_owners(app);
                s.refresh_log(app);
            },
        );
    }

    /// Fills the mod filter, the mods with the most entries first, and keeps what was chosen.
    fn list_log_owners(&mut self, app: &App) {
        let l = app.global::<ui::Logs>();
        let t = &mut self.tools.logs;
        let before = t.owners.get((l.get_of_mod() - 1) as usize).cloned();
        let mut counts: HashMap<Option<String>, usize> = HashMap::new();
        for line in &t.lines {
            *counts.entry(line.owner.clone()).or_default() += line.entry.count;
        }
        let total: usize = counts.values().sum();
        let mut all: Vec<(Option<String>, usize)> = counts.into_iter().collect();
        all.sort_by(|(a, m), (b, n)| (a.is_none(), n, a).cmp(&(b.is_none(), m, b)));
        let label = |(owner, n): &(Option<String>, usize)| format!("{} ({n})", owner.as_deref().unwrap_or("Game files or unknown"));
        l.set_mods(strings(std::iter::once(format!("All mods ({total})")).chain(all.iter().map(label))));
        t.owners = all.into_iter().map(|(owner, _)| owner).collect();
        let still = before.and_then(|b| t.owners.iter().position(|o| *o == b));
        l.set_of_mod(still.map_or(0, |i| i as i32 + 1));
    }

    fn refresh_log(&mut self, app: &App) {
        let l = app.global::<ui::Logs>();
        let t = &self.tools.logs;
        let level = [None, Some(Level::Error), Some(Level::Warning)][l.get_level().clamp(0, 2) as usize];
        let owner = t.owners.get((l.get_of_mod() - 1) as usize);
        let query = l.get_query().trim().replace('\\', "/").to_lowercase();
        let only_new = l.get_only_new() && t.seen.is_some();
        let is_new = |line: &Line| t.seen.as_ref().is_some_and(|seen| !seen.contains(&line.id));
        let mut shown: Vec<(usize, &Line)> = t
            .lines
            .iter()
            .enumerate()
            .filter(|(_, x)| level.is_none_or(|level| x.entry.level == level))
            .filter(|(_, x)| owner.is_none_or(|owner| x.owner == *owner))
            .filter(|(_, x)| !only_new || is_new(x))
            .filter(|(_, x)| query.is_empty() || x.searched.contains(&query))
            .collect();
        if l.get_by_count() {
            shown.sort_by_key(|(_, x)| std::cmp::Reverse(x.entry.count));
        }
        l.set_empty_text(if t.reading {
            "Reading the log…"
        } else if !t.lines.is_empty() {
            "No entries match your filter."
        } else if t.stamp.is_some() {
            "This log is empty."
        } else {
            "The game has not written this log yet. Start it with Debug Mode on to get detailed logs."
        }.into());
        let rows = shown
            .into_iter()
            .map(|(i, x)| {
                let e = &x.entry;
                LogRow {
                    id: i as i32,
                    message: e.message.replace('\t', "    ").into(),
                    count: e.count as i32,
                    place: if e.first == e.last { format!("line {}", e.first) } else { format!("lines {}–{}", e.first, e.last) }.into(),
                    tone: match e.level {
                        Level::Error => Tone::Bad,
                        Level::Warning => Tone::Warn,
                        Level::Info => Tone::Plain,
                    },
                    fresh: is_new(x),
                    refs: strings(e.refs.iter().map(|r| r.line.as_ref().map_or(r.file.clone(), |line| format!("{}:{line}", r.file)))),
                }
            })
            .collect();
        show_log_rows(&self.tools.logs.rows, rows);
    }

    fn mark_log_seen(&mut self, app: &App) {
        let name = FILES[app.global::<ui::Logs>().get_file() as usize];
        let t = &mut self.tools.logs;
        let ids = t.lines.iter().map(|l| l.id.clone());
        let result = gamelog::mark_seen(&self.app_data, self.config.game().id, name, ids.clone());
        match result {
            Ok(()) => {
                t.seen = Some(ids.collect());
                let text = format!("Marked {} as seen. Later ones are marked NEW.", t.lines.len());
                self.refresh_log(app);
                self.tool_status(app, Tool::Logs, text, Tone::Good);
            }
            Err(e) => self.tool_status(app, Tool::Logs, format!("The seen entries could not be saved: {e}"), Tone::Bad),
        }
    }

    pub fn clear_log(&mut self, app: &App) {
        let file = self.log_file(app);
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match fs::write(&file, "") {
            Ok(()) => self.tool_status(app, Tool::Logs, format!("Cleared {name}."), Tone::Good),
            Err(e) => self.tool_status(app, Tool::Logs, format!("{name} could not be cleared: {e}"), Tone::Bad),
        }
        self.read_log(app, true);
    }

    fn open_log_ref(&mut self, app: &App, line: usize, i: usize) {
        let Some(r) = self.tools.logs.lines.get(line).and_then(|l| l.entry.refs.get(i)).cloned() else { return };
        let mut owners = Owners::new(self.enabled_mods());
        let Some((m, file)) = owners.find(&r.file) else {
            let text = format!("{} is not in any enabled mod of this playset, so it is probably one of the game's own.", r.file);
            return self.tool_status(app, Tool::Logs, text, Tone::Warn);
        };
        let at = r.line.map(|l| format!(" (line {l})")).unwrap_or_default();
        let (text, tone) = if files::open_file(&file) {
            (format!("Opened {}{at} from '{}'.", r.file, m.name), Tone::Good)
        } else {
            (format!("{} could not be opened.", file.display()), Tone::Bad)
        };
        self.tool_status(app, Tool::Logs, text, tone);
    }
}

/// `show_rows`, but rows with the same text count as equal: their lists of files are never the same object.
fn show_log_rows(model: &VecModel<LogRow>, mut rows: Vec<LogRow>) {
    use slint::Model;
    for (i, row) in rows.iter_mut().enumerate().take(model.row_count()) {
        if let Some(old) = model.row_data(i).filter(|old| old.message == row.message) {
            row.refs = old.refs;
        }
    }
    show_rows(model, rows);
}
