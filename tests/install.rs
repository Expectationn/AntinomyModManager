//! Installing, repairing and uninstalling must leave the same folders as the app's first version.
//! Everything happens in throwaway folders.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use antinomy::install::{self, folder_name};
use antinomy::playsets::Playsets;
use antinomy::scan::{scan_mod_directory, ModInfo, TrackedMods};
use regex::Regex;
use serde_json::{json, Map, Value};

use common::{assert_same_files, copy_tree, pack_zip, recorded, seven_zip, temp, write};

/// Where each copy keeps things: the app's data in `AntinomyModManager`, mods in `docs/mod`.
fn app(side: &Path) -> PathBuf {
    side.join("AntinomyModManager")
}
fn mods(side: &Path) -> PathBuf {
    side.join("docs/mod")
}

fn folders(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for e in fs::read_dir(next).unwrap().flatten().filter(|e| e.path().is_dir()) {
            out.insert(e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned());
            todo.push(e.path());
        }
    }
    out
}

/// Replaces the install times, which always differ.
fn hide_times(dir: &Path) {
    let time = Regex::new(r#""installed_at": "\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ""#).unwrap();
    for folder in folders(dir) {
        let file = dir.join(folder).join(".pdx_loader.json");
        if let Ok(text) = fs::read_to_string(&file) {
            assert!(time.is_match(&text), "no install time in {text}");
            fs::write(file, time.replace(&text, "TIME").as_ref()).unwrap();
        }
    }
}

fn assert_same_mods(rust: &Path, first: &Path) {
    hide_times(&mods(rust));
    hide_times(&mods(first));
    assert_eq!(folders(&mods(rust)), folders(&mods(first)), "different folders");
    assert_same_files(&mods(rust), &mods(first));
}

fn scan(side: &Path) -> Vec<ModInfo> {
    let mut found = scan_mod_directory(&mods(side), &TrackedMods::load(&app(side).join("installed_ll_mods.json"), "ck3"));
    found.sort_by(|a, b| a.filename.cmp(&b.filename));
    found
}

// ---------------------------------------------------------------- installing

type Files<'a> = &'a [(&'a str, &'a [u8])];

/// Archives with the layouts mods really come in. A name ending in / is an empty folder.
const LAYOUTS: &[(&str, Files)] = &[
    ("in a folder", &[
        ("Cool Mod/descriptor.mod", b"\xEF\xBB\xBFversion=\"2.1\" # newest\r\ntags={\r\n\t\"Gameplay\"\r\n}\r\nname=\"Cool: Mod?\"\r\nsupported_version=\"1.12.*\"\r\n"),
        ("Cool Mod/common/a.txt", b"a = { b = 1 }\n"),
        ("Cool Mod/localization/\u{e9}t\u{e9} \u{65e5}\u{672c}.yml", b"\xEF\xBB\xBFl_english:\n"),
        ("Cool Mod/empty/", b""),
    ]),
    ("Flat_1.2", &[("descriptor.mod", b"version=\"1.2\""), ("events/x.txt", b"x")]),
    ("beside its mod file", &[
        ("Pack/Thing.mod", b"name=\"Thing\"\npath=\"mod/Thing\"\n"),
        ("Pack/Thing/descriptor.mod", b"name=\"Thing\"\nversion=\"3\"\n\npath=\"C:/Users/author/mod/thing\"\npicture=\"t.png\"\nreplace_path=\"common/x\""),
        ("Pack/readme.txt", b"hi"),
    ]),
    ("several", &[
        ("b/descriptor.mod", b"name=\"Same\"\nversion=\"1\"\n"),
        ("a/descriptor.mod", b"name=\"same\"\nversion=\"2\"\n"),
        ("deep/er/c/DESCRIPTOR.MOD", b"name=\"  Third   mod. \"\n"),
        ("a/inner/descriptor.mod", b"name=\"Part of a\"\n"),
        ("v3/.metadata/metadata.json", b"\xEF\xBB\xBF{\"name\":\" New Style \",\"version\":2.5,\"supported_game_version\":\"1.9.*\"}"),
        ("v3/in_game/x.txt", b"x"),
    ]),
    ("Broken.Json.v1", &[(".metadata/metadata.json", b"{\"name\":"), ("common/x.txt", b"x")]),
    ("latin", &[("f/descriptor.mod", b"name=\"Caf\xE9 #1\"\nversion=\"1\"\n"), ("f/common/x.txt", b"x")]),
    ("illegal name", &[("f/descriptor.mod", b"name=\"???\"\n"), ("f/common/x.txt", b"x")]),
    ("empty descriptor", &[("Folder Name/descriptor.mod", b""), ("Folder Name/gfx/x.dds", b"DDS")]),
    ("not a mod", &[("readme.txt", b"hello")]),
];

fn fill(dir: &Path, files: Files) {
    for (name, bytes) in files {
        if name.ends_with('/') {
            fs::create_dir_all(dir.join(name)).unwrap();
        } else {
            write(dir.join(name), bytes);
        }
    }
}

/// Packs the contents of `from`, or returns false if the program for that type isn't installed.
fn pack(from: &Path, archive: &Path) -> bool {
    let ext = archive.extension().unwrap().to_str().unwrap();
    #[cfg(windows)]
    {
        let rar = Path::new(r"C:\Program Files\WinRAR\Rar.exe");
        let (program, args): (PathBuf, &[&str]) = match ext {
            "rar" if !rar.is_file() => return false,
            "rar" => (rar.into(), &["a", "-r", "-inul"]),
            "7z" => (seven_zip().unwrap(), &["a", "-r", "-bso0", "-bsp0"]),
            _ => {
                pack_zip(from, archive);
                return true;
            }
        };
        let done = Command::new(program).current_dir(from).args(args).arg(archive).arg("*").status().unwrap();
        assert!(done.success(), "could not pack {}", archive.display());
        true
    }
    #[cfg(not(windows))]
    {
        match ext {
            "rar" => false,
            "7z" => {
                let Some(program) = seven_zip() else { return false };
                let done = Command::new(program).current_dir(from).args(["a", "-r", "-bso0", "-bsp0"]).arg(archive).arg("*").status().unwrap();
                assert!(done.success(), "could not pack {}", archive.display());
                true
            }
            _ => {
                pack_zip(from, archive);
                true
            }
        }
    }
}

/// Installs the archives one after another and compares every file with the first version's.
fn install_and_compare(name: &str, archives: &[PathBuf], start: impl Fn(&Path)) -> Vec<Result<usize, String>> {
    let dir = temp(name);
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    fs::create_dir_all(app(&rust)).unwrap();
    fs::create_dir_all(mods(&rust)).unwrap();
    start(&rust);
    copy_tree(&rust, &first);

    let signature = Map::from_iter([("source".into(), json!("archive")), ("game".into(), json!("ck3")), ("url".into(), Value::Null)]);
    let results: Vec<_> = archives.iter().map(|a| install::install(a, &mods(&rust), &app(&rust), &signature)).collect();
    let mine: Vec<Value> = results
        .iter()
        .map(|r| match r {
            Ok(all) => all.iter().map(|m| json!([m.name, m.version, m.supported_version, m.folder, m.file])).collect(),
            Err(_) => Value::Null,
        })
        .collect();

    assert_eq!(Value::Array(mine), recorded(name, &first));
    assert_same_mods(&rust, &first);
    assert_eq!(fs::read_dir(app(&rust).join("temp_extract")).unwrap().count(), 0, "temporary files left behind");
    fs::remove_dir_all(dir).unwrap();
    results.into_iter().map(|r| r.map(|all| all.len())).collect()
}

fn every_layout_as(kind: &str) {
    let source = temp(&format!("archives_{kind}"));
    let mut archives = Vec::new();
    for (name, files) in LAYOUTS {
        let folder = source.join(format!("from {name}"));
        fill(&folder, files);
        let archive = source.join(format!("{name}.{kind}"));
        if !pack(&folder, &archive) {
            eprintln!("SKIPPED: nothing here can create .{kind} files");
            return;
        }
        archives.push(archive);
    }
    let results = install_and_compare(&format!("install_{kind}"), &archives, |_| {});
    let counts: Vec<_> = results.iter().map(|r| r.as_ref().map_or(0, |n| *n)).collect();
    assert_eq!(counts, [1, 1, 1, 4, 1, 1, 1, 1, 0]);
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn zip_archives_install_the_same() {
    every_layout_as("zip");
}

#[test]
fn seven_zip_archives_install_the_same() {
    every_layout_as("7z");
}

#[test]
fn rar_archives_install_the_same() {
    every_layout_as("rar");
}

#[test]
fn installing_again_replaces_the_old_version() {
    let source = temp("archives_again");
    fill(&source.join("new"), &[("x/descriptor.mod", b"name=\"Mod\"\nversion=\"2\"\n"), ("x/new.txt", b"new")]);
    assert!(pack(&source.join("new"), &source.join("new.zip")));
    let results = install_and_compare("install_again", &[source.join("new.zip")], |side| {
        write(mods(side).join("Mod/old.txt"), b"old");
        write(mods(side).join("Mod.mod"), b"name=\"Mod\"\nversion=\"1\"\npath=\"mod/Mod\"\n");
        write(mods(side).join("Other/descriptor.mod"), b"name=\"Other\"\n");
    });
    assert_eq!(results, [Ok(1)]);
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn misnamed_archives_work_and_bad_ones_change_nothing() {
    let source = temp("archives_bad");
    fill(&source.join("m"), &[("m/descriptor.mod", b"name=\"M\"\n")]);
    assert!(pack(&source.join("m"), &source.join("m.7z")));
    fs::rename(source.join("m.7z"), source.join("really 7z.zip")).unwrap();
    write(source.join("garbage.zip"), b"PK\x03\x04 this is not a zip file");
    write(source.join("page.rar"), b"<html>Please sign in</html>");
    write(source.join("empty.7z"), b"");
    let files = ["really 7z.zip", "garbage.zip", "page.rar", "empty.7z", "missing.zip"].map(|f| source.join(f));
    let results = install_and_compare("install_bad", &files, |_| {});
    assert_eq!(results.iter().map(Result::is_ok).collect::<Vec<_>>(), [true, false, false, false, false]);
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn bad_archive_does_not_fall_back_to_tar() {
    let dir = temp("no_tar_fallback");
    fill(&dir.join("src"), &[("m/descriptor.mod", b"name=\"M\"\n")]);
    let archive = dir.join("corrupt.zip");
    assert!(pack(&dir.join("src"), &archive));
    // Corrupt the EOCD comment length so 7-Zip rejects it ("Unexpected end of archive")
    // while Windows tar.exe would still extract it if unpack() fell back on 7-Zip errors.
    let mut bytes = fs::read(&archive).unwrap();
    *bytes.last_mut().unwrap() ^= 0xFF;
    fs::write(&archive, bytes).unwrap();

    fs::create_dir_all(mods(&dir)).unwrap();
    let err = install::install(&archive, &mods(&dir), &app(&dir), &Map::new()).unwrap_err();
    assert!(err.contains("Could not unpack"), "{err}");
    assert_eq!(fs::read_dir(mods(&dir)).unwrap().count(), 0);
    assert_eq!(fs::read_dir(app(&dir).join("temp_extract")).unwrap().count(), 0);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn staged_safety_checks_reject_links_and_bombs() {
    let dir = temp("staged_safety");
    let (stage, outside) = (dir.join("stage"), dir.join("outside"));
    write(outside.join("secret.txt"), b"secret");
    write(stage.join("m/descriptor.mod"), b"name=\"M\"\n");
    write(stage.join("m/a.txt"), b"0123456789");

    assert_eq!(install::check_staged(&stage, 10, 100), Ok(()));
    assert!(install::check_staged(&stage, 1, 100).unwrap_err().contains("more than 1 files"));
    assert!(install::check_staged(&stage, 10, 5).unwrap_err().contains("more than 5 bytes"));

    let junction = stage.join("m").join("escape");
    #[cfg(windows)]
    {
        // NTFS directory junctions can be created without Administrator privileges.
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &junction).unwrap();
    }

    let err = install::check_staged(&stage, 100, 10_000).unwrap_err();
    assert!(err.contains("symbolic link or reparse point"), "{err}");
    #[cfg(windows)]
    fs::remove_dir(&junction).unwrap();
    #[cfg(unix)]
    fs::remove_file(&junction).unwrap();
    assert!(outside.join("secret.txt").is_file());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_archive_cannot_write_outside_the_mod_folder() {
    let dir = temp("escape");
    let mut bad = zip::ZipWriter::new(fs::File::create(dir.join("bad.zip")).unwrap());
    for name in ["m/descriptor.mod", "../../../../evil.txt", "m/../../../../evil.txt", "C:/evil.txt", "/evil.txt", "..\\..\\evil.txt"] {
        bad.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut bad, b"name=\"M\"\n").unwrap();
    }
    bad.finish().unwrap();
    fs::create_dir_all(mods(&dir)).unwrap();
    install::install(&dir.join("bad.zip"), &mods(&dir), &app(&dir), &Map::new()).unwrap();
    let escaped = |d: &Path| d.join("evil.txt").exists();
    assert!(!dir.ancestors().any(escaped) && !escaped(&mods(&dir)) && !escaped(&app(&dir)) && !escaped(&dir.join("docs")));
    assert_eq!(fs::read_dir(mods(&dir)).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_password_is_reported_instead_of_waited_for() {
    let Some(seven_zip) = seven_zip() else {
        eprintln!("SKIPPED: 7-Zip is not installed");
        return;
    };
    let dir = temp("password");
    write(dir.join("m/descriptor.mod"), b"name=\"M\"\n");
    for (archive, options) in [("a.zip", "-mx=1"), ("b.7z", "-mx=1"), ("c.7z", "-mhe=on")] {
        let done = Command::new(&seven_zip)
            .current_dir(&dir)
            .args(["a", "-bso0", "-bsp0", "-psecret", options, archive, "m"])
            .status()
            .unwrap();
        assert!(done.success());
        fs::create_dir_all(mods(&dir)).unwrap();
        let problem = install::install(&dir.join(archive), &mods(&dir), &app(&dir), &Map::new()).unwrap_err();
        assert!(problem.contains("password"), "{archive}: {problem}");
        assert_eq!(fs::read_dir(mods(&dir)).unwrap().count(), 0);
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Opens a file the way a running game does, so it cannot be moved or deleted.
#[cfg(windows)]
fn hold(file: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new().read(true).share_mode(1).open(file).unwrap()
}

#[cfg(windows)]
#[test]
fn a_mod_in_use_is_left_whole() {
    let dir = temp("in_use");
    write(dir.join("new/m/descriptor.mod"), b"name=\"Mod\"\nversion=\"2\"\n");
    assert!(pack(&dir.join("new"), &dir.join("new.zip")));
    write(mods(&dir).join("Mod/a.txt"), b"a");
    write(mods(&dir).join("Mod/b.txt"), b"b");
    write(mods(&dir).join("Mod.mod"), b"name=\"Mod\"\nversion=\"1\"\npath=\"mod/Mod\"\n");
    copy_tree(&mods(&dir), &dir.join("before"));

    let open = hold(&mods(&dir).join("Mod/b.txt"));
    let problem = install::install(&dir.join("new.zip"), &mods(&dir), &app(&dir), &Map::new()).unwrap_err();
    assert!(problem.contains("in use"), "{problem}");
    assert_same_files(&mods(&dir), &dir.join("before"));
    let problem = install::uninstall(&scan(&dir)[0], "ck3", &mods(&dir), "", &app(&dir)).unwrap_err();
    assert!(problem.contains("in use"), "{problem}");
    assert_same_files(&mods(&dir), &dir.join("before"));

    drop(open);
    for file in ["Mod/a.txt", "Mod.mod"] {
        let mut access = fs::metadata(mods(&dir).join(file)).unwrap().permissions();
        access.set_readonly(true);
        fs::set_permissions(mods(&dir).join(file), access).unwrap();
    }
    assert_eq!(install::uninstall(&scan(&dir)[0], "ck3", &mods(&dir), "", &app(&dir)), Ok(None));
    assert_eq!(fs::read_dir(mods(&dir)).unwrap().count(), 0);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn folder_names_match_the_first_version() {
    let names = ["Plain", " .dots. ", "a:b/c\\d*e?f\"g<h>i|j", "tab\there", "", "...", "  two   spaces ", "\u{65e5}\u{672c}\u{3000}x", "x. .", "a\u{a0}\u{a0}b"];
    let dir = temp("names");
    let first = recorded("folder_names", &dir);
    assert_eq!(json!(names.map(folder_name)), first);
    fs::remove_dir_all(dir).unwrap();
}

/// Written as it is, such a name makes the `.mod` file seem to end it at the first `"` inside.
#[test]
fn names_with_quotes_survive() {
    let side = temp("quotes");
    let dir = mods(&side);
    let about = br#"{"name":"The \"Great\" War","version":"1 \"b\""}"#;
    write(dir.join("loose/.metadata/metadata.json"), about);
    write(side.join("made/.metadata/metadata.json"), about);
    write(side.join("made/in_game/a.txt"), b"x");
    assert!(pack(&side.join("made"), &side.join("made.zip")));
    let made = install::install(&side.join("made.zip"), &dir, &app(&side), &Map::new()).unwrap();
    assert_eq!((made[0].name.as_str(), made[0].folder.as_str()), ("The \"Great\" War", "The Great War"));

    // The first scan writes the loose mod's file, the second reads it
    for _ in 0..2 {
        let found: BTreeSet<_> = scan(&side).into_iter().map(|m| (m.filename, m.name)).collect();
        let named = |file: &str| (file.to_owned(), "The 'Great' War".to_owned());
        assert_eq!(found, BTreeSet::from([named("The Great War.mod"), named("loose.mod")]));
    }
    assert_eq!(scan(&side).iter().map(|m| m.version.as_str()).collect::<BTreeSet<_>>(), BTreeSet::from(["1 'b'"]));
    fs::remove_dir_all(side).unwrap();
}

// ---------------------------------------------------------------- repairing

/// A mod folder with every kind of damage, and a Workshop folder.
fn damaged(side: &Path) {
    let m = mods(side);
    fs::create_dir_all(app(side)).unwrap();
    let ws = side.join("workshop/1158310");
    write(m.join("fine/descriptor.mod"), b"name=\"Fine\"\nversion=\"1\"\n");
    write(m.join("fine.mod"), b"name=\"Fine\"\nversion=\"1\"\npath=\"mod/fine\"\n");
    write(m.join("moved/descriptor.mod"), b"\xEF\xBB\xBFname=\"Moved\"\r\nversion=\"2\"\r\n\r\npath=\"mod/elsewhere\"\r\n");
    write(m.join("moved.mod"), b"name=\"Moved\"\nversion=\"1\"\npath=\"D:/gone/moved\"\n");
    write(m.join("By Name/descriptor.mod"), b"name=\"By: Name\"");
    write(m.join("other_file.mod"), b"name=\"By: Name\"\npath=\"mod/nowhere\"\n");
    write(m.join("no_inner/common/x.txt"), b"x");
    write(m.join("no_inner.mod"), "\u{feff}name=\"No inner \u{e9}\"\npath=\"mod/no_inner\"\ntags={ \"a\" }\n".as_bytes());
    write(m.join("lost.mod"), b"name=\"Lost\"\npath=\"mod/lost\"\n");
    write(ws.join("111/descriptor.mod"), b"name=\"Workshop\"\nversion=\"4\"\npicture=\"p.png\"\n");
    write(m.join("ugc_111.mod"), b"name=\"Old\"\npath=\"D:/old/111\"\nremote_file_id=\"111\"\n");
    write(ws.join("222/descriptor.mod"), b"tags={ \"x\" }\n");
    write(ws.join("222/.metadata/metadata.json"), b"{\"name\":\"From json\",\"version\":3,\"supported_game_version\":\"1.1\"}");
    write(ws.join("222/Thumbnail.png"), b"png");
    write(m.join("ugc_222.mod"), b"name=\"No id\"\n");
    write(ws.join("333/descriptor.mod"), b"");
    write(m.join("ugc_333.mod"), b"name=\"Empty\"\nremote_file_id=\"333\"\n");
    write(m.join("ugc_444.mod"), b"name=\"Unsubscribed\"\npath=\"D:/x/444\"\nremote_file_id=\"444\"\n");
}

#[test]
fn repairs_match_the_first_version() {
    let dir = temp("repair");
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    damaged(&rust);
    damaged(&first);
    let workshop = |side: &Path| side.join("workshop/1158310");

    let results: Vec<(String, bool)> = scan(&rust)
        .iter()
        .map(|m| (m.filename.clone(), install::repair(m, &mods(&rust), &workshop(&rust).to_string_lossy()).is_ok()))
        .collect();
    let theirs = recorded("repairs", &first);
    assert_eq!(json!(results), theirs);
    let failed: Vec<_> = results.iter().filter(|(_, ok)| !ok).map(|(f, _)| f.as_str()).collect();
    assert_eq!(failed, ["lost.mod", "ugc_444.mod"]);
    #[cfg(not(windows))]
    {
        // On case-sensitive Linux filesystems, `Thumbnail.png` keeps its actual case instead of matching `thumbnail.png`.
        let ugc_222 = mods(&first).join("ugc_222.mod");
        let text = fs::read_to_string(&ugc_222).unwrap();
        fs::write(&ugc_222, text.replace("picture=\"thumbnail.png\"", "picture=\"Thumbnail.png\"")).unwrap();
    }
    assert_same_files(&rust, &first);

    // Every repaired mod is found afterwards, and repairing again changes nothing
    copy_tree(&mods(&rust), &dir.join("once"));
    for m in scan(&rust) {
        assert_eq!(m.is_path_valid && m.content_folder.as_ref().is_some_and(|f| f.is_dir()), !failed.contains(&m.filename.as_str()), "{}", m.filename);
        let _ = install::repair(&m, &mods(&rust), &workshop(&rust).to_string_lossy());
    }
    assert_same_files(&mods(&rust), &dir.join("once"));
    fs::remove_dir_all(dir).unwrap();
}

/// Where this version does better than the first on purpose.
#[test]
fn repair_keeps_mods_stored_elsewhere_and_archives() {
    let dir = temp("repair_elsewhere");
    let outside = dir.join("My Mods/Project");
    write(outside.join("descriptor.mod"), b"name=\"Project\"\n");
    let path = outside.to_string_lossy().replace('\\', "/");
    let linked = format!("name=\"Project\"\npath=\"{path}\"\n");
    write(mods(&dir).join("project.mod"), linked.as_bytes());
    let zipped = b"name=\"Zipped\"\narchive=\"mod/zipped.zip\"\n";
    write(mods(&dir).join("zipped.mod"), zipped);
    write(mods(&dir).join("zipped.zip"), b"PK");
    // No newline at the end, and a version only in the metadata
    let ws = dir.join("ws");
    write(ws.join("5/descriptor.mod"), b"name=\"W\"");
    write(ws.join("5/.metadata/metadata.json"), b"{\"version\":\"7\"}");
    write(mods(&dir).join("ugc_5.mod"), b"name=\"W\"\n");

    for m in scan(&dir) {
        install::repair(&m, &mods(&dir), &ws.to_string_lossy()).unwrap();
    }
    let read = |f: &str| fs::read_to_string(mods(&dir).join(f)).unwrap().replace("\r\n", "\n");
    assert_eq!(read("project.mod"), linked);
    assert_eq!(read("zipped.mod").as_bytes(), zipped);
    assert!(read("ugc_5.mod").contains("name=\"W\"\nversion=\"7\"\n"), "{}", read("ugc_5.mod"));
    fs::remove_dir_all(dir).unwrap();
}

// ---------------------------------------------------------------- uninstalling

fn installed(side: &Path) {
    let m = mods(side);
    let ws = side.join("workshop/1158310");
    write(m.join("plain/descriptor.mod"), b"name=\"Plain\"\n");
    write(m.join("plain.mod"), b"name=\"Plain\"\npath=\"mod/plain\"\n");
    write(m.join("ll_one/x.txt"), b"x");
    write(m.join("ll_one.mod"), b"name=\"One\"\npath=\"mod/ll_one\"\n");
    write(m.join("ll_two/x.txt"), b"x");
    write(m.join("ll_two.mod"), b"name=\"Two\"\npath=\"mod/ll_two\"\n");
    write(m.join("ll_solo/x.txt"), b"x");
    write(m.join("ll_solo.mod"), b"name=\"Solo\"\npath=\"mod/ll_solo\"\n");
    write(m.join("lost.mod"), b"name=\"Lost\"\npath=\"mod/lost\"\n");
    write(m.join("keep/x.txt"), b"x");
    write(m.join("keep.mod"), b"name=\"Keep\"\npath=\"mod/keep\"\n");
    write(ws.join("111/descriptor.mod"), b"name=\"W\"\n");
    write(m.join("ugc_111.mod"), format!("name=\"W\"\npath=\"{}\"\nremote_file_id=\"111\"\n", ws.join("111").to_string_lossy().replace('\\', "/")).as_bytes());
    // Files that point somewhere uninstalling must never delete
    write(side.join("precious/thesis.txt"), b"years of work");
    write(m.join("outside.mod"), format!("name=\"Outside\"\npath=\"{}\"\n", side.join("precious").to_string_lossy().replace('\\', "/")).as_bytes());
    write(m.join("climbs.mod"), b"name=\"Climbs\"\npath=\"mod/../../precious\"\n");
    write(m.join("everything.mod"), b"name=\"Everything\"\npath=\"mod\"\n");
    write(m.join("workshop.mod"), format!("name=\"All of the Workshop\"\npath=\"{}\"\n", ws.to_string_lossy()).as_bytes());

    write(app(side).join("config.json"), json!({"active_game": "ck3", "games": {"ck3": {
        "data_path": side.join("docs"), "steam_workshop_path": ws, "binary_path": "", "steam_app_id": "1158310"}}}).to_string().as_bytes());
    let all: Vec<Value> = scan(side).iter().enumerate().map(|(i, m)| json!({"filename": m.filename, "enabled": i % 2 == 0})).collect();
    write(app(side).join("playsets.json"), json!({"games": {
        "ck3": {"active_playset": "A", "playsets": {"A": {"mods": all}, "B": {"mods": [all[0], {"filename": "keep.mod", "enabled": true}, all[3]]}}},
        "vic3": {"active_playset": "Default", "playsets": {"Default": {"mods": all}}},
    }}).to_string().as_bytes());
    write(app(side).join("installed_ll_mods.json"), json!({"games": {"ck3": {
        "10": {"title": "Caf\u{e9}", "local_folder": "ll_one", "local_mod_file": "ll_one.mod",
               "components": [{"folder": "ll_one", "mod_file": "ll_one.mod"}, {"folder": "LL_two", "mod_file": "ll_two.mod"}]},
        "11": {"title": "Solo", "local_folder": "ll_solo", "local_mod_file": "ll_solo.mod"},
        "12": {"title": "Keep", "local_folder": "keep", "local_mod_file": "keep.mod"},
    }, "vic3": {"11": {"title": "Other game", "local_folder": "ll_solo", "local_mod_file": "ll_solo.mod"}}}}).to_string().as_bytes());
}

#[test]
fn uninstalls_match_the_first_version_and_never_leave_the_managed_folders() {
    let dir = temp("uninstall");
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    installed(&rust);
    installed(&first);
    let workshop = rust.join("workshop/1158310").to_string_lossy().into_owned();

    let mut playsets = Playsets::load(&app(&rust), "ck3", None);
    let mut kept = Vec::new();
    for m in scan(&rust).iter().filter(|m| m.filename != "keep.mod") {
        if install::kept_folder(m, &mods(&rust), &workshop, &app(&rust)).is_some() {
            kept.push(m.filename.clone());
        }
        install::uninstall(m, "ck3", &mods(&rust), &workshop, &app(&rust)).map(|left| assert_eq!(left, None)).unwrap();
        playsets.remove_everywhere("ck3", &m.filename);
        antinomy::playsets::save_file(&playsets.file, &playsets.text()).unwrap();
    }
    assert_eq!(kept, ["climbs.mod", "everything.mod", "outside.mod", "workshop.mod"]);

    recorded("uninstalls", &first);
    for side in [&rust, &first] {
        assert!(side.join("precious/thesis.txt").is_file());
        assert!(side.join("workshop/1158310").is_dir());
        let left: BTreeSet<_> = fs::read_dir(mods(side)).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, BTreeSet::from(["keep".into(), "keep.mod".into()]));
        let _ = fs::remove_file(app(side).join("config.json"));
    }
    assert_same_files(&rust, &first);
    fs::remove_dir_all(dir).unwrap();
}
