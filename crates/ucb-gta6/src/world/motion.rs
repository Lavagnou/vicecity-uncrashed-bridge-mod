// SPDX-License-Identifier: GPL-3.0-or-later
//! The speed of GTA's moving objects, from their successive poses against a fine clock: a car
//! must push the drone with its speed (re-notes § 8), and GTA's own velocity is not read.

use glam::DVec3;
use std::collections::HashMap;
use std::time::Instant;

/// Faster than this between two poses, an object jumped (respawn, streaming).
pub const TELEPORT_SPEED_M_S: f64 = 100.0;
/// Time constant of the velocity filter (s).
const TAU_S: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Velocity {
    /// Put it there at once, with no speed.
    Teleport,
    /// m/s, in the game's frame.
    Moving(DVec3),
}

#[derive(Clone, Copy, Debug)]
struct Track {
    pos: DVec3,
    at: Instant,
    /// `None` until a second pose gave a first measure.
    vel: Option<DVec3>,
}

/// The objects' last poses and filtered velocities.
#[derive(Debug, Default)]
pub struct Motion {
    tracks: HashMap<u64, Track>,
}

impl Motion {
    /// `body` is at `pos_m` at `now`: its velocity, or a teleport.
    pub fn update(&mut self, body: u64, pos_m: DVec3, now: Instant) -> Velocity {
        let Some(track) = self.tracks.get_mut(&body) else {
            self.tracks.insert(
                body,
                Track {
                    pos: pos_m,
                    at: now,
                    vel: None,
                },
            );
            return Velocity::Teleport;
        };
        let dt = now.saturating_duration_since(track.at).as_secs_f64();
        if dt <= 0.0 {
            return track.vel.map_or(Velocity::Teleport, Velocity::Moving);
        }
        let raw = (pos_m - track.pos) / dt;
        track.pos = pos_m;
        track.at = now;
        if !raw.is_finite() || raw.length() > TELEPORT_SPEED_M_S {
            track.vel = None;
            return Velocity::Teleport;
        }
        let vel = match track.vel {
            // the first measure is taken as it is: no ramp from zero
            None => raw,
            Some(v) => v + (raw - v) * (1.0 - (-dt / TAU_S).exp()),
        };
        track.vel = Some(vel);
        Velocity::Moving(vel)
    }

    pub fn forget(&mut self, body: u64) {
        self.tracks.remove(&body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn speed(v: Velocity) -> f64 {
        match v {
            Velocity::Moving(v) => v.length(),
            Velocity::Teleport => f64::NAN,
        }
    }

    #[test]
    fn velocity_from_poses() {
        let mut m = Motion::default();
        let t0 = Instant::now();
        let step = Duration::from_millis(16);
        let at = |k: u32| (DVec3::X * 30.0 * (step * k).as_secs_f64(), t0 + step * k);
        let (p, t) = at(0);
        assert_eq!(m.update(1, p, t), Velocity::Teleport, "first sight");
        let mut last = Velocity::Teleport;
        for k in 1..=7 {
            let (p, t) = at(k);
            last = m.update(1, p, t);
        }
        assert!((speed(last) - 30.0).abs() < 1.5, "{last:?}");
        // a 10 m jump in 16 ms
        let (p, t) = at(8);
        assert_eq!(m.update(1, p + DVec3::Y * 10.0, t), Velocity::Teleport);
    }

    #[test]
    fn still_objects_have_no_speed() {
        let mut m = Motion::default();
        let t0 = Instant::now();
        m.update(2, DVec3::ONE, t0);
        let v = m.update(2, DVec3::ONE, t0 + Duration::from_millis(16));
        assert_eq!(v, Velocity::Moving(DVec3::ZERO));
    }

    #[test]
    fn same_instant_keeps_the_last_velocity() {
        let mut m = Motion::default();
        let t0 = Instant::now();
        m.update(3, DVec3::ZERO, t0);
        let v = m.update(3, DVec3::X * 0.16, t0 + Duration::from_millis(16));
        assert_eq!(
            m.update(3, DVec3::X * 0.16, t0 + Duration::from_millis(16)),
            v
        );
    }

    #[test]
    fn jitter_is_smoothed() {
        // poses read at irregular instants (8 / 24 ms), the object at a steady 20 m/s
        let mut m = Motion::default();
        let t0 = Instant::now();
        let mut t_ms = 0u64;
        let mut last = Velocity::Teleport;
        for k in 0..40u64 {
            t_ms += if k % 2 == 0 { 8 } else { 24 };
            // the pose is the object's at the game's 16 ms frame, not at the read instant
            let frame_ms = (t_ms / 16) * 16;
            let p = DVec3::X * 20.0 * frame_ms as f64 / 1000.0;
            last = m.update(4, p, t0 + Duration::from_millis(t_ms));
        }
        assert!((speed(last) - 20.0).abs() < 4.0, "{last:?}");
    }

    #[test]
    fn forgotten_objects_start_again() {
        let mut m = Motion::default();
        let t0 = Instant::now();
        m.update(5, DVec3::ZERO, t0);
        m.forget(5);
        assert_eq!(
            m.update(5, DVec3::X, t0 + Duration::from_millis(16)),
            Velocity::Teleport
        );
    }
}
