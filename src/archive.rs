//! Unpacking zip, 7z and rar archives with the 7-Zip the app ships in `tools`, or else with the
//! `tar.exe` that comes with Windows.

use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    let seven_zip = find_7zip().ok_or_else(|| "7-Zip was not found".to_owned()).and_then(|program| {
        let mut command = Command::new(program);
        // A password that is never right: without one, 7-Zip would ask for it and wait
        command.args(["x", "-y", "-bso0", "-bsp0", "-p-"]);
        if kind(archive) == Some("zip") {
            // How zip files name non-English files unless they say they use UTF-8
            command.arg("-mcp=437");
        }
        command.arg(format!("-o{}", to.display())).arg("--").arg(archive);
        run(command)
    });
    let Err(problem) = seven_zip else { return Ok(()) };
    if problem.to_lowercase().contains("password") {
        return Err("it is protected with a password".to_owned());
    }

    let _ = fs::remove_dir_all(to);
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut tar = Command::new(Path::new(&windows).join("System32\\tar.exe"));
    tar.arg("-xf").arg(archive).arg("-C").arg(to);
    run(tar).map_err(|_| problem)
}

fn run(mut command: Command) -> Result<(), String> {
    let out = command.stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
    Err(if lines.is_empty() { format!("the archive could not be read ({})", out.status) } else { lines.join(" ") })
}

fn find_7zip() -> Option<PathBuf> {
    let program = std::env::current_exe().ok();
    let beside = program.as_ref().and_then(|exe| Some(exe.parent()?.join("tools")));
    // When run by cargo: the exe is somewhere below the project
    let project = program.as_ref().and_then(|exe| exe.ancestors().find(|p| p.join("Cargo.toml").is_file()));
    let source_tree = project.map(|p| p.join("tools"));
    let installed = std::env::var_os("ProgramFiles").map(|p| Path::new(&p).join("7-Zip"));
    [beside, source_tree, installed].into_iter().flatten().map(|dir| dir.join("7z.exe")).find(|p| p.is_file())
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
