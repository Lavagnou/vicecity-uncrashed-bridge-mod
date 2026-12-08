// SPDX-License-Identifier: GPL-3.0-or-later
//! Lens measurement (dev tool): inert unless a file `ucb-lens-test.txt` sits next to the bridge
//! DLL. Once the drone stands on the ground, Uncrashed's own lens is shown in phases (as set,
//! turned off, then at other strengths) through engine functions only, and each phase is
//! announced in the shared message (`lens <phase>`) so that the bench captures the window. The
//! mod's lens is fitted to these captures (`tools/lens_fit.py`): nothing of Uncrashed's shader
//! is read. Everything is restored at the end; nothing is written to the player's files.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};

/// After the drone appears: time for the level to settle, then one phase every `PHASE_MS`.
const START_MS: u64 = 6000;
const PHASE_MS: u64 = 3000;
/// `FPostProcessSettings::WeightedBlendables` (UE 4.27): array of `{ weight, object }`.
const PP_BLENDABLES: usize = 0x550;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Uncrashed's lens as the player set it.
    AsSet,
    /// The lens material's weight at 0: the image as rendered, before the warp.
    Off,
    /// The lens at another strength (`warp` of the parameter collection).
    Warp(f32),
    /// Everything restored.
    Done,
}

impl Phase {
    /// The shared message announcing it.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Phase::AsSet => "lens on".into(),
            Phase::Off => "lens off".into(),
            Phase::Warp(k) => format!("lens k{k}"),
            Phase::Done => "lens done".into(),
        }
    }
}

/// The phase `since_ms` after the drone appeared.
#[must_use]
pub fn phase_at(since_ms: u64) -> Option<Phase> {
    let i = since_ms.checked_sub(START_MS)? / PHASE_MS;
    Some(match i {
        0 => Phase::AsSet,
        1 => Phase::Off,
        2 => Phase::Warp(0.5),
        3 => Phase::Warp(1.5),
        _ => Phase::Done,
    })
}

/// What the engine calls need, found once.
struct Lens {
    camera: UObjectPtr,
    camera_class: UObjectPtr,
    material: UObjectPtr,
    collection: UObjectPtr,
    warp_name: u64,
    warp_as_set: f32,
}

pub struct LensTest {
    dir: Option<PathBuf>,
    flying_since: Option<u64>,
    current: Option<Phase>,
    lens: Option<Lens>,
}

impl LensTest {
    #[must_use]
    pub fn from_trigger_file() -> LensTest {
        let dir = crate::boot::dll_path()
            .and_then(|d| d.parent().map(std::path::Path::to_path_buf))
            .filter(|d| d.join("ucb-lens-test.txt").is_file());
        if dir.is_some() {
            crate::log!("lens test: ucb-lens-test.txt found, phases will run");
        }
        LensTest {
            dir,
            flying_since: None,
            current: None,
            lens: None,
        }
    }

    /// One tick; returns the message to show when the phase changes.
    pub fn tick(&mut self, ue: &Ue, now_ms: u64, pawn: Option<UObjectPtr>) -> Option<String> {
        let dir = self.dir.clone()?;
        let pawn = pawn?;
        let since = *self.flying_since.get_or_insert(now_ms);
        let phase = phase_at(now_ms - since)?;
        if self.current == Some(phase) || self.current == Some(Phase::Done) {
            return None;
        }
        if self.lens.is_none() {
            match find(ue, pawn) {
                Ok(l) => {
                    let _ = std::fs::write(dir.join("ucb-lens-test-values.txt"), values(ue, &l));
                    self.lens = Some(l);
                }
                Err(e) => {
                    crate::log!("lens test: {e}");
                    self.current = Some(Phase::Done);
                    return Some(format!("lens failed: {e}"));
                }
            }
        }
        let l = self.lens.as_ref()?;
        let (weight, warp) = match phase {
            Phase::AsSet | Phase::Done => (1.0, l.warp_as_set),
            Phase::Off => (0.0, l.warp_as_set),
            Phase::Warp(k) => (1.0, k),
        };
        set_weight(ue, l, weight);
        crate::lens::set_scalar(ue, pawn, l.collection, l.warp_name, warp);
        self.current = Some(phase);
        crate::log!("lens test: {}", phase.label());
        Some(phase.label())
    }
}

fn find(ue: &Ue, pawn: UObjectPtr) -> Result<Lens, &'static str> {
    let pk = ue.class_of(pawn).ok_or("no pawn class")?;
    let camera = ue
        .property_offset(pk, "CameraFPV")
        .and_then(|o| mem::ptr(pawn.0 + o))
        .map(UObjectPtr)
        .ok_or("no CameraFPV")?;
    let camera_class = ue.class_of(camera).ok_or("no camera class")?;
    let pp = ue
        .property_offset(camera_class, "PostProcessSettings")
        .ok_or("no PostProcessSettings")?;
    let arr = camera.0 + pp + PP_BLENDABLES;
    let data = mem::ptr(arr).ok_or("no blendables")?;
    let num = mem::read::<i32>(arr + 8).unwrap_or(0).clamp(0, 32) as usize;
    let material = (0..num)
        .filter_map(|i| mem::ptr(data + 16 * i + 8).map(UObjectPtr))
        .find(|&o| ue.name_of(o).as_deref() == Some("PPM_LensWarp"))
        .ok_or("no lens material on the camera")?;
    let collection = ue
        .find_path(crate::lens::COLLECTION)
        .ok_or("no lens parameter collection")?;
    let warp_name =
        crate::lens::collection_name(ue, collection, "warp").ok_or("no warp parameter")?;
    let mut l = Lens {
        camera,
        camera_class,
        material,
        collection,
        warp_name,
        warp_as_set: 0.0,
    };
    l.warp_as_set =
        crate::lens::scalar(ue, pawn, collection, warp_name).ok_or("warp unreadable")?;
    Ok(l)
}

fn set_weight(ue: &Ue, l: &Lens, weight: f32) {
    if let Some(mut c) = Call::new(ue, l.camera_class, "AddOrUpdateBlendable") {
        // TScriptInterface: the object, then its interface pointer (only the object is read)
        c.set("InBlendableObject", [l.material.0, 0usize])
            .set("InWeight", weight);
        // SAFETY: game thread; the camera is the drone's live component.
        unsafe { c.invoke(l.camera) };
    }
}

/// The camera values the fit needs.
fn values(ue: &Ue, l: &Lens) -> String {
    let mut out = String::new();
    for name in ["FieldOfView", "AspectRatio"] {
        let v = ue
            .property_offset(l.camera_class, name)
            .and_then(|o| mem::read::<f32>(l.camera.0 + o));
        let _ = writeln!(out, "{name} = {v:?}");
    }
    let _ = writeln!(out, "warp = {}", l.warp_as_set);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_in_order_then_done() {
        assert_eq!(phase_at(0), None);
        assert_eq!(phase_at(START_MS - 1), None);
        let seq: Vec<_> = (0..8)
            .map(|i| phase_at(START_MS + i * PHASE_MS + PHASE_MS / 2))
            .collect();
        assert_eq!(
            seq,
            [
                Some(Phase::AsSet),
                Some(Phase::Off),
                Some(Phase::Warp(0.5)),
                Some(Phase::Warp(1.5)),
                Some(Phase::Done),
                Some(Phase::Done),
                Some(Phase::Done),
                Some(Phase::Done),
            ]
        );
        assert_eq!(Phase::Warp(0.5).label(), "lens k0.5");
        assert_eq!(Phase::Off.label(), "lens off");
        assert_eq!(Phase::AsSet.label(), "lens on");
        assert_eq!(Phase::Done.label(), "lens done");
    }
}
