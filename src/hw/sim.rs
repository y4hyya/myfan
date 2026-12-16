//! Simulated fans with spin-up lag and a wandering thermal load, for `--demo` and tests.

use std::time::Instant;

use anyhow::{Context, Result};

use super::{FanMode, FanReading, Hardware, Temps, clamp_rpm};

const MIN_RPM: f32 = 2317.0;
const MAX_RPM: f32 = 7826.0;
const SPIN_UP_TAU: f32 = 1.5;
const SPIN_DOWN_TAU: f32 = 2.5;
const THERMAL_TAU: f32 = 4.0;
const LOAD_TAU: f32 = 2.0;

struct SimFan {
    actual: f32,
    target: f32,
    mode: FanMode,
}

pub struct SimHardware {
    fans: Vec<SimFan>,
    cpu: f32,
    gpu: f32,
    load: f32,
    load_goal: f32,
    next_goal_in: f32,
    rng: u64,
    last: Instant,
}

impl SimHardware {
    pub fn new(seed: u64) -> SimHardware {
        let fans = (0..2)
            .map(|i| SimFan { actual: MIN_RPM + i as f32 * 90.0, target: MIN_RPM, mode: FanMode::Auto })
            .collect();
        SimHardware {
            fans,
            cpu: 52.0,
            gpu: 45.0,
            load: 0.2,
            load_goal: 0.2,
            next_goal_in: 0.0,
            rng: seed ^ 0x9E37_79B9_7F4A_7C15,
            last: Instant::now(),
        }
    }

    /// Advances the simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 1.0);

        // A load that wanders between quiet and busy stretches.
        self.next_goal_in -= dt;
        if self.next_goal_in <= 0.0 {
            let r = self.random();
            self.load_goal = 0.05 + 0.9 * r * r;
            self.next_goal_in = 4.0 + 6.0 * self.random();
        }
        self.load += (self.load_goal - self.load) * (1.0 - (-dt / LOAD_TAU).exp());

        // Temperatures settle toward a point set by load and airflow.
        let airflow = self.fans.iter().map(|f| fraction(f.actual)).sum::<f32>() / self.fans.len() as f32;
        let cpu_goal = 40.0 + 62.0 * self.load - 22.0 * airflow;
        let gpu_goal = 36.0 + 38.0 * self.load - 14.0 * airflow;
        let k = 1.0 - (-dt / THERMAL_TAU).exp();
        self.cpu += (cpu_goal - self.cpu) * k;
        self.gpu += (gpu_goal - self.gpu) * k;

        // In auto mode the "firmware" follows CPU temperature: 55 °C → min, 95 °C → max.
        let t = ((self.cpu - 55.0) / 40.0).clamp(0.0, 1.0);
        let auto_target = MIN_RPM + (MAX_RPM - MIN_RPM) * t * t * (3.0 - 2.0 * t);
        for fan in &mut self.fans {
            if fan.mode == FanMode::Auto {
                fan.target = auto_target;
            }
            let tau = if fan.target > fan.actual { SPIN_UP_TAU } else { SPIN_DOWN_TAU };
            fan.actual += (fan.target - fan.actual) * (1.0 - (-dt / tau).exp());
        }
    }

    fn advance(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32();
        self.last = now;
        self.step(dt);
    }

    /// xorshift64*, mapped to [0, 1).
    fn random(&mut self) -> f32 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn fan_mut(&mut self, fan: usize) -> Result<&mut SimFan> {
        self.fans.get_mut(fan).with_context(|| format!("no fan {}", fan + 1))
    }
}

fn fraction(rpm: f32) -> f32 {
    ((rpm - MIN_RPM) / (MAX_RPM - MIN_RPM)).clamp(0.0, 1.0)
}

impl Hardware for SimHardware {
    fn fan_count(&self) -> usize {
        self.fans.len()
    }

    fn read_fan(&mut self, fan: usize) -> Result<FanReading> {
        self.advance();
        let jitter = (self.random() - 0.5) * 12.0;
        let f = self.fan_mut(fan)?;
        Ok(FanReading { actual: f.actual + jitter, min: MIN_RPM, max: MAX_RPM, target: f.target, mode: f.mode })
    }

    fn read_temps(&mut self) -> Result<Temps> {
        self.advance();
        Ok(Temps { cpu: Some(self.cpu), gpu: Some(self.gpu) })
    }

    fn set_manual(&mut self, fan: usize, rpm: f32) -> Result<()> {
        let f = self.fan_mut(fan)?;
        f.mode = FanMode::Manual;
        f.target = clamp_rpm(rpm, MIN_RPM, MAX_RPM);
        Ok(())
    }

    fn set_auto(&mut self, fan: usize) -> Result<()> {
        self.fan_mut(fan)?.mode = FanMode::Auto;
        Ok(())
    }

    fn can_write(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        "Simulated fans".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::FanMode;

    #[test]
    fn sim_spins_up_toward_target() {
        let mut sim = SimHardware::new(7);
        sim.set_manual(0, 5000.0).unwrap();
        for _ in 0..60 {
            sim.step(0.1);
        }
        let fan = sim.read_fan(0).unwrap();
        assert!((fan.actual - 5000.0).abs() < 150.0, "actual {}", fan.actual);
    }

    #[test]
    fn sim_clamps_manual_target() {
        let mut sim = SimHardware::new(7);
        sim.set_manual(0, 99_999.0).unwrap();
        assert_eq!(sim.read_fan(0).unwrap().target, 7826.0);
    }

    #[test]
    fn sim_auto_returns_control() {
        let mut sim = SimHardware::new(7);
        sim.set_manual(1, 5000.0).unwrap();
        assert_eq!(sim.read_fan(1).unwrap().mode, FanMode::Manual);
        sim.set_auto(1).unwrap();
        assert_eq!(sim.read_fan(1).unwrap().mode, FanMode::Auto);
    }

    #[test]
    fn sim_reports_two_fans_and_temps() {
        let mut sim = SimHardware::new(7);
        assert_eq!(sim.fan_count(), 2);
        let temps = sim.read_temps().unwrap();
        assert!(temps.cpu.is_some() && temps.gpu.is_some());
        assert!(sim.read_fan(2).is_err());
    }
}
