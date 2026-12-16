//! Command-line parsing and the small one-shot commands.

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

use crate::hw::{FanMode, Hardware, SmcHardware, is_root};
use crate::{safety, units};

#[derive(Debug, Parser)]
#[command(name = "myfan", version, about = "Watch and drive your Mac's fans")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,

    /// Use simulated fans (no sudo needed)
    #[arg(long)]
    pub demo: bool,

    /// Animation frame rate
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(5..=120))]
    pub fps: u16,

    /// Turn animations off
    #[arg(long)]
    pub no_anim: bool,

    /// Thermal guard threshold in °C; 0 turns the guard off
    #[arg(long, default_value_t = 100.0)]
    pub guard: f32,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Print fans and temperatures
    Status,
    /// Hand every fan back to automatic control (needs sudo)
    Reset,
    /// Spin a fan up for a few seconds to check that control works (needs sudo)
    Selftest {
        /// Fan number, starting at 1
        #[arg(long, default_value_t = 1)]
        fan: usize,
        /// Target speed in rpm
        #[arg(long, default_value_t = 4000.0)]
        rpm: f32,
        /// How long to hold the speed
        #[arg(long, default_value_t = 10)]
        seconds: u32,
    },
}

pub fn status() -> Result<()> {
    let mut hw = SmcHardware::open()?;
    println!("{}", hw.label());
    for fan in 0..hw.fan_count() {
        let r = hw.read_fan(fan)?;
        let mode = match r.mode {
            FanMode::Auto => "auto",
            FanMode::Manual => "manual",
        };
        println!(
            "Fan {}   {:>5} rpm   {:<6}   target {:>5}   range {}–{}",
            fan + 1,
            units::rpm(r.actual),
            mode,
            units::rpm(r.target),
            units::rpm(r.min),
            units::rpm(r.max),
        );
    }
    let temps = hw.read_temps()?;
    println!("CPU {}   GPU {}", units::celsius(temps.cpu), units::celsius(temps.gpu));
    let control = match (hw.controllable(), is_root()) {
        (false, _) => "not supported on this Mac",
        (true, false) => "needs sudo",
        (true, true) => "available",
    };
    println!("Control: {control}");
    Ok(())
}

pub fn reset() -> Result<()> {
    if !is_root() {
        bail!("reset needs root. Run: sudo myfan reset");
    }
    let count = safety::restore_all_auto()?;
    let fans: Vec<String> = (1..=count).map(|n| format!("Fan {n}")).collect();
    let names = match fans.len() {
        0 => "No fans".to_string(),
        1 => fans[0].clone(),
        n => format!("{} and {}", fans[..n - 1].join(", "), fans[n - 1]),
    };
    let verb = if count == 1 { "is" } else { "are" };
    println!("{names} {verb} back on automatic control.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_defaults() {
        let cli = Cli::parse_from(["myfan"]);
        assert_eq!(cli.fps, 30);
        assert_eq!(cli.guard, 100.0);
        assert!(!cli.demo && !cli.no_anim);
        assert!(cli.cmd.is_none());
    }

    #[test]
    fn cli_parses_selftest_options() {
        let cli = Cli::parse_from(["myfan", "selftest", "--rpm", "5000"]);
        match cli.cmd {
            Some(Cmd::Selftest { fan, rpm, seconds }) => assert_eq!((fan, rpm, seconds), (1, 5000.0, 10)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn cli_rejects_silly_fps() {
        assert!(Cli::try_parse_from(["myfan", "--fps", "0"]).is_err());
        assert!(Cli::try_parse_from(["myfan", "--demo", "--fps", "60"]).is_ok());
    }
}
