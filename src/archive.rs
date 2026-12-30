//! Unpacking zip, 7z and rar archives with 7-Zip, or a platform fallback (`tar.exe` on Windows,
//! `unzip` for `.zip` on Linux).

use std::fs;
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Archive type from the first bytes, whatever the file is called.
pub fn kind(file: &Path) -> Option<&'static str> {
    let mut head = [0u8; 6];
    fs::File::open(file).ok()?.read_exact(&mut head).ok()?;
    match head {
        [b'P', b'K', 3, 4, ..] => Some("zip"),
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C] => Some("7z"),
        [b'R', b'a', b'r', b'!', ..] => Some("rar"),
        _ => None,
    }
}

/// Unpacks `archive` into the existing empty folder `to`.
pub fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    let format_err = |problem: String| {
        if problem.to_lowercase().contains("password") {
            "it is protected with a password".to_owned()
        } else {
            problem
        }
    };
    if let Some(program) = find_7zip() {
        let mut command = Command::new(&program);
        // A password that is never right: without one, 7-Zip would ask for it and wait
        command.args(["x", "-y", "-bso0", "-bsp0", "-p-"]);
        if kind(archive) == Some("zip") {
            // How zip files name non-English files unless they say they use UTF-8.
            // On Linux, legacy p7zip (7z/7za 16.02) rejects -mcp=437; only pass it on Windows or 7zz.
            #[cfg(windows)]
            command.arg("-mcp=437");
            #[cfg(not(windows))]
            if program.file_name().and_then(|n| n.to_str()) == Some("7zz") {
                command.arg("-mcp=437");
            }
        }
        command.arg(format!("-o{}", to.display())).arg("--").arg(archive);
        return run(command).map_err(format_err);
    }

    #[cfg(windows)]
    {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut tar = Command::new(Path::new(&windows).join("System32\\tar.exe"));
        tar.arg("-xf").arg(archive).arg("-C").arg(to);
        run(tar).map_err(format_err)
    }

    #[cfg(not(windows))]
    {
        if kind(archive) == Some("zip") {
            let mut unzip = Command::new("unzip");
            unzip.args(["-o", "-q"]).arg(archive).arg("-d").arg(to);
            return run(unzip).map_err(format_err);
        }
        Err("7-Zip (7zz or 7z) is required to unpack this archive. Install 7zip or p7zip-full.".to_owned())
    }
}

fn run(mut command: Command) -> Result<(), String> {
    command.stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let out = command.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
    Err(if lines.is_empty() { format!("the archive could not be read ({})", out.status) } else { lines.join(" ") })
}

#[cfg(windows)]
fn find_7zip() -> Option<PathBuf> {
    let program = std::env::current_exe().ok();
    let beside = program.as_ref().and_then(|exe| Some(exe.parent()?.join("tools")));
    // When run by cargo: the exe is somewhere below the project
    let project = program.as_ref().and_then(|exe| exe.ancestors().find(|p| p.join("Cargo.toml").is_file()));
    let source_tree = project.map(|p| p.join("tools"));
    let installed = std::env::var_os("ProgramFiles").map(|p| Path::new(&p).join("7-Zip"));
    [beside, source_tree, installed].into_iter().flatten().map(|dir| dir.join("7z.exe")).find(|p| p.is_file())
}

#[cfg(not(windows))]
fn find_7zip() -> Option<PathBuf> {
    let program = std::env::current_exe().ok();
    let beside_dir = program.as_ref().and_then(|exe| exe.parent().map(Path::to_path_buf));
    let beside_tools = beside_dir.as_ref().map(|d| d.join("tools"));
    let project = program.as_ref().and_then(|exe| exe.ancestors().find(|p| p.join("Cargo.toml").is_file()));
    let source_tree = project.map(|p| p.join("tools"));

    let mut dirs: Vec<PathBuf> = [beside_tools, beside_dir, source_tree].into_iter().flatten().collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    for fallback in ["/usr/bin", "/usr/local/bin"] {
        let p = PathBuf::from(fallback);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }

    let is_executable = |p: &Path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        }
        #[cfg(not(unix))]
        {
            p.is_file()
        }
    };

    for dir in dirs {
        for bin in ["7zz", "7z", "7za"] {
            let candidate = dir.join(bin);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_reads_the_content_not_the_name() {
        let file = std::env::temp_dir().join(format!("antinomy_kind_{}.rar", std::process::id()));
        let cases: [(&[u8], Option<&str>); 5] = [
            (b"PK\x03\x04..", Some("zip")),
            (b"7z\xBC\xAF\x27\x1C", Some("7z")),
            (b"Rar!\x1A\x07", Some("rar")),
            (b"<html>", None),
            (b"PK", None),
        ];
        for (content, expected) in cases {
            fs::write(&file, content).unwrap();
            assert_eq!(kind(&file), expected);
        }
        fs::remove_file(file).unwrap();
    }
}
