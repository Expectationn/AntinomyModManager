//! Antinomy Mod Manager: the app and its browser process.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod bench;
#[cfg(feature = "headless")]
mod headless;

use std::io::Write;
use std::time::Instant;

use antinomy::browser;
use antinomy::lock;
use slint::ComponentHandle;
#[cfg(windows)]
use windows::core::{w, HSTRING};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION};

fn run_browser_process(args: &[String]) -> Result<(), String> {
    let page_url = args.first().ok_or("missing page address")?.clone();
    let site = page_url.split("/files/").next().unwrap_or(&page_url).trim_end_matches('/');
    let login_url = format!("{site}/login/");
    let profile_dir = app::browser_dir("webview");
    std::fs::create_dir_all(&profile_dir).map_err(|e| e.to_string())?;
    browser::run(browser::Args { page_url, login_url, profile_dir })
}

/// Tells the user that another instance of the app is already running.
fn show_already_running() {
    let text = "Antinomy Mod Manager is already open.";
    #[cfg(windows)]
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Antinomy Mod Manager"), MB_ICONINFORMATION);
    }
    #[cfg(not(windows))]
    {
        eprintln!("Antinomy Mod Manager: {text}");
        let has_display = std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
        if !cfg!(feature = "headless") && has_display {
            let _ = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Info)
                .set_title("Antinomy Mod Manager")
                .set_description(text)
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
        }
    }
}

/// Adds crashes to `crash.log`.
fn log_crashes() {
    let show = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |crash| {
        show(crash);
        let log = app::app_data_dir().join("crash.log");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(file, "\n--- Crash ---\n{crash}");
        }
    }));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    log_crashes();
    if args.first().map(String::as_str) == Some("--web") {
        if let Err(e) = run_browser_process(&args[1..]) {
            println!("{}", serde_json::json!({ "event": "broken", "text": e }));
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--bench") {
        let app = app::open(Some(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(0)))?;
        bench::run(&app, started);
        app.run()?;
        return Ok(());
    }

    #[cfg(feature = "headless")]
    {
        // Never on the real settings
        std::env::var_os("ANTINOMY_APP_DATA").ok_or("ANTINOMY_APP_DATA must point at a copy of the settings")?;
        headless::install()?;
    }
    let folder = app::app_data_dir();
    let Some(_only_copy) = lock::take(&folder)? else {
        show_already_running();
        return Ok(());
    };
    let app = app::open(None)?;
    app.run()?;
    app::close();
    Ok(())
}
