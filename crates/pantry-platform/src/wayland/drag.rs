//! The pointer gesture and the receiver's use of an offer have separate lifetimes.
use std::time::{Duration, Instant};

const FINISH_DEADLINE: Duration = Duration::from_secs(10);

pub(super) struct DragLifecycle {
    seat: u32,
    press: u32,
    released_at: Option<Instant>,
    grab_left: bool,
}

impl DragLifecycle {
    pub fn new(seat: u32, press: u32) -> Self {
        Self {
            seat,
            press,
            released_at: None,
            grab_left: false,
        }
    }

    pub fn is_active(&self) -> bool {
        self.released_at.is_none()
    }

    pub fn release(&mut self, now: Instant) -> bool {
        if !self.is_active() {
            return false;
        }
        self.released_at = Some(now);
        true
    }

    pub fn fresh_press(&mut self, seat: u32, serial: u32, now: Instant) {
        // A new native press on the origin seat proves that its old pointer
        // gesture ended, even if the compositor omitted dnd_drop_performed.
        if self.seat == seat && self.press != serial {
            self.release(now);
        }
    }
    pub fn pointer_left(&mut self, seat: u32) {
        if seat == self.seat {
            self.grab_left = true;
        }
    }
    pub fn pointer_resumed(&mut self, seat: u32, now: Instant) -> bool {
        // Ordinary pointer events resume only after the compositor's drag grab ends.
        self.grab_left && self.release_on_seat(seat, now)
    }

    pub fn release_on_seat(&mut self, seat: u32, now: Instant) -> bool {
        self.seat == seat && self.release(now)
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.released_at
            .is_some_and(|at| now.duration_since(at) >= FINISH_DEADLINE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_press_recovers_a_missing_drop_notification() {
        let now = Instant::now();
        let mut drag = DragLifecycle::new(1, u32::MAX);
        drag.fresh_press(1, 0, now); // Serials may wrap; their ordering is irrelevant.
        assert!(!drag.is_active());
        assert!(!drag.expired(now)); // Keep serving the old receiver.
        assert!(drag.expired(now + FINISH_DEADLINE));
    }

    #[test]
    fn duplicate_requests_and_other_seats_do_not_end_a_held_drag() {
        let now = Instant::now();
        let mut drag = DragLifecycle::new(1, 2);
        drag.fresh_press(1, 2, now);
        drag.fresh_press(3, 4, now);
        assert!(!drag.release_on_seat(3, now));
        assert!(drag.is_active());
        assert!(!drag.expired(now + FINISH_DEADLINE * 2));
    }

    #[test]
    fn late_notifications_do_not_reset_input_or_extend_retention() {
        let now = Instant::now();
        let mut drag = DragLifecycle::new(1, 2);
        assert!(drag.release_on_seat(1, now));
        assert!(!drag.release(now + FINISH_DEADLINE / 2));
        drag.fresh_press(1, 4, now + FINISH_DEADLINE / 2);
        assert!(drag.expired(now + FINISH_DEADLINE));
    }
    #[test]
    fn resumed_pointer_recovers_a_rejected_drag_without_a_completion() {
        let now = Instant::now();
        let mut drag = DragLifecycle::new(1, 2);
        assert!(!drag.pointer_resumed(1, now)); // A motion queued before start.
        drag.pointer_left(1);
        assert!(!drag.pointer_resumed(3, now));
        assert!(drag.pointer_resumed(1, now));
        assert!(!drag.is_active());
        assert!(!drag.pointer_resumed(1, now));
    }
}
