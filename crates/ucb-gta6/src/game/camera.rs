// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading and writing the camera in the frame the game publishes on every
//! frame (`addresses::frame`, notes § 2). Only the axes, the position, its
//! cell ([`write_cell`]) and the FOV are written; the other 4th components,
//! the planes and the flags stay the game's.

use crate::adapter::GameCamera;
use crate::game::addresses::frame;

/// Side of a game cell (m).
pub const CELL_M: f64 = 32.0;

/// The corner of a game cell, in absolute terms.
#[must_use]
pub fn cell_offset((cx, cy): (i16, i16)) -> glam::DVec3 {
    glam::DVec3::new(f64::from(cx) * CELL_M, f64::from(cy) * CELL_M, 0.0)
}

/// An absolute point as the game stores it: its cell (the position over [`CELL_M`],
/// truncated toward zero, as seen in game) and the position within it. The game streams the
/// map from the cell: a camera or a character kept in the takeoff cell far from it leaves the
/// map unloaded around them.
#[must_use]
pub fn split_cell(absolute: glam::DVec3) -> ((i16, i16), glam::DVec3) {
    let cell = |v: f64| {
        (v / CELL_M)
            .trunc()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
    };
    let c = (cell(absolute.x), cell(absolute.y));
    (c, absolute - cell_offset(c))
}

/// Writes `cam` (its position relative to `cell`'s corner) in the cell it is in.
pub fn write_camera_in_cell(bytes: &mut [u8], cam: &GameCamera, cell: (i16, i16)) {
    let p = cam.position.map(f64::from);
    let (own, local) = split_cell(cell_offset(cell) + glam::DVec3::from_array(p));
    write_camera(
        bytes,
        &GameCamera {
            position: [local.x as f32, local.y as f32, local.z as f32],
            ..*cam
        },
    );
    write_cell(bytes, own);
}

/// Bytes of the frame that the mod reads or writes (up to and including the far plane).
pub const FRAME_LEN: usize = frame::FAR + 4;

fn put3(bytes: &mut [u8], at: usize, v: [f32; 3]) {
    for (i, c) in v.iter().enumerate() {
        put(bytes, at + 4 * i, *c);
    }
}

fn put(bytes: &mut [u8], at: usize, v: f32) {
    bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn get(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn get3(bytes: &[u8], at: usize) -> [f32; 3] {
    [get(bytes, at), get(bytes, at + 4), get(bytes, at + 8)]
}

/// Writes the game's 32 m cell (`docs/re-notes.md` § 11) into the 4th
/// component of the position: the takeoff cell, whose collisions the
/// session holds, so that the camera and the collisions refer to the same
/// corner even if the game's camera was in the neighboring cell.
pub fn write_cell(bytes: &mut [u8], (cx, cy): (i16, i16)) {
    let at = frame::POSITION + 12;
    bytes[at..at + 2].copy_from_slice(&cx.to_le_bytes());
    bytes[at + 2..at + 4].copy_from_slice(&cy.to_le_bytes());
}

/// Writes `cam` into the frame (`bytes`: at least [`FRAME_LEN`] bytes).
pub fn write_camera(bytes: &mut [u8], cam: &GameCamera) {
    put3(bytes, frame::RIGHT, cam.right);
    put3(bytes, frame::FORWARD, cam.forward);
    put3(bytes, frame::UP, cam.up);
    put3(bytes, frame::POSITION, cam.position);
    put(bytes, frame::VFOV_DEG, cam.vfov_deg);
}

/// The camera the frame contains.
#[must_use]
pub fn read_camera(bytes: &[u8]) -> GameCamera {
    GameCamera {
        right: get3(bytes, frame::RIGHT),
        forward: get3(bytes, frame::FORWARD),
        up: get3(bytes, frame::UP),
        position: get3(bytes, frame::POSITION),
        vfov_deg: get(bytes, frame::VFOV_DEG),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takeoffs seen in game (2026-12-08): the cell is the absolute position over 32 m,
    /// truncated toward zero; the position within it has the cell's sign.
    #[test]
    fn cells_split_as_the_game_does() {
        for (absolute, cell, local) in [
            ([-5307.80, 3562.86], (-165, 111), [-27.80, 10.86]),
            ([-5314.07, 3556.45], (-166, 111), [-2.07, 4.45]),
            ([-5279.12, 3575.48], (-164, 111), [-31.12, 23.48]),
        ] {
            let (c, l) = split_cell(glam::DVec3::new(absolute[0], absolute[1], 64.0));
            assert_eq!(c, cell, "{absolute:?}");
            assert!((l.x - local[0]).abs() < 1e-6 && (l.y - local[1]).abs() < 1e-6);
            assert_eq!(l.z, 64.0);
        }
    }

    /// The review of the LOD-only city: a camera far from the takeoff is written in its own
    /// cell, so the game streams the map where it looks.
    #[test]
    fn camera_written_in_its_own_cell() {
        let cam = GameCamera {
            right: [1.0, 0.0, 0.0],
            forward: [0.0, 1.0, 0.0],
            up: [0.0, 0.0, 1.0],
            // within the takeoff cell (-165, 111): absolute (-5130, 3512, 70)
            position: [150.0, -40.0, 70.0],
            vfov_deg: 60.0,
        };
        let mut bytes = vec![0u8; FRAME_LEN];
        write_camera_in_cell(&mut bytes, &cam, (-165, 111));
        let written = read_camera(&bytes);
        assert_eq!(written.position, [-10.0, 24.0, 70.0]);
        let at = frame::POSITION + 12;
        let cell = (
            i16::from_le_bytes([bytes[at], bytes[at + 1]]),
            i16::from_le_bytes([bytes[at + 2], bytes[at + 3]]),
        );
        assert_eq!(cell, (-160, 109));
    }

    #[test]
    fn write_then_read_and_keep_the_rest() {
        let mut bytes = [0xABu8; 0x60];
        let cam = GameCamera {
            right: [1.0, 2.0, 3.0],
            forward: [4.0, 5.0, 6.0],
            up: [7.0, 8.0, 9.0],
            position: [100.0, -200.0, 30.5],
            vfov_deg: 119.5,
        };
        write_camera(&mut bytes, &cam);
        assert_eq!(read_camera(&bytes), cam);
        // 4th components, near/far planes and the rest: untouched
        for at in [0x0c, 0x1c, 0x2c, 0x3c, 0x40, frame::NEAR, frame::FAR, 0x5c] {
            assert_eq!(&bytes[at..at + 4], &[0xAB; 4], "offset {at:#x}");
        }
        assert_eq!(bytes[0x30..0x34], 100.0f32.to_le_bytes());
    }

    #[test]
    fn cell_goes_after_the_position() {
        let mut bytes = [0xABu8; 0x60];
        write_cell(&mut bytes, (-73, -172));
        assert_eq!(
            u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()),
            0xff54_ffb7
        );
        assert_eq!(&bytes[0x38..0x3c], &[0xAB; 4]);
        assert_eq!(&bytes[0x40..0x44], &[0xAB; 4]);
    }
}
