// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's map edge, lifted. Its video signal fades with the distance to the level's map box
//! (`AMapSettings::GetOutOfMapRatio`: that distance over `MaxDistance`, 180 m in the hangar), and
//! at a ratio of 1 the drone is sent back to the start: measured with the range probe, 800 m
//! from the start. GTA's map has no such edge: `MaxDistance` is raised in memory, so the ratio
//! stays near 0 wherever the drone flies (30 km measured). Nothing is written to the player's
//! files.

use crate::ue::{UObjectPtr, Ue, mem};

/// The map's `MaxDistance` while the mod flies (cm): 10 000 km.
pub const NO_LIMIT_CM: f32 = 1.0e9;

/// The value to write over the map's `MaxDistance` (`None`: unreadable, or already lifted).
#[must_use]
pub fn lifted(current: Option<f32>) -> Option<f32> {
    current.filter(|&c| c < NO_LIMIT_CM).map(|_| NO_LIMIT_CM)
}

/// Lifts the map edge of the drone's level, if it is not yet. Returns the previous limit (cm)
/// when it was lifted now.
pub fn lift(ue: &Ue, pawn: UObjectPtr) -> Option<f32> {
    let offset =
        |o: UObjectPtr, name: &str| ue.class_of(o).and_then(|k| ue.property_offset(k, name));
    let map = offset(pawn, "MapSettingsRef")
        .and_then(|o| mem::ptr(pawn.0 + o))
        .map(UObjectPtr)
        .filter(|m| ue.is_live(*m))?;
    let at = map.0 + offset(map, "MaxDistance")?;
    let current = mem::read::<f32>(at);
    let value = lifted(current)?;
    // SAFETY: the live map settings actor's reflected float, in memory only.
    unsafe { (at as *mut f32).write(value) };
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hangars_limit_is_lifted_once() {
        assert_eq!(lifted(Some(18_000.0)), Some(NO_LIMIT_CM));
        assert_eq!(lifted(Some(NO_LIMIT_CM)), None, "already lifted");
        assert_eq!(lifted(None), None, "unreadable: nothing written");
    }

    /// Uncrashed's ratio (distance to the map box over `MaxDistance`) stays near 0 across GTA's
    /// map once lifted: 30 km from the box, 0.003 (measured: 0.00295).
    #[test]
    fn far_flight_keeps_the_signal() {
        let ratio = 3_000_000.0 / NO_LIMIT_CM;
        assert!(ratio < 0.01);
    }
}
