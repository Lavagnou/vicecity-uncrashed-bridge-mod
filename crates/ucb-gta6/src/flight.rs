// SPDX-License-Identifier: GPL-3.0-or-later
//! Flight in GTA, without the game: takeoff anchor, drone camera and motion (the world
//! streams around it), wanted pause, and reaction to Uncrashed's state.

use glam::DVec3;
use ucb_proto::DroneState;

use crate::adapter::{Anchor, GameCamera, drone_camera, unreal_to_game};
use crate::bridge::Uncrashed;
use crate::game::camera::cell_offset;
use crate::game::player::PlayerPose;

/// Distance (m) between the character's feet and the drone placed in front of them.
pub const SPAWN_AHEAD_M: f64 = 2.0;
/// Height of Uncrashed's floor above the character's estimated feet: the
/// camera of the landed drone (a few centimetres above its slab) ended up
/// just under GTA's ground (in-game test of 2026-12-07). Until the real
/// ground of phase 3.
pub const SPAWN_LIFT_M: f64 = 0.15;
/// Game z (m) of the sea's surface: Uncrashed's safety floor, under GTA's city
/// (to measure in game: re-notes § 8).
pub const SEA_LEVEL_M: f64 = 0.0;
/// GTA's ground this close under the takeoff point (cm): the city is there, the drone may fly.
const TAKEOFF_FLOOR_CM: f32 = 300.0;
/// The drone flies without its ground after this long (the sea still catches it).
pub const TAKEOFF_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Without ground under the drone after this long, the hold moves it back to where the
/// character stood: facing a slope, the point ahead can be inside the hill.
pub const HOLD_FALLBACK: std::time::Duration = std::time::Duration::from_secs(2);

/// Where the takeoff hold places the drone (Uncrashed cm, from the takeoff point) after `waited`.
#[must_use]
pub fn hold_point(waited: std::time::Duration) -> [f32; 3] {
    if waited < HOLD_FALLBACK {
        [0.0; 3]
    } else {
        // Uncrashed's X is ahead: the character's feet are behind the takeoff point
        [-(SPAWN_AHEAD_M * 100.0) as f32, 0.0, 0.0]
    }
}

/// May the drone, held at its takeoff point for `waited`, be let go?
#[must_use]
pub fn takeoff_ready(s: &DroneState, waited: std::time::Duration) -> bool {
    let near = s.floor_cm.is_finite() && s.pos_cm[2] - s.floor_cm < TAKEOFF_FLOOR_CM;
    near || waited >= TAKEOFF_WAIT
}

/// A flight in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    /// Uncrashed's origin, in the takeoff cell (m, relative to its corner).
    pub anchor: Anchor,
    /// The 32 m takeoff cell, kept for the whole flight.
    pub cell: (i16, i16),
}

impl Flight {
    /// The drone placed 2 m in front of the character, on the ground (their feet), at their heading.
    #[must_use]
    pub fn start(p: &PlayerPose) -> Flight {
        let ahead = DVec3::new(p.heading_rad.cos(), p.heading_rad.sin(), 0.0);
        Flight {
            anchor: Anchor {
                origin_m: p.feet + ahead * SPAWN_AHEAD_M + DVec3::Z * SPAWN_LIFT_M,
                heading_deg: p.heading_rad.to_degrees(),
            },
            cell: p.cell,
        }
    }

    /// The takeoff anchor in absolute terms (the city's frame).
    #[must_use]
    pub fn absolute_anchor(&self) -> Anchor {
        Anchor {
            origin_m: cell_offset(self.cell) + self.anchor.origin_m,
            heading_deg: self.anchor.heading_deg,
        }
    }

    /// The drone's FPV camera, for an image with aspect ratio `aspect`.
    #[must_use]
    pub fn camera(&self, s: &DroneState, aspect: f64) -> GameCamera {
        drone_camera(&self.anchor, s, aspect)
    }

    /// The drone in the city's frame: its absolute position (m) and velocity (m/s), for the
    /// game's streaming focus.
    #[must_use]
    pub fn drone_motion(&self, s: &DroneState) -> (DVec3, DVec3) {
        let anchor = self.absolute_anchor();
        let at = |cm: [f32; 3]| unreal_to_game(&anchor, cm, s.rot_xyzw).position_m;
        let pos = at(s.pos_cm);
        // one second ahead, along Uncrashed's velocity
        let ahead = std::array::from_fn(|i| s.pos_cm[i] + s.vel_cm_s[i]);
        (pos, at(ahead) - pos)
    }
}

/// Should Uncrashed be paused?
#[must_use]
pub fn pause_wanted(
    player_present: bool,
    focused: bool,
    game_paused: bool,
    menu_open: bool,
) -> bool {
    !player_present || !focused || game_paused || menu_open
}

/// What the flight must do after seeing Uncrashed's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameAction {
    Stay,
    Leave(&'static str),
}

#[must_use]
pub fn after_state(flying: bool, state: &Uncrashed) -> FrameAction {
    match state {
        Uncrashed::Lost(_) | Uncrashed::Incompatible(_) | Uncrashed::Idle if flying => {
            FrameAction::Leave("Uncrashed stopped: FPV mode ended")
        }
        _ => FrameAction::Stay,
    }
}

/// What the takeoff wait does, depending on Uncrashed's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Still preparing: this message on screen.
    Keep(String),
    /// Ready: take off.
    Fly,
    /// Failed: this message, and back on foot.
    Abort(String),
}

#[must_use]
pub fn waiting_next(state: &Uncrashed) -> Waiting {
    match state {
        Uncrashed::Idle | Uncrashed::Starting => Waiting::Keep("Uncrashed is starting…".into()),
        Uncrashed::Ready => Waiting::Fly,
        Uncrashed::NotInstalled => {
            Waiting::Abort("Uncrashed not found in the Steam libraries".into())
        }
        Uncrashed::Refused(m) => Waiting::Abort(format!("Uncrashed not launched: {m}")),
        Uncrashed::Incompatible(m) => Waiting::Abort(format!("unsupported Uncrashed version: {m}")),
        Uncrashed::Lost(m) => Waiting::Abort(format!("Uncrashed lost: {m}")),
    }
}

/// The pause sent to Uncrashed, on change only.
#[derive(Debug, Default)]
pub struct PauseSync {
    sent: Option<bool>,
}

impl PauseSync {
    /// The pause to send, if it changed.
    pub fn update(&mut self, want: bool) -> Option<bool> {
        (self.sent != Some(want)).then(|| {
            self.sent = Some(want);
            want
        })
    }

    /// Uncrashed's known state (the client itself sent `paused`).
    pub fn reset(&mut self, paused: bool) {
        self.sent = Some(paused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wanted_pause() {
        assert!(!pause_wanted(true, true, false, false));
        assert!(
            pause_wanted(false, true, false, false),
            "loading: no character"
        );
        assert!(
            pause_wanted(true, false, false, false),
            "window without focus"
        );
        assert!(pause_wanted(true, true, true, false), "game paused");
        assert!(pause_wanted(true, true, false, true), "menu open");
    }

    #[test]
    fn leaves_when_uncrashed_is_lost() {
        assert!(matches!(
            after_state(true, &Uncrashed::Lost("x".into())),
            FrameAction::Leave(_)
        ));
        assert!(matches!(
            after_state(true, &Uncrashed::Incompatible("x".into())),
            FrameAction::Leave(_)
        ));
        assert!(matches!(
            after_state(true, &Uncrashed::Ready),
            FrameAction::Stay
        ));
        assert!(matches!(
            after_state(false, &Uncrashed::Lost("x".into())),
            FrameAction::Stay
        ));
    }

    #[test]
    fn anchor_two_metres_ahead_on_the_ground() {
        let p = PlayerPose {
            feet: DVec3::new(10.0, 20.0, 31.0),
            heading_rad: 90f64.to_radians(),
            cell: (3, -4),
        };
        let f = Flight::start(&p);
        assert!(
            // 15 cm above the feet: the landed drone's camera does not go under GTA's ground
            (f.anchor.origin_m - DVec3::new(10.0, 22.0, 31.15)).length() < 1e-9,
            "{:?}",
            f.anchor.origin_m
        );
        assert!((f.anchor.heading_deg - 90.0).abs() < 1e-9);
        assert_eq!(f.cell, (3, -4));
    }

    fn flight() -> Flight {
        Flight::start(&PlayerPose {
            feet: DVec3::new(10.0, 20.0, 31.0),
            heading_rad: 90f64.to_radians(),
            cell: (3, -4),
        })
    }

    #[test]
    fn absolute_anchor_includes_the_cell() {
        let f = flight();
        let a = f.absolute_anchor();
        let expected = crate::game::camera::cell_offset((3, -4)) + DVec3::new(10.0, 22.0, 31.15);
        assert!((a.origin_m - expected).length() < 1e-9);
        assert_eq!(a.heading_deg, f.anchor.heading_deg);
    }

    /// Heading 90°: Uncrashed's forward is the city's +Y; the velocity turns with it.
    #[test]
    fn drone_motion_in_the_citys_frame() {
        let f = flight();
        let s = DroneState {
            pos_cm: [500.0, 0.0, 1000.0],
            vel_cm_s: [1000.0, 0.0, 200.0],
            ..DroneState::default()
        };
        let (pos, vel) = f.drone_motion(&s);
        let expected = crate::game::camera::cell_offset((3, -4)) + DVec3::new(10.0, 27.0, 41.15);
        assert!((pos - expected).length() < 1e-3, "{pos:?}");
        assert!(
            (vel - DVec3::new(0.0, 10.0, 2.0)).length() < 1e-3,
            "{vel:?}"
        );
    }

    #[test]
    fn takeoff_waits_for_ground() {
        let s = |floor_cm: f32| DroneState {
            pos_cm: [0.0, 0.0, 0.0],
            floor_cm,
            ..DroneState::default()
        };
        let second = std::time::Duration::from_secs(1);
        assert!(
            !takeoff_ready(&s(f32::NAN), second),
            "nothing under the drone yet"
        );
        assert!(
            takeoff_ready(&s(-15.0), second),
            "GTA's ground just under it"
        );
        assert!(
            !takeoff_ready(&s(-2000.0), second),
            "only something far below"
        );
        assert!(
            takeoff_ready(&s(f32::NAN), second * 5),
            "no longer than 5 s"
        );
    }

    #[test]
    fn pause_sent_on_change_only() {
        let mut s = PauseSync::default();
        assert_eq!(s.update(false), Some(false), "first state sent");
        let sent: Vec<_> = (0..10).filter_map(|_| s.update(true)).collect();
        assert_eq!(sent, vec![true]);
        assert_eq!(s.update(false), Some(false));
        s.reset(false);
        assert_eq!(s.update(false), None, "takeoff: already unpaused");
    }

    #[test]
    fn takeoff_wait() {
        assert_eq!(
            waiting_next(&Uncrashed::Starting),
            Waiting::Keep("Uncrashed is starting…".into())
        );
        assert_eq!(
            waiting_next(&Uncrashed::Idle),
            Waiting::Keep("Uncrashed is starting…".into())
        );
        assert_eq!(waiting_next(&Uncrashed::Ready), Waiting::Fly);
        assert_eq!(
            waiting_next(&Uncrashed::Refused("Steam closed".into())),
            Waiting::Abort("Uncrashed not launched: Steam closed".into())
        );
        assert!(
            matches!(waiting_next(&Uncrashed::NotInstalled), Waiting::Abort(m) if m.contains("not found"))
        );
        assert!(
            matches!(waiting_next(&Uncrashed::Incompatible("v9".into())), Waiting::Abort(m) if m.contains("v9"))
        );
        assert!(
            matches!(waiting_next(&Uncrashed::Lost("stop".into())), Waiting::Abort(m) if m.contains("stop"))
        );
    }
}
