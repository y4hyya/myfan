//! Fan hardware behind one trait: the real SMC and a simulator.

mod sim;
mod smc_hw;

pub use sim::SimHardware;
pub use smc_hw::SmcHardware;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanMode {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FanReading {
    pub actual: f32,
    pub min: f32,
    pub max: f32,
    pub target: f32,
    pub mode: FanMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Temps {
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
}

pub trait Hardware: Send {
    fn fan_count(&self) -> usize;
    fn read_fan(&mut self, fan: usize) -> anyhow::Result<FanReading>;
    fn read_temps(&mut self) -> anyhow::Result<Temps>;
    fn set_manual(&mut self, fan: usize, rpm: f32) -> anyhow::Result<()>;
    fn set_auto(&mut self, fan: usize) -> anyhow::Result<()>;
    fn can_write(&self) -> bool;
    fn label(&self) -> String;
}

pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// Hands a fan back to macOS: switch it to auto, confirm by reading the mode back, and retry
/// a couple of times on failure.
pub fn hand_back(hw: &mut dyn Hardware, fan: usize) -> anyhow::Result<()> {
    let mut last_error = None;
    for attempt in 0..3u64 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50 * attempt));
        }
        match hw.set_auto(fan).and_then(|()| hw.read_fan(fan)) {
            Ok(reading) if reading.mode == FanMode::Auto => return Ok(()),
            Ok(_) => last_error = Some(anyhow::anyhow!("Fan {} is still in manual mode", fan + 1)),
            Err(e) => last_error = Some(e),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Fan {} could not be handed back", fan + 1)))
}

/// "Fan 1", "Fan 1 and Fan 2", "Fan 1, Fan 2 and Fan 3".
pub fn fan_list(fans: &[usize]) -> String {
    let names: Vec<String> = fans.iter().map(|f| format!("Fan {}", f + 1)).collect();
    match names.len() {
        0 => "No fans".into(),
        1 => names[0].clone(),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

/// Clamps a requested rpm into `[min, max]`, tolerating broken ranges and NaN.
pub fn clamp_rpm(rpm: f32, min: f32, max: f32) -> f32 {
    let min = if min.is_finite() { min.max(0.0) } else { 0.0 };
    let max = if max.is_finite() { max.max(min) } else { min };
    if rpm.is_finite() { rpm.clamp(min, max) } else { min }
}

#[cfg(test)]
mod tests {
    use anyhow::{Result, bail};

    use super::*;

    /// One fan that refuses `set_auto` a number of times, or ignores it entirely.
    struct Stubborn {
        refusals: usize,
        ignores_auto: bool,
        mode: FanMode,
        set_auto_calls: usize,
    }

    impl Stubborn {
        fn new(refusals: usize, ignores_auto: bool) -> Stubborn {
            Stubborn { refusals, ignores_auto, mode: FanMode::Manual, set_auto_calls: 0 }
        }
    }

    impl Hardware for Stubborn {
        fn fan_count(&self) -> usize {
            1
        }
        fn read_fan(&mut self, _fan: usize) -> Result<FanReading> {
            Ok(FanReading { actual: 3000.0, min: 2317.0, max: 7826.0, target: 3000.0, mode: self.mode })
        }
        fn read_temps(&mut self) -> Result<Temps> {
            Ok(Temps::default())
        }
        fn set_manual(&mut self, _fan: usize, _rpm: f32) -> Result<()> {
            Ok(())
        }
        fn set_auto(&mut self, _fan: usize) -> Result<()> {
            self.set_auto_calls += 1;
            if self.refusals > 0 {
                self.refusals -= 1;
                bail!("SMC busy");
            }
            if !self.ignores_auto {
                self.mode = FanMode::Auto;
            }
            Ok(())
        }
        fn can_write(&self) -> bool {
            true
        }
        fn label(&self) -> String {
            "stub".into()
        }
    }

    #[test]
    fn hand_back_retries_until_auto() {
        let mut hw = Stubborn::new(2, false);
        hand_back(&mut hw, 0).expect("third try works");
        assert_eq!((hw.set_auto_calls, hw.mode), (3, FanMode::Auto));
    }

    #[test]
    fn hand_back_gives_up_after_three_tries() {
        let mut hw = Stubborn::new(99, false);
        assert!(hand_back(&mut hw, 0).is_err());
        assert_eq!(hw.set_auto_calls, 3);
    }

    #[test]
    fn hand_back_checks_the_mode_actually_changed() {
        let mut hw = Stubborn::new(0, true);
        let err = hand_back(&mut hw, 0).expect_err("mode never changed");
        assert!(err.to_string().contains("manual"), "{err}");
    }

    #[test]
    fn clamp_rpm_keeps_values_in_range() {
        assert_eq!(clamp_rpm(5000.0, 2317.0, 7826.0), 5000.0);
        assert_eq!(clamp_rpm(99_999.0, 2317.0, 7826.0), 7826.0);
        assert_eq!(clamp_rpm(0.0, 2317.0, 7826.0), 2317.0);
    }

    #[test]
    fn clamp_rpm_handles_bad_ranges() {
        assert_eq!(clamp_rpm(5000.0, 7826.0, 2317.0), 7826.0);
        assert_eq!(clamp_rpm(f32::NAN, 2317.0, 7826.0), 2317.0);
        assert!(clamp_rpm(5000.0, f32::NAN, f32::NAN).is_finite());
    }
}
