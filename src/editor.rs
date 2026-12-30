//! The Playsets screen without its window: what is shown, what is selected, and undoable edits.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use crate::order;
use crate::playsets::{filename, is_enabled, Entry, Playsets};
use crate::scan::{Library, ModInfo};

const UNDO_LIMIT: usize = 100;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Enabled,
    Disabled,
}

struct Step {
    label: String,
    before: Vec<Entry>,
    after: Vec<Entry>,
}

#[derive(Default)]
struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
}

/// One row of the list.
pub struct Row<'a> {
    /// Position in the whole load order, from 1.
    pub number: usize,
    pub file: &'a str,
    pub enabled: bool,
    pub info: Option<&'a ModInfo>,
    pub selected: bool,
}

/// What an action did, for the status line. `None` means nothing happened.
pub type Outcome = Option<Result<String, String>>;

pub struct Editor {
    pub playsets: Playsets,
    pub game: &'static str,
    pub filter: Filter,
    /// Lower case search text.
    pub query: String,
    selected: HashSet<String>,
    /// Where Shift+click and Shift+arrow ranges start.
    anchor: Option<String>,
    /// The row the arrow keys move from.
    cursor: Option<String>,
    histories: HashMap<(&'static str, String), History>,
}

impl Editor {
    pub fn new(playsets: Playsets, game: &'static str) -> Self {
        Self {
            playsets,
            game,
            filter: Filter::All,
            query: String::new(),
            selected: HashSet::new(),
            anchor: None,
            cursor: None,
            histories: HashMap::new(),
        }
    }

    // ---------------------------------------------------------------- what is shown

    fn order(&self) -> Vec<String> {
        self.playsets.mods().iter().map(|m| filename(m).to_owned()).collect()
    }

    /// The rows matching the search and filter, in load order.
    pub fn rows<'a>(&'a self, library: &'a Library) -> Vec<Row<'a>> {
        let shown = |enabled: bool, file: &str, info: Option<&ModInfo>| {
            let by_state = match self.filter {
                Filter::All => true,
                Filter::Enabled => enabled,
                Filter::Disabled => !enabled,
            };
            let has = |text: &str| text.to_lowercase().contains(&self.query);
            by_state && (self.query.is_empty() || has(file) || info.is_some_and(|i| has(&i.name) || has(&i.version)))
        };
        self.playsets
            .mods()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let file = filename(m);
                Row { number: i + 1, file, enabled: is_enabled(m), info: library.get(file), selected: self.selected.contains(file) }
            })
            .filter(|r| shown(r.enabled, r.file, r.info))
            .collect()
    }

    fn visible(&self, library: &Library) -> Vec<String> {
        self.rows(library).iter().map(|r| r.file.to_owned()).collect()
    }

    /// Enabled and total number of mods.
    pub fn counts(&self) -> (usize, usize) {
        (self.playsets.mods().iter().filter(|m| is_enabled(m)).count(), self.playsets.mods().len())
    }

    // ---------------------------------------------------------------- selection

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    /// The selected mods in load order.
    pub fn selection(&self) -> Vec<String> {
        self.order().into_iter().filter(|f| self.selected.contains(f)).collect()
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    /// Drops hidden rows from the selection, which only ever covers what is shown.
    pub fn keep_visible_selected(&mut self, library: &Library) {
        let shown: HashSet<String> = self.visible(library).into_iter().collect();
        self.selected.retain(|f| shown.contains(f));
        self.anchor = self.anchor.take().filter(|f| shown.contains(f));
        self.cursor = self.cursor.take().filter(|f| shown.contains(f));
    }

    pub fn select_all(&mut self, library: &Library) {
        let visible = self.visible(library);
        self.anchor = visible.first().cloned();
        self.cursor = visible.last().cloned();
        self.selected = visible.into_iter().collect();
    }

    fn select_only(&mut self, file: &str) {
        self.selected = HashSet::from([file.to_owned()]);
        self.anchor = Some(file.to_owned());
        self.cursor = Some(file.to_owned());
    }

    pub fn click(&mut self, file: &str, ctrl: bool, shift: bool, library: &Library) {
        let visible = self.visible(library);
        let place = |f: &str| visible.iter().position(|v| v == f);
        let range = self.anchor.as_deref().and_then(place).zip(place(file)).filter(|_| shift);
        if let Some((a, b)) = range {
            if !ctrl {
                self.selected.clear();
            }
            self.selected.extend(visible[between(a, b)].iter().cloned());
        } else if ctrl {
            if !self.selected.remove(file) {
                self.selected.insert(file.to_owned());
            }
            self.anchor = Some(file.to_owned());
        } else {
            self.select_only(file);
        }
        self.cursor = Some(file.to_owned());
    }

    /// Dragging a selected row carries the whole selection; any other row is dragged alone.
    pub fn start_drag(&mut self, file: &str) {
        if !self.selected.contains(file) {
            self.select_only(file);
        }
    }

    /// Arrow keys. Returns the row to bring into view.
    pub fn move_cursor(&mut self, down: bool, extend: bool, library: &Library) -> Option<usize> {
        let visible = self.visible(library);
        let last = visible.len().checked_sub(1)?;
        let place = |f: &Option<String>| f.as_ref().and_then(|f| visible.iter().position(|v| v == f));
        let to = match place(&self.cursor) {
            Some(i) if down => (i + 1).min(last),
            Some(i) => i.saturating_sub(1),
            None if down => 0,
            None => last,
        };
        match place(&self.anchor).filter(|_| extend) {
            Some(anchor) => {
                self.selected = visible[between(anchor, to)].iter().cloned().collect();
                self.cursor = Some(visible[to].clone());
            }
            None => self.select_only(&visible[to]),
        }
        Some(to)
    }

    // ---------------------------------------------------------------- undoable edits

    fn history(&self) -> Option<&History> {
        self.histories.get(&(self.game, self.playsets.active().to_owned()))
    }

    fn history_mut(&mut self) -> &mut History {
        self.histories.entry((self.game, self.playsets.active().to_owned())).or_default()
    }

    /// Runs one change as a single undo step. False if it changed nothing.
    fn edit(&mut self, label: String, change: impl FnOnce(&mut Playsets)) -> bool {
        let before = self.playsets.mods().to_vec();
        change(&mut self.playsets);
        let after = self.playsets.mods().to_vec();
        if before == after {
            return false;
        }
        let history = self.history_mut();
        history.undo.push(Step { label, before, after });
        if history.undo.len() > UNDO_LIMIT {
            history.undo.remove(0);
        }
        history.redo.clear();
        true
    }

    /// Labels of the steps that Undo and Redo would take.
    pub fn next_steps(&self) -> (Option<&str>, Option<&str>) {
        let Some(h) = self.history() else { return (None, None) };
        (h.undo.last().map(|s| s.label.as_str()), h.redo.last().map(|s| s.label.as_str()))
    }

    /// Takes one step back or forward. A step only applies while the load order still looks as it
    /// did right after (or before) it; otherwise replaying it could lose a change made elsewhere.
    pub fn step(&mut self, undo: bool) -> Outcome {
        let current = self.playsets.mods().to_vec();
        let history = self.history_mut();
        let (from, to) = if undo { (&mut history.undo, &mut history.redo) } else { (&mut history.redo, &mut history.undo) };
        let Some(step) = from.pop() else {
            return Some(Ok(if undo { "Nothing to undo." } else { "Nothing to redo." }.to_owned()));
        };
        let (expected, wanted) = if undo { (&step.after, &step.before) } else { (&step.before, &step.after) };
        if current != *expected {
            *history = History::default();
            return Some(Err("Undo history cleared: the load order was changed elsewhere.".to_owned()));
        }
        let (mods, text) = (wanted.clone(), format!("{}: {}.", if undo { "Undid" } else { "Redid" }, step.label));
        to.push(step);
        self.playsets.set_mods(mods);
        Some(Ok(text))
    }

    fn name<'a>(&self, file: &'a str, library: &'a Library) -> &'a str {
        library.get(file).map_or(file, |i| &i.name)
    }

    fn apply_order(playsets: &mut Playsets, order: &[String]) {
        let by_file: HashMap<&str, &Entry> = playsets.mods().iter().map(|m| (filename(m), m)).collect();
        let mods = order.iter().map(|f| by_file[f.as_str()].clone()).collect();
        playsets.set_mods(mods);
    }

    pub fn enable_all(&mut self, on: bool) -> bool {
        let label = if on { "Enable all mods" } else { "Disable all mods" };
        self.edit(label.to_owned(), |p| p.set_enabled(on, |_| true))
    }

    pub fn enable_selected(&mut self, on: bool) -> bool {
        let selected = self.selected.clone();
        let label = format!("{} {} mod(s)", if on { "Enable" } else { "Disable" }, selected.len());
        self.edit(label, |p| p.set_enabled(on, |f| selected.contains(f)))
    }

    /// Space: enables the selection, or disables it if all of it is already enabled.
    pub fn toggle_selected(&mut self) -> bool {
        let all_on = self.playsets.mods().iter().filter(|m| self.selected.contains(filename(m))).all(is_enabled);
        self.enable_selected(!all_on)
    }

    /// A row's checkbox. Inside a selection of several rows it applies to all of them.
    pub fn enable(&mut self, file: &str, on: bool, library: &Library) -> bool {
        if self.selected.len() > 1 && self.selected.contains(file) {
            return self.enable_selected(on);
        }
        let label = format!("{} '{}'", if on { "Enable" } else { "Disable" }, self.name(file, library));
        self.edit(label, |p| p.set_enabled(on, |f| f == file))
    }

    /// Adds mods, enabled, at the end of the load order.
    pub fn add(&mut self, files: &[String]) -> Outcome {
        let mut added = 0;
        self.edit(format!("Add {} mod(s)", files.len()), |p| added = p.add(files));
        Some(Ok(format!("Added {added} mod{} to playset '{}'.", if added == 1 { "" } else { "s" }, self.playsets.active())))
    }

    pub fn remove(&mut self, files: &[String], library: &Library) -> Outcome {
        let what = match files {
            [one] => format!("'{}'", self.name(one, library)),
            many => format!("{} mods", many.len()),
        };
        let set: HashSet<String> = files.iter().cloned().collect();
        self.edit(format!("Remove {what}"), |p| p.remove(&set)).then(|| {
            Ok(format!("Removed {what} from playset '{}' (files stay on disk). Ctrl+Z to undo.", self.playsets.active()))
        })
    }

    // ---------------------------------------------------------------- moving

    /// "Move 'Name'" or "Move 3 mods"
    pub fn move_label(&self, files: &[String], library: &Library) -> String {
        match files {
            [one] => format!("Move '{}'", self.name(one, library)),
            many => format!("Move {} mods", many.len()),
        }
    }

    fn reorder(&mut self, files: &[String], new: Option<Vec<String>>, how: &str, library: &Library) -> Outcome {
        let new = new?;
        let label = self.move_label(files, library) + how;
        if !self.edit(label, |p| Self::apply_order(p, &new)) {
            return None;
        }
        let first = new.iter().position(|f| *f == files[0])? + 1;
        Some(Ok(match files {
            [one] => format!("Moved '{}' to position #{first}.", self.name(one, library)),
            many => format!("Moved {} mods to positions #{first}-#{}.", many.len(), first + many.len() - 1),
        }))
    }

    /// Whether dropping the selection at this slot would change anything.
    pub fn can_drop(&self, slot: usize, library: &Library) -> bool {
        let order = self.order();
        order::move_to_slot(&order, &self.visible(library), &self.selected, slot).is_some_and(|new| new != order)
    }

    /// Drops the selection between two shown rows; slot 0 is above the first one.
    pub fn drop_at(&mut self, slot: usize, library: &Library) -> Outcome {
        let new = order::move_to_slot(&self.order(), &self.visible(library), &self.selected, slot);
        self.reorder(&self.selection(), new, "", library)
    }

    /// Alt+Up/Down: moves the selection past the next shown row, gathering it into one block.
    /// Also returns the row to bring into view.
    pub fn nudge(&mut self, up: bool, library: &Library) -> (Outcome, Option<usize>) {
        let visible = self.visible(library);
        let files = self.selection();
        let new = order::nudge_slot(&visible, &self.selected, up)
            .and_then(|slot| order::move_to_slot(&self.order(), &visible, &self.selected, slot));
        let outcome = self.reorder(&files, new, if up { " up" } else { " down" }, library);
        let edge = if up { files.first() } else { files.last() };
        let reveal = edge.and_then(|f| self.visible(library).iter().position(|v| v == f));
        (outcome, reveal)
    }

    /// Moves the selection to the top or bottom of the whole load order.
    pub fn selection_to_edge(&mut self, top: bool, library: &Library) -> Outcome {
        self.to_edge(&self.selection(), top, library)
    }

    pub fn to_edge(&mut self, files: &[String], top: bool, library: &Library) -> Outcome {
        if files.is_empty() {
            return None;
        }
        let new = order::move_to_edge(&self.order(), &files.iter().cloned().collect(), top);
        self.reorder(files, Some(new), if top { " to top" } else { " to bottom" }, library)
    }

    /// A row's up and down buttons: one position in the whole load order.
    pub fn move_one(&mut self, file: &str, up: bool, library: &Library) -> Outcome {
        let mut new = self.order();
        let at = new.iter().position(|f| f == file)?;
        let to = if up { at.checked_sub(1)? } else { at + 1 };
        if to >= new.len() {
            return None;
        }
        new.swap(at, to);
        self.reorder(&[file.to_owned()], Some(new), if up { " up" } else { " down" }, library)
    }
}

fn between(a: usize, b: usize) -> RangeInclusive<usize> {
    a.min(b)..=a.max(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(mods: &str) -> Editor {
        let dir = std::env::temp_dir().join("antinomy_editor_never_written");
        let mut e = Editor::new(Playsets::load(&dir, "ck3", None), "ck3");
        let files: Vec<String> = mods.chars().map(|c| format!("{c}.mod")).collect();
        e.playsets.add(&files);
        e
    }

    fn order(e: &Editor) -> String {
        e.order().iter().map(|f| &f[..1]).collect()
    }

    fn selected(e: &Editor) -> String {
        e.selection().iter().map(|f| &f[..1]).collect()
    }

    #[test]
    fn clicks_and_arrow_keys_select_like_a_file_list() {
        let (mut e, lib) = (editor("abcdef"), Library::default());
        e.click("b.mod", false, false, &lib);
        e.click("d.mod", false, true, &lib);
        assert_eq!(selected(&e), "bcd");
        e.click("f.mod", true, false, &lib);
        e.click("c.mod", true, false, &lib);
        assert_eq!(selected(&e), "bdf");
        e.click("a.mod", true, true, &lib);
        assert_eq!(selected(&e), "abcdf", "Ctrl+Shift adds the range from the last clicked row");
        e.click("e.mod", false, false, &lib);
        assert_eq!(e.move_cursor(true, true, &lib), Some(5));
        assert_eq!(e.move_cursor(true, true, &lib), Some(5));
        assert_eq!(selected(&e), "ef");
        assert_eq!(e.move_cursor(false, false, &lib), Some(4));
        assert_eq!(selected(&e), "e");
        e.select_all(&lib);
        e.query = "a.".into();
        e.keep_visible_selected(&lib);
        assert_eq!(selected(&e), "a", "hidden rows can't stay selected");
    }

    #[test]
    fn moves_keep_the_block_together_and_can_be_undone() {
        let (mut e, lib) = (editor("abcdef"), Library::default());
        e.click("b.mod", false, false, &lib);
        e.click("e.mod", true, false, &lib);
        assert_eq!(e.drop_at(6, &lib), Some(Ok("Moved 2 mods to positions #5-#6.".into())));
        assert_eq!(order(&e), "acdfbe");
        assert!(!e.can_drop(4, &lib) && !e.can_drop(6, &lib) && e.can_drop(3, &lib));
        assert_eq!(e.nudge(true, &lib).1, Some(3));
        assert_eq!(order(&e), "acdbef");
        e.selection_to_edge(true, &lib);
        assert_eq!(order(&e), "beacdf");
        assert_eq!(e.nudge(true, &lib), (None, Some(0)), "already at the top");
        assert_eq!(e.move_one("d.mod", true, &lib), Some(Ok("Moved 'd.mod' to position #4.".into())));
        assert_eq!(order(&e), "beadcf");
        assert_eq!(e.next_steps(), (Some("Move 'd.mod' up"), None));
        for _ in 0..4 {
            e.step(true);
        }
        assert_eq!(order(&e), "abcdef");
        assert_eq!(e.step(true), Some(Ok("Nothing to undo.".into())));
        assert_eq!(e.step(false), Some(Ok("Redid: Move 2 mods.".into())));
        assert_eq!(order(&e), "acdfbe");
    }

    #[test]
    fn drops_in_a_filtered_list_land_next_to_the_shown_neighbour() {
        let (mut e, lib) = (editor("abcdef"), Library::default());
        e.enable("a.mod", false, &lib);
        e.enable("c.mod", false, &lib);
        e.enable("e.mod", false, &lib);
        e.filter = Filter::Disabled;
        e.click("e.mod", false, false, &lib);
        e.drop_at(1, &lib);
        assert_eq!(order(&e), "abecdf");
        e.drop_at(3, &lib);
        assert_eq!(order(&e), "abcedf", "after the last shown row means directly below it");
    }

    #[test]
    fn edits_apply_to_the_selection_and_undo_refuses_after_outside_changes() {
        let (mut e, lib) = (editor("abc"), Library::default());
        e.click("a.mod", false, false, &lib);
        e.click("b.mod", true, false, &lib);
        assert!(e.enable("a.mod", false, &lib));
        assert_eq!(e.counts(), (1, 3), "ticking inside a selection changes all of it");
        assert!(e.toggle_selected() && !e.enable_all(true));
        e.remove(&["a.mod".into(), "b.mod".into()], &lib);
        assert_eq!(order(&e), "c");
        e.playsets.add(&["z.mod".into()]);
        assert!(e.step(true).unwrap().is_err());
        assert_eq!((order(&e).as_str(), e.next_steps()), ("cz", (None, None)));
        for i in 0..150 {
            e.enable("c.mod", i % 2 == 1, &lib);
        }
        assert_eq!(e.history().unwrap().undo.len(), UNDO_LIMIT);
    }
}
