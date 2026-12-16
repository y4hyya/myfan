//! The terminal loop: keys in, snapshots in, frames out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};

use crate::app::App;
use crate::cli::Cli;
use crate::control::GuardConfig;
use crate::hw::{Hardware, SimHardware, SmcHardware};
use crate::safety;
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
    let mut last = Instant::now();
    loop {
        let mut timeout = frame.saturating_sub(last.elapsed());
        while event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                for cmd in app.on_key(key) {
                    worker.send(cmd);
                }
            }
            timeout = Duration::ZERO;
        }
        if stop.load(Ordering::Relaxed) {
            app.quit = true;
        }
        for snapshot in worker.drain() {
            app.on_snapshot(snapshot);
        }
        if !worker.is_alive() {
            bail!("the hardware thread stopped unexpectedly; the fans were handed back to macOS");
        }

        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32();
        last = now;
        app.tick(dt);
        terminal.draw(|f| {
            ui::draw(f, app, theme);
        })?;
        app.events.clear();
        if app.quit {
            return Ok(());
        }
    }
}
