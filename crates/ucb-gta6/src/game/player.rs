// SPDX-License-Identifier: GPL-3.0-or-later
//! The local character: its `CPed` (`addresses::LOCAL_PLAYER`), whose frame
//! has the same layout as the camera's (notes § 5).

use crate::adapter::{from_game_position, heading_from_game_forward};
use crate::game::addresses::{LOCAL_PLAYER, PED_MATRIX};
use crate::image::TitleImage;

/// The local character (Z up, meters): its feet, and its heading (0 toward
/// +X, increasing to the left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPose {
    pub feet: glam::DVec3,
    pub heading_rad: f64,
    /// The game's 32 m cell it is in (`docs/re-notes.md` § 11): `feet` is
    /// relative to its corner.
    pub cell: (i16, i16),
}

/// Height of the character's center above its feet (GTA convention; to be
/// verified in game: drone visibly sitting on the ground, notes § 5).
pub const FEET_BELOW_CENTER_M: f64 = 1.0;

/// The character's pose from its frame (16 `f32`: right, forward, up,
/// position, 4 per row; the 4th component of the position carries the cell,
/// two `i16`). `None` if a value of the pose is not finite.
#[must_use]
pub fn player_pose(matrix: &[f32; 16]) -> Option<PlayerPose> {
    // the 4th components are not floats (the cell is one of them)
    if matrix
        .iter()
        .enumerate()
        .any(|(i, v)| i % 4 != 3 && !v.is_finite())
    {
        return None;
    }
    let cell = matrix[15].to_bits();
    let forward = [matrix[4], matrix[5], matrix[6]];
    if forward[0] == 0.0 && forward[1] == 0.0 {
        return None;
    }
    let center = from_game_position([matrix[12], matrix[13], matrix[14]]);
    Some(PlayerPose {
        feet: center - glam::DVec3::Z * FEET_BELOW_CENTER_M,
        heading_rad: heading_from_game_forward(forward),
        cell: (cell as u16 as i16, (cell >> 16) as u16 as i16),
    })
}

/// The local character, or `None` during a load (null pointer).
///
/// # Safety
/// `image` is the game image loaded in this process.
#[must_use]
pub unsafe fn read_local_player(image: &TitleImage) -> Option<PlayerPose> {
    let slot = image.va(LOCAL_PLAYER) as *const usize;
    // SAFETY: global of the game image (address checked by the
    // `addresses_are_in_image` test), 8-aligned.
    let ped = unsafe { slot.read_volatile() };
    if ped < 0x1_0000 || ped % 8 != 0 {
        return None;
    }
    // SAFETY: a `CPed` alive as long as the game keeps this pointer (read on
    // the game's update thread, as Darner does); frame 16-aligned.
    let matrix = unsafe { ((ped + PED_MATRIX) as *const [f32; 16]).read_volatile() };
    player_pose(&matrix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pose_from_matrix() {
        let mut m = [0.0f32; 16];
        m[0..3].copy_from_slice(&[-1.0, 0.0, 0.0]); // right
        m[4..7].copy_from_slice(&[0.0, 1.0, 0.0]); // forward: +Y
        m[8..11].copy_from_slice(&[0.0, 0.0, 1.0]);
        m[12..15].copy_from_slice(&[10.0, 20.0, 6.0]);
        let pose = player_pose(&m).unwrap();
        assert!((pose.feet - glam::DVec3::new(10.0, 20.0, 5.0)).length() < 1e-6);
        assert!((pose.heading_rad - 90f64.to_radians()).abs() < 1e-6);
        m[13] = f32::NAN;
        assert!(player_pose(&m).is_none());
    }

    #[test]
    fn player_cell_is_read() {
        let mut m = [0.0f32; 16];
        m[4..7].copy_from_slice(&[0.0, 1.0, 0.0]);
        m[15] = f32::from_bits(0xff54_ffb7);
        assert_eq!(player_pose(&m).unwrap().cell, (-73, -172));
        // the cell (-1, -1) is a NaN as a float: the pose stays valid
        m[15] = f32::from_bits(0xffff_ffff);
        assert_eq!(player_pose(&m).unwrap().cell, (-1, -1));
    }
}
