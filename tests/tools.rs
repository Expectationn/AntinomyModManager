//! The Mod Tools must find and write what the app's first version did. Everything happens in throwaway folders.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use antinomy::creator::{self, Plan};
use antinomy::diff::{self, Kind, Row};
use antinomy::scan::{parse_mod_file, ModInfo};
use antinomy::{conflicts, gamelog, loc, release, validate};
use serde_json::{json, Map, Value};

use common::{assert_same_files, recorded, temp, write};

const ORDER: [&str; 4] = ["alpha", "beta", "gone", "gamma"];

fn mods(side: &Path) -> Vec<ModInfo> {
    ORDER.iter().map(|n| parse_mod_file(&side.join("mod").join(format!("{n}.mod"))).unwrap()).collect()
}

fn rel(side: &Path, p: &Path) -> String {
    p.strip_prefix(side).unwrap().to_string_lossy().replace('\\', "/")
}

/// Three mods, one without files, and a game, with every kind of clash.
fn make_mods(side: &Path) {
    let put = |path: &str, bytes: &[u8]| write(side.join(path), bytes);
    for (n, more) in [("alpha", ""), ("beta", "replace_path=\"common/traits\"\n"), ("gone", ""), ("gamma", "")] {
        let text = format!("name=\"The {n}\"\nversion=\"1.0\"\nsupported_version=\"1.12.*\"\n{more}path=\"mod/{n}\"\n");
        put(&format!("mod/{n}.mod"), text.as_bytes());
        if n != "gone" {
            put(&format!("mod/{n}/descriptor.mod"), text.replace("1.0", if n == "beta" { "2.0" } else { "1.0" }).as_bytes());
            put(&format!("mod/{n}/README.txt"), n.as_bytes());
            put(&format!("mod/{n}/.git/config.txt"), n.as_bytes());
        }
    }
    let base: Vec<String> = (0..30).map(|i| format!("line_{i} = {{ value = {i} }}")).collect();
    let with = |changes: &[(usize, &str)], end: &str| {
        let mut l = base.clone();
        for (i, text) in changes {
            l[*i] = (*text).to_owned();
        }
        (l.join(end) + end).into_bytes()
    };
    put("game/common/defines/00_a.txt", &with(&[], "\r\n"));
    put("mod/alpha/common/defines/00_a.txt", &with(&[(3, "alpha = 1")], "\r\n"));
    put("mod/beta/Common/Defines/00_A.txt", &[b"\xEF\xBB\xBF".to_vec(), with(&[(20, "beta = 1")], "\n")].concat());
    put("mod/gamma/common/defines/00_a.txt", &[b"\xEF\xBB\xBF".to_vec(), with(&[(27, "gamma = 1")], "\n")].concat());
    // Both changed the same place
    put("game/events/e.txt", &with(&[], "\n"));
    put("mod/alpha/events/e.txt", &with(&[(5, "alpha")], "\n"));
    put("mod/gamma/events/e.txt", &with(&[(5, "gamma"), (9, "gamma")], "\n"));
    // No original
    put("mod/alpha/gui/new.gui", b"a = { }");
    put("mod/beta/gui/new.gui", b"b = { }");
    put("mod/alpha/gfx/same.dds", b"\x00\x01same");
    put("mod/gamma/gfx/same.dds", b"\x00\x01same");
    put("mod/alpha/gfx/part.dds", b"\x00\x01one");
    put("mod/beta/gfx/part.dds", b"\x00\x01two");
    put("mod/gamma/gfx/part.dds", b"\x00\x01one");
    put("game/gfx/same.dds", b"\x00\x01same");
    put("game/gui/only.gui", b"x");
    put("mod/beta/gui/only.gui", b"y");
    // The same objects under different names
    put(
        "mod/alpha/common/traits/01_a.txt",
        "namespace = x\n@size = { 1 }\nbrave = { # a { comment\n\tmartial = 1\n\ttext = \"a } \\\" b\"\n}\nshy ?= {\n a = b }\nOnly_here = { }\nx = y\nodd < { }\n".as_bytes(),
    );
    put("mod/beta/common/traits/02_b.txt", b"\xEF\xBB\xBFbrave = {\n\n martial = 2 }\nshy = {\n   a = b }\n");
    put("mod/gamma/common/traits/02_B2.txt", b"shy = {\r\n a = c\r\n}\r\nbrave = { martial = 1 }");
    put("mod/gamma/common/traits/broken.txt", b"brave = { martial = 1 caf\xe9 } }\n");
    put("mod/alpha/in_game/common/x/a.txt", b"thing = {\n a = 1\n}");
    put("mod/gamma/in_game/common/x/b.txt", b"thing = {\na = 1\n\n}");
}

fn scans(side: &Path, enabled: &[ModInfo]) -> Value {
    let versions = |all: &[conflicts::Version]| -> Vec<Value> {
        all.iter().map(|v| json!([v.mod_file, v.mod_name, v.order, rel(side, &v.path), v.same_as_winner])).collect()
    };
    let files: Vec<Value> = conflicts::scan_files(enabled)
        .iter()
        .map(|c| json!([c.rel, format!("{:?}", c.severity), c.identical, versions(c.overridden()), c.winner().mod_name]))
        .collect();
    let objects: Vec<Value> = conflicts::scan_objects(enabled)
        .iter()
        .map(|c| {
            let all = c.definitions.iter().map(|d| json!([d.mod_name, d.order, d.rel, d.first, d.last, d.lines()]));
            json!([c.folder, c.key, c.identical, all.collect::<Vec<_>>(), c.definitions[c.likely_winner()].rel])
        })
        .collect();
    let replaced: Vec<Value> = conflicts::scan_replaced(enabled, &side.join("game"))
        .iter()
        .map(|r| json!([r.rel, r.mod_name, r.order, rel(side, &r.path), r.identical, r.game_is_newer]))
        .collect();
    json!([files, objects, replaced])
}

#[test]
fn scans_find_the_same() {
    let side = temp("tools_scan");
    make_mods(&side);
    // An outdated copy
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(side.join("mod/beta/gui/only.gui")).unwrap();
    file.set_modified(old).unwrap();
    drop(file);

    let ours = scans(&side, &mods(&side));
    assert!(ours.as_array().unwrap().iter().all(|s| s.as_array().unwrap().len() > 2), "{ours:#}");
    assert!(ours.to_string().contains("true,true") || ours[2].to_string().contains("false,true"));
    assert_eq!(ours, recorded("conflicts", &side));
    fs::remove_dir_all(side).unwrap();
}

#[test]
fn finds_the_games_files() {
    let side = temp("tools_game");
    let cases = ["jomini/binaries/ck3.exe", "old/hoi4.exe", "none/game.exe"];
    write(side.join("jomini/game/common/a.txt"), b"");
    write(side.join("old/common/a.txt"), b"");
    write(side.join("none/x.txt"), b"");
    let ours: Vec<String> = cases
        .iter()
        .map(|c| {
            let found = conflicts::game_files(&side.join(c).to_string_lossy()).map(|p| p.display().to_string()).unwrap_or_default();
            #[cfg(windows)]
            {
                found
            }
            #[cfg(not(windows))]
            {
                found.replace('/', "\\")
            }
        })
        .collect();
    let theirs = recorded("game_files", &side);
    #[cfg(not(windows))]
    let theirs = {
        let mut t = theirs;
        for item in t.as_array_mut().unwrap() {
            if let Some(s) = item.as_str() {
                *item = json!(s.replace('/', "\\"));
            }
        }
        t
    };
    assert_eq!(json!(ours), theirs);
    fs::remove_dir_all(side).unwrap();
}

/// The pictures are drawn differently than in the first version, whose recordings leave them out.
fn drop_thumbnail(folder: &Path) {
    let file = folder.join("thumbnail.png");
    let picture = image::open(&file).unwrap();
    assert_eq!((picture.width(), picture.height()), (600, 600));
    fs::remove_file(file).unwrap();
}

#[test]
fn compatches_are_the_same() {
    for with_game in [true, false] {
        let (rust, first) = (temp("tools_patch_rs"), temp("tools_patch_first"));
        make_mods(&rust);
        make_mods(&first);
        let game = with_game.then(|| rust.join("game"));
        let found = conflicts::scan_files(&mods(&rust));
        let made = conflicts::make_compatch("My Playset!", &found, &rust.join("mod"), "ck3", game.as_deref()).unwrap();
        let theirs = recorded(if with_game { "compatch" } else { "compatch_without_game" }, &first);
        assert_eq!(json!([made.mod_file, made.name, rel(&rust, &made.folder), made.merged, made.by_hand]), theirs);
        assert_eq!(made.merged.is_empty(), !with_game);
        drop_thumbnail(&made.folder);
        assert_same_files(&rust, &first);
        fs::remove_dir_all(rust).unwrap();
        fs::remove_dir_all(first).unwrap();
    }
}

/// The first version failed here: the old compatch is the winner, so its files would be copied onto themselves.
#[test]
fn a_compatch_can_be_made_again() {
    let side = temp("tools_patch_again");
    make_mods(&side);
    let (mod_dir, game) = (side.join("mod"), side.join("game"));
    let before = conflicts::scan_files(&mods(&side));
    let first = conflicts::make_compatch("P", &before, &mod_dir, "ck3", Some(&game)).unwrap();
    let merged = side.join("mod/p_compatch/common/defines/00_a.txt");
    let text = fs::read(&merged).unwrap();

    let mut enabled = mods(&side);
    enabled.push(parse_mod_file(&side.join("mod/p_compatch.mod")).unwrap());
    let after = conflicts::scan_files(&enabled);
    assert!(after.iter().any(|c| c.winner().mod_file == "p_compatch.mod"));
    let again = conflicts::make_compatch("P", &after, &mod_dir, "ck3", Some(&game)).unwrap();
    assert_eq!(first, again);
    assert_eq!(fs::read(&merged).unwrap(), text);
    fs::remove_dir_all(side).unwrap();
}

#[test]
fn compatch_writes_metadata_for_vic3_and_eu5_and_cleans_stale_files() {
    for (game, expected_id) in [("vic3", "victoria3"), ("eu5", "eu5")] {
        let side = temp(&format!("tools_patch_{game}"));
        let put = |path: &str, bytes: &[u8]| write(side.join(path), bytes);
        for n in ["one", "two"] {
            put(&format!("mod/{n}.mod"), format!("name=\"{n}\"\npath=\"mod/{n}\"\n").as_bytes());
        }
        put("mod/one/common/a.txt", b"a = 1\n");
        put("mod/two/common/a.txt", b"a = 2\n");
        put("mod/one/events/old.txt", b"e = 1\n");
        put("mod/two/events/old.txt", b"e = 2\n");

        let mod_dir = side.join("mod");
        let enabled = ["one", "two"].map(|n| parse_mod_file(&mod_dir.join(format!("{n}.mod"))).unwrap());
        let found = conflicts::scan_files(&enabled);
        let made = conflicts::make_compatch("My Run", &found, &mod_dir, game, None).unwrap();

        let meta_path = made.folder.join(".metadata/metadata.json");
        assert!(meta_path.is_file(), "{game}: missing .metadata/metadata.json");
        let meta: Value = serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert_eq!(meta["game_id"], expected_id);
        assert_eq!(meta["name"], "My Run Compatch");
        assert_eq!(meta["id"], "antinomy.my_run_compatch");
        assert_eq!(meta["picture"], "thumbnail.png");
        assert!(made.folder.join("common/a.txt").is_file());
        assert!(made.folder.join("events/old.txt").is_file());

        // Resolve events/old.txt and regenerate with the existing compatch enabled: stale file and empty folder must be cleaned.
        put("mod/two/events/old.txt", b"e = 1\n");
        let mut with_compatch = enabled.to_vec();
        with_compatch.push(parse_mod_file(&mod_dir.join(&made.mod_file)).unwrap());
        let after = conflicts::scan_files(&with_compatch);
        let again = conflicts::make_compatch("My Run", &after, &mod_dir, game, None).unwrap();
        assert_eq!(again.by_hand, vec!["common/a.txt".to_owned()]);
        assert!(!made.folder.join("events/old.txt").exists(), "stale conflict file was not cleaned");
        assert!(!made.folder.join("events").exists(), "empty stale directory was not pruned");
        assert!(made.folder.join("common/a.txt").is_file());
        assert!(meta_path.is_file());
        assert!(made.folder.join("descriptor.mod").is_file());
        fs::remove_dir_all(side).unwrap();
    }
}

/// EU4 reads its scripts as Windows-1252. The first version wrote the merged ones as UTF-8.
#[test]
fn a_compatch_keeps_the_encoding_of_eu4() {
    let side = temp("tools_patch_eu4");
    let lines = |first: &str, last: &str| format!("a = \"{first}\"\nb = 1\nc = 2\nd = 3\ne = \"{last}\"\n");
    // "ö" and "€", or plain text as in the winner
    let ansi = |text: String| -> Vec<u8> {
        text.chars().map(|c| match c { 'ö' => 0xF6, '€' => 0x80, c => u8::try_from(c).unwrap() }).collect()
    };
    let put = |path: &str, bytes: &[u8]| write(side.join(path), bytes);
    for n in ["one", "two"] {
        put(&format!("mod/{n}.mod"), format!("name=\"{n}\"\npath=\"mod/{n}\"\n").as_bytes());
    }
    let make = |game: &str| {
        let enabled = ["one", "two"].map(|n| parse_mod_file(&side.join(format!("mod/{n}.mod"))).unwrap());
        let found = conflicts::scan_files(&enabled);
        let made = conflicts::make_compatch("P \"x\"", &found, &side.join("mod"), game, Some(&side.join("game"))).unwrap();
        let text = fs::read(made.folder.join("common/a.txt")).unwrap();
        assert_eq!(parse_mod_file(&side.join("mod").join(&made.mod_file)).unwrap().name, "P 'x' Compatch");
        (made.merged.len(), text)
    };

    put("game/common/a.txt", &ansi(lines("Köln", "x")));
    put("mod/one/common/a.txt", &ansi(lines("Köln €", "x")));
    put("mod/two/common/a.txt", &ansi(lines("Köln", "y")));
    assert_eq!(make("eu4"), (1, ansi(lines("Köln €", "y"))));
    assert_eq!(make("ck3"), (1, lines("Köln €", "y").into_bytes()), "the other games read UTF-8");

    // Only the mod that doesn't win has an accent
    put("game/common/a.txt", lines("x", "x").as_bytes());
    put("mod/one/common/a.txt", &ansi(lines("Köln", "x")));
    put("mod/two/common/a.txt", lines("x", "y").as_bytes());
    assert_eq!(make("eu4"), (1, ansi(lines("Köln", "y"))));

    // One has a letter that Windows-1252 lacks, so the winner's file is copied to be merged by hand
    put("mod/two/common/a.txt", lines("x", "Łódź").as_bytes());
    assert_eq!(make("eu4"), (0, lines("x", "Łódź").into_bytes()));

    // Files that are all UTF-8 stay that way
    put("mod/one/common/a.txt", lines("Köln", "x").as_bytes());
    assert_eq!(make("eu4"), (1, lines("Köln", "Łódź").into_bytes()));
    fs::remove_dir_all(side).unwrap();
}

// ---------------------------------------------------------------- differences

#[test]
fn diffs_and_merges_are_the_same() {
    let side = temp("tools_diff");
    // Random edits of short and long texts, with many repeated lines
    let cases = recorded("diffs", &side);
    let number = |n: Option<usize>| n.map(|n| n.to_string()).unwrap_or_default();
    let mut clashes = 0;
    for case in cases.as_array().unwrap() {
        let list = |i: usize| -> Vec<String> { serde_json::from_value(case[i].clone()).unwrap() };
        let (base, a, b) = (list(0), list(1), list(2));
        let line = |r: &Row| match r.kind {
            Kind::Note => r.left.clone(),
            Kind::Removed => format!("-{}", r.left),
            Kind::Added => format!("+{}", r.left),
            _ => format!(" {}", r.left),
        };
        assert_eq!(json!(diff::unified(&a, &b).iter().map(line).collect::<Vec<_>>()), case[3]);
        if a != b {
            let cells = |r: &Row| match r.kind {
                Kind::Note => vec![r.left.clone()],
                _ => vec![number(r.left_number), r.left.clone(), number(r.right_number), r.right.clone()],
            };
            assert_eq!(json!(diff::side_by_side(&a, &b).iter().map(cells).collect::<Vec<_>>()), case[4]);
        }
        let mut numbers = diff::Numbers::default();
        let (x, y, z) = (numbers.of(&base), numbers.of(&a), numbers.of(&b));
        let (merged, clash) = diff::merge3(&x, &y, &z);
        clashes += clash;
        assert_eq!(json!([merged.into_iter().map(|n| numbers.text(n)).collect::<Vec<_>>(), clash]), case[5]);
    }
    assert!(clashes > 10, "{clashes}");
    fs::remove_dir_all(side).unwrap();
}

// ---------------------------------------------------------------- new mods

#[test]
fn new_mods_are_the_same() {
    for (game, starter) in ["ck3", "vic3", "eu5", "hoi4", "eu4"].into_iter().flat_map(|g| [(g, true), (g, false)]) {
        let (rust, first) = (temp(&format!("tools_new_rs_{game}")), temp(&format!("tools_new_first_{game}")));
        let mut folders: Vec<String> = creator::layout(game).folders.iter().map(|f| (*f).to_owned()).collect();
        folders.truncate(3);
        let plan = Plan {
            name: " Größe \"und\" Macht ".to_owned(),
            folder: if starter { "Groesse-Macht".to_owned() } else { "x_2".to_owned() },
            version: if starter { "\"1.0\"".to_owned() } else { String::new() },
            supported_version: if starter { "1.12.*".to_owned() } else { String::new() },
            tags: if starter { vec!["Fixes".to_owned(), "Total Conversion".to_owned()] } else { Vec::new() },
            folders: folders.clone(),
            starter,
        };
        let made = creator::create(&plan, &rust, game).unwrap();
        let theirs = recorded(&format!("new_mod_{game}{}", if starter { "_starter" } else { "" }), &first);
        let short = |p: &PathBuf| {
            let s = p.strip_prefix(&rust).unwrap().display().to_string();
            #[cfg(windows)]
            {
                s
            }
            #[cfg(not(windows))]
            {
                s.replace('/', "\\")
            }
        };
        assert_eq!(json!([made.name, made.mod_file, short(&made.folder), short(&made.localization)]), theirs, "{game}");
        for f in &folders {
            assert!(made.folder.join(f).is_dir());
        }
        drop_thumbnail(&made.folder);
        assert_same_files(&rust, &first);
        // It is never written over
        assert!(creator::create(&plan, &rust, game).unwrap_err().contains("already exists"));
        fs::remove_dir_all(rust).unwrap();
        fs::remove_dir_all(first).unwrap();
    }
}

// ---------------------------------------------------------------- checks

fn make_faulty(side: &Path) {
    make_mods(side);
    let put = |path: &str, bytes: &[u8]| write(side.join(path), bytes);
    put("mod/alpha/localization/english/a_l_english.yml", "\u{FEFF}l_english:\n my_mod.t:0 \"T\"\n other_key: \"x\"\n".as_bytes());
    put("mod/alpha/localization/english/b_l_german.yml", b"# note\n key_b:0 \"caf\xe9\"\r\n");
    put("mod/alpha/localization/c_l_french.yml", b"l_french:\n key_c:0 \"x\"\n");
    put("mod/alpha/localization/empty.yml", b"");
    put("mod/alpha/events/my.txt", b"a = {\n title = my_mod.t desc = my_mod.d # name = no_no\n name = my_mod.d\n desc = first_valid\n name = root\n custom_tooltip = a_b { }\n}\n}\n");
    put("mod/alpha/common/open.txt", b"a = {\n b = { \n }\n \"}\n } #\n");
    put("mod/alpha/gui/open.gui", b"a = {\n b = {\n }\n");
    put("mod/beta/localization/x_l_english.yml", "\u{FEFF}l_english:\n k:0 \"$used_key$\"\n used_key:0 \"a\"\n lost_key:0 \"b\" # x\n lost_key:0 \"c\"\n dec_desc: \"d\"\n".as_bytes());
    put("mod/beta/localization/x_l_german.yml", "\u{FEFF}l_german:\n k:0 \"K\"\n".as_bytes());
    put("mod/beta/decisions/d.txt", b"dec = { }");
}

fn checks(side: &Path) -> Value {
    let reports = mods(side).into_iter().map(|m| {
        let r = validate::check(&m);
        let groups = r.groups().map(|g| g.iter().map(|i| json!([i.file, i.line, i.message.replace('/', "\\")])).collect::<Vec<_>>());
        json!([r.files, groups])
    });
    reports.collect()
}

#[test]
fn checks_and_fixes_are_the_same() {
    let (rust, first) = (temp("tools_check_rs"), temp("tools_check_first"));
    make_faulty(&rust);
    make_faulty(&first);
    let ours = checks(&rust);
    assert!(ours[0][1].as_array().unwrap()[..2].iter().chain([&ours[0][1][3]]).all(|g| !g.as_array().unwrap().is_empty()), "{ours:#}");
    let here = |v: Value, side: &Path| {
        v.to_string()
            .replace(&side.display().to_string().replace(['/', '\\'], "\\\\"), "<HERE>")
            .replace(&side.display().to_string(), "<HERE>")
    };
    assert_eq!(here(ours, &rust), here(recorded("checks", &first), &first));

    // Placeholders for the missing texts, then the encodings
    let alpha = mods(&rust).remove(0);
    let folder = alpha.content_folder.clone().unwrap();
    let keys = validate::placeholders(&validate::check(&alpha));
    loc::add_keys(&loc::file_for(&folder, "ck3", "the_alpha_missing", "english"), "english", &keys).unwrap();
    let fixed = validate::fix_localization(&folder).unwrap();
    let theirs = recorded("fixes", &first);
    assert_eq!(json!(fixed), theirs);
    assert_eq!(fixed.len(), 3);
    assert_same_files(&rust, &first);
    assert!(validate::check(&alpha).encoding.is_empty());
    fs::remove_dir_all(rust).unwrap();
    fs::remove_dir_all(first).unwrap();
}

/// The checksum and compression of every file in a package.
fn inside(archive: &Path) -> Map<String, Value> {
    let mut all = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
    let files = (0..all.len()).map(|i| {
        let mut file = all.by_index(i).unwrap();
        // Also fails if the checksum is wrong
        std::io::copy(&mut file, &mut std::io::sink()).unwrap();
        #[allow(deprecated)]
        let method = file.compression().to_u16();
        (file.name().unwrap().into_owned(), json!([file.crc32(), method]))
    });
    files.collect()
}

#[test]
fn packages_hold_the_same() {
    let side = temp("tools_release");
    make_mods(&side);
    let put = |path: &str, bytes: &[u8]| write(side.join(path), bytes);
    put("mod/alpha/art/x.PSD", b"p");
    put("mod/alpha/Thumbs.db", b"p");
    put("mod/alpha/.pdx_loader.json", b"{}");
    put("mod/alpha/thumbnail.png", &vec![1u8; 2000]);
    put("mod/beta/.metadata/metadata.json", b"{\"name\": \"B\", \"version\": null, \"thumbnail\": \"art/big.png\"}");
    put("mod/beta/art/big.png", &vec![1u8; 1_100_000]);
    put("mod/gamma/.metadata/metadata.json", b"{");
    // Noon in the middle of June 2020
    let june = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_592_222_400);
    fs::File::options().write(true).open(side.join("mod/alpha/README.txt")).unwrap().set_modified(june).unwrap();
    // One that has no path of its own
    put("mod/gamma.mod", b"name=\"The gamma\"\r\n");
    let theirs = recorded("packages", &side);
    let ours: Vec<Value> = mods(&side)
        .iter()
        .map(|m| {
            let checks: Vec<Value> =
                release::check(m).iter().map(|(v, text)| json!([format!("{v:?}").to_lowercase(), text])).collect();
            let archive = side.join(format!("rs_{}.zip", m.filename));
            let packed = release::package(m, &archive);
            let inside = if packed.is_ok() { inside(&archive) } else { Map::new() };
            json!([checks, packed.map_or_else(|e| json!(e), |n| json!(n)), inside])
        })
        .collect();
    #[cfg(not(windows))]
    let (ours_cmp, theirs) = {
        // On Windows NTFS (case-insensitive), `beta/Common` and `beta/common` merge into `beta/Common`;
        // on case-sensitive Unix filesystems they remain separate directories with identical file contents.
        let lower_entries = |rows: Value| -> Value {
            rows.as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    let entries: Map<String, Value> = row[2]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(k, v)| (k.to_lowercase(), v.clone()))
                        .collect();
                    json!([row[0], row[1], entries])
                })
                .collect()
        };
        (lower_entries(json!(ours)), lower_entries(theirs))
    };
    #[cfg(windows)]
    let ours_cmp = json!(ours);
    assert_eq!(ours_cmp, theirs);
    for i in [0, 1, 3] {
        assert!(ours[i][2].as_object().unwrap().len() > 5);
    }
    let mut package = zip::ZipArchive::new(fs::File::open(side.join("rs_alpha.mod.zip")).unwrap()).unwrap();
    let readme = package.file_names().map(|n| n.unwrap().into_owned()).find(|n| n.ends_with("README.txt")).unwrap();
    let date = package.by_name(&readme).unwrap().last_modified().unwrap();
    assert_eq!((date.year(), date.month(), date.day()), (2020, 6, 15), "files keep their dates");
    assert!(!side.join("rs_gone.mod.zip").exists());
    fs::remove_dir_all(side).unwrap();
}

// ---------------------------------------------------------------- logs

#[test]
fn logs_read_the_same() {
    let side = temp("tools_log");
    let small = "\u{FEFF}[12:01:02][2026.12.01][jomini.cpp:12]: Error in events/a.txt:12\n\
        [12:01:09][jomini.cpp:12]: Error in events/a.txt:12\r\n[12:01:09][jomini.cpp:12]: Error in events/a.txt:12\n\n\
        12:01:09 warning file: common\\x\\b.TXT line: 42 and gui/w.gui, gui/w.gui\n   \n[12:00:00]\nplain äöü\u{2028}second\n";
    write(side.join("small.log"), small.as_bytes());
    write(side.join("odd.log"), b"bad \xff byte\nInvalid x.yml:3");
    let long: String = (0..90_000).map(|i| format!("[10:00:0{}] entry {} is long enough to fill the log quickly events/e{}.txt\n", i % 10, i % 300, i % 50)).collect();
    assert!(long.len() > 5 * 1024 * 1024);
    write(side.join("long.log"), long.as_bytes());
    let names = ["small", "odd", "long"];
    let theirs = recorded("logs", &side);
    let theirs_dir = side.join("AntinomyModManager");
    let ours_dir = side.join("ours");
    for (i, name) in names.iter().enumerate() {
        let log = format!("{name}.log");
        let entries = gamelog::read(&side.join(&log)).unwrap();
        let ours: Vec<Value> = entries
            .iter()
            .map(|e| {
                let refs: Vec<String> =
                    e.refs.iter().map(|r| r.line.as_ref().map_or(r.file.clone(), |l| format!("{}:{l}", r.file))).collect();
                json!([e.message, e.count, e.first, e.last, refs, format!("{:?}", e.level).to_lowercase()])
            })
            .collect();
        assert!(!ours.is_empty());
        assert!(json!(ours) == theirs[i], "{name} differs");
        gamelog::mark_seen(&ours_dir, "ck3", &log, entries.iter().map(|e| gamelog::id(&e.message))).unwrap();
        assert_eq!(gamelog::seen(&theirs_dir, "ck3", &log), gamelog::seen(&ours_dir, "ck3", &log));
        assert!(gamelog::seen(&ours_dir, "hoi4", &log).is_none());
    }
    assert_same_files(&ours_dir.join(".cache"), &theirs_dir.join(".cache"));
    fs::remove_dir_all(side).unwrap();
}

#[test]
fn log_refs_and_file_lookups_reject_path_traversal() {
    let side = temp("tools_traversal");
    make_mods(&side);
    write(side.join("secret.txt"), b"top secret");
    write(side.join("mod/secret.txt"), b"mod root secret");
    write(
        side.join("traversal.log"),
        b"[12:00:00] Error in ../../secret.txt:5 and ../secret.txt and events/../../secret.txt and ..\\..\\secret.txt and events/e.txt:1\n",
    );

    let entries = gamelog::read(&side.join("traversal.log")).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].refs,
        vec![gamelog::Reference { file: "events/e.txt".to_owned(), line: Some("1".to_owned()) }]
    );

    let enabled = mods(&side);
    let mut owners = conflicts::Owners::new(enabled.clone());
    for bad in ["../../secret.txt", "../secret.txt", "events/../../secret.txt", "..\\..\\secret.txt"] {
        assert!(owners.find(bad).is_none(), "Owners::find should reject {bad}");
    }
    assert!(owners.find("events/e.txt").is_some());

    let alpha = &enabled[0];
    for bad in ["../../secret.txt", "../secret.txt", "../alpha.mod", "..\\..\\secret.txt"] {
        assert!(release::file_in(alpha, bad).is_none(), "release::file_in should reject {bad}");
    }
    assert!(release::file_in(alpha, "events/e.txt").is_some());
    assert!(release::file_in(alpha, "alpha.mod").is_some());
    fs::remove_dir_all(side).unwrap();
}

// ---------------------------------------------------------------- localization

#[test]
fn localization_is_the_same() {
    let (rust, first) = (temp("tools_loc_rs"), temp("tools_loc_first"));
    make_faulty(&rust);
    make_faulty(&first);
    let typed = "a_title = \"Quoted\"\n b.d:0 \"Text: more\"\nmy_mod_event.0001.t\n# no\nbad key = x\nempty_desc =\nx:12 say hi\n=\n";
    let names = ["My Mod: Größe II", "  __x--y ", "", "###", "ALLCAPS_name.desc", "a.b.c", "_desc"];
    let (keys, bad) = loc::parse_typed(typed);
    let files = ["ck3", "eu5", "eu4", "hoi4"].map(|game| {
        // Two rounds: the second has nothing to add
        let file = loc::file_for(&rust.join("mod/gamma"), game, "g", "simp_chinese");
        [loc::add_keys(&file, "simp_chinese", &keys).unwrap(), loc::add_keys(&file, "simp_chinese", &keys).unwrap()]
    });
    let beta = rust.join("mod/beta");
    let lacking = loc::missing(&loc::collect(&beta), "english");
    let targets: Vec<String> = lacking.iter().map(|(l, _)| l.clone()).collect();
    let unused = loc::unused(&beta, "english");
    let synced = loc::sync(&beta, "ck3", "the_beta", "english", &targets).unwrap();
    let ours = json!([
        keys.iter().collect::<Vec<_>>(), bad, names.map(creator::slugify), names.map(loc::humanize), files, synced, unused
    ]);
    let theirs = recorded("localization", &first);
    assert_eq!(ours, theirs);
    assert_eq!(targets, ["german"]);
    assert!(!unused.is_empty());
    assert_same_files(&rust, &first);

    // The first version dropped a quote at the end of a text, and doubled the backslashes of quotes it copied to other languages
    let quotes = rust.join("quotes");
    let (keys, _) = loc::parse_typed("a = say \"hi\"\nb:0 \"say \\\"hi\\\"\"\nc = \"plain\"");
    loc::add_keys(&loc::file_for(&quotes, "ck3", "q", "english"), "english", &keys).unwrap();
    loc::sync(&quotes, "ck3", "q", "english", &["german".to_owned()]).unwrap();
    for language in ["english", "german"] {
        let texts = &loc::collect(&quotes)[language];
        let texts = ["a", "b", "c"].map(|k| texts[k].0.as_str());
        assert_eq!(texts, [r#"say \"hi\""#, r#"say \"hi\""#, "plain"], "{language}");
    }

    // The first version damaged text that isn't UTF-8 when it added to such a file
    let old = rust.join("old.yml");
    write(old.clone(), b"l_english:\n a:0 \"caf\xe9\"\n");
    loc::add_keys(&old, "english", &keys).unwrap();
    assert!(fs::read_to_string(&old).unwrap().contains("café"));
    fs::remove_dir_all(rust).unwrap();
    fs::remove_dir_all(first).unwrap();
}
