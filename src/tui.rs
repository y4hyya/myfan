//! The terminal loop: keys in, snapshots in, frames out.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};

use crate::app::{App, UiEvent};
use crate::cli::Cli;
use crate::control::GuardConfig;
use crate::hw::{Hardware, SimHardware, SmcHardware, fan_list};
use crate::safety;
use crate::ui::fx::{Fx, QUIT_MS};
use crate::ui::{self, theme::Theme};
use crate::worker::Worker;

pub fn run(cli: &Cli) -> Result<()> {
    let hw: Box<dyn Hardware> = if cli.demo {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        Box::new(SimHardware::new(seed))
    } else {
        Box::new(SmcHardware::open()?)
    };
    let writable = hw.can_write();
    if !cli.demo && writable {
        safety::install_panic_hook();
    }
    let stop = safety::shutdown_flag()?;
    let mut app = App::new(hw.label(), hw.fan_count(), writable, cli.demo, !cli.no_anim);
    let worker = Worker::spawn(hw, GuardConfig::with_threshold(cli.guard), stop.clone());
    spawn_watchdog(stop.clone(), worker.done_flag(), !cli.demo && writable);
    let theme = Theme::detect();

    let mut terminal = ratatui::try_init()?;
    let result = event_loop(&mut terminal, &mut app, &worker, &stop, cli.fps, &theme);
    // Joins the hardware thread, which hands every fan back to macOS.
    let unrestored = worker.shutdown();
    ratatui::restore();
    if !unrestored.is_empty() {
        bail!("{} may still be in manual mode. Run: sudo myfan reset", fan_list(&unrestored));
    }
    result
}

/// A closed terminal can wedge crossterm's input reader for good, so the UI thread can't be
/// trusted to notice a signal. This thread can: once a signal arrives it waits for the hardware
/// thread to hand the fans back (or does it itself), gives the normal exit a moment, then ends
/// the process.
fn spawn_watchdog(stop: Arc<AtomicBool>, done: Arc<AtomicBool>, real_fans: bool) {
    let _ = thread::Builder::new().name("myfan-watchdog".into()).spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if !done.load(Ordering::SeqCst) && real_fans {
            let _ = safety::restore_all_auto();
        }
        thread::sleep(Duration::from_millis(500));
        ratatui::restore();
        std::process::exit(1);
    });
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    worker: &Worker,
    stop: &AtomicBool,
    fps: u16,
    theme: &Theme,
) -> Result<()> {
    let frame = if app.animate { Duration::from_secs_f32(1.0 / fps as f32) } else { Duration::from_millis(100) };
    let mut fx = Fx::new(app.animate, *theme);
    let mut quit_at: Option<Instant> = None;
    let mut last = Instant::now();
    loop {
        let mut timeout = frame.saturating_sub(last.elapsed());
        while event::poll(timeout)? {
            if let Event::Key(key) = event::read()?
                && quit_at.is_none()
            {
                for cmd in app.on_key(key) {
                    worker.send(cmd);
                }
            }
            timeout = Duration::ZERO;
        }
        // A signal (closed pane, kill) skips the fade: get out promptly.
        let signalled = stop.load(Ordering::Relaxed);
        if signalled && !app.quit {
            app.quit = true;
            app.events.push(UiEvent::Quit);
        }
        for snapshot in worker.drain() {
            app.on_snapshot(snapshot);
        }
        // On a signal the hardware thread stops by itself; only an unexpected stop is an error.
        if !app.quit && !worker.is_alive() {
            bail!("the hardware thread stopped unexpectedly; the fans were handed back to macOS");
        }

        let now = Instant::now();
        let dt = now.duration_since(last);
        last = now;
        app.tick(dt.as_secs_f32());
        terminal.draw(|f| {
            let screen = f.area();
            let areas = ui::draw(f, app, theme);
            fx.handle(&app.events, &areas, app, screen);
            fx.process(dt, f.buffer_mut(), screen);
        })?;
        app.events.clear();

        if app.quit {
            // Hand the fans back right away; the fade plays while that happens.
            let since = *quit_at.get_or_insert_with(|| {
                worker.request_stop();
                now
            });
            let fade_over = since.elapsed() >= Duration::from_millis(QUIT_MS as u64 + 60);
            if signalled || !fx.running() || fade_over {
                return Ok(());
            }
        }
    }
}
