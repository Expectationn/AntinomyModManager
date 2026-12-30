//! A scan must find the same mods, and write the same `.mod` files, as in the app's first version.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use antinomy::scan::{scan_mod_directory, Source, TrackedMods};
use serde_json::{json, Value};

use common::{assert_same_files, copy_tree, recorded, temp, write};

fn rust_scan(mod_dir: &Path, tracker: &Path) -> Value {
    let norm = |p: &Option<PathBuf>| {
        p.as_ref().map(|p| p.to_string_lossy().replace('/', "\\").to_lowercase()).unwrap_or_default()
    };
    let mut rows: Vec<_> = scan_mod_directory(mod_dir, &TrackedMods::load(tracker, "ck3"))
        .iter()
        .map(|m| {
            let source = match m.source {
                Source::Steam => "steam",
                Source::LoversLab => "loverslab",
                Source::Site(_) | Source::Local => "local",
            };
            (m.filename.clone(), json!([m.filename, m.name, m.version, m.supported_version, m.remote_file_id, m.is_path_valid, norm(&m.thumbnail_path), source]))
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|r| r.1).collect()
}

/// The same rows with thumbnail paths under `from` moved to `to`.
fn relocate(rows: Value, from: &Path, to: &Path) -> Value {
    let key = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let mut rows = rows;
    for row in rows.as_array_mut().unwrap() {
        row[6] = json!(row[6].as_str().unwrap().replace('/', "\\").replace(&key(from), &key(to)));
    }
    rows
}

#[test]
fn scan_matches_the_first_version_on_awkward_mods() {
    let dir = temp("scan");
    let mods = dir.join("docs").join("mod");
    write(mods.join("plain.mod"), b"\xEF\xBB\xBFname=\"Plain #2\" # comment\nversion=\"1.0\"\npath=\"mod/plain\"\nsupported_version=\"1.18.*\"\n");
    write(mods.join("plain/cover.jpg"), b"x");
    write(mods.join("cp1252.mod"), b"name=\"Caf\xE9 \x96 Royal\"\npath=\"mod/nowhere\"\n");
    write(mods.join("ugc_99.mod"), b"name=\"Steam one\"\nremote_file_id=99\npath=\"mod/gone\"\n");
    write(mods.join("badid.mod"), b"name=\"Bad id\"\nremote_file_id=\"abc\"\narchive=\"mod/badid.zip\"\n");
    write(mods.join("badid.zip"), b"x");
    write(mods.join("replace.mod"), b"replace_path=\"history\"\nname=\"Replace\"\n");
    write(mods.join("replace/descriptor.mod"), b"name=\"inner\"\n");
    write(mods.join("empty.mod"), b"");
    write(mods.join("tracked.mod"), b"name=\"Tracked\"\npath=\"mod/tracked\"\n");
    write(mods.join("tracked/common/a.txt"), b"x");
    write(mods.join("signed.mod"), b"name=\"Signed\"\npath=\"mod/signed\"\n");
    write(mods.join("signed/.pdx_loader.json"), br#"{"signature":"pdx-mod-loader","source":"loverslab"}"#);
    write(mods.join("fake.mod"), b"name=\"Fake signature\"\npath=\"mod/fake\"\n");
    write(mods.join("fake/.pdx_loader.json"), br#"{"signature":"other","source":"loverslab"}"#);
    write(mods.join("loose_meta/.metadata/metadata.json"), br#"{"name":"Loose","version":2,"supported_game_version":"1.1","id":"77"}"#);
    write(mods.join("loose_meta/.metadata/thumbnail.png"), b"x");
    write(mods.join("loose_desc/descriptor.mod"), b"version=\"3\"\npicture=\"pic.png\"\n");
    write(mods.join("loose_desc/pic.png"), b"x");
    write(mods.join("loose_plain/Common/a.txt"), b"x");
    write(mods.join("not_a_mod/readme.txt"), b"x");
    write(mods.join(".hidden/common/a.txt"), b"x");
    let tracker = dir.join("tracker.json");
    write(tracker.clone(), br#"{"games":{"ck3":{"1":{"local_folder":"tracked","local_mod_file":"tracked.mod","components":[]}}}}"#);

    let copy = dir.join("first").join("docs").join("mod");
    copy_tree(&mods, &copy);
    let rust = rust_scan(&mods, &tracker);
    let first = recorded("scan", &dir);
    assert_eq!(rust, relocate(first, &copy, &mods));
    assert_eq!(rust.as_array().unwrap().len(), 11);
    assert_same_files(&mods, &copy);
    assert!(mods.join("loose_meta.mod").is_file(), "the scan creates missing .mod files");
    fs::remove_dir_all(dir).unwrap();
}
