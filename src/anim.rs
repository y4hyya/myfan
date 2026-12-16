//! Motion math: critically damped springs and the rotor's visual speed.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
    omega: f32,
}

impl Spring {
    pub fn new(pos: f32, omega: f32) -> Spring {
        Spring { pos, vel: 0.0, target: pos, omega }
    }
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Jumps straight to `value` with no motion.
    pub fn snap(&mut self, value: f32) {
        if value.is_finite() {
            self.pos = value;
            self.target = value;
            self.vel = 0.0;
        }
    }

    /// Exact critically damped update: x(t) = (x0 + (v0 + ωx0)t)e^(−ωt). Stable for any dt.
    pub fn step(&mut self, dt: f32) {
        if !(dt > 0.0 && dt.is_finite()) {
            return;
        }
        let x0 = self.pos - self.target;
        let c = self.vel + self.omega * x0;
        let decay = (-self.omega * dt).exp();
        self.pos = self.target + (x0 + c * dt) * decay;
        self.vel = (self.vel - self.omega * c * dt) * decay;
        if self.settled() {
            self.pos = self.target;
            self.vel = 0.0;
        }
    }

    pub fn settled(&self) -> bool {
        let tolerance = 1e-3 * (1.0 + self.target.abs());
        (self.pos - self.target).abs() < tolerance && self.vel.abs() < tolerance
    }
}

/// Where `rpm` sits between `min` and `max`, always finite and in [0, 1].
pub fn fraction(rpm: f32, min: f32, max: f32) -> f32 {
    if !(rpm.is_finite() && min.is_finite() && max.is_finite()) || max <= min {
        return 0.0;
    }
    ((rpm - min) / (max - min)).clamp(0.0, 1.0)
}

/// Visual rotor speed in revolutions per second: calm at min, brisk at max, still when stopped.
pub fn rotor_speed(frac: f32, actual: f32) -> f32 {
    if actual.is_nan() || actual < 50.0 {
        return 0.0;
    }
    0.35 + 1.65 * if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges() {
        let mut s = Spring::new(0.0, 12.0);
        s.set_target(1.0);
        for _ in 0..120 {
            s.step(1.0 / 60.0);
        }
        assert!((s.pos - 1.0).abs() < 0.01, "{}", s.pos);
        assert!(s.settled());
    }

    #[test]
    fn spring_no_overshoot_from_rest() {
        let mut s = Spring::new(2317.0, 8.0);
        s.set_target(7826.0);
        for _ in 0..600 {
            s.step(1.0 / 30.0);
            assert!(s.pos <= 7826.0 + 1e-3, "overshot to {}", s.pos);
        }
    }

    #[test]
    fn spring_stable_with_big_dt() {
        let mut s = Spring::new(0.0, 12.0);
        s.set_target(1.0);
        s.step(1.0);
        assert!(s.pos.is_finite() && s.pos <= 1.0 + 1e-6);
        s.step(f32::NAN);
        assert!(s.pos.is_finite());
    }

    #[test]
    fn spring_snap_jumps() {
        let mut s = Spring::new(0.0, 12.0);
        s.snap(5.0);
        assert_eq!((s.pos, s.target, s.vel), (5.0, 5.0, 0.0));
        s.set_target(f32::NAN);
        assert_eq!(s.target, 5.0);
    }

    #[test]
    fn fraction_is_safe() {
        assert_eq!(fraction(2317.0, 2317.0, 7826.0), 0.0);
        assert_eq!(fraction(7826.0, 2317.0, 7826.0), 1.0);
        assert!((fraction(5071.5, 2317.0, 7826.0) - 0.5).abs() < 1e-6);
        assert_eq!(fraction(9000.0, 2317.0, 7826.0), 1.0);
        assert_eq!(fraction(5000.0, 7826.0, 2317.0), 0.0);
        assert_eq!(fraction(f32::NAN, 2317.0, 7826.0), 0.0);
        assert_eq!(fraction(5000.0, 0.0, 0.0), 0.0);
    }

    #[test]
    fn rotor_speed_follows_rpm() {
        assert_eq!(rotor_speed(0.5, 0.0), 0.0);
        assert!((rotor_speed(0.0, 2317.0) - 0.35).abs() < 1e-6);
        assert!((rotor_speed(1.0, 7826.0) - 2.0).abs() < 1e-6);
    }
}
