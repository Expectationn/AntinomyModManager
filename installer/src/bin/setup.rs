//! The setup program. `--quiet` installs without asking; `--folder PATH` chooses another folder.
#![windows_subsystem = "windows"]

#[path = "../dialogs.rs"]
mod dialogs;

use std::process::{Command, ExitCode};

use antinomy_setup::{install, Place, NAME};

static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    let folder = args.iter().position(|a| a == "--folder").and_then(|i| args.get(i + 1)).map(|f| std::path::absolute(f).unwrap_or(f.into()));
    let Some(place) = Place::usual(folder) else { return ExitCode::FAILURE };

    let update = place.app().exists();
    let mut on_desktop = false;
    if !quiet {
        let version = env!("CARGO_PKG_VERSION");
        let text = format!(
            "Version {version}, for your Windows account only.\n\nFolder: {}\n\nYour playsets, settings and mods are not changed.",
            place.folder.display()
        );
        let (title, yes) = if update { (format!("Update {NAME}?"), "Update") } else { (format!("Install {NAME}?"), "Install") };
        let (go, tick) = dialogs::ask(&title, &text, yes, "Cancel", Some("Add a shortcut to the desktop"));
        if !go {
            return ExitCode::FAILURE;
        }
        on_desktop = tick;
    }
    loop {
        match install(&place, PAYLOAD, on_desktop) {
            Ok(()) => break,
            Err(e) if quiet => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            Err(e) => {
                if !dialogs::ask("The App Was Not Installed", &e, "Try Again", "Cancel", None).0 {
                    return ExitCode::FAILURE;
                }
            }
        }
    }
    if !quiet {
        let text = "You can open it from the Start menu. To remove it, use Installed apps in Windows' settings.";
        if dialogs::ask(&format!("{NAME} Is Ready"), text, "Open It Now", "Close", None).0 {
            if let Err(e) = Command::new(place.app()).current_dir(&place.folder).spawn() {
                dialogs::failed("The App Did Not Open", &e.to_string());
            }
        }
    }
    ExitCode::SUCCESS
}
