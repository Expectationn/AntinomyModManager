//! Helpers for the tests, many of which compare with what the app's first version did.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Finds a 7-Zip executable usable by tests on the current platform.
pub fn seven_zip() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(repo().join("tools/7z.exe"))
    }
    #[cfg(not(windows))]
    {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        for fallback in ["/usr/bin", "/usr/local/bin"] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
        for dir in dirs {
            for bin in ["7zz", "7z", "7za"] {
                let candidate = dir.join(bin);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// Packs the contents of `from` into a `.zip` archive at `archive`.
pub fn pack_zip(from: &Path, archive: &Path) {
    if let Some(program) = seven_zip() {
        let done = std::process::Command::new(program)
            .current_dir(from)
            .args(["a", "-tzip", "-r", "-bso0", "-bsp0"])
            .arg(archive)
            .arg("*")
            .status()
            .unwrap();
        assert!(done.success(), "could not pack {}", archive.display());
        return;
    }
    let mut writer = zip::ZipWriter::new(fs::File::create(archive).unwrap());
    let mut todo = vec![from.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(from).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                writer.add_directory(format!("{rel}/"), zip::write::SimpleFileOptions::default()).unwrap();
                todo.push(path);
            } else {
                writer.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::Write::write_all(&mut writer, &fs::read(&path).unwrap()).unwrap();
            }
        }
    }
    writer.finish().unwrap();
}

/// How a path can be written, with what stands for it in the recordings.
fn spellings(dir: &Path) -> Vec<(String, &'static str)> {
    let dir = dir.to_string_lossy().into_owned();
    let lower = dir.to_lowercase();
    vec![
        (dir.replace('\\', "\\\\"), "<HERE-ESCAPED>"),
        (dir.replace('\\', "/"), "<HERE-SLASHES>"),
        (dir, "<HERE>"),
        (lower, "<HERE-LOWER>"),
    ]
}

fn map_texts(v: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::String(s) => Value::String(f(s)),
        Value::Array(a) => a.iter().map(|v| map_texts(v, f)).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), map_texts(v, f))).collect()),
        other => other.clone(),
    }
}

fn recording(name: &str) -> PathBuf {
    repo().join("tests/expected").join(format!("{name}.json"))
}

/// What the app's first version answered to the same input, as recorded in `tests/expected`. Also does to
/// the files in `data` what it did.
pub fn recorded(name: &str, data: &Path) -> Value {
    let text = fs::read_to_string(recording(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let spellings = spellings(data);
    let fill = |s: &str| spellings.iter().fold(s.to_owned(), |s, (path, sign)| s.replace(sign, path));
    let all: Value = serde_json::from_str(&text).unwrap();
    for gone in all["deleted"].as_array().unwrap().iter().rev() {
        let path = data.join(gone.as_str().unwrap());
        if path.is_dir() { fs::remove_dir(path) } else { fs::remove_file(path) }.unwrap();
    }
    for (file, content) in all["written"].as_object().unwrap() {
        let path = data.join(file);
        match content {
            Value::Null => fs::create_dir_all(path).unwrap(),
            Value::String(text) => write(path, fill(text).as_bytes()),
            hex => {
                let hex = hex["hex"].as_str().unwrap();
                write(path, &(0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect::<Vec<_>>());
            }
        }
    }
    map_texts(&all["said"], &fill)
}

/// `config.json` with a mark in place of the folders found on this PC, which differ from PC to PC.
pub fn undetected(text: &str) -> String {
    use antinomy::games::{self, GAMES};
    use antinomy::pyjson::{dumps, Layout};
    let lines = |v: &Value| dumps(v, Layout::Indent(4), true);
    let mut config: Value = serde_json::from_str(text).unwrap();
    assert_eq!(lines(&config), text.replace("\r\n", "\n"), "written in another style");
    for g in &GAMES {
        let cfg = &mut config["games"][g.id];
        let found = [
            ("steam_workshop_path", games::detect_workshop(g, cfg["binary_path"].as_str().unwrap())),
            ("data_path", games::detect_data_folder(g)),
            ("binary_path", games::detect_binary(g)),
        ];
        for (key, found) in found {
            if cfg[key] == found.as_str() {
                cfg[key] = "<found on this PC>".into();
            }
        }
    }
    lines(&config).replace('\n', "\r\n")
}

pub fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antinomy_trial_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn write(path: PathBuf, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).unwrap();
        }
    }
}

/// Every file under `dir` with its contents, by its path relative to `dir`.
fn contents(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for e in fs::read_dir(next).unwrap().flatten() {
            if e.path().is_dir() {
                todo.push(e.path());
            } else {
                let name = e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                out.insert(name, fs::read(e.path()).unwrap());
            }
        }
    }
    out
}

/// The first version ended a name at the first `"` inside it, as in this file. This one writes `'` there instead.
#[allow(dead_code)]
pub fn mend_quotes(mod_file: &Path) {
    let text = fs::read_to_string(mod_file).unwrap();
    assert!(text.contains(r#"name="From "meta"""#), "{text}");
    fs::write(mod_file, text.replace(r#""From "meta"""#, r#""From 'meta'""#)).unwrap();
}

/// Requires both folders to hold the same files, byte for byte. Paths inside a file that mention
/// its own folder count as equal.
pub fn assert_same_files(ours: &Path, theirs: &Path) {
    let (r, p) = (contents(ours), contents(theirs));
    assert_eq!(r.keys().collect::<Vec<_>>(), p.keys().collect::<Vec<_>>(), "different files");
    for (name, bytes) in &r {
        if bytes == &p[name] {
            continue;
        }
        let place = |b: &[u8], dir: &Path| {
            let dir = dir.to_string_lossy().into_owned();
            let text = String::from_utf8_lossy(b).into_owned();
            text.replace(&dir.replace('\\', "\\\\"), "<HERE>").replace(&dir.replace('\\', "/"), "<HERE>").replace(&dir, "<HERE>")
        };
        assert_eq!(place(bytes, ours), place(&p[name], theirs), "{name} differs");
    }
}
