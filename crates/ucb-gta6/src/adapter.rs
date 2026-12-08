// SPDX-License-Identifier: GPL-3.0-or-later
//! The only crossing between the frames and the game's frame.
//!
//! The mod's frame and the game's frame are both right-handed, Z up, in
//! metres (`docs/re-notes.md` § 3): positions pass through unchanged, as
//! `f32` on the game side. A mod camera looks along its +X, its up is +Z
//! (so its left is +Y); the game's is given by its right, forward and up
//! axes.

use glam::{DQuat, DVec3};

/// A position (m) and an orientation in the mod's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position_m: DVec3,
    pub orientation: DQuat,
}

use crate::game::addresses::VFOV_MAX_DEG;

/// Camera in the game's frame format (`game::addresses::frame`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameCamera {
    pub right: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
    pub position: [f32; 3],
    /// Vertical FOV (degrees), already clamped to what the game accepts.
    pub vfov_deg: f32,
}

fn to_f32(v: DVec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

/// Mod position → game.
pub fn to_game_position(p: DVec3) -> [f32; 3] {
    to_f32(p)
}

/// Game position → mod.
pub fn from_game_position(p: [f32; 3]) -> DVec3 {
    DVec3::new(p[0].into(), p[1].into(), p[2].into())
}

/// Heading (radians, 0 facing +X, increasing to the left) of a game forward
/// axis (the character's, for example). Only the horizontal projection
/// matters.
pub fn heading_from_game_forward(forward: [f32; 3]) -> f64 {
    f64::from(forward[1]).atan2(f64::from(forward[0]))
}

/// Vertical FOV (degrees) of an image with aspect ratio `aspect` (width /
/// height) whose horizontal FOV is `hfov_deg`.
pub fn vfov_deg(hfov_deg: f64, aspect: f64) -> f64 {
    2.0 * ((hfov_deg.to_radians() / 2.0).tan() / aspect)
        .atan()
        .to_degrees()
}

/// A mod camera (looking +X, up +Z) in the game's frame, at vertical FOV
/// `vfov_deg` clamped to what the game accepts.
pub fn camera_to_game(pose: &Pose, vfov_deg: f64) -> GameCamera {
    let q = pose.orientation;
    GameCamera {
        right: to_f32(q * DVec3::NEG_Y),
        forward: to_f32(q * DVec3::X),
        up: to_f32(q * DVec3::Z),
        position: to_game_position(pose.position_m),
        vfov_deg: (vfov_deg as f32).clamp(1.0, VFOV_MAX_DEG),
    }
}

/// The GTA point (absolute, metres) that corresponds to Uncrashed's origin,
/// and the character's heading at takeoff (degrees, 0 toward +X, increasing
/// to the left): Uncrashed's forward (+X) is turned to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub origin_m: DVec3,
    pub heading_deg: f64,
}

/// Horizontal forward axis of a heading (degrees): inverse of [`heading_from_game_forward`].
#[must_use]
pub fn heading_forward(heading_deg: f64) -> DVec3 {
    let h = heading_deg.to_radians();
    DVec3::new(h.cos(), h.sin(), 0.0)
}

/// An Uncrashed pose (cm, XYZW quaternion, left-handed frame: X forward,
/// Y right, Z up) in the mod's frame (m, right-handed, Z up): Y-axis
/// mirror, rotation by the anchor's heading, translation to its origin.
#[must_use]
pub fn unreal_to_game(anchor: &Anchor, pos_cm: [f32; 3], rot_xyzw: [f32; 4]) -> Pose {
    let local = DVec3::new(
        f64::from(pos_cm[0]),
        -f64::from(pos_cm[1]),
        f64::from(pos_cm[2]),
    ) / 100.0;
    // Y mirror: axis (x, −y, z), opposite angle
    let raw = DQuat::from_xyzw(
        -f64::from(rot_xyzw[0]),
        f64::from(rot_xyzw[1]),
        -f64::from(rot_xyzw[2]),
        f64::from(rot_xyzw[3]),
    );
    // unreadable rotation (zero or non-finite): the anchor's heading alone
    let mirrored = if raw.is_finite() && raw.length() > 1e-6 {
        raw.normalize()
    } else {
        DQuat::IDENTITY
    };
    let turn = DQuat::from_rotation_z(anchor.heading_deg.to_radians());
    Pose {
        position_m: anchor.origin_m + turn * local,
        orientation: turn * mirrored,
    }
}

/// The FPV camera of the Uncrashed drone in the game's frame, for an image
/// with aspect ratio `aspect` (width / height).
#[must_use]
pub fn drone_camera(anchor: &Anchor, s: &ucb_proto::DroneState, aspect: f64) -> GameCamera {
    camera_to_game(
        &unreal_to_game(anchor, s.cam_pos_cm, s.cam_rot_xyzw),
        vfov_deg(f64::from(s.cam_hfov_deg), aspect),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < eps)
    }

    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    #[test]
    fn position_round_trip() {
        for i in 0..10 {
            let f = f64::from(i);
            let p = DVec3::new(-1500.0 + 317.3 * f, 2200.5 - 451.9 * f, -3.2 + 41.7 * f);
            let back = from_game_position(to_game_position(p));
            assert!((back - p).length() < 1e-3, "{p} → {back}");
        }
        // near the character (hundreds of metres): to a tenth of a millimetre
        let p = DVec3::new(-16.71, -18.37, 7.02);
        assert!((from_game_position(to_game_position(p)) - p).length() < 1e-4);
    }

    #[test]
    fn forward_maps_to_game_forward() {
        let pose = Pose {
            position_m: DVec3::new(1.0, 2.0, 3.0),
            orientation: DQuat::IDENTITY,
        };
        let cam = camera_to_game(&pose, 60.0);
        assert!(close(cam.forward, [1.0, 0.0, 0.0], 1e-6));
        assert!(close(cam.up, [0.0, 0.0, 1.0], 1e-6));
        assert!(close(cam.right, [0.0, -1.0, 0.0], 1e-6));
        // the game's rule: right × forward = up
        assert!(close(cross(cam.right, cam.forward), cam.up, 1e-6));
        assert_eq!(cam.position, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn pitch_roll_yaw_follow_the_pose() {
        // 90° yaw to the left: looking +Y, right +X
        let yaw = camera_to_game(
            &Pose {
                position_m: DVec3::ZERO,
                orientation: DQuat::from_rotation_z(90f64.to_radians()),
            },
            60.0,
        );
        assert!(close(yaw.forward, [0.0, 1.0, 0.0], 1e-6));
        assert!(close(yaw.right, [1.0, 0.0, 0.0], 1e-6));
        // nose up 30° (negative rotation about +Y, like the uptilt)
        let pitch = camera_to_game(
            &Pose {
                position_m: DVec3::ZERO,
                orientation: DQuat::from_rotation_y(-30f64.to_radians()),
            },
            60.0,
        );
        assert!(pitch.forward[2] > 0.49 && pitch.forward[2] < 0.51);
        // 45° roll to the right (positive rotation about forward +X): the
        // right side goes down
        let roll = camera_to_game(
            &Pose {
                position_m: DVec3::ZERO,
                orientation: DQuat::from_rotation_x(45f64.to_radians()),
            },
            60.0,
        );
        assert!(roll.right[2] < -0.7);
        for cam in [yaw, pitch, roll] {
            assert!(close(cross(cam.right, cam.forward), cam.up, 1e-5));
        }
    }

    #[test]
    fn heading_round_trip() {
        for deg in [-170.0, -90.0, -12.5, 0.0, 33.0, 90.0, 179.0] {
            let h = f64::to_radians(deg);
            let forward = [h.cos() as f32, h.sin() as f32, 0.2];
            assert!(
                (heading_from_game_forward(forward) - h).abs() < 1e-6,
                "{deg}"
            );
        }
    }

    #[test]
    fn vfov_of_bench_lens() {
        let v = vfov_deg(143.7, 16.0 / 9.0);
        assert!((v - 119.5).abs() < 0.1, "{v}");
    }

    #[test]
    fn vfov_is_bounded_to_the_game_limit() {
        let pose = Pose {
            position_m: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
        };
        assert_eq!(camera_to_game(&pose, 140.0).vfov_deg, 130.0);
        assert_eq!(camera_to_game(&pose, 119.5).vfov_deg, 119.5);
    }

    /// Unreal yaw (degrees, positive from +X toward +Y, so to the right) as an XYZW quaternion.
    pub(crate) fn quat_from_unreal_yaw(deg: f64) -> [f32; 4] {
        let h = deg.to_radians() / 2.0;
        [0.0, 0.0, h.sin() as f32, h.cos() as f32]
    }

    pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn identity_camera() -> GameCamera {
        camera_to_game(
            &Pose {
                position_m: DVec3::ZERO,
                orientation: DQuat::IDENTITY,
            },
            60.0,
        )
    }

    #[test]
    fn unreal_forward_becomes_character_gaze() {
        // character turned 90°: Unreal's forward (+X) follows its gaze
        let a = Anchor {
            origin_m: DVec3::new(100.0, 200.0, 30.0),
            heading_deg: 90.0,
        };
        let p = unreal_to_game(&a, [1000.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
        let expected = a.origin_m + heading_forward(90.0) * 10.0;
        assert!(
            (p.position_m - expected).length() < 1e-6,
            "{:?}",
            p.position_m
        );
        // and the camera looks the same way
        let cam = camera_to_game(&p, 60.0);
        assert!(dot(cam.forward, to_f32(heading_forward(90.0))) > 0.999);
    }

    #[test]
    fn unreal_right_stays_right() {
        let a = Anchor {
            origin_m: DVec3::ZERO,
            heading_deg: 0.0,
        };
        let p = unreal_to_game(&a, [0.0, 100.0, 0.0], [0.0, 0.0, 0.0, 1.0]); // Unreal +Y = right
        assert!(dot(to_f32(p.position_m), identity_camera().right) > 0.99);
    }

    #[test]
    fn unreal_yaw_turns_the_right_way() {
        // +90° yaw in Unreal (to the right, seen from above) → GTA gaze to the right
        let a = Anchor {
            origin_m: DVec3::ZERO,
            heading_deg: 0.0,
        };
        let cam = camera_to_game(
            &unreal_to_game(&a, [0.0; 3], quat_from_unreal_yaw(90.0)),
            60.0,
        );
        assert!(
            dot(cam.forward, identity_camera().right) > 0.999,
            "{:?}",
            cam.forward
        );
        assert!(dot(cam.up, [0.0, 0.0, 1.0]) > 0.999);
    }

    #[test]
    fn up_stays_up() {
        let a = Anchor {
            origin_m: DVec3::new(5.0, 6.0, 7.0),
            heading_deg: 37.0,
        };
        let p = unreal_to_game(&a, [0.0, 0.0, 250.0], [0.0, 0.0, 0.0, 1.0]);
        assert!((p.position_m - DVec3::new(5.0, 6.0, 9.5)).length() < 1e-9);
        // 30° nose-down pitch in Unreal (rotation about Unreal +Y): the gaze goes down
        let h = (30f64.to_radians() / 2.0) as f32;
        let cam = camera_to_game(
            &unreal_to_game(&a, [0.0; 3], [0.0, h.sin(), 0.0, h.cos()]),
            60.0,
        );
        assert!(cam.forward[2] < -0.49, "{:?}", cam.forward);
    }

    #[test]
    fn heading_round_trip_degrees() {
        for deg in [-170.0, -45.0, 0.0, 30.0, 90.0, 179.0] {
            let back = heading_from_game_forward(to_f32(heading_forward(deg))).to_degrees();
            assert!((back - deg).abs() < 1e-4, "{deg} → {back}");
        }
    }

    #[test]
    fn drone_camera_uses_uncrashed_fov() {
        let a = Anchor {
            origin_m: DVec3::ZERO,
            heading_deg: 0.0,
        };
        let s = ucb_proto::DroneState {
            cam_hfov_deg: 120.0,
            cam_rot_xyzw: [0.0, 0.0, 0.0, 1.0],
            ..Default::default()
        };
        let cam = drone_camera(&a, &s, 16.0 / 9.0);
        assert!((f64::from(cam.vfov_deg) - vfov_deg(120.0, 16.0 / 9.0)).abs() < 1e-4);
    }

    #[test]
    fn zero_or_invalid_rotation_gives_the_anchor_heading() {
        let a = Anchor {
            origin_m: DVec3::ZERO,
            heading_deg: 90.0,
        };
        for q in [[0.0; 4], [f32::NAN, 0.0, 0.0, 1.0]] {
            let cam = camera_to_game(&unreal_to_game(&a, [0.0; 3], q), 60.0);
            assert!(
                cam.forward.iter().all(|c| c.is_finite()),
                "{q:?} → {:?}",
                cam.forward
            );
            assert!(dot(cam.forward, to_f32(heading_forward(90.0))) > 0.999);
        }
    }
}
