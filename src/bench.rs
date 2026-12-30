//! `--bench [count]`: times the same actions as the Qt measurements, prints them and quits.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, PhysicalPosition, RenderingState, Timer, TimerMode};

use crate::app::ui::{App, Mods, Playsets, Shell, Tab};

const ROW_PX: f32 = 72.0;
const FRAMES: usize = 60;

#[derive(Default)]
struct Frames {
    began: Option<Instant>,
    first_seen: bool,
    ms: Vec<f64>,
}

thread_local! {
    static FRAMES_LOG: Rc<RefCell<Frames>> = Rc::default();
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Leaves only a sliver of the window on screen (Windows does not draw fully hidden windows) and
/// reports the first frame.
fn prepare(app: &App, started: Instant) {
    app.window().set_position(PhysicalPosition::new(-1270, 40));
    let log = FRAMES_LOG.with(Rc::clone);
    let hooked = app.window().set_rendering_notifier(move |state, _| {
        let mut f = log.borrow_mut();
        match state {
            RenderingState::BeforeRendering => f.began = Some(Instant::now()),
            RenderingState::AfterRendering => {
                if let Some(t) = f.began.take() {
                    f.ms.push(ms(t));
                }
                if !std::mem::replace(&mut f.first_seen, true) {
                    println!("first-frame {:.0} ms after main()", ms(started));
                }
            }
            _ => {}
        }
    });
    if hooked.is_err() {
        println!("this renderer does not report frames");
    }
}

/// Runs the timed actions once previews have had time to load, then quits.
pub fn run(app: &App, started: Instant) {
    prepare(app, started);
    let weak = app.as_weak();
    Timer::single_shot(Duration::from_millis(1500), move || {
        let app = weak.unwrap();
        timed_actions(&app);
        live_scroll(&app);
    });
}

fn draw(app: &App) {
    app.window().take_snapshot().expect("snapshot");
}

fn timed_actions(app: &App) {
    let (shell, playsets, mods) = (app.global::<Shell>(), app.global::<Playsets>(), app.global::<Mods>());
    println!("rows {} playset, {} mods", playsets.get_rows().row_count(), mods.get_rows().row_count());
    let time = |what: &str, act: &dyn Fn()| {
        let t = Instant::now();
        act();
        draw(app);
        println!("{what} {:.1} ms", ms(t));
    };
    draw(app);
    time("redraw-only", &|| {});
    time("open-mods-tab", &|| shell.set_tab(Tab::Mods));
    let search = |text: &'static str| {
        let mods = app.global::<Mods>();
        move || {
            mods.set_query(text.into());
            mods.invoke_refresh();
        }
    };
    time("search-filter", &search("a 1"));
    time("search-clear", &search(""));
    time("open-playsets-tab", &|| shell.set_tab(Tab::Playsets));
    time("select-all", &|| playsets.invoke_select_all());
    time("clear-selection", &|| playsets.invoke_clear_selection());
    let first = playsets.get_rows().row_data(0).map(|r| r.file).unwrap_or_default();
    time("move-to-bottom", &|| playsets.invoke_move_row(first.clone(), crate::app::ui::Edge::Bottom));
    time("undo", &|| playsets.invoke_undo());
    if let Some(dir) = std::env::var_os("ANTINOMY_TRIAL_SHOTS") {
        for (tab, name) in [(Tab::Mods, "mods"), (Tab::Adult, "adult"), (Tab::Settings, "settings"), (Tab::Playsets, "playsets")] {
            shell.set_tab(tab);
            let shot = app.window().take_snapshot().expect("snapshot");
            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
            image::save_buffer(path, shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8).expect("save picture");
        }
    }
}

/// Scrolls the visible window top to bottom and reports how long each real frame took to draw.
fn live_scroll(app: &App) {
    app.global::<Shell>().set_tab(Tab::Mods);
    draw(app);
    FRAMES_LOG.with(|l| l.borrow_mut().ms.clear());
    let distance = (app.global::<Mods>().get_rows().row_count() as f32 * ROW_PX - 640.0).max(0.0);
    let (weak, step) = (app.as_weak(), RefCell::new(0usize));
    let timer = Rc::new(Timer::default());
    let keep = timer.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let app = weak.unwrap();
        let mut i = step.borrow_mut();
        *i += 1;
        if *i <= FRAMES {
            app.global::<Mods>().set_scroll(-distance * *i as f32 / FRAMES as f32);
            return;
        }
        keep.stop();
        FRAMES_LOG.with(|l| {
            let mut t = l.borrow().ms.clone();
            t.sort_by(f64::total_cmp);
            if let (Some(mid), Some(max)) = (t.get(t.len() / 2), t.last()) {
                println!("scroll-frame median {mid:.1} ms, max {max:.1} ms, {} frames", t.len());
            }
        });
        let _ = slint::quit_event_loop();
    });
}
