// SPDX-License-Identifier: GPL-3.0-or-later
//! The strength of Uncrashed's lens distortion as the player set it (`warp` of the parameter
//! collection `MC_LensWarpFov`), read through the engine (`KismetMaterialLibrary`) about once a
//! second and published to the client, which draws the mod's own lens with it.

use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};

pub const COLLECTION: &str = "/Game/PPM_mat/LensWarp/MC_LensWarpFov.MC_LensWarpFov";
const MATERIALS: &str = "/Script/Engine.Default__KismetMaterialLibrary";
/// Largest strength drawn (Uncrashed's setting goes up to 1.5).
pub const MAX_K: f32 = 2.0;

/// The strength to draw from the value read: 0 when unread, unset (negative) or invalid.
#[must_use]
pub fn strength(raw: Option<f32>) -> f32 {
    match raw {
        Some(k) if k.is_finite() && k > 0.0 => k.min(MAX_K),
        _ => 0.0,
    }
}

/// What is published for a value read (`None`: the parameter is not set).
#[must_use]
pub fn published(raw: Option<f32>) -> f32 {
    match raw {
        Some(k) if k >= 0.0 => strength(Some(k)),
        _ => ucb_proto::LENS_UNKNOWN,
    }
}

#[derive(Default)]
pub struct LensReader {
    next_ms: u64,
    /// The collection and the FName of its `warp` parameter, once found.
    found: Option<(UObjectPtr, u64)>,
    /// The search for the collection walks all objects: spaced out while it finds nothing.
    search: crate::retry::Backoff,
    searches: u32,
    /// The last value logged.
    logged: Option<f32>,
    pub k: f32,
}

impl LensReader {
    /// Whether a read is due at `now_ms` (and the next one planned a second later).
    fn due(&mut self, now_ms: u64) -> bool {
        if now_ms < self.next_ms {
            return false;
        }
        self.next_ms = now_ms + 1000;
        true
    }

    /// The strength, read again when due; `world` is any live object of the flight level.
    pub fn tick(&mut self, ue: &Ue, now_ms: u64, world: UObjectPtr) -> f32 {
        if self.due(now_ms) {
            if self.found.is_none() && self.search.due(now_ms) {
                let collection = ue.find_path(COLLECTION);
                self.found = collection.and_then(|c| Some((c, collection_name(ue, c, "warp")?)));
                self.searches += 1;
                if self.found.is_some() {
                    self.search.reset();
                    crate::log!("lens: parameter collection found");
                } else {
                    self.k = ucb_proto::LENS_UNKNOWN;
                }
                if self.found.is_none() && self.searches <= 3 {
                    crate::log!(
                        "lens: {} (search {}, next ones spaced out)",
                        if collection.is_some() {
                            "collection without its warp parameter"
                        } else {
                            "collection not found"
                        },
                        self.searches
                    );
                }
            }
            if let Some((c, name)) = self.found {
                let raw = scalar(ue, world, c, name);
                self.k = published(raw);
                if self.logged != Some(self.k) {
                    self.logged = Some(self.k);
                    crate::log!("lens: warp read {raw:?}, strength drawn {:.2}", self.k);
                }
            }
        }
        self.k
    }
}

/// The FName of a parameter, from the live collection instance (`TMap<FName, float>` at +0x40,
/// elements of 24 bytes starting with the name).
#[must_use]
pub fn collection_name(ue: &Ue, collection: UObjectPtr, name: &str) -> Option<u64> {
    let k = ue.find_class("MaterialParameterCollectionInstance")?;
    let off = ue.property_offset(k, "Collection")?;
    let inst = ue
        .all_of(k)
        .into_iter()
        .find(|&i| mem::ptr(i.0 + off) == Some(collection.0))?;
    let data = mem::ptr(inst.0 + 0x40)?;
    let num = mem::read::<i32>(inst.0 + 0x48)?.clamp(0, 32) as usize;
    (0..num)
        .map(|n| data + 24 * n)
        .find(|&e| ue.fname_at(e).is_some_and(|n| n.eq_ignore_ascii_case(name)))
        .and_then(mem::read::<u64>)
}

/// A scalar of the collection, through `KismetMaterialLibrary::GetScalarParameterValue`.
pub fn scalar(ue: &Ue, world: UObjectPtr, collection: UObjectPtr, name: u64) -> Option<f32> {
    let lib = ue.find_class("KismetMaterialLibrary")?;
    let cdo = ue.find_path(MATERIALS)?;
    let mut c = Call::new(ue, lib, "GetScalarParameterValue")?;
    c.set("WorldContextObject", world.0)
        .set("Collection", collection.0)
        .set("ParameterName", name);
    // SAFETY: game thread (bridge tick); static function on its default object.
    unsafe { c.invoke(cdo) };
    c.get::<f32>("ReturnValue")
}

/// Sets a scalar of the collection (`SetScalarParameterValue`): the lens measurement only.
pub fn set_scalar(ue: &Ue, world: UObjectPtr, collection: UObjectPtr, name: u64, value: f32) {
    let (Some(lib), Some(cdo)) = (
        ue.find_class("KismetMaterialLibrary"),
        ue.find_path(MATERIALS),
    ) else {
        return;
    };
    if let Some(mut c) = Call::new(ue, lib, "SetScalarParameterValue") {
        c.set("WorldContextObject", world.0)
            .set("Collection", collection.0)
            .set("ParameterName", name)
            .set("ParameterValue", value);
        // SAFETY: as above.
        unsafe { c.invoke(cdo) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parameter unset (an official drone): unknown, not 0 — Uncrashed still draws its lens.
    #[test]
    fn unset_is_unknown() {
        assert_eq!(published(Some(0.8)), 0.8);
        assert_eq!(published(Some(0.0)), 0.0, "lens turned off by the player");
        assert_eq!(published(None), ucb_proto::LENS_UNKNOWN);
    }

    #[test]
    fn strength_of_the_setting() {
        assert_eq!(strength(None), 0.0);
        // the collection's default (-1) before Uncrashed sets it
        assert_eq!(strength(Some(-1.0)), 0.0);
        assert_eq!(strength(Some(1.0)), 1.0);
        assert_eq!(strength(Some(f32::NAN)), 0.0);
        assert_eq!(strength(Some(9.0)), MAX_K);
    }

    #[test]
    fn read_once_a_second() {
        let mut r = LensReader::default();
        assert!(r.due(0));
        assert!(!r.due(999));
        assert!(r.due(1000));
        assert!(!r.due(1500));
    }
}
