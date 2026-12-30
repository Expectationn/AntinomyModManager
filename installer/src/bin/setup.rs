//! The setup program. `--quiet` installs without asking; `--folder PATH` chooses another folder.
//! `--update` is how the app updates itself: it waits for the app to close, installs, and opens it again.
#![windows_subsystem = "windows"]

#[path = "../dialogs.rs"]
mod dialogs;

use std::process::{Command, ExitCode};
use std::time::Duration;

use antinomy_setup::{install, is_running, wait_until_closed, Place, NAME};

static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let (quiet, updating) = (has("--quiet"), has("--update"));
    let folder = args.iter().position(|a| a == "--folder").and_then(|i| args.get(i + 1)).map(|f| std::path::absolute(f).unwrap_or(f.into()));
    let Some(place) = Place::usual(folder) else { return ExitCode::FAILURE };

    if updating {
        wait_until_closed(&place, Duration::from_secs(60));
    }
    let update = place.app().exists();
    let mut on_desktop = false;
    if !quiet && !updating {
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
                let title = if updating { "The App Was Not Updated" } else { "The App Was Not Installed" };
                if !dialogs::ask(title, &e, "Try Again", "Cancel", None).0 {
                    // The version from before is still there
                    if updating && !is_running(&place) {
                        open(&place);
                    }
                    return ExitCode::FAILURE;
                }
            }
        }
    }
    if updating {
        open(&place);
    } else if !quiet {
        let text = "You can open it from the Start menu. To remove it, use Installed apps in Windows' settings.";
        if dialogs::ask(&format!("{NAME} Is Ready"), text, "Open It Now", "Close", None).0 {
            open(&place);
        }
    }
    ExitCode::SUCCESS
}

fn open(place: &Place) {
    if let Err(e) = Command::new(place.app()).current_dir(&place.folder).spawn() {
        dialogs::failed("The App Did Not Open", &e.to_string());
    }
}
