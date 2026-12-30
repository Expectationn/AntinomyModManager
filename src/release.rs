//! Getting a mod ready to share: checks before release, and a `.zip` without development files.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::{NoExpand, Regex};
use serde_json::Value;
#[cfg(windows)]
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
#[cfg(windows)]
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::conflicts::folder_of;
use crate::install::is_in;
use crate::pyjson::{text_or_empty, with_suffix};
use crate::scan::ModInfo;
use crate::textfiles::{base_name, join_rel, read_any, walk};

/// Steam refuses larger previews.
const PREVIEW_LIMIT: u64 = 1024 * 1024;
const LEFT_OUT_FOLDERS: [&str; 6] = [".git", ".svn", ".vscode", ".idea", "__pycache__", "content_source"];
const LEFT_OUT_FILES: [&str; 4] = [".pdx_loader.json", "thumbs.db", ".ds_store", "desktop.ini"];
const LEFT_OUT_ENDINGS: [&str; 7] = [".bak", ".tmp", ".orig", ".swp", ".psd", ".blend", ".xcf"];

fn left_out(rel: &str) -> bool {
    let name = base_name(rel).to_lowercase();
    let folders = rel.rsplit_once('/').map_or("", |(folders, _)| folders);
    folders.split('/').any(|f| LEFT_OUT_FOLDERS.contains(&f))
        || LEFT_OUT_FILES.contains(&name.as_str())
        || LEFT_OUT_ENDINGS.iter().any(|e| name.ends_with(e))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Error,
    Warning,
    Ok,
}

pub fn check(m: &ModInfo) -> Vec<(Verdict, String)> {
    let Some(folder) = folder_of(m) else {
        return vec![(Verdict::Error, "The mod's content folder is missing on disk.".to_owned())];
    };
    let mut out = Vec::new();
    let (metadata, descriptor) = (folder.join(".metadata").join("metadata.json"), folder.join("descriptor.mod"));
    // Name, version, supported version
    let mut fields: Option<[String; 3]> = None;
    let mut picture = String::new();
    if metadata.is_file() {
        match serde_json::from_str::<Value>(&read_any(&metadata)) {
            Ok(v) if v.is_object() => {
                fields = Some(["name", "version", "supported_game_version"].map(|k| text_or_empty(&v[k])));
                picture = Some(text_or_empty(&v["picture"])).filter(|p| !p.is_empty()).unwrap_or_else(|| text_or_empty(&v["thumbnail"]));
            }
            _ => out.push((Verdict::Error, ".metadata/metadata.json is not valid JSON.".to_owned())),
        }
    } else if descriptor.is_file() {
        let text = read_any(&descriptor);
        let field = |key: &str| {
            let re = Regex::new(&format!(r#"(?m)^\s*{key}\s*=\s*"([^"]*)""#)).unwrap();
            re.captures(&text).map(|c| c[1].to_owned()).unwrap_or_default()
        };
        fields = Some(["name", "version", "supported_version"].map(field));
        picture = field("picture");
    } else {
        out.push((Verdict::Error, "No descriptor.mod or .metadata/metadata.json in the mod folder.".to_owned()));
    }
    for (value, label) in fields.iter().flatten().zip(["name", "version", "supported game version"]) {
        if value.trim().is_empty() {
            let verdict = if label == "name" { Verdict::Error } else { Verdict::Warning };
            out.push((verdict, format!("Descriptor has no {label}.")));
        }
    }

    let picture = if picture.is_empty() { "thumbnail.png" } else { &picture };
    let shown = base_name(&picture.replace('\\', "/")).to_owned();
    match fs::metadata(folder.join(picture)).ok().filter(|m| m.is_file()).map(|m| m.len()) {
        None => out.push((Verdict::Warning, format!("No thumbnail ({shown}); the launcher and Workshop show a blank image."))),
        Some(size) if size > PREVIEW_LIMIT => {
            let kb = size as f64 / 1024.0;
            out.push((Verdict::Error, format!("Thumbnail is {kb:.0} KB; Steam Workshop rejects previews over 1 MB.")));
        }
        Some(size) => {
            let kb = size as f64 / 1024.0;
            out.push((Verdict::Ok, format!("Thumbnail {shown} is {kb:.0} KB (Workshop limit 1 MB).")));
        }
    }

    let (junk, packed): (Vec<_>, Vec<_>) = walk(folder, &|_| false).into_iter().partition(|f| left_out(&f.rel));
    if let Some(first) = junk.first() {
        let text = format!("{} development file(s) will be left out of the package (e.g. {}).", junk.len(), first.rel);
        out.push((Verdict::Warning, text));
    }
    out.push((Verdict::Ok, format!("{} file(s) will be packaged.", packed.len())));
    out
}

/// The folder name of a mod, which its package uses too.
pub fn slug(m: &ModInfo) -> Option<String> {
    Some(m.content_folder.as_ref()?.file_name()?.to_string_lossy().into_owned())
}

/// Writes `<folder>/...` and `<folder>.mod` into a zip and returns how many files the mod has.
pub fn package(m: &ModInfo, to: &Path) -> Result<usize, String> {
    let (Some(folder), Some(slug)) = (folder_of(m), slug(m)) else {
        return Err("The mod's content folder is missing on disk.".to_owned());
    };
    // An earlier package stays until the new one is complete
    let unfinished = with_suffix(to, ".tmp");
    let write = || -> zip::result::ZipResult<usize> {
        let mut zip = ZipWriter::new(BufWriter::new(File::create(&unfinished)?));
        let mut count = 0;
        for f in walk(folder, &|name| LEFT_OUT_FOLDERS.contains(&name)) {
            if left_out(&f.rel) || f.path == to {
                continue;
            }
            let mut file = File::open(&f.path)?;
            let about = file.metadata()?;
            let options = SimpleFileOptions::default()
                .last_modified_time(about.modified().ok().and_then(zip_time).unwrap_or_default())
                .large_file(about.len() > u32::MAX as u64 / 2);
            zip.start_file(format!("{slug}/{}", f.rel), options)?;
            io::copy(&mut file, &mut zip)?;
            count += 1;
        }
        let outer = read_any(&m.full_path);
        if !outer.is_empty() {
            let options = SimpleFileOptions::default().last_modified_time(zip_time(SystemTime::now()).unwrap_or_default());
            zip.start_file(format!("{slug}.mod"), options)?;
            zip.write_all(outer_descriptor(&outer, &slug).as_bytes())?;
        }
        zip.finish()?.flush()?;
        Ok(count)
    };
    let done = write().map_err(|e| e.to_string()).and_then(|n| fs::rename(&unfinished, to).map(|()| n).map_err(|e| e.to_string()));
    done.map_err(|e| {
        let _ = fs::remove_file(&unfinished);
        format!("Could not write the package: {e}")
    })
}

/// The `.mod` file for another PC, where the mod is in the game's own mod folder.
fn outer_descriptor(text: &str, slug: &str) -> String {
    let path = Regex::new(r"(?m)^\s*path\s*=.*$").unwrap();
    let line = format!("path=\"mod/{slug}\"");
    if path.is_match(text) {
        path.replace_all(text, NoExpand(&line)).into_owned()
    } else {
        format!("{}\n{line}\n", text.trim_end())
    }
}

/// Zip files keep local times. Before 1980 there are none.
#[cfg(windows)]
fn zip_time(t: SystemTime) -> Option<zip::DateTime> {
    const TO_1970: u64 = 116_444_736_000_000_000;
    let ticks = TO_1970 + (t.duration_since(UNIX_EPOCH).ok()?.as_nanos() / 100) as u64;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    let part = |n: u16| n as u8;
    zip::DateTime::from_date_and_time(
        local.wYear, part(local.wMonth), part(local.wDay), part(local.wHour), part(local.wMinute), part(local.wSecond),
    )
    .ok()
}

/// Zip files keep local times. Before 1980 there are none.
#[cfg(unix)]
fn zip_time(t: SystemTime) -> Option<zip::DateTime> {
    let secs = i64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()? as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut local) }.is_null() {
        return None;
    }
    let year = u16::try_from(local.tm_year + 1900).ok()?;
    let month = u8::try_from(local.tm_mon + 1).ok()?;
    let day = u8::try_from(local.tm_mday).ok()?;
    let hour = u8::try_from(local.tm_hour).ok()?;
    let minute = u8::try_from(local.tm_min).ok()?;
    let second = u8::try_from(local.tm_sec.min(59)).ok()?;
    zip::DateTime::from_date_and_time(year, month, day, hour, minute, second).ok()
}

#[cfg(not(any(windows, unix)))]
fn zip_time(t: SystemTime) -> Option<zip::DateTime> {
    let secs = t.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let (year, month, day, hour, minute, second) = crate::install::unix_to_utc(secs);
    zip::DateTime::from_date_and_time(u16::try_from(year).ok()?, month, day, hour, minute, second).ok()
}

/// Where a mod's files are, for opening one that a report names.
pub fn file_in(m: &ModInfo, rel: &str) -> Option<std::path::PathBuf> {
    let normalized = rel.replace('\\', "/");
    if Path::new(&normalized).components().any(|c| matches!(c, Component::Prefix(_))) {
        return None;
    }
    let part = normalized.trim_start_matches('/');
    if part.is_empty()
        || Path::new(part)
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir))
    {
        return None;
    }
    let folder = m.content_folder.as_ref()?;
    let inside = join_rel(folder, part);
    if inside.is_file() && is_in(&inside, folder) && inside.file_name().is_some_and(|n| n.to_string_lossy() == base_name(part)) {
        return Some(inside);
    }
    if !part.contains('/') && m.full_path.is_file() && m.full_path.file_name().is_some_and(|n| n.to_string_lossy() == part) {
        return Some(m.full_path.clone());
    }
    None
}
