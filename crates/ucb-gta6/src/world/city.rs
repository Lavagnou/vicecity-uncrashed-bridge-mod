// SPDX-License-Identifier: GPL-3.0-or-later
//! What GTA has loaded around the drone, as meshes and placed bodies (phase 3). Meshes are in
//! their body's own frame (game frame, metres) so `f32` keeps its precision far from the map's
//! origin; a body is one mesh at one placement.

use crate::world::shapes::{Placement, Shape};
use std::collections::HashMap;
use std::sync::Arc;

/// A mesh's identity: stable while its source stays loaded; a reused address with another
/// content gives another key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshKey(pub u64);

/// One mesh placed in the game's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub body: u64,
    pub mesh: MeshKey,
    /// The body's frame: for a piece of the city, its centre with the game's axes; for an
    /// object, its instance matrix (child matrix included).
    pub at: Placement,
}

/// A snapshot of the city around the drone.
#[derive(Clone, Debug, Default)]
pub struct City {
    pub meshes: HashMap<MeshKey, Arc<Vec<Shape>>>,
    /// Pieces of the map (static).
    pub statics: Vec<Placed>,
    /// Level instances (vehicles, peds, props, trees, interiors): placed like the statics, and
    /// moved when their pose changes.
    pub objects: Vec<Placed>,
}

/// A stable 64-bit identity from a few words (FNV-1a over their bytes).
#[must_use]
pub fn key_of(words: &[u64]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for w in words {
        for b in w.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_differ_with_any_word() {
        let k = key_of(&[1, 2, 3]);
        assert_eq!(k, key_of(&[1, 2, 3]));
        assert_ne!(k, key_of(&[1, 2, 4]));
        assert_ne!(k, key_of(&[2, 1, 3]));
    }
}
