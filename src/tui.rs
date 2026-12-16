//! The terminal loop: keys in, snapshots in, frames out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};

use crate::app::{App, UiEvent};
use crate::cli::Cli;
use crate::control::GuardConfig;
use crate::hw::{Hardware, SimHardware, SmcHardware};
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
    let worker = Worker::spawn(hw, GuardConfig::with_threshold(cli.guard));
    let theme = Theme::detect();

    let mut terminal = ratatui::try_init()?;
    let result = event_loop(&mut terminal, &mut app, &worker, &stop, cli.fps, &theme);
    // Joins the hardware thread, which hands every fan back to macOS.
    worker.shutdown();
    ratatui::restore();
    result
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
        if quit_at.is_none() && !worker.is_alive() {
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
