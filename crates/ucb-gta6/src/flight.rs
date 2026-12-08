// SPDX-License-Identifier: GPL-3.0-or-later
//! Flight in GTA, without the game: takeoff anchor, drone camera, character
//! hiding place, wanted pause, and reaction to Uncrashed's state.

use glam::DVec3;
use ucb_proto::DroneState;

use crate::adapter::{Anchor, GameCamera, drone_camera, unreal_to_game};
use crate::bridge::Uncrashed;
use crate::game::camera::cell_offset;
pub use crate::game::carry::HIDE_DEPTH_M;
use crate::game::player::PlayerPose;

/// Distance (m) between the character's feet and the drone placed in front of them.
pub const SPAWN_AHEAD_M: f64 = 2.0;
/// Height of Uncrashed's floor above the character's estimated feet: the
/// camera of the landed drone (a few centimetres above its slab) ended up
/// just under GTA's ground (in-game test of 2026-12-07). Until the real
/// ground of phase 3.
pub const SPAWN_LIFT_M: f64 = 0.15;
/// The hidden character stays within this distance (m, horizontal) of the takeoff: past about
/// 160 m GTA pulls them back to the takeoff on every frame, and that back-and-forth preceded
/// each of four hangs (re-notes § 8).
pub const HOLD_RADIUS_M: f64 = 150.0;
/// On the hold radius, below the drone's ground, they go this much deeper (m): the ground
/// there is unknown.
pub const BEYOND_DEPTH_M: f64 = 20.0;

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

    /// Where to hide the character (absolute): under the drone, [`HIDE_DEPTH_M`] below the
    /// lowest surface under it (out of sight from roofs and floors; the map loads around
    /// them), or below the takeoff ground while that surface is unknown.
    #[must_use]
    pub fn hidden_absolute(&self, s: &DroneState) -> DVec3 {
        self.hidden_absolute_within(s, Some(HOLD_RADIUS_M))
    }

    /// As [`Flight::hidden_absolute`], held within `radius` (m) of the takeoff, if any.
    #[must_use]
    pub fn hidden_absolute_within(&self, s: &DroneState, radius: Option<f64>) -> DVec3 {
        let drone = unreal_to_game(&self.anchor, s.pos_cm, s.rot_xyzw).position_m;
        let takeoff_ground = self.anchor.origin_m.z - SPAWN_LIFT_M;
        let ground = if s.ground_cm.is_finite() {
            let under = [s.pos_cm[0], s.pos_cm[1], s.ground_cm];
            unreal_to_game(&self.anchor, under, s.rot_xyzw).position_m.z
        } else {
            takeoff_ground
        };
        let away = (drone - self.anchor.origin_m).truncate();
        if let Some(r) = radius
            && away.length() > r
        {
            let edge = self.anchor.origin_m.truncate() + away.normalize() * r;
            let z = ground.min(takeoff_ground) - HIDE_DEPTH_M - BEYOND_DEPTH_M;
            return cell_offset(self.cell) + edge.extend(z);
        }
        cell_offset(self.cell) + DVec3::new(drone.x, drone.y, ground - HIDE_DEPTH_M)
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
        // the character hidden under the drone, below the takeoff ground, in absolute terms
        let s = DroneState {
            pos_cm: [500.0, 0.0, 1000.0],
            ground_cm: f32::NAN,
            ..DroneState::default()
        };
        let h = f.hidden_absolute(&s);
        let expected =
            crate::game::camera::cell_offset((3, -4)) + DVec3::new(10.0, 27.0, 31.0 - HIDE_DEPTH_M);
        assert!((h - expected).length() < 1e-6, "{h:?}");
    }

    /// The hidden character stays far below the ground under the drone: the game's mission
    /// and cutscene triggers, pickups and prompts are zones a few metres high around a marker
    /// on the ground; 40 m deep is out of them (and was held in game, `carry.rs`).
    #[test]
    fn hidden_far_below_the_ground_triggers() {
        let f = flight();
        let s = DroneState {
            pos_cm: [500.0, 0.0, 300.0],
            ground_cm: 0.0,
            ..DroneState::default()
        };
        let ground = unreal_to_game(&f.anchor, [500.0, 0.0, 0.0], s.rot_xyzw)
            .position_m
            .z;
        let h = f.hidden_absolute(&s);
        assert!(ground - h.z >= 40.0, "{} m below the ground", ground - h.z);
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

    /// Past about 160 m GTA pulls the character back to the takeoff on every frame, and the
    /// back-and-forth preceded each of four hangs (180-275 m, re-notes § 8): they stay on the
    /// hold radius, deeper (the ground there is unknown).
    #[test]
    fn hidden_no_further_than_the_hold_radius() {
        let f = flight();
        // 400 m ahead of the takeoff (heading 90°: ahead is +Y)
        let s = DroneState {
            pos_cm: [40_000.0, 0.0, 1000.0],
            ground_cm: -1000.0,
            ..DroneState::default()
        };
        let h = f.hidden_absolute(&s);
        let expected = crate::game::camera::cell_offset((3, -4))
            + DVec3::new(
                10.0,
                22.0 + HOLD_RADIUS_M,
                31.15 - 10.0 - HIDE_DEPTH_M - BEYOND_DEPTH_M,
            );
        assert!((h - expected).length() < 1e-3, "{h:?} vs {expected:?}");
    }

    /// The physics experiment lifts the radius: the character goes under the drone, however far.
    #[test]
    fn hidden_anywhere_without_a_radius() {
        let f = flight();
        let s = DroneState {
            pos_cm: [40_000.0, 0.0, 1000.0],
            ground_cm: -1000.0,
            ..DroneState::default()
        };
        let h = f.hidden_absolute_within(&s, None);
        let expected = crate::game::camera::cell_offset((3, -4))
            + DVec3::new(10.0, 22.0 + 400.0, 31.15 - 10.0 - HIDE_DEPTH_M);
        assert!((h - expected).length() < 1e-3, "{h:?} vs {expected:?}");
        assert_eq!(
            f.hidden_absolute(&s),
            f.hidden_absolute_within(&s, Some(HOLD_RADIUS_M))
        );
    }

    #[test]
    fn hidden_under_the_lowest_ground() {
        let f = flight();
        // the lowest surface 20 m under the drone, itself 10 m above the takeoff point
        let s = DroneState {
            pos_cm: [500.0, 0.0, 1000.0],
            ground_cm: -1000.0,
            ..DroneState::default()
        };
        let h = f.hidden_absolute(&s);
        let expected = crate::game::camera::cell_offset((3, -4))
            + DVec3::new(10.0, 27.0, 31.15 - 10.0 - HIDE_DEPTH_M);
        assert!((h - expected).length() < 1e-4, "{h:?} vs {expected:?}");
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
