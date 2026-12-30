//! The app's side of the browser process: starts it when a mod website is first needed, sends it commands,
//! and hands its answers to whoever asked.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_NOREMOVE, PM_QS_SENDMESSAGE};

use super::ui::App;
use super::{files, with, State};

type Then = Box<dyn FnOnce(&mut State, &App, Result<Value, String>)>;

const STOPPED: &str = "The browser stopped unexpectedly. Try again.";

#[derive(Default)]
pub struct Site {
    process: Option<(Child, ChildStdin)>,
    /// Tells messages of the current process from late ones of an earlier process.
    run: u64,
    last_id: i64,
    waiting: HashMap<i64, Then>,
    /// Why the process could not start, if it said so.
    broken: Option<String>,
}

impl Site {
    pub fn new_id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    /// Lets the browser close by itself, so it can save the sign-in.
    pub fn stop(&mut self) {
        let Some((mut process, commands)) = self.process.take() else { return };
        drop(commands);
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(3) {
            if !matches!(process.try_wait(), Ok(None)) {
                return;
            }
            // Taking its pages out of this window sends messages here, and waits until they are answered
            #[cfg(windows)]
            let _ = unsafe { PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = process.kill();
        let _ = process.wait();
    }

    fn start(&mut self, category: &str) -> std::io::Result<()> {
        files::check_webview()?;
        let mut command = Command::new(std::env::current_exe()?);
        command.args(["--web", category]).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut process = command.spawn()?;
        let (commands, output) = (process.stdin.take().expect("piped"), process.stdout.take().expect("piped"));
        self.run += 1;
        self.broken = None;
        self.process = Some((process, commands));
        let run = self.run;
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                let _ = slint::invoke_from_event_loop(move || {
                    with(|s, app| {
                        if s.site.run == run {
                            s.site_said(app, event);
                        }
                    });
                });
            }
            let _ = slint::invoke_from_event_loop(move || {
                with(|s, app| {
                    if s.site.run == run {
                        s.site_ended(app);
                    }
                });
            });
        });
        Ok(())
    }
}

impl State {
    /// Sends a command to the browser, starting it if needed.
    pub fn tell_site(&mut self, command: &Value) -> Result<(), String> {
        if self.site.process.is_none() {
            let category = self.first_category();
            self.site.start(&category).map_err(|e| format!("The browser could not start: {e}"))?;
        }
        let (_, commands) = self.site.process.as_mut().expect("just started");
        // If it ended a moment ago, its last message is still on the way and cleans up
        writeln!(commands, "{command}").and_then(|()| commands.flush()).map_err(|_| STOPPED.to_owned())
    }

    /// Sends a command that only matters while a site is open.
    pub fn tell_open_site(&mut self, command: &Value) {
        if self.site.process.is_some() {
            let _ = self.tell_site(command);
        }
    }

    /// Asks for a page of LoversLab: `{url, html}`, or `{file, disposition}` if it is a file.
    pub fn get_page(&mut self, app: &App, url: &str, then: impl FnOnce(&mut State, &App, Result<Value, String>) + 'static) {
        self.request(app, json!({ "do": "page", "url": url }), then);
    }

    pub fn get_picture(&mut self, app: &App, url: &str, file: &Path, then: impl FnOnce(&mut State, &App, Result<Value, String>) + 'static) {
        self.request(app, json!({ "do": "picture", "url": url, "file": file }), then);
    }

    fn request(&mut self, app: &App, mut command: Value, then: impl FnOnce(&mut State, &App, Result<Value, String>) + 'static) {
        let id = self.site.new_id();
        command["id"] = json!(id);
        match self.tell_site(&command) {
            Ok(()) => {
                self.site.waiting.insert(id, Box::new(then));
            }
            Err(e) => then(self, app, Err(e)),
        }
    }

    fn site_said(&mut self, app: &App, event: Value) {
        let text = event["text"].as_str().unwrap_or("").to_owned();
        match event["event"].as_str().unwrap_or("") {
            "reply" => {
                let Some(then) = event["id"].as_i64().and_then(|id| self.site.waiting.remove(&id)) else { return };
                let result = event["error"].as_str().map(str::to_owned).map_or(Ok(event), Err);
                then(self, app, result);
            }
            "attention" => self.site_needs_person(app, &text),
            "sign-in" => self.sign_in_ended(app, event["ok"] == true, &text),
            "broken" => self.site.broken = Some(text),
            _ => self.download_said(app, &event),
        }
    }

    fn site_ended(&mut self, app: &App) {
        if let Some((mut process, _)) = self.site.process.take() {
            let _ = process.wait();
        }
        let why = self.site.broken.take().unwrap_or_else(|| STOPPED.into());
        for (_, then) in std::mem::take(&mut self.site.waiting) {
            then(self, app, Err(why.clone()));
        }
        self.site_needs_person(app, "");
        self.sign_in_ended(app, false, "");
        self.site_downloads_lost(app, &why);
        self.sites_lost(app, &why);
    }
}
