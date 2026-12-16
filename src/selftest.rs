//! `sudo myfan selftest`: spin one fan up, log it, hand it back to macOS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::hw::{FanMode, FanReading, Hardware, SmcHardware, clamp_rpm, hand_back, is_root};
use crate::{safety, units};

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Works,
    Reverted { after_secs: u32 },
    DidNotFollow,
}

/// Works when the fan ends within 15% of the request; a switch back to auto wins over both.
pub fn verdict(requested: f32, last: &FanReading, reverted_after: Option<u32>) -> Verdict {
    if let Some(after_secs) = reverted_after {
        Verdict::Reverted { after_secs }
    } else if (last.actual - requested).abs() <= requested * 0.15 {
        Verdict::Works
    } else {
        Verdict::DidNotFollow
    }
}

/// Holds a fan in manual mode; hands it back to auto when dropped, even on early return.
struct RestoreGuard<'a> {
    hw: &'a mut SmcHardware,
    fan: usize,
    armed: bool,
}

impl RestoreGuard<'_> {
    /// Stays armed until the hand-back is confirmed, so Drop tries again if this fails.
    fn restore(&mut self) -> Result<()> {
        hand_back(self.hw, self.fan)?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for RestoreGuard<'_> {
    fn drop(&mut self) {
        if self.armed && hand_back(self.hw, self.fan).is_err() {
            eprintln!("Fan {} may still be in manual mode. Run: sudo myfan reset", self.fan + 1);
        }
    }
}

fn row(label: &str, r: &FanReading) {
    let mode = match r.mode {
        FanMode::Auto => "auto",
        FanMode::Manual => "manual",
    };
    println!("{label:>8}   mode {mode:<6}   target {:>5}   actual {:>5}", units::rpm(r.target), units::rpm(r.actual));
}

/// Sleeps one second in small steps; returns true if a stop signal arrived.
fn wait_one_second(stop: &AtomicBool) -> bool {
    for _ in 0..10 {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        sleep(Duration::from_millis(100));
    }
    stop.load(Ordering::Relaxed)
}

pub fn run(fan_number: usize, rpm: f32, seconds: u32) -> Result<()> {
    if !is_root() {
        bail!("selftest needs root. Run: sudo myfan selftest");
    }
    let mut hw = SmcHardware::open()?;
    if !hw.controllable() {
        bail!("this Mac doesn't expose the fan keys myfan needs");
    }
    let fan = fan_number
        .checked_sub(1)
        .filter(|&f| f < hw.fan_count())
        .with_context(|| format!("there is no fan {fan_number}"))?;
    let stop = safety::shutdown_flag()?;

    let before = hw.read_fan(fan)?;
    let rpm = clamp_rpm(rpm, before.min, before.max);
    println!("Self-test: Fan {fan_number} to {} rpm for {seconds} s, then back to auto.", units::rpm(rpm));
    row("before", &before);

    let mut guard = RestoreGuard { hw: &mut hw, fan, armed: true };
    if let Err(e) = guard.hw.set_manual(fan, rpm) {
        println!("Write rejected: {e:#}");
        return Err(e);
    }

    let mut last = before;
    let mut reverted_after = None;
    for s in 1..=seconds {
        if wait_one_second(&stop) {
            println!("Interrupted.");
            break;
        }
        last = guard.hw.read_fan(fan)?;
        row(&format!("{s}s"), &last);
        if last.mode == FanMode::Auto && reverted_after.is_none() {
            reverted_after = Some(s);
        }
    }

    guard.restore().with_context(|| format!("Fan {fan_number} may still be in manual mode. Run: sudo myfan reset"))?;
    println!("Back on auto:");
    for s in 1..=3 {
        if wait_one_second(&stop) {
            break;
        }
        row(&format!("+{s}s"), &guard.hw.read_fan(fan)?);
    }

    match verdict(rpm, &last, reverted_after) {
        Verdict::Works => println!("Manual control works."),
        Verdict::Reverted { after_secs } => println!("macOS switched the fan back to auto after {after_secs}s."),
        Verdict::DidNotFollow => println!("The SMC accepted the writes but the fan did not follow."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::FanMode;

    fn reading(actual: f32, mode: FanMode) -> FanReading {
        FanReading { actual, min: 2317.0, max: 7826.0, target: 4000.0, mode }
    }

    #[test]
    fn verdict_works_when_close() {
        assert_eq!(verdict(4000.0, &reading(3890.0, FanMode::Manual), None), Verdict::Works);
    }

    #[test]
    fn verdict_reports_revert() {
        let v = verdict(4000.0, &reading(2400.0, FanMode::Auto), Some(3));
        assert_eq!(v, Verdict::Reverted { after_secs: 3 });
    }

    #[test]
    fn verdict_reports_no_follow() {
        assert_eq!(verdict(4000.0, &reading(2330.0, FanMode::Manual), None), Verdict::DidNotFollow);
    }
}
