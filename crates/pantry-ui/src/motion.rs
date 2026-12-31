//! Interruptible, time-based transitions. Idle views do not request frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tween {
    from: f32,
    pub target: f32,
    start: f64,
    duration: f64,
    linear: bool,
}
impl Tween {
    pub fn fixed(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            start: 0.0,
            duration: 0.0,
            linear: false,
        }
    }
    pub fn value(self, now: f64) -> f32 {
        if self.duration == 0.0 {
            return self.target;
        }
        let t = ((now - self.start) / self.duration).clamp(0.0, 1.0) as f32;
        self.from
            + (self.target - self.from)
                * if self.linear {
                    t
                } else {
                    t * t * (3.0 - 2.0 * t)
                }
    }
    pub fn moving(self, now: f64) -> bool {
        self.from != self.target && now < self.start + self.duration
    }
    pub fn settle(&mut self) {
        *self = Self::fixed(self.target);
    }
    pub fn to(&mut self, target: f32, now: f64, delay: f64, duration: f64) {
        self.retarget(target, now, delay, duration, false);
    }
    pub fn fade_shelf(&mut self, visible: bool, now: f64) {
        let target = f32::from(visible);
        if self.target != target {
            // A quick reversal should only take the remaining fraction of a fade.
            let distance = (target - self.value(now)).abs();
            let duration = if visible { 0.100 } else { 0.075 };
            self.to(target, now, 0.0, duration * f64::from(distance));
        }
    }
    pub fn retarget_linear(&mut self, target: f32, now: f64, duration: f64) {
        self.retarget(target, now, 0.0, duration, true);
    }
    fn retarget(&mut self, target: f32, now: f64, delay: f64, duration: f64, linear: bool) {
        if self.target != target {
            *self = Self {
                from: self.value(now),
                target,
                start: now + delay,
                duration,
                linear,
            };
        }
    }
}

pub(crate) fn copy_pulse(elapsed: f64) -> f32 {
    // One rise and one fall, then permanently idle; never a repeating flash.
    if !(0.0..0.65).contains(&elapsed) {
        return 0.0;
    }
    if elapsed < 0.10 {
        (elapsed / 0.10) as f32
    } else {
        (1.0 - (elapsed - 0.10) / 0.55) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversal_is_continuous_and_settles_without_more_frames() {
        let mut value = Tween::fixed(0.0);
        value.to(1.0, 0.0, 0.0, 1.0);
        let middle = value.value(0.4);
        value.to(0.0, 0.4, 0.0, 0.3);
        assert_eq!(value.value(0.4), middle);
        assert!(value.value(0.5) < middle);
        assert_eq!(value.value(0.8), 0.0);
        assert!(!value.moving(0.8));
    }
    #[test]
    fn shelf_toggle_reverses_without_restarting_a_full_fade() {
        let mut fade = Tween::fixed(0.0);
        fade.fade_shelf(true, 0.0);
        fade.fade_shelf(true, 0.025);
        assert_eq!(fade.value(0.05), 0.5);
        assert_eq!(fade.value(0.1), 1.0);
        fade.fade_shelf(false, 0.05);
        assert_eq!(fade.value(0.05), 0.5);
        assert_eq!(fade.value(0.09), 0.0);
        assert!(!fade.moving(0.09));
    }
    #[test]
    fn linear_tween_moves_at_constant_speed() {
        let mut value = Tween::fixed(0.0);
        value.retarget_linear(100.0, 0.0, 0.1);
        assert_eq!(value.value(0.025), 25.0);
        assert_eq!(value.value(0.05), 50.0);
        assert_eq!(value.value(0.1), 100.0);
    }
    #[test]
    fn copy_feedback_flashes_once_and_expires() {
        assert_eq!(copy_pulse(-0.1), 0.0);
        assert!(copy_pulse(0.05) > 0.0);
        assert_eq!(copy_pulse(0.10), 1.0);
        assert!(copy_pulse(0.4) < 1.0);
        assert_eq!(copy_pulse(0.65), 0.0);
        assert_eq!(copy_pulse(4.0), 0.0);
    }
}
