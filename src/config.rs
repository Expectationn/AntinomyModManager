//! `config.json`: the settings.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::games::{self, Game, GAMES};
use crate::paths::join;
use crate::pyjson::{self, dumps, text_or_empty, truthy, Layout};

/// Settings of one game, as shown on the Settings screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GamePaths {
    pub data: String,
    pub binary: String,
    pub workshop: String,
    pub app_id: String,
    pub launch_args: String,
    /// Only CK3 has one.
    pub category_url: String,
}

pub struct Config {
    file: PathBuf,
    data: Map<String, Value>,
    /// Set when a file could not be read or written, for the window to show.
    pub problem: Option<String>,
}

/// Reads a JSON file that is about to be rewritten. An unreadable one is copied aside first, so
/// starting over never destroys it.
pub fn read_or_set_aside(file: &Path) -> (Option<Map<String, Value>>, Option<String>) {
    match pyjson::read_object(file) {
        Ok(found) => (found, None),
        Err(e) => {
            let kept = pyjson::with_suffix(file, ".unreadable");
            let _ = fs::copy(file, &kept);
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            (None, Some(format!("{name} could not be read ({e}). A copy was kept as {}.", kept.display())))
        }
    }
}

impl Config {
    /// Loads the settings, fills in whatever is missing, and saves the result if that changed it.
    pub fn load(app_data: &Path) -> Self {
        let file = app_data.join("config.json");
        let (found, problem) = read_or_set_aside(&file);
        let before = found.clone();
        let mut cfg = Self { file, data: found.unwrap_or_default(), problem };
        cfg.fill_in();
        if before.as_ref() != Some(&cfg.data) {
            cfg.save();
        }
        cfg
    }

    fn fill_in(&mut self) {
        let data = &mut self.data;
        if !data.get("active_game").and_then(Value::as_str).is_some_and(games::is_game) {
            data.insert("active_game".into(), json!(GAMES[0].id));
        }
        for (key, default) in [("enable_loverslab", json!(false)), ("appearance_mode", json!("dark")), ("steam_username", json!(""))] {
            data.entry(key).or_insert(default);
        }
        let visible = known_games(data.get("visible_games"));
        data.insert("visible_games".into(), if visible.is_empty() { json!(GAMES.each_ref().map(|g| g.id)) } else { json!(visible) });
        if !data.get("games").is_some_and(Value::is_object) {
            data.insert("games".into(), json!({}));
        }

        // Settings from before the app supported more than one game
        let legacy = [("ck3_data_path", "data_path"), ("ck3_binary_path", "binary_path"), ("steam_workshop_path", "steam_workshop_path")]
            .map(|(old, new)| (new, data.shift_remove(old).unwrap_or(Value::Null)));
        for (key, value) in legacy {
            let ck3 = self.game_mut("ck3");
            if truthy(&value) && !truthy(ck3.get(key).unwrap_or(&Value::Null)) {
                ck3.insert(key.into(), value);
            }
        }

        for g in &GAMES {
            let cfg = self.game_mut(g.id);
            let missing = |cfg: &Map<String, Value>, key: &str| !truthy(cfg.get(key).unwrap_or(&Value::Null));
            if missing(cfg, "data_path") {
                cfg.insert("data_path".into(), json!(games::detect_data_folder(g)));
            }
            if missing(cfg, "binary_path") {
                cfg.insert("binary_path".into(), json!(games::detect_binary(g)));
            }
            if missing(cfg, "steam_app_id") {
                cfg.insert("steam_app_id".into(), json!(g.steam_app_id));
            }
            cfg.entry("debug_mode").or_insert(json!(false));
            cfg.entry("launch_args").or_insert(json!(""));
            let workshop = cfg.get("steam_workshop_path").and_then(Value::as_str).unwrap_or("").to_owned();
            if !Path::new(&workshop).is_dir() {
                let binary = cfg.get("binary_path").and_then(Value::as_str).unwrap_or("");
                let found = games::detect_workshop(g, binary);
                // Steam may have moved it, but a folder on a drive that isn't connected now will be back
                if workshop.is_empty() || drive_is_there(&workshop) && Path::new(&found).is_dir() {
                    cfg.insert("steam_workshop_path".into(), json!(found));
                }
            }
            if g.id != "ck3" {
                cfg.shift_remove("ll_category_url");
            } else if missing(cfg, "ll_category_url") {
                cfg.insert("ll_category_url".into(), json!(games::DEFAULT_CATEGORY));
            }
        }
    }

    fn save(&mut self) {
        let text = dumps(&Value::Object(self.data.clone()), Layout::Indent(4), true);
        if let Err(e) = pyjson::write_text(&self.file, &text) {
            self.problem = Some(format!("Settings could not be saved: {e}"));
        }
    }

    fn game_mut(&mut self, id: &str) -> &mut Map<String, Value> {
        let games = self.data.entry("games").or_insert_with(|| json!({}));
        let slot = games.as_object_mut().expect("fill_in made it an object").entry(id).or_insert_with(|| json!({}));
        if !slot.is_object() {
            *slot = json!({});
        }
        slot.as_object_mut().expect("just made an object")
    }

    fn field(&self, key: &str) -> &Value {
        &self.data["games"][self.game().id][key]
    }

    fn set_field(&mut self, key: &str, value: Value) {
        let id = self.game().id;
        self.game_mut(id).insert(key.into(), value);
    }

    // ---------------------------------------------------------------- all games

    /// The game currently selected.
    pub fn game(&self) -> &'static Game {
        games::game(self.data["active_game"].as_str().unwrap_or(""))
    }

    pub fn set_game(&mut self, id: &str) {
        self.data.insert("active_game".into(), json!(id));
        self.save();
    }

    /// Whether LoversLab is on. `enable_loverslab` is from before the app asked for an adult with an
    /// account, so it no longer counts.
    pub fn adult_browser(&self) -> bool {
        self.data.get("loverslab_allowed").is_some_and(truthy)
    }

    pub fn set_adult_browser(&mut self, on: bool) {
        self.data.insert("loverslab_allowed".into(), json!(on));
        self.save();
    }

    /// Whether a mod website is on. They are until the person turns them off.
    pub fn site_on(&self, id: &str) -> bool {
        self.data.get("mod_sites").and_then(|s| s.get(id)).is_none_or(truthy)
    }

    pub fn set_site(&mut self, id: &str, on: bool) {
        let sites = self.data.entry("mod_sites").or_insert_with(|| json!({}));
        if !sites.is_object() {
            *sites = json!({});
        }
        sites[id] = json!(on);
        self.save();
    }

    /// Whether to look for a new version of the app when it opens. It does until the person turns it off.
    pub fn check_updates(&self) -> bool {
        self.data.get("check_updates").is_none_or(truthy)
    }

    pub fn set_check_updates(&mut self, on: bool) {
        self.data.insert("check_updates".into(), json!(on));
        self.save();
    }

    pub fn steam_username(&self) -> String {
        text_or_empty(&self.data["steam_username"])
    }

    /// Ids of the games in the sidebar, in the order they were saved.
    pub fn visible_games(&self) -> Vec<String> {
        known_games(self.data.get("visible_games"))
    }

    /// Shows or hides a game in the sidebar. At least one always stays.
    pub fn set_game_visible(&mut self, id: &str, visible: bool) {
        let shown = self.visible_games();
        let mut ids: Vec<&str> =
            GAMES.iter().map(|g| g.id).filter(|g| if *g == id { visible } else { shown.iter().any(|s| s == g) }).collect();
        if ids.is_empty() {
            ids.push(self.game().id);
        }
        self.data.insert("visible_games".into(), json!(ids));
        self.save();
    }

    // ---------------------------------------------------------------- the selected game

    pub fn paths(&self) -> GamePaths {
        self.paths_of(self.game())
    }

    pub fn paths_of(&self, game: &Game) -> GamePaths {
        let text = |key: &str| text_or_empty(&self.data["games"][game.id][key]);
        GamePaths {
            data: text("data_path"),
            binary: text("binary_path"),
            workshop: text("steam_workshop_path"),
            app_id: text("steam_app_id"),
            launch_args: text("launch_args"),
            category_url: text("ll_category_url"),
        }
    }

    /// Saves everything the Settings screen's Save button covers.
    pub fn save_paths(&mut self, paths: &GamePaths, steam_username: &str) {
        for (key, value) in [
            ("data_path", &paths.data),
            ("binary_path", &paths.binary),
            ("steam_workshop_path", &paths.workshop),
            ("steam_app_id", &paths.app_id),
            ("launch_args", &paths.launch_args),
        ] {
            self.set_field(key, json!(value.trim()));
        }
        if self.game().id == "ck3" {
            self.set_field("ll_category_url", json!(paths.category_url.trim()));
        }
        self.data.insert("steam_username".into(), json!(steam_username.trim()));
        self.save();
    }

    pub fn debug_mode(&self) -> bool {
        truthy(self.field("debug_mode"))
    }

    pub fn set_debug_mode(&mut self, on: bool) {
        self.set_field("debug_mode", json!(on));
        self.save();
    }

    /// `-debug_mode` if it is on, then the custom arguments without repeats.
    pub fn launch_arguments(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if self.debug_mode() {
            args.push("-debug_mode".into());
        }
        let custom = text_or_empty(self.field("launch_args"));
        let split = shell_split(&custom).unwrap_or_else(|| custom.split_whitespace().map(str::to_owned).collect());
        for a in split {
            if !args.contains(&a) {
                args.push(a);
            }
        }
        args
    }

    /// The mod folder, created if the game (or another Paradox game) keeps its data there.
    pub fn mod_folder(&self) -> Option<PathBuf> {
        let data = self.paths().data;
        if data.is_empty() {
            return None;
        }
        let folder = PathBuf::from(join(&data, "mod"));
        let data = Path::new(&data);
        if !folder.exists() && (data.is_dir() || data.parent().is_some_and(Path::is_dir)) {
            let _ = fs::create_dir_all(&folder);
        }
        Some(folder)
    }

    /// `playsets.json`, `content_load.json`, or `dlc_load.json`, whichever this game reads.
    pub fn load_order_file(&self) -> Option<PathBuf> {
        let data = self.paths().data;
        (!data.is_empty()).then(|| PathBuf::from(join(&data, load_order_name(self.game()))))
    }

    pub fn logs_folder(&self) -> PathBuf {
        PathBuf::from(join(&self.paths().data, "logs"))
    }
}

pub fn load_order_name(game: &Game) -> &'static str {
    match game.load_order {
        games::LoadOrderFormat::DlcLoad => "dlc_load.json",
        games::LoadOrderFormat::ContentLoad => "content_load.json",
        games::LoadOrderFormat::Eu5Playsets => "playsets.json",
    }
}

/// Whether the drive or network share that a folder is on is connected.
fn drive_is_there(folder: &str) -> bool {
    Path::new(folder).ancestors().last().is_some_and(Path::is_dir)
}

fn known_games(v: Option<&Value>) -> Vec<String> {
    let ids = v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    ids.filter(|id| games::is_game(id)).map(str::to_owned).collect()
}

/// Splits launch options into words: quotes group words and a backslash escapes. `None` if a quote or an
/// escape is left open.
pub fn shell_split(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' | '\n' => words.extend(word.take()),
            '\\' => word.get_or_insert_default().push(chars.next()?),
            '\'' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => w.push(c),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => w.push(c),
                            c => w.extend(['\\', c]),
                        },
                        c => w.push(c),
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}
