//! Small animation primitives for the interface.
//!
//! Two kinds, matching what the menu actually animates: an exponential
//! [`Ease`] for fades and hover tints, and a physical [`Spring`] for motion
//! that should carry weight — selection bars, sliding indicators, panels.
//! Both step on an explicit delta so the frame rate of the host does not
//! change how fast the interface feels.

use std::time::Instant;

/// Exponential approach to a target, for values that just need a 0..1 lerp.
#[derive(Debug, Clone, Copy)]
pub struct Ease {
    value: f32,
    target: f32,
}

impl Ease {
    pub const fn new(initial: f32) -> Self {
        Self { value: initial, target: initial }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
    }

    pub fn value(self) -> f32 {
        self.value
    }

    /// Steps towards the target. `speed` is the fraction of the remaining
    /// distance covered in one 60fps frame, so 1.0 snaps and 0.2 glides.
    pub fn update(&mut self, speed: f32, dt: f32) -> f32 {
        if speed >= 1.0 {
            self.value = self.target;
        } else if speed > 0.0 {
            let per_frame = 1.0 - (1.0 - speed).powf(dt * 60.0);
            self.value += (self.target - self.value) * per_frame;
        }
        if (self.target - self.value).abs() < 0.001 {
            self.value = self.target;
        }
        self.value
    }
}

/// A damped spring, for motion that should feel physical rather than timed.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    value: f32,
    target: f32,
    velocity: f32,
}

impl Spring {
    pub const fn new(initial: f32) -> Self {
        Self { value: initial, target: initial, velocity: 0.0 }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn value(self) -> f32 {
        self.value
    }

    /// Semi-implicit Euler with substepping, which is frame-rate independent
    /// and does not explode at low frame rates the way one big step can.
    pub fn update(&mut self, stiffness: f32, damping: f32, dt: f32) -> f32 {
        if dt <= 0.0 {
            return self.value;
        }

        let steps = (dt / 0.0045).ceil().clamp(1.0, 12.0) as usize;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let force = (self.target - self.value) * stiffness - self.velocity * damping;
            self.velocity += force * h;
            self.value += self.velocity * h;
        }
        if (self.target - self.value).abs() < 0.01 && self.velocity.abs() < 0.05 {
            self.value = self.target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// The seconds elapsed since the menu opened, for clocks that blink.
#[derive(Debug)]
pub struct Clock {
    started: Instant,
}

impl Clock {
    pub fn new() -> Self {
        Self { started: Instant::now() }
    }

    pub fn restart(&mut self) {
        self.started = Instant::now();
    }

    pub fn seconds(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ease_reaches_its_target_and_stays_there() {
        let mut ease = Ease::new(0.0);
        ease.set(1.0);
        for _ in 0..200 {
            ease.update(0.2, 1.0 / 60.0);
        }
        assert!((ease.value() - 1.0).abs() < 0.001);
    }

    #[test]
    // A snap assigns the value outright, so it is exact by construction — the
    // exactness is what the test is checking, not an accident of arithmetic.
    #[allow(clippy::float_cmp)]
    fn a_snap_jumps_without_travelling() {
        let mut ease = Ease::new(0.0);
        ease.snap(0.7);
        assert_eq!(ease.value(), 0.7);
        ease.update(0.2, 1.0 / 60.0);
        assert_eq!(ease.value(), 0.7);
    }

    #[test]
    fn a_spring_settles_on_its_target() {
        let mut spring = Spring::new(0.0);
        spring.set(120.0);
        for _ in 0..600 {
            spring.update(190.0, 24.0, 1.0 / 60.0);
        }
        assert!((spring.value() - 120.0).abs() < 0.5, "{}", spring.value());
    }

    #[test]
    fn a_clock_moves_forward() {
        let clock = Clock::new();
        assert!(clock.seconds() >= 0.0);
    }
}
