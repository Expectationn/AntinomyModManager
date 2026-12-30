//! Removes the app. A program can't delete itself, so this one continues from a copy in the temporary folder.
#![windows_subsystem = "windows"]

#[path = "../dialogs.rs"]
mod dialogs;

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use antinomy_setup::{uninstall, Place, APP, NAME};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    let from = args.iter().position(|a| a == "--from").and_then(|i| args.get(i + 1)).map(PathBuf::from);

    let Some(folder) = from else {
        let Ok(program) = std::env::current_exe() else { return ExitCode::FAILURE };
        let Some(folder) = program.parent().filter(|f| f.join(APP).is_file()) else {
            if !quiet {
                dialogs::failed("Nothing to Remove", &format!("{NAME} is not in this folder."));
            }
            return ExitCode::FAILURE;
        };
        let text = "Your playsets, settings and mods stay on this PC.";
        if !quiet && !dialogs::ask(&format!("Remove {NAME}?"), text, "Remove", "Cancel", None).0 {
            return ExitCode::FAILURE;
        }
        let copy = std::env::temp_dir().join(format!("antinomy-uninstall-{}.exe", std::process::id()));
        let started = std::fs::copy(&program, &copy)
            .and_then(|_| Command::new(&copy).arg("--from").arg(folder).args(quiet.then_some("--quiet")).current_dir(std::env::temp_dir()).spawn());
        return match started {
            Ok(_) => {
                // Best-effort cleanup of the temporary copy on next reboot (requires elevation on Windows).
                let _ = unsafe { MoveFileExW(&HSTRING::from(copy.as_path()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = std::fs::remove_file(&copy);
                if !quiet {
                    dialogs::failed("The App Was Not Removed", &e.to_string());
                }
                ExitCode::FAILURE
            }
        };
    };

    let Some(place) = Place::usual(Some(folder)) else { return ExitCode::FAILURE };
    let result = uninstall(&place);
    if !quiet {
        match &result {
            Ok(()) => dialogs::done(
                &format!("{NAME} Is Removed"),
                "Your playsets, settings and sign-ins are still in %LOCALAPPDATA%\\AntinomyModManager. Delete that folder to remove them too.",
            ),
            Err(e) => dialogs::failed("The App Was Not Removed Completely", e),
        }
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
