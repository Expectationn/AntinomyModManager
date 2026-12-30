//! Runs the app without a window and takes clicks from standard input, for tests that must not disturb
//! whoever uses the PC. Only in builds with the `headless` feature, where nothing is opened in Explorer either.
//!
//! One command per line: `click X Y`, `press X Y`, `move X Y`, `release X Y`, `scroll X Y AMOUNT`, `type TEXT`, `key NAME`, `size W H`,
//! `wait MS`, `shot FILE.png`, `quit`.

use std::collections::VecDeque;
use std::io::BufRead;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, EventLoopProxy, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{EventLoopError, LogicalPosition, PhysicalSize, PlatformError, Rgb8Pixel, SharedPixelBuffer, SharedString};

enum Message {
    Run(Box<dyn FnOnce() + Send>),
    Command(String),
    Quit,
}

struct Proxy(Sender<Message>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.0.send(Message::Quit).map_err(|_| EventLoopError::EventLoopTerminated)
    }

    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.send(Message::Run(event)).map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    messages: Receiver<Message>,
    sender: Sender<Message>,
}

pub fn install() -> Result<(), Box<dyn std::error::Error>> {
    let (sender, messages) = mpsc::channel();
    let commands = sender.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if commands.send(Message::Command(line)).is_err() {
                return;
            }
        }
        let _ = commands.send(Message::Command("quit".into()));
    });
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(1280, 820));
    platform::set_platform(Box::new(Headless { window, messages, sender }))?;
    Ok(())
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.sender.clone())))
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        self.window.dispatch_event(WindowEvent::WindowActiveChanged(true));
        // Commands wait for `wait`, everything else runs at once
        let (mut commands, mut resume) = (VecDeque::new(), Instant::now());
        loop {
            platform::update_timers_and_animations();
            if Instant::now() >= resume {
                if let Some(command) = commands.pop_front() {
                    let command: String = command;
                    if command == "quit" {
                        return Ok(());
                    }
                    resume = Instant::now() + self.run(&command);
                    println!("done {command}");
                    continue;
                }
            }
            match self.messages.recv_timeout(Duration::from_millis(5)) {
                Ok(Message::Run(event)) => event(),
                Ok(Message::Command(command)) => commands.push_back(command),
                Ok(Message::Quit) => return Ok(()),
                Err(_) => {}
            }
        }
    }
}

impl Headless {
    /// Runs one command, and returns how long to let the app work before the next one.
    fn run(&self, line: &str) -> Duration {
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let numbers: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
        let at = |i: usize| numbers.get(i).copied().unwrap_or_default();
        let position = LogicalPosition::new(at(0), at(1));
        let send = |event| self.window.dispatch_event(event);
        let press = |text: SharedString| {
            send(WindowEvent::KeyPressed { text: text.clone() });
            send(WindowEvent::KeyReleased { text });
        };
        let button = PointerEventButton::Left;
        match name {
            "move" => send(WindowEvent::PointerMoved { position }),
            "click" => {
                self.shot(None); // Places everything first
                send(WindowEvent::PointerMoved { position });
                send(WindowEvent::PointerPressed { position, button });
                send(WindowEvent::PointerReleased { position, button });
            }
            "press" => {
                self.shot(None);
                send(WindowEvent::PointerMoved { position });
                send(WindowEvent::PointerPressed { position, button });
            }
            "release" => send(WindowEvent::PointerReleased { position, button }),
            "scroll" => send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: at(2) }),
            "type" => rest.replace("\\n", "\n").chars().for_each(|c| press(c.into())),
            "key" => match rest {
                "Return" => press(Key::Return.into()),
                "Escape" => press(Key::Escape.into()),
                "Backspace" => press(Key::Backspace.into()),
                "SelectAll" => {
                    send(WindowEvent::KeyPressed { text: Key::Control.into() });
                    press("a".into());
                    send(WindowEvent::KeyReleased { text: Key::Control.into() });
                }
                other => println!("unknown key {other}"),
            },
            "size" => self.window.set_size(PhysicalSize::new(at(0) as u32, at(1) as u32)),
            "wait" => return Duration::from_millis(at(0) as u64),
            "shot" => self.shot(Some(rest)),
            other => println!("unknown command {other}"),
        }
        Duration::from_millis(30)
    }

    /// Draws the window, and saves the picture if a file is given.
    fn shot(&self, file: Option<&str>) {
        let size = self.window.size();
        let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(size.width, size.height);
        // The first drawing can change the layout of lists, so draw twice
        for _ in 0..2 {
            self.window.request_redraw();
            self.window.draw_if_needed(|renderer| {
                renderer.render(pixels.make_mut_slice(), size.width as usize);
            });
        }
        if let Some(file) = file {
            if let Err(e) = image::save_buffer(file, pixels.as_bytes(), size.width, size.height, image::ColorType::Rgb8) {
                println!("{file} could not be saved: {e}");
            }
        }
    }
}
