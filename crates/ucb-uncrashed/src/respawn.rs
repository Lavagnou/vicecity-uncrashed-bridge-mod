// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's reset (and a drone recreated or changed) puts the drone back at the level's
//! start, which has nothing to do with GTA's ground: it may be under it (re-notes § 8). Seen
//! from the bridge, the drone jumps there in one step; it is then placed again where the
//! client last placed it (the takeoff point, snapped to the ground). A respawn point the
//! player saved is elsewhere and stays as it is.

/// A move longer than this in one step is a jump (cm).
const JUMP_CM: f32 = 300.0;
/// This close to the level's start, a jump is a reset (cm).
const AT_START_CM: f32 = 200.0;

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[derive(Debug, Default)]
pub struct Respawn {
    /// Where Uncrashed put the drone when the level loaded.
    start: Option<[f32; 3]>,
    /// The client's last placement.
    placed: Option<([f32; 3], f32)>,
    /// The drone's previous position (none just after a placement).
    prev: Option<[f32; 3]>,
}

impl Respawn {
    /// The drone found in a new level, where Uncrashed spawned it.
    pub fn level_start(&mut self, pos_cm: [f32; 3]) {
        self.start = Some(pos_cm);
        self.prev = None;
    }

    /// The client placed the drone: that jump is not a reset.
    pub fn placed(&mut self, pos_cm: [f32; 3], yaw_deg: f32) {
        self.placed = Some((pos_cm, yaw_deg));
        self.prev = None;
    }

    /// The client's last placement.
    #[must_use]
    pub fn placement(&self) -> Option<([f32; 3], f32)> {
        self.placed
    }

    /// The level was left.
    pub fn forget(&mut self) {
        *self = Respawn::default();
    }

    /// The drone's new position: the placement to apply again if Uncrashed just put the drone
    /// back at the level's start.
    pub fn check(&mut self, pos_cm: [f32; 3]) -> Option<([f32; 3], f32)> {
        let prev = self.prev.replace(pos_cm)?;
        let start = self.start?;
        let reset = distance(prev, pos_cm) > JUMP_CM && distance(pos_cm, start) < AT_START_CM;
        if reset {
            self.prev = None;
        }
        self.placed.filter(|_| reset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: [f32; 3] = [1200.0, -300.0, 40.0];

    fn flying() -> Respawn {
        let mut r = Respawn::default();
        r.level_start(START);
        r.placed([0.0; 3], 0.0);
        r.check([0.0; 3]);
        r.check([2000.0, 500.0, 800.0]);
        r
    }

    #[test]
    fn reset_to_the_level_start_places_again() {
        let mut r = flying();
        assert_eq!(r.check(START), Some(([0.0; 3], 0.0)));
        assert_eq!(r.check([0.0, 0.0, 0.0]), None, "back at takeoff: no loop");
    }

    #[test]
    fn own_placement_is_not_a_reset() {
        let mut r = flying();
        r.placed([0.0; 3], 90.0);
        assert_eq!(r.check(START), None, "the first pose after a placement");
    }

    #[test]
    fn saved_respawn_point_kept() {
        let mut r = flying();
        assert_eq!(r.check([-5000.0, 100.0, 300.0]), None);
    }

    #[test]
    fn flying_through_the_start_is_flight() {
        let mut r = flying();
        let mut p = [2000.0, 500.0, 800.0];
        for _ in 0..200 {
            p = [p[0] - 4.0, p[1] - 4.0, p[2] - 3.8];
            assert_eq!(r.check(p), None);
        }
        assert!(distance(p, START) < AT_START_CM, "{p:?}");
    }

    #[test]
    fn nothing_known_nothing_done() {
        let mut r = Respawn::default();
        r.check([0.0; 3]);
        assert_eq!(r.check(START), None);
        r.level_start(START);
        r.check([5000.0, 0.0, 0.0]);
        assert_eq!(r.check(START), None, "never placed by the client");
    }
}
