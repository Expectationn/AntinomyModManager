//! The Mod Tools page: what its five tools share.

mod checker;
mod conflicts;
mod creator;
mod logs;
mod texts;

use std::panic::{catch_unwind, AssertUnwindSafe};

use antinomy::scan::ModInfo;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::ui::{self, App, Shell, Tab, Tone, Tool};
use super::{in_background, with, State};

#[derive(Default)]
pub struct Tools {
    /// Goes up when another game is chosen, so results for the previous one are dropped.
    round: u32,
    /// The last message of each tool.
    status: [Option<(String, Tone)>; 5],
    /// The mod that the validator and the localization page work on, by its `.mod` file.
    mod_file: Option<String>,
    conflicts: conflicts::Conflicts,
    creator: creator::Creator,
    checker: checker::Checker,
    logs: logs::Logs,
}

const HINTS: [&str; 5] = [
    "Scan the active playset to find files that more than one enabled mod overwrites.",
    "Fill in a name to preview the new mod, then create it.",
    "Choose a mod and scan it for encoding, brace, descriptor and localization problems.",
    "Shows the game's logs with repeats collapsed. Click a file to open it.",
    "Type key = text lines to add them to a mod's localization file.",
];

pub fn wire(app: &App) {
    let t = app.global::<ui::Tools>();
    t.on_opened(|_| {
        with(|s, app| s.open_tools(app));
    });
    t.on_choose_mod(|| {
        with(|s, app| s.ask_choose_mod(app));
    });
    conflicts::wire(app);
    creator::wire(app);
    checker::wire(app);
    logs::wire(app);
    texts::wire(app);
    with(|s, app| {
        s.fill_conflicts(app);
        s.fill_checker(app);
        s.fill_logs(app);
        s.fill_texts(app);
        s.tools_game_changed(app);
    });
}

fn strings<T: Into<SharedString>>(all: impl IntoIterator<Item = T>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from_iter(all.into_iter().map(Into::into)))
}

/// `1 file`, `2 files`
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl State {
    /// Says how a tool is doing, without disturbing what another one shows.
    fn tool_status(&mut self, app: &App, tool: Tool, text: impl Into<String>, tone: Tone) {
        self.tools.status[tool as usize] = Some((text.into(), tone));
        self.show_tool_status(app);
    }

    fn show_tool_status(&self, app: &App) {
        let t = app.global::<ui::Tools>();
        let tool = t.get_tool() as usize;
        let (text, tone) = self.tools.status[tool].clone().unwrap_or((HINTS[tool].to_owned(), Tone::Plain));
        t.set_status(text.into());
        t.set_status_tone(tone);
    }

    /// Runs `work` in the background, then `then`, unless another game was chosen meanwhile.
    fn tool_work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut State, &App, Result<T, String>) + Send + 'static,
    ) {
        let round = self.tools.round;
        in_background(
            move || catch_unwind(AssertUnwindSafe(work)).map_err(|_| "Something went wrong. The details are in crash.log.".to_owned()),
            move |s, app, result| {
                if s.tools.round == round {
                    then(s, app, result);
                }
            },
        );
    }

    /// The enabled mods of the active playset, in load order, as far as they are on this PC.
    fn enabled_mods(&self) -> Vec<ModInfo> {
        self.editor.playsets.enabled().iter().filter_map(|f| self.library.get(f)).cloned().collect()
    }

    fn tool_mod(&self) -> Option<ModInfo> {
        self.library.get(self.tools.mod_file.as_ref()?).cloned()
    }

    pub fn choose_tool_mod(&mut self, app: &App, file: &str) {
        if self.tools.mod_file.as_deref() != Some(file) {
            self.tools.mod_file = Some(file.to_owned());
            self.forget_report(app);
        }
        self.refresh_tools(app);
    }

    /// Brings the page up to date with the mods and the load order.
    pub fn refresh_tools(&mut self, app: &App) {
        let name = self.tool_mod().map(|m| m.name).unwrap_or_default();
        app.global::<ui::Tools>().set_mod_name(name.into());
        self.refresh_conflicts(app);
        self.refresh_creator(app);
        self.refresh_texts(app);
        self.show_tool_status(app);
    }

    /// After the page or one of its tools was opened.
    pub fn open_tools(&mut self, app: &App) {
        self.refresh_tools(app);
        if app.global::<ui::Tools>().get_tool() == Tool::Logs {
            self.read_log(app, true);
        }
    }

    pub fn show_logs(&mut self, app: &App) {
        app.global::<Shell>().set_tab(Tab::Tools);
        app.global::<ui::Tools>().set_tool(Tool::Logs);
        self.open_tools(app);
    }

    pub fn tools_game_changed(&mut self, app: &App) {
        self.tools.round += 1;
        self.tools.status = Default::default();
        self.tools.mod_file = None;
        self.reset_conflicts(app);
        self.reset_creator(app);
        self.forget_report(app);
        self.reset_logs(app);
        self.forget_texts(app);
        if app.global::<Shell>().get_tab() == Tab::Tools {
            self.open_tools(app);
        }
    }
}
