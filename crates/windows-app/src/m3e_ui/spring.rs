//! Material 3 Expressive spring physics engine.
//!
//! Provides overdamped/critically-damped (`EFFECTS_*`) and expressive underdamped
//! (`SPATIAL_*`) second-order springs integrated with substepped semi-implicit Euler
//! for guaranteed numerical stability, zero overshoot on effects springs, velocity
//! preservation on mid-flight retargeting, and instant snapping when Reduced Motion
//! is active.

use egui::Color32;

/// Maximum wall-clock delta accepted per frame (prevents instability after window stalls).
const MAX_FRAME_DT: f32 = 0.05;
/// Fixed integration substep ceiling (`1000 Hz`). Guarantees `omega_n * h < 0.07` even
/// for `EFFECTS_FAST (k = 3800)`, keeping critically damped eigenvalues real and positive
/// with strictly zero overshoot.
const MAX_SUBSTEP_DT: f32 = 0.001;
/// Position and velocity tolerance below which a spring is considered settled at rest.
const SETTLE_EPSILON: f32 = 1e-3;

/// Parameterization of a damped harmonic oscillator (`a = -k * (x - target) - c * v`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSpec {
    /// Spring stiffness `k` (in `rad^2 / s^2`).
    pub stiffness: f32,
    /// Damping ratio `zeta` (`< 1.0` underdamped spatial bounce, `1.0` critically damped effects).
    pub damping_ratio: f32,
}

impl SpringSpec {
    /// Expressive fast spatial spring (small bouncy controls, morphs, toggles).
    pub const SPATIAL_FAST: Self = Self {
        stiffness: 1400.0,
        damping_ratio: 0.78,
    };

    /// Expressive default spatial spring (pill indicators, floating toolbars, modals).
    pub const SPATIAL_DEFAULT: Self = Self {
        stiffness: 700.0,
        damping_ratio: 0.72,
    };

    /// Expressive slow spatial spring (large pane transitions).
    pub const SPATIAL_SLOW: Self = Self {
        stiffness: 300.0,
        damping_ratio: 0.75,
    };

    /// Fast critically damped effects spring (opacity, live VU meter, state layers).
    pub const EFFECTS_FAST: Self = Self {
        stiffness: 3800.0,
        damping_ratio: 1.0,
    };

    /// Default critically damped effects spring (theme color crossfades, elevation tints).
    pub const EFFECTS_DEFAULT: Self = Self {
        stiffness: 1600.0,
        damping_ratio: 1.0,
    };

    /// Slow critically damped effects spring (creeping fog, ambient overlays).
    pub const EFFECTS_SLOW: Self = Self {
        stiffness: 320.0,
        damping_ratio: 1.0,
    };

    #[allow(dead_code)]
    #[inline]
    pub const fn new(stiffness: f32, damping_ratio: f32) -> Self {
        Self {
            stiffness,
            damping_ratio,
        }
    }

    /// Computes linear damping coefficient `c = 2 * zeta * sqrt(k)`.
    #[inline]
    pub fn damping_coefficient(self) -> f32 {
        2.0 * self.damping_ratio.max(0.0) * self.stiffness.max(0.0).sqrt()
    }
}

/// Scalar spring state with velocity-preserving retargeting.
#[derive(Debug, Clone, Copy)]
pub struct SpringValue {
    pub position: f32,
    pub velocity: f32,
    pub target: f32,
    pub spec: SpringSpec,
}

impl SpringValue {
    /// Creates a spring resting at `initial`.
    #[inline]
    pub const fn new(initial: f32, spec: SpringSpec) -> Self {
        Self {
            position: initial,
            velocity: 0.0,
            target: initial,
            spec,
        }
    }

    /// Updates the spring target without resetting current position or velocity.
    #[inline]
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Immediately snaps position and target to `value` with zero velocity.
    #[inline]
    pub fn snap(&mut self, value: f32) {
        self.position = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// Returns `true` when both position error and velocity are within settling epsilon.
    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < SETTLE_EPSILON && self.velocity.abs() < SETTLE_EPSILON
    }

    /// Advances the spring by `dt_secs` seconds (clamped to `<= 0.05s`) using substepped
    /// semi-implicit Euler integration, or snaps immediately if `reduced_motion` is true.
    pub fn step(&mut self, dt_secs: f32, reduced_motion: bool) -> f32 {
        if reduced_motion {
            self.position = self.target;
            self.velocity = 0.0;
            return self.position;
        }

        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
            return self.position;
        }

        let dt = dt_secs.clamp(0.0, MAX_FRAME_DT);
        if dt <= 0.0 {
            return self.position;
        }

        let k = self.spec.stiffness.max(0.0);
        let c = self.spec.damping_coefficient();
        let steps = ((dt / MAX_SUBSTEP_DT).ceil() as usize).max(1);
        let h = dt / (steps as f32);

        for _ in 0..steps {
            let displacement = self.position - self.target;
            let accel = -k * displacement - c * self.velocity;
            self.velocity += accel * h;
            self.position += self.velocity * h;
        }

        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
        }

        self.position
    }
}

/// Four-channel critically damped Effects spring for smooth RGBA theme transitions.
#[derive(Debug, Clone, Copy)]
pub struct SpringColor {
    r: SpringValue,
    g: SpringValue,
    b: SpringValue,
    a: SpringValue,
}

impl SpringColor {
    pub fn new(initial: Color32, spec: SpringSpec) -> Self {
        let [r, g, b, a] = initial.to_array();
        Self {
            r: SpringValue::new(r as f32, spec),
            g: SpringValue::new(g as f32, spec),
            b: SpringValue::new(b as f32, spec),
            a: SpringValue::new(a as f32, spec),
        }
    }

    pub fn set_target(&mut self, target: Color32) {
        let [r, g, b, a] = target.to_array();
        self.r.set_target(r as f32);
        self.g.set_target(g as f32);
        self.b.set_target(b as f32);
        self.a.set_target(a as f32);
    }

    #[allow(dead_code)]
    pub fn snap(&mut self, color: Color32) {
        let [r, g, b, a] = color.to_array();
        self.r.snap(r as f32);
        self.g.snap(g as f32);
        self.b.snap(b as f32);
        self.a.snap(a as f32);
    }

    pub fn step(&mut self, dt_secs: f32, reduced_motion: bool) -> Color32 {
        let r = self.r.step(dt_secs, reduced_motion);
        let g = self.g.step(dt_secs, reduced_motion);
        let b = self.b.step(dt_secs, reduced_motion);
        let a = self.a.step(dt_secs, reduced_motion);
        if self.is_settled() {
            self.r.snap(self.r.target);
            self.g.snap(self.g.target);
            self.b.snap(self.b.target);
            self.a.snap(self.a.target);
            return self.current();
        }
        Color32::from_rgba_unmultiplied(
            r.round().clamp(0.0, 255.0) as u8,
            g.round().clamp(0.0, 255.0) as u8,
            b.round().clamp(0.0, 255.0) as u8,
            a.round().clamp(0.0, 255.0) as u8,
        )
    }

    #[allow(dead_code)]
    pub fn current(&self) -> Color32 {
        Color32::from_rgba_unmultiplied(
            self.r.position.round().clamp(0.0, 255.0) as u8,
            self.g.position.round().clamp(0.0, 255.0) as u8,
            self.b.position.round().clamp(0.0, 255.0) as u8,
            self.a.position.round().clamp(0.0, 255.0) as u8,
        )
    }

    pub fn is_settled(&self) -> bool {
        // 8-bit RGB channels need sub-0.05 precision (20x finer than 1/255), avoiding
        // f32 ULP chatter when velocity decays slowly near values like 220.0.
        let ch_settled = |s: &SpringValue| (s.position - s.target).abs() < 0.05 && s.velocity.abs() < 0.05;
        ch_settled(&self.r) && ch_settled(&self.g) && ch_settled(&self.b) && ch_settled(&self.a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_presets_exhibit_expressive_overshoot() {
        for spec in [
            SpringSpec::SPATIAL_FAST,
            SpringSpec::SPATIAL_DEFAULT,
            SpringSpec::SPATIAL_SLOW,
        ] {
            let mut s = SpringValue::new(0.0, spec);
            s.set_target(1.0);
            let mut max_pos = 0.0_f32;
            for _ in 0..180 {
                let p = s.step(1.0 / 60.0, false);
                max_pos = max_pos.max(p);
            }
            assert!(
                max_pos > 1.0,
                "Expected spatial preset {spec:?} to overshoot 1.0, got max_pos={max_pos}"
            );
            assert!(
                s.is_settled(),
                "Expected spatial preset {spec:?} to settle within 3s, pos={}, vel={}",
                s.position,
                s.velocity
            );
            assert!((s.position - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn effects_presets_have_zero_overshoot() {
        for spec in [SpringSpec::EFFECTS_FAST, SpringSpec::EFFECTS_DEFAULT] {
            let mut s = SpringValue::new(0.0, spec);
            s.set_target(1.0);
            let mut max_pos = 0.0_f32;
            for _ in 0..120 {
                let p = s.step(1.0 / 60.0, false);
                max_pos = max_pos.max(p);
            }
            assert!(
                max_pos <= 1.001,
                "Expected effects preset {spec:?} to have zero overshoot (<=1.001), got {max_pos}"
            );
            assert!(s.is_settled());
            assert!((s.position - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn reduced_motion_snaps_instantly() {
        let mut s = SpringValue::new(0.0, SpringSpec::SPATIAL_SLOW);
        s.set_target(42.0);
        let pos = s.step(1.0 / 60.0, true);
        assert_eq!(pos, 42.0);
        assert_eq!(s.velocity, 0.0);
        assert!(s.is_settled());
    }

    #[test]
    fn retarget_preserves_velocity() {
        let mut s = SpringValue::new(0.0, SpringSpec::SPATIAL_DEFAULT);
        s.set_target(10.0);
        for _ in 0..5 {
            s.step(1.0 / 60.0, false);
        }
        let vel_before = s.velocity;
        assert!(vel_before > 1.0, "Spring should have positive momentum mid-flight");

        s.set_target(0.0);
        assert_eq!(
            s.velocity, vel_before,
            "set_target must preserve existing velocity"
        );

        // One tiny step should continue moving slightly forward due to momentum before turning around.
        let pos_before = s.position;
        let pos_after = s.step(0.002, false);
        assert!(pos_after > pos_before, "Momentum should carry briefly before reversing");

        for _ in 0..180 {
            s.step(1.0 / 60.0, false);
        }
        assert!(s.is_settled());
        assert!((s.position - 0.0).abs() < 1e-3);
    }

    #[test]
    fn spring_color_converges_cleanly() {
        let mut sc = SpringColor::new(
            Color32::from_rgb(20, 30, 40),
            SpringSpec::EFFECTS_DEFAULT,
        );
        let target = Color32::from_rgb(220, 180, 90);
        sc.set_target(target);
        for _ in 0..120 {
            sc.step(1.0 / 60.0, false);
        }
        assert!(
            sc.is_settled(),
            "SpringColor did not settle: r=({},{}) g=({},{}) b=({},{}) a=({},{})",
            sc.r.position, sc.r.velocity,
            sc.g.position, sc.g.velocity,
            sc.b.position, sc.b.velocity,
            sc.a.position, sc.a.velocity,
        );
        assert_eq!(sc.current(), target);
    }
}
