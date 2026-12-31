//! Sample the pointer only when a shelf has a shake gesture configured.
//! No device nodes, global input hooks or keyboard grabs are needed.
use super::Action;
use ovenling_x11::{Desktop, Result, x11rb::protocol::xproto::KeyButMask};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) fn start(send: impl Fn(Action), commands: mpsc::Receiver<bool>) -> Result<()> {
    while let Ok(command) = commands.recv() {
        let mut enabled = command;
        if !enabled {
            continue;
        }
        let d = Desktop::connect()?;
        let mut detector = Shake::default();
        while enabled {
            match commands.recv_timeout(Duration::from_millis(16)) {
                Ok(value) => {
                    enabled = value;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let p = d.pointer()?;
            let mask = u8::from(p.mask.contains(KeyButMask::CONTROL))
                | (u8::from(p.mask.contains(KeyButMask::MOD1)) << 1)
                | (u8::from(p.mask.contains(KeyButMask::SHIFT)) << 2);
            if detector.sample(mask, [p.root_x, p.root_y], Instant::now()) {
                send(Action::Shake(mask));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Shake {
    mask: u8,
    anchor: [i16; 2],
    direction: [i64; 2],
    last: Option<Instant>,
    reversals: u8,
}
impl Shake {
    fn sample(&mut self, mask: u8, p: [i16; 2], now: Instant) -> bool {
        if mask == 0 || self.mask != mask {
            *self = Self {
                mask,
                anchor: p,
                ..Self::default()
            };
            return false;
        }
        if self.reversals >= 3 {
            return false;
        }
        let dx = i64::from(p[0]) - i64::from(self.anchor[0]);
        let dy = i64::from(p[1]) - i64::from(self.anchor[1]);
        if dx * dx + dy * dy < 36 * 36 {
            return false;
        }
        if self
            .last
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(220))
        {
            self.reversals = 0;
        } else if dx * self.direction[0] + dy * self.direction[1] < 0 {
            self.reversals += 1;
        }
        self.last = Some(now);
        self.anchor = p;
        self.direction = [dx, dy];
        self.reversals == 3
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_quick_reversals_once_per_modifier_hold() {
        let mut detector = Shake::default();
        let start = Instant::now();
        for (i, x) in [0, 90, 0, 90, 0, 90, 0, 90, 0].into_iter().enumerate() {
            assert_eq!(
                detector.sample(5, [x, 0], start + Duration::from_millis(i as u64 * 55)),
                i == 4
            );
        }
        for (i, x) in [0, 90, 0, 90, 0].into_iter().enumerate() {
            assert!(!detector.sample(1, [x, 0], start + Duration::from_secs(2 + i as u64)));
        }
    }
}
