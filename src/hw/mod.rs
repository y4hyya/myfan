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

/// Clamps a requested rpm into `[min, max]`, tolerating broken ranges and NaN.
pub fn clamp_rpm(rpm: f32, min: f32, max: f32) -> f32 {
    let min = if min.is_finite() { min.max(0.0) } else { 0.0 };
    let max = if max.is_finite() { max.max(min) } else { min };
    if rpm.is_finite() { rpm.clamp(min, max) } else { min }
}

#[cfg(test)]
mod tests {
    use super::*;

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
