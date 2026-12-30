//! Settings, playsets and load orders must come out byte for byte as in the app's first version.

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use antinomy::config::{shell_split, Config};
use antinomy::games::{self, GAMES};
use antinomy::load_order;
use antinomy::order;
use antinomy::playsets::{self, Playsets};
use antinomy::scan::{full_scan, scan_mod_directory, Library, ScanTarget, TrackedMods};
use serde_json::{json, Value};

use common::{assert_same_files, copy_tree, mend_quotes, recorded, temp, undetected, write};

/// Two folders with the same start: one for this version, one for the first.
fn pair(name: &str, fill: impl Fn(&Path)) -> (PathBuf, PathBuf, PathBuf) {
    let dir = temp(name);
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    fs::create_dir_all(&rust).unwrap();
    fill(&rust);
    copy_tree(&rust, &first);
    (dir, rust, first)
}

// ---------------------------------------------------------------- settings

#[test]
fn settings_match_the_first_version() {
    let cases: [(&str, &[u8]); 7] = [
        ("none", b""),
        ("legacy", br#"{"ck3_data_path":"C:\\Nowhere\\Data","ck3_binary_path":"","steam_workshop_path":"C:\\Windows","custom":{"kept":[1,2.5,null]}}"#),
        ("odd", "{\"active_game\":\"zz\",\"visible_games\":[\"eu4\",\"zz\"],\"steam_username\":\"J\u{fc}rgen \u{1f600}\",\"games\":{\"vic3\":{\"ll_category_url\":\"x\",\"debug_mode\":true},\"eu4\":{\"binary_path\":\"C:\\\\Windows\\\\explorer.exe\"}}}".as_bytes()),
        ("none_visible", br#"{"visible_games":[],"games":[]}"#),
        ("wrong_types", br#"{"visible_games":"ck3","games":{"ck3":{"data_path":null,"steam_app_id":"","launch_args":"-a"}}}"#),
        ("broken", b"{\"active_game\": \"vic3\","),
        ("complete", br#"{"active_game":"hoi4","visible_games":["ck3","hoi4"]}"#),
    ];
    for (name, start) in cases {
        let (dir, rust, first) = pair(&format!("config_{name}"), |d| {
            if !start.is_empty() {
                write(d.join("AntinomyModManager/config.json"), start);
            }
        });
        let app = rust.join("AntinomyModManager");
        fs::create_dir_all(&app).unwrap();
        let mut c = Config::load(&app);
        c.set_game("vic3");
        c.set_debug_mode(true);
        c.set_game_visible("eu5", false);
        c.set_game("ck3");
        c.set_adult_browser(true);
        let mut paths = c.paths();
        paths.launch_args = "  -develop \"two words\" -debug_mode ".into();
        c.save_paths(&paths, " me ");
        c.set_debug_mode(true);
        let folder = games::detect_data_folder(c.game());
        let load_order = c.load_order_file().unwrap().to_string_lossy().into_owned();
        let load_order = load_order.strip_prefix(&folder).map_or(load_order.clone(), |rest| format!("<found on this PC>{rest}"));
        #[cfg(not(windows))]
        let load_order = load_order.replace('/', "\\");
        let our_args = json!([c.launch_arguments(), c.visible_games(), load_order, c.adult_browser()]);

        let theirs_args = recorded(&format!("settings_{name}"), &first);
        assert_eq!(our_args, theirs_args, "{name}");
        if name == "broken" {
            // This version also keeps the unreadable file, which the first overwrote
            assert_eq!(fs::read(app.join("config.json.unreadable")).unwrap(), start);
            assert!(c.problem.is_some());
            fs::remove_file(app.join("config.json.unreadable")).unwrap();
        }
        let ours = fs::read_to_string(app.join("config.json")).unwrap();
        write(app.join("config.json"), undetected(&ours).as_bytes());
        assert_same_files(&app, &first.join("AntinomyModManager"));
        fs::remove_dir_all(dir).unwrap();
    }
}

/// The first version replaced any Workshop folder that was missing at the start, also one that will be back.
#[test]
fn the_workshop_folder_is_kept_while_its_drive_is_away() {
    let dir = temp("workshop_folder");
    let steam = dir.join("steamapps");
    let (binary, real) = (
        steam.join("common").join("Game").join("binaries").join("ck3.exe"),
        steam.join("workshop").join("content").join("1158310"),
    );
    write(binary.clone(), b"x");
    fs::create_dir_all(&real).unwrap();
    let after_start = |workshop: &str| {
        let games = json!({"games": {"ck3": {"binary_path": binary, "steam_workshop_path": workshop}}});
        write(dir.join("config.json"), games.to_string().as_bytes());
        Config::load(&dir).paths().workshop
    };
    let other = dir.join("other").to_string_lossy().into_owned();
    let real = real.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        let away = ('D'..='Z').map(|d| format!("{d}:\\")).find(|d| !Path::new(d).exists()).expect("an unused drive letter") + "Mods\\1158310";
        assert_eq!(after_start(&away), away);
    }
    assert_eq!(after_start(""), real);
    assert_eq!(after_start(&other), real, "Steam moved it");
    fs::create_dir_all(&other).unwrap();
    assert_eq!(after_start(&other), other);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn games_and_arguments_match_the_first_version() {
    use antinomy::games::LoadOrderFormat;
    let rust: Value = GAMES
        .iter()
        .map(|g| {
            json!([
                g.id,
                g.code,
                g.name,
                g.steam_app_id,
                g.load_order != LoadOrderFormat::DlcLoad,
                format!("#{:06x}", g.accent)
            ])
        })
        .collect();
    assert_eq!(antinomy::games::game("eu5").load_order, LoadOrderFormat::Eu5Playsets);
    assert_eq!(antinomy::games::game("vic3").load_order, LoadOrderFormat::ContentLoad);
    let lines = ["-a  'b c' d\\ e", "\"x \\\" y\" \"C:\\\\Games\\n\"", "''", "open \"quote", "end\\", "a\tb#c", "--k=\"v w\"z"];
    let words: Value = lines.iter().map(|l| json!(shell_split(l))).collect();
    let dir = temp("detect");
    let first = recorded("games_and_arguments", &dir);
    assert_eq!(json!([rust, words]), first);
    fs::remove_dir_all(dir).unwrap();
}

// ---------------------------------------------------------------- playsets

/// A small repeatable random number generator.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % sides
    }
}

#[test]
fn playset_edits_match_the_first_version() {
    let start = r#"{"games":{"ck3":{"active_playset":"Gone","extra":1,"playsets":{
        "Default":{"mods":[{"filename":"a.mod","enabled":true,"note":"é"},{"filename":"b.mod","enabled":false}]},
        "Größe":{"mods":[],"color":"red"}}},"vic3":{"active_playset":"Default","playsets":{"Default":{"mods":[]}}}},"other":true}"#;
    let (dir, rust, first) = pair("edits", |d| write(d.join("AntinomyModManager/playsets.json"), start.as_bytes()));
    let app = rust.join("AntinomyModManager");
    let mut p = Playsets::load(&app, "ck3", None);
    let mut dice = Dice(7);
    let names = ["Default", "Größe", "War", " Peace ", "", "日本"];
    let mut script = Vec::new();
    let mut steps = Vec::new();
    for _ in 0..600 {
        let order: Vec<String> = p.mods().iter().map(|m| playsets::filename(m).to_owned()).collect();
        let some: Vec<String> = order.iter().filter(|_| dice.roll(3) == 0).cloned().collect();
        let block: HashSet<String> = some.iter().cloned().collect();
        let reorder = |p: &mut Playsets, order: &[String]| {
            let mods = order.iter().map(|f| p.mods().iter().find(|m| playsets::filename(m) == f).unwrap().clone()).collect();
            p.set_mods(mods);
        };
        let (op, args, result) = match dice.roll(12) {
            0..=2 => {
                let files: Vec<String> = (0..dice.roll(6)).map(|_| format!("mod ü {}.mod", dice.roll(40))).collect();
                ("add", json!(files), json!(p.add(&files)))
            }
            3 if dice.roll(3) == 0 => {
                p.remove(&block);
                ("remove", json!(some), Value::Null)
            }
            3 | 4 => {
                let on = dice.roll(2) == 0;
                p.set_enabled(on, |f| block.contains(f));
                ("enable", json!([on, some]), Value::Null)
            }
            5 if dice.roll(3) == 0 => {
                let on = dice.roll(2) == 0;
                p.set_enabled(on, |_| true);
                ("all", json!(on), Value::Null)
            }
            5 | 6 => {
                let name = names[dice.roll(names.len())];
                let from = (dice.roll(2) == 0).then(|| names[dice.roll(names.len())]);
                ("create", json!([name, from]), json!(p.create(name, from)))
            }
            7 => {
                let (old, new) = (names[dice.roll(names.len())], names[dice.roll(names.len())]);
                ("rename", json!([old, new]), json!(p.rename(old, new)))
            }
            8 if dice.roll(3) == 0 => {
                let name = names[dice.roll(names.len())];
                ("delete", json!(name), json!(p.delete(name)))
            }
            8 | 9 => {
                let name = names[dice.roll(names.len())];
                p.set_active(name);
                ("select", json!(name), Value::Null)
            }
            10 if !order.is_empty() => {
                let file = order[dice.roll(order.len())].clone();
                let top = dice.roll(2) == 0;
                let new = order::move_to_edge(&order, &HashSet::from([file.clone()]), top);
                reorder(&mut p, &new);
                ("edge", json!([file, top]), Value::Null)
            }
            _ => {
                let visible: Vec<String> = order.iter().filter(|_| dice.roll(4) != 0).cloned().collect();
                let slot = dice.roll(visible.len() + 1);
                let new = order::move_to_slot(&order, &visible, &block, slot);
                if let Some(new) = &new {
                    reorder(&mut p, new);
                }
                ("slot", json!([some, visible, slot]), json!(new))
            }
        };
        script.push(json!([op, args]));
        // All of it now and then: a mistake stays in it
        let text = if steps.len() % 20 == 19 { p.text() } else { String::new() };
        steps.push(json!([op, result, text]));
    }
    playsets::save_file(&p.file, &p.text()).unwrap();

    let expected = recorded("playset_edits", &first);
    for (i, (ours, theirs)) in steps.iter().zip(expected.as_array().unwrap()).enumerate() {
        assert_eq!(ours, theirs, "step {i}: {}", script[i]);
    }
    assert_eq!(expected.as_array().unwrap().len(), 600);
    // The first version saved more often, so only its .bak holds a later state
    let file = "AntinomyModManager/playsets.json";
    assert_eq!(fs::read(rust.join(file)).unwrap(), fs::read(first.join(file)).unwrap());
    assert_eq!(fs::read(app.join("playsets.json.bak")).unwrap(), start.as_bytes());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn first_start_and_sharing_match_the_first_version() {
    let ws = "C:/Steam/steamapps/workshop/content/529340/123/";
    let content = json!({ "enabledMods": [{ "path": ws }, { "path": "D:\\Mods\\Größe" }, "E:/x/one.mod", { "path": "" }, {}] }).to_string();
    let (dir, rust, first) = pair("sharing", |d| {
        write(d.join("AntinomyModManager/playsets.json"), br#"{"active_playset":"War","playsets":{"War":{"mods":[{"filename":"ugc_5.mod","enabled":true},{"filename":"loc.mod","enabled":false},{"filename":"","enabled":true},{"filename":"loc.mod","enabled":true}]}}}"#);
        write(d.join("hoi4.json"), br#"{"enabled_mods":["mod/a.mod","mod/ugc_9.mod",""],"disabled_dlcs":[]}"#);
        write(d.join("vic3.json"), content.as_bytes());
        write(d.join("mod/loc.mod"), "name=\"Lokál \u{1f600}\"\npath=\"mod/loc\"\n".as_bytes());
        write(d.join("mod/ugc_77.mod"), b"name=\"By Id\"\nremote_file_id=\"77\"\n");
        write(d.join("mod/named.mod"), b"name=\"By NAME\"\n");
        write(d.join("a.json"), "\u{FEFF}{\"name\":\" War \",\"mods\":[{\"displayName\":\"by name\",\"position\":\"3\"},{\"steamId\":77,\"position\":1,\"enabled\":0},{\"steamId\":\"404\"},{\"filename\":\"gone.mod\",\"position\":2.9},{\"filename\":\"loc.mod\",\"position\":\"x\"},{\"filename\":\"loc.mod\"},7,{}]}".as_bytes());
        write(d.join("List only.json"), br#"[{"filename":"loc.mod"}]"#);
        write(d.join("bad1.json"), br#"{"mods":{}}"#);
        write(d.join("bad2.json"), b"3");
    });
    let library = Library::new(scan_mod_directory(&rust.join("mod"), &TrackedMods::default()));
    let app = rust.join("AntinomyModManager");
    let mut p = Playsets::load(&app, "ck3", None);
    p.remove_repeats();
    let mut said = vec![p.export(&rust.join("out.json"), &library)];
    for f in ["a.json", "a.json", "List only.json", "bad1.json", "bad2.json", "nothing.json"] {
        said.push(p.import(&rust.join(f), &library));
    }
    said.push(p.export(&rust.join("out2.json"), &library));
    p.switch_game("hoi4", Some(&rust.join("hoi4.json")));
    p.switch_game("vic3", Some(&rust.join("vic3.json")));
    p.switch_game("eu4", Some(&rust.join("none.json")));
    playsets::save_file(&p.file, &p.text()).unwrap();
    let said: Value = said.into_iter().map(|r| json!([r.is_ok(), r.unwrap_or_else(|e| e)])).collect();

    let theirs_said = recorded("sharing", &first);
    assert_eq!(said, theirs_said);
    for d in [&rust, &first] {
        fs::remove_file(d.join("AntinomyModManager/playsets.json.bak")).unwrap();
    }
    assert_same_files(&rust, &first);
    fs::remove_dir_all(dir).unwrap();
}

// ---------------------------------------------------------------- load order files

/// Workshop linking, missing `.mod` files, and the load order file of every game.
#[test]
fn scans_and_load_orders_match_the_first_version() {
    use antinomy::games::LoadOrderFormat;
    for g in &GAMES {
        // EU5's in-game mod manager reads `playsets.json` instead of `content_load.json` (which the
        // old Python snapshot tested); EU5 is covered by `eu5_playsets_json_read_write_preserves_dlc_and_other_playsets`.
        if g.load_order == LoadOrderFormat::Eu5Playsets {
            continue;
        }
        for existing in [None, Some(r#"{"zz":1,"disabled_dlcs":["dlc/ü.dlc"],"disabledDLC":["x"],"enabledMods":[],"enabled_mods":["mod/old.mod"]}"#), Some("not json")] {
            let (dir, rust, first) = pair(&format!("order_{}_{}", g.id, existing.map_or(0, str::len)), |d| {
                let file = if g.load_order == LoadOrderFormat::ContentLoad { "data/content_load.json" } else { "data/dlc_load.json" };
                if let Some(text) = existing {
                    write(d.join(file), text.as_bytes());
                }
                let at = |p: &str| d.join("data/mod").join(p);
                write(at("Größe.mod"), "name=\"Größe\"\npath=\"mod/Größe\"\n".as_bytes());
                write(at("Größe/common/a.txt"), b"x");
                write(at("loose/.metadata/metadata.json"), br#"{"name":"Loose","version":2}"#);
                write(at("loose/.metadata/thumbnail.png"), b"x");
                write(at("bare/events/a.txt"), b"x");
                write(at("away.mod"), b"name=\"Away\"\npath=\"C:/Somewhere/else\"\n");
                write(at("nopath.mod"), b"name=\"No path\"\narchive=\"mod/x.zip\"\n");
                let ws = |p: &str| d.join("ws").join(p);
                write(ws("11/descriptor.mod"), "version=\"1.2\"\nname=\"Été $1\"\npath=\"old\"\npicture=\"p.png\"\n".as_bytes());
                write(ws("12/descriptor.mod"), b"supported_version=\"1.*\"\r\ntags={\r\n\t\"Fixes\"\r\n}\r\n");
                write(ws("12/preview.png"), b"x");
                write(ws("13/.metadata/metadata.json"), br#"{"name":"From \"meta\"","version":"9","supported_game_version":"1.9"}"#);
                write(ws("14/common/a.txt"), b"x");
                write(ws("15/readme.txt"), b"x");
                write(ws("16/descriptor.mod"), b"name=\"Old style \xE9\"\nremote_file_id=\"1\"\n");
                write(ws("words/descriptor.mod"), b"name=\"x\"\n");
                write(at("ugc_16.mod"), b"name=\"Mine\"\n");
            });
            let data = rust.join("data").to_string_lossy().into_owned();
            let library = full_scan(&ScanTarget {
                game: g.id,
                mod_dir: rust.join("data/mod"),
                workshop_dir: rust.join("ws").to_string_lossy().into_owned(),
                steam_app_id: String::new(),
                app_data: rust.join("AntinomyModManager"),
            });
            let mut enabled: Vec<String> = library.mods().iter().map(|m| m.filename.clone()).rev().collect();
            enabled.push("missing.mod".into());
            let said = load_order::apply(g, &data, &enabled, &library).unwrap();
            let none = load_order::apply(g, "", &enabled, &library).unwrap_err();

            let theirs_said = recorded(&format!("load_order_{}_{}", g.id, existing.map_or("new", |t| if t.starts_with('{') { "kept" } else { "unreadable" })), &first);
            assert_eq!(json!([enabled, said, none]), theirs_said);
            assert!(rust.join("data/mod/ugc_13.mod").is_file() && !rust.join("data/mod/ugc_14.mod").exists());
            mend_quotes(&first.join("data/mod/ugc_13.mod"));
            // This version doesn't write these for a scan
            let _ = fs::remove_dir_all(first.join("AntinomyModManager"));
            #[cfg(not(windows))]
            if g.load_order == LoadOrderFormat::ContentLoad {
                // On Linux, `content_load.json` holds POSIX paths instead of Windows backslash paths.
                let ours: Value = serde_json::from_str(&fs::read_to_string(rust.join("data/content_load.json")).unwrap()).unwrap();
                let theirs: Value = serde_json::from_str(&fs::read_to_string(first.join("data/content_load.json")).unwrap()).unwrap();
                assert_eq!(ours["enabledMods"].as_array().unwrap().len(), theirs["enabledMods"].as_array().unwrap().len());
                assert_eq!(ours["disabledDLC"], theirs["disabledDLC"]);
                assert_eq!(ours["enabledUGC"], theirs["enabledUGC"]);
                for entry in ours["enabledMods"].as_array().unwrap() {
                    let p = entry["path"].as_str().unwrap();
                    assert!(p.starts_with('/') && !p.contains('\\'), "expected POSIX path in content_load.json: {p}");
                }
                fs::remove_file(rust.join("data/content_load.json")).unwrap();
                fs::remove_file(first.join("data/content_load.json")).unwrap();
            }
            assert_same_files(&rust, &first);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn eu5_playsets_json_read_write_preserves_dlc_and_other_playsets() {
    let dir = temp("eu5_playsets");
    let data = dir.join("data");
    let mod_dir = data.join("mod");
    let ws_dir = dir.join("steamapps").join("workshop").join("content").join("3450310");
    write(mod_dir.join("local_ai/.metadata/metadata.json"), br#"{"name":"Local AI","version":"1.0"}"#);
    write(ws_dir.join("3601047146/.metadata/metadata.json"), br#"{"name":"Workshop Mod","version":"1.0"}"#);

    let g = antinomy::games::game("eu5");
    assert_eq!(antinomy::config::load_order_name(g), "playsets.json");

    // Seed an existing EU5 playsets.json with two in-game playsets and DLC settings
    let seed = json!({
        "file_version": "1.0.0",
        "playsets": [
            {
                "name": "Initial playset",
                "isAutomaticallySorted": false,
                "orderedListMods": [
                    { "path": format!("{}/", ws_dir.join("3601047146").to_string_lossy().replace('\\', "/")), "isEnabled": true }
                ],
                "DLC": [{ "paradoxAppId": "d000_shared", "isEnabled": true }]
            },
            {
                "name": "we love beta",
                "isActive": true,
                "isAutomaticallySorted": false,
                "orderedListMods": [
                    { "path": format!("{}/", ws_dir.join("3601047146").to_string_lossy().replace('\\', "/")), "isEnabled": true },
                    { "path": format!("{}/", mod_dir.join("local_ai").to_string_lossy().replace('\\', "/")), "isEnabled": false }
                ],
                "DLC": [
                    { "paradoxAppId": "d000_shared", "isEnabled": true },
                    { "paradoxAppId": "d017_sacred_sites_pack", "isEnabled": false }
                ]
            }
        ]
    });
    let eu5_file = data.join("playsets.json");
    write(eu5_file.clone(), serde_json::to_string_pretty(&seed).unwrap().as_bytes());

    // First-run import reads active EU5 playset and respects isEnabled
    let app_playsets_file = dir.join("AntinomyModManager").join("playsets.json");
    let imported = Playsets::load(&app_playsets_file, "eu5", Some(&eu5_file));
    assert_eq!(imported.enabled(), vec!["ugc_3601047146.mod"]);

    // Scan and apply an Antinomy playset named "Campaign"
    let library = full_scan(&ScanTarget {
        game: "eu5",
        mod_dir: mod_dir.clone(),
        workshop_dir: ws_dir.to_string_lossy().into_owned(),
        steam_app_id: "3450310".into(),
        app_data: dir.join("AntinomyModManager"),
    });
    let enabled = vec!["ugc_3601047146.mod".to_owned(), "local_ai.mod".to_owned()];
    let msg = load_order::apply_named(g, &data.to_string_lossy(), Some("Campaign"), &enabled, &library).unwrap();
    assert_eq!(msg, "Successfully wrote 2 enabled mods to playsets.json");

    let written: Value = serde_json::from_str(&fs::read_to_string(&eu5_file).unwrap()).unwrap();
    assert_eq!(written["file_version"], "1.0.0");
    let sets = written["playsets"].as_array().unwrap();
    assert_eq!(sets.len(), 3);
    // Previous playsets stay intact with isActive cleared
    assert!(sets[0].get("isActive").is_none());
    assert!(sets[1].get("isActive").is_none());
    assert_eq!(sets[1]["name"], "we love beta");
    // New "Campaign" playset is active, inherits DLC from previously active playset, uses forward slashes + trailing /
    assert_eq!(sets[2]["name"], "Campaign");
    assert_eq!(sets[2]["isActive"], true);
    assert_eq!(sets[2]["isAutomaticallySorted"], false);
    assert_eq!(sets[2]["DLC"], seed["playsets"][1]["DLC"]);
    let mods = sets[2]["orderedListMods"].as_array().unwrap();
    assert_eq!(mods.len(), 2);
    for m in mods {
        let p = m["path"].as_str().unwrap();
        assert!(p.ends_with('/') && !p.contains('\\'), "expected forward-slash trailing-/ EU5 path: {p}");
        assert_eq!(m["isEnabled"], true);
    }

    // Re-applying same playset name updates in place without duplicating
    let msg2 = load_order::apply_named(g, &data.to_string_lossy(), Some("Campaign"), &enabled[..1], &library).unwrap();
    assert_eq!(msg2, "Successfully wrote 1 enabled mods to playsets.json");
    let updated: Value = serde_json::from_str(&fs::read_to_string(&eu5_file).unwrap()).unwrap();
    assert_eq!(updated["playsets"].as_array().unwrap().len(), 3);
    assert_eq!(updated["playsets"][2]["orderedListMods"].as_array().unwrap().len(), 1);
    assert_eq!(updated["playsets"][2]["DLC"], seed["playsets"][1]["DLC"]);

    // Proton EU5 path helper formats with forward slashes and trailing /
    assert_eq!(load_order::eu5_mod_path(r"Z:\home\alice\mods\one"), "Z:/home/alice/mods/one/");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn proton_path_translation_helpers() {
    assert_eq!(load_order::to_proton_path("/home/alice/.local/share/Steam/mods/1"), r"Z:\home\alice\.local\share\Steam\mods\1");
    assert_eq!(load_order::to_proton_path(r"Z:\already\translated"), r"Z:\already\translated");
    assert_eq!(load_order::to_proton_path("mod/relative"), "mod/relative");

    let fake_docs = Path::new("/home/alice/.local/share/Steam/steamapps/compatdata/3450310/pfx/drive_c/users/steamuser/Documents/Paradox Interactive/Europa Universalis V");
    assert_eq!(
        load_order::from_proton_path(r"Z:\home\alice\.local\share\Steam\steamapps\workshop\content\3450310\123", fake_docs),
        Some(PathBuf::from("/home/alice/.local/share/Steam/steamapps/workshop/content/3450310/123"))
    );
    assert_eq!(
        load_order::from_proton_path("Z:/home/alice/mods/one", fake_docs),
        Some(PathBuf::from("/home/alice/mods/one"))
    );
    assert_eq!(
        load_order::from_proton_path("C:/users/steamuser/Documents/Paradox Interactive/Europa Universalis V/mod/ai", fake_docs),
        Some(PathBuf::from("/home/alice/.local/share/Steam/steamapps/compatdata/3450310/pfx/drive_c/users/steamuser/Documents/Paradox Interactive/Europa Universalis V/mod/ai"))
    );
    assert_eq!(load_order::from_proton_path("mod/local_one", fake_docs), None);

    #[cfg(windows)]
    {
        assert!(!load_order::is_proton_game(Path::new("/home/a/compatdata/3450310/pfx/drive_c/docs"), Some(Path::new("eu5.exe"))));
    }
    #[cfg(not(windows))]
    {
        assert!(load_order::is_proton_game(Path::new("/home/a/.local/share/Steam/steamapps/compatdata/3450310/pfx/drive_c/users/steamuser/Documents/Paradox Interactive/Europa Universalis V"), None));
        assert!(load_order::is_proton_game(Path::new("/home/a/.local/share/Paradox Interactive/CK3"), Some(Path::new("/games/ck3.exe"))));
        assert!(!load_order::is_proton_game(Path::new("/home/a/.local/share/Paradox Interactive/Crusader Kings III"), Some(Path::new("/games/binaries/ck3"))));

        // End-to-end Proton scan test on Linux: `Z:\...`, `Z:/...`, `C:/...`, and `mod\...` must all resolve on disk!
        let dir = temp("proton_scan");
        let pfx_docs = dir.join("steamapps/compatdata/3450310/pfx/drive_c/users/steamuser/Documents/Paradox Interactive/Europa Universalis V");
        let mod_dir = pfx_docs.join("mod");
        let ws_dir = dir.join("steamapps/workshop/content/3450310");
        write(ws_dir.join("999/descriptor.mod"), b"name=\"Proton Workshop\"\nversion=\"1.0\"\n");
        write(mod_dir.join("local_c/common/a.txt"), b"x");
        write(mod_dir.join("local_rel/common/a.txt"), b"x");
        write(
            mod_dir.join("local_c.mod"),
            b"name=\"Proton C Drive\"\npath=\"C:/users/steamuser/Documents/Paradox Interactive/Europa Universalis V/mod/local_c\"\n",
        );
        write(mod_dir.join("local_rel.mod"), b"name=\"Backslash Rel\"\npath=\"mod\\local_rel\"\n");

        let library = full_scan(&ScanTarget {
            game: "eu5",
            mod_dir: mod_dir.clone(),
            workshop_dir: ws_dir.to_string_lossy().into_owned(),
            steam_app_id: "3450310".into(),
            app_data: dir.join("AntinomyModManager"),
        });
        for file in ["ugc_999.mod", "local_c.mod", "local_rel.mod"] {
            let info = library.get(file).unwrap_or_else(|| panic!("{file} missing from scan"));
            assert!(info.is_path_valid, "{file} should be valid on disk (content_folder={:?})", info.content_folder);
        }
        // Case-insensitive lookup works too
        assert!(library.get("UGC_999.MOD").is_some());
        // Workshop .mod uses forward slashes (`Z:/...`)
        let ugc_text = fs::read_to_string(mod_dir.join("ugc_999.mod")).unwrap();
        assert!(ugc_text.contains("path=\"Z:/"), "expected Z:/ forward-slash path in ugc_999.mod: {ugc_text}");
        fs::remove_dir_all(dir).unwrap();
    }
}
