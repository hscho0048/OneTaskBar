//! Closed-form spring physics, Newton-Raphson `KeySpline`, and interaction tweens.
//!
//! Replaces `native/src/ui/Spring.h` (fixed 1 ms Euler sub-step loop) with a closed-form damped
//! harmonic oscillator (§5.1-4) and ports `native/src/ui/Motion.h:12-160` (`SwiftPosition`,
//! `SpringPosition`, `KeySpline`, `Tween`, `ButtonPress`, `DockPress`) without global mutable flags.

/// Closed-form damped harmonic spring (`Spring.h:8-35` replacement, §5.1-4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub omega: f64,
    pub damping: f64,
    value: f64,
    velocity: f64,
    target: f64,
}

impl Default for Spring {
    fn default() -> Self {
        Self::new(34.0, 0.86)
    }
}

impl Spring {
    pub const fn new(omega: f64, damping: f64) -> Self {
        Self {
            omega,
            damping,
            value: 0.0,
            velocity: 0.0,
            target: 1.0,
        }
    }

    pub fn reset(&mut self, at: f64) {
        self.value = if at.is_finite() { at } else { 0.0 };
        self.velocity = 0.0;
    }

    pub fn set_target(&mut self, to: f64) {
        if to.is_finite() {
            self.target = to;
        }
    }

    #[inline]
    pub fn value(&self) -> f64 {
        self.value
    }

    #[inline]
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    #[inline]
    pub fn goal(&self) -> f64 {
        self.target
    }

    #[inline]
    pub fn at_rest(&self) -> bool {
        (self.value - self.target).abs() < 0.0015 && self.velocity.abs() < 0.01
    }

    /// Advances the spring analytically by `seconds` (`dt` guarded against NaN/Inf/negative).
    pub fn step(&mut self, seconds: f64) {
        if !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let dt = seconds.min(10.0);
        let w = if self.omega.is_finite() && self.omega > 0.0 {
            self.omega
        } else {
            34.0
        };
        let z = if self.damping.is_finite() && self.damping >= 0.0 {
            self.damping
        } else {
            0.86
        };

        let x0 = self.value - self.target;
        let v0 = self.velocity;

        let (x, v) = if (z - 1.0).abs() <= 1e-6 {
            let decay = (-w * dt).exp();
            let c2 = v0 + w * x0;
            (decay * (x0 + c2 * dt), decay * (v0 - w * c2 * dt))
        } else if z < 1.0 {
            let wd = w * (1.0 - z * z).sqrt();
            let decay = (-z * w * dt).exp();
            let a = x0;
            let b = (v0 + z * w * x0) / wd;
            let (s, c) = (wd * dt).sin_cos();
            let x = decay * (a * c + b * s);
            let v = decay * ((b * wd - z * w * a) * c - (a * wd + z * w * b) * s);
            (x, v)
        } else {
            let sq = (z * z - 1.0).sqrt();
            let r1 = -w * (z - sq);
            let r2 = -w * (z + sq);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        };

        self.value = self.target + x;
        self.velocity = v;
        if self.at_rest() {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }
}

/// One UI 9.5 SwiftEase curve (`Motion.h:13-17`).
#[inline]
pub fn swift_position(progress: f64) -> f64 {
    if !progress.is_finite() || progress <= 0.0 {
        return 0.0;
    }
    if progress >= 1.0 {
        return 1.0;
    }
    (1.0 - (-7.0 * progress).exp()) / (1.0 - (-7.0_f64).exp())
}

/// Normalized SpringEase position (`Motion.h:21-30` with continuous endpoint `f(1) == 1`).
#[inline]
pub fn spring_position(progress: f64, damping: f64) -> f64 {
    if !progress.is_finite() || progress <= 0.0 {
        return 0.0;
    }
    if progress >= 1.0 {
        return 1.0;
    }
    let d = if damping.is_finite() && damping > 0.0 {
        damping
    } else {
        1.0
    };
    let raw = |p: f64| -> f64 {
        if d >= 1.0 {
            let k = 9.0 * p;
            1.0 - (1.0 + k) * (-k).exp()
        } else {
            let decay = 7.0;
            let turn = decay / d * (1.0 - d * d).sqrt();
            let angle = turn * p;
            1.0 - (-decay * p).exp() * (angle.cos() + (decay / turn) * angle.sin())
        }
    };
    let norm = raw(1.0);
    if norm.abs() > 1e-9 {
        raw(progress) / norm
    } else {
        raw(progress)
    }
}

/// Evaluates WPF `KeySpline` using Newton-Raphson with bounded bisection fallback (§5.1-4, `Motion.h:33-44`).
pub fn key_spline(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let bez = |a: f64, b: f64, t: f64| -> f64 {
        let u = 1.0 - t;
        3.0 * a * u * u * t + 3.0 * b * u * t * t + t * t * t
    };
    let d_bez = |a: f64, b: f64, t: f64| -> f64 {
        let u = 1.0 - t;
        3.0 * a * u * u + 6.0 * (b - a) * u * t + 3.0 * (1.0 - b) * t * t
    };

    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    let mut t = x;
    for _ in 0..8 {
        let cur_x = bez(x1, x2, t);
        let err = cur_x - x;
        if err.abs() < 1e-8 {
            return bez(y1, y2, t);
        }
        if cur_x < x {
            lo = t;
        } else {
            hi = t;
        }
        let deriv = d_bez(x1, x2, t);
        if deriv > 1e-6 {
            let next = t - err / deriv;
            t = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        } else {
            t = 0.5 * (lo + hi);
        }
    }
    for _ in 0..16 {
        let cur_x = bez(x1, x2, t);
        if (cur_x - x).abs() < 1e-8 {
            break;
        }
        if cur_x < x {
            lo = t;
        } else {
            hi = t;
        }
        t = 0.5 * (lo + hi);
    }
    bez(y1, y2, t)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub duration: f64,
    pub elapsed: f64,
    pub damping: f64,
    pub value: f32,
}

impl Default for Tween {
    fn default() -> Self {
        Self {
            from: 1.0,
            to: 1.0,
            duration: 0.0,
            elapsed: 0.0,
            damping: 1.0,
            value: 1.0,
        }
    }
}

impl Tween {
    pub fn start(&mut self, target: f32, seconds: f64, spring_damping: f64, motion_enabled: bool) {
        self.from = self.value;
        self.to = target;
        self.duration = seconds.max(0.0);
        self.elapsed = 0.0;
        self.damping = spring_damping;
        if !motion_enabled || self.duration <= 0.0 {
            self.value = target;
            self.duration = 0.0;
        }
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.elapsed < self.duration
    }

    pub fn step(&mut self, seconds: f64) {
        if !self.moving() || !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        self.elapsed = (self.elapsed + seconds).min(self.duration);
        let p = self.elapsed / self.duration;
        self.value = self.from + (self.to - self.from) * (spring_position(p, self.damping) as f32);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ButtonPress {
    pub scale: Tween,
    pub opacity: Tween,
}

impl ButtonPress {
    pub fn apply(&mut self, target_scale: f32, target_opacity: f32, motion_version: i32, motion_enabled: bool) {
        if motion_version >= 95 {
            let secs = if motion_version >= 100 { 0.27 } else { 0.24 };
            self.scale.start(target_scale, secs, 0.86, motion_enabled);
        } else {
            self.scale.start(target_scale, 0.15, 1.0, motion_enabled);
        }
        self.opacity.start(target_opacity, 0.13, 1.0, motion_enabled);
    }

    pub fn enter(&mut self, motion_version: i32, motion_enabled: bool) {
        self.apply(1.025, 0.88, motion_version, motion_enabled);
    }

    pub fn leave(&mut self, motion_version: i32, motion_enabled: bool) {
        self.apply(1.0, 1.0, motion_version, motion_enabled);
    }

    pub fn down(&mut self, motion_version: i32, motion_enabled: bool) {
        self.apply(0.955, 0.78, motion_version, motion_enabled);
    }

    pub fn up(&mut self, over: bool, motion_version: i32, motion_enabled: bool) {
        self.apply(
            if over { 1.025 } else { 1.0 },
            if over { 0.88 } else { 1.0 },
            motion_version,
            motion_enabled,
        );
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.scale.moving() || self.opacity.moving()
    }

    #[inline]
    pub fn at_rest(&self) -> bool {
        !self.moving() && self.scale.value == 1.0 && self.opacity.value == 1.0
    }

    pub fn step(&mut self, seconds: f64) {
        self.scale.step(seconds);
        self.opacity.step(seconds);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockPress {
    pub scale: Tween,
    pub cell: ButtonPress,
    pub lift: f32,
    pub bouncing: bool,
    pub bounce: f64,
    pub bounce_target: f32,
}

impl Default for DockPress {
    fn default() -> Self {
        Self {
            scale: Tween::default(),
            cell: ButtonPress::default(),
            lift: 0.0,
            bouncing: false,
            bounce: 0.0,
            bounce_target: 1.0,
        }
    }
}

impl DockPress {
    pub const HOVER: f32 = 1.08;
    pub const DOWN: f32 = 0.88;

    fn settle(&mut self, target: f32, motion_enabled: bool) {
        if self.bouncing {
            return;
        }
        self.scale.start(target, 0.23, 0.86, motion_enabled);
    }

    fn pulse(&mut self, target: f32, motion_enabled: bool) {
        if !motion_enabled {
            self.settle(target, false);
            return;
        }
        self.bouncing = true;
        self.bounce = 0.0;
        self.bounce_target = target;
        self.scale.value = Self::DOWN;
        self.scale.from = target;
        self.scale.to = target;
        self.scale.duration = 0.0;
        self.scale.elapsed = 0.0;
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.bouncing || self.scale.moving() || self.cell.moving()
    }

    #[inline]
    pub fn at_rest(&self) -> bool {
        !self.moving() && self.scale.value == 1.0 && self.lift == 0.0 && self.cell.at_rest()
    }

    pub fn enter(&mut self, motion_version: i32, motion_enabled: bool) {
        self.settle(Self::HOVER, motion_enabled);
        self.cell.enter(motion_version, motion_enabled);
    }

    pub fn leave(&mut self, motion_version: i32, motion_enabled: bool) {
        self.settle(1.0, motion_enabled);
        self.cell.leave(motion_version, motion_enabled);
    }

    pub fn down(&mut self, motion_version: i32, motion_enabled: bool) {
        self.settle(Self::DOWN, motion_enabled);
        self.cell.down(motion_version, motion_enabled);
    }

    pub fn up(&mut self, over: bool, clicked: bool, motion_version: i32, motion_enabled: bool) {
        self.cell.up(over, motion_version, motion_enabled);
        let target = if over { Self::HOVER } else { 1.0 };
        if clicked {
            self.pulse(target, motion_enabled);
        } else {
            self.settle(target, motion_enabled);
        }
    }

    #[inline]
    pub fn scale(&self) -> f32 {
        self.scale.value
    }

    pub fn step(&mut self, seconds: f64, hovered: bool, motion_enabled: bool) {
        if !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        self.cell.step(seconds);
        if self.bouncing {
            self.bounce += seconds;
            let t = self.bounce * 1000.0;
            self.scale.value = Self::DOWN
                + (self.bounce_target - Self::DOWN)
                    * (spring_position((t / 420.0).min(1.0), 0.72) as f32);
            if t < 125.0 {
                self.lift = -1.5 * (key_spline(0.15, 0.65, 0.25, 1.0, t / 125.0) as f32);
            } else if t < 360.0 {
                self.lift = -1.5 + 1.5 * (key_spline(0.2, 0.6, 0.25, 1.0, (t - 125.0) / 235.0) as f32);
            } else {
                self.lift = 0.0;
            }
            if t >= 420.0 {
                self.bouncing = false;
                self.scale.value = self.bounce_target;
                self.lift = 0.0;
                self.settle(if hovered { Self::HOVER } else { 1.0 }, motion_enabled);
            }
            return;
        }
        self.scale.step(seconds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpp_euler_spring(omega: f64, damping: f64, mut seconds: f64) -> f64 {
        let mut value = 0.0_f64;
        let mut velocity = 0.0_f64;
        let target = 1.0_f64;
        while seconds > 0.0 {
            let dt = if seconds > 0.001 { 0.001 } else { seconds };
            let force = -omega * omega * (value - target) - 2.0 * damping * omega * velocity;
            velocity += force * dt;
            value += velocity * dt;
            seconds -= dt;
        }
        value
    }

    fn cpp_bisect_key_spline(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
        let bez = |a: f64, b: f64, t: f64| -> f64 {
            3.0 * a * (1.0 - t) * (1.0 - t) * t + 3.0 * b * (1.0 - t) * t * t + t * t * t
        };
        let (mut lo, mut hi, mut t) = (0.0, 1.0, x);
        for _ in 0..40 {
            t = 0.5 * (lo + hi);
            if bez(x1, x2, t) < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        bez(y1, y2, t)
    }

    #[test]
    fn analytical_spring_matches_cpp_euler_within_tolerance_and_guards_nan() {
        for (omega, damping) in [(34.0, 0.86), (34.0, 1.0), (24.0, 1.35)] {
            for &elapsed in &[0.02, 0.05, 0.12, 0.25] {
                let mut spring = Spring::new(omega, damping);
                spring.step(elapsed);
                let cpp = cpp_euler_spring(omega, damping, elapsed);
                assert!(
                    (spring.value() - cpp).abs() < 0.02,
                    "omega={omega}, zeta={damping}, t={elapsed}: analytical={} vs cpp={cpp}",
                    spring.value()
                );
            }
        }
        let mut s = Spring::default();
        s.step(f64::NAN);
        s.step(f64::INFINITY);
        assert_eq!(s.value(), 0.0);
        s.step(5.0);
        assert_eq!(s.value(), 1.0);
    }

    #[test]
    fn key_spline_and_spring_position_match_cpp_within_tolerance() {
        for x in [0.1, 0.25, 0.5, 0.75, 0.9] {
            let k = key_spline(0.18, 0.8, 0.2, 1.0, x);
            let cpp = cpp_bisect_key_spline(0.18, 0.8, 0.2, 1.0, x);
            assert!((k - cpp).abs() < 1e-6, "x={x}: {k} vs {cpp}");
        }
        assert_eq!(spring_position(1.0, 1.0), 1.0);
        assert_eq!(spring_position(1.0, 0.86), 1.0);
        let near_end = spring_position(0.99, 1.0);
        assert!((near_end - 1.0).abs() < 0.01);

        let mut dp = DockPress::default();
        dp.down(95, true);
        dp.up(false, true, 95, true);
        assert!(dp.moving());
        for _ in 0..60 {
            dp.step(1.0 / 60.0, false, true);
        }
        assert!(dp.at_rest());
    }
}
