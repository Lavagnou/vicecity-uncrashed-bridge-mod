// SPDX-License-Identifier: GPL-3.0-or-later
//! Range probe (dev tool): inert unless a file `ucb-range-probe.txt` sits next to the bridge
//! DLL. Far from its start, Uncrashed's video signal fades, then the drone is sent back. Once
//! the drone has flown 8 s, the probe moves it away in steps (100 m up, then along X) and logs
//! what Uncrashed holds about its signal and its map's bounds (`AMapSettings`); then it tries
//! the map's `MaxDistance` set very high. Only memory and reflected calls; everything put back; nothing of Uncrashed's code is
//! read, only the names it declares and the values it holds.

use crate::ue::{UObjectPtr, Ue, mem};
use crate::world::method;

/// Flying time before the first step.
const START_MS: u64 = 8000;
/// Each step's length; the logging period.
const STEP_MS: u64 = 4000;
const LOG_MS: u64 = 500;
/// Height of every placement (cm): the drone falls freely meanwhile.
const HEIGHT_CM: f32 = 10_000.0;
/// Distances along X (m).
const DISTANCES_M: [f32; 9] = [0.0, 50.0, 100.0, 200.0, 300.0, 500.0, 800.0, 1200.0, 2000.0];
/// The far point for the trials (m).
const FAR_M: f32 = 2000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// The drone placed this far (m), Uncrashed's settings as they are.
    Distance(f32),
    /// The map's `MaxDistance` set very high, the drone placed this far (m).
    NoLimit(f32),
    Done,
}

fn steps() -> Vec<Step> {
    let mut v: Vec<Step> = DISTANCES_M.iter().map(|&d| Step::Distance(d)).collect();
    v.extend([FAR_M, 10_000.0, 30_000.0].map(Step::NoLimit));
    v.push(Step::Done);
    v
}

pub struct RangeProbe {
    on: bool,
    flying_since: Option<u64>,
    pawn: Option<UObjectPtr>,
    step: usize,
    step_since: u64,
    logged: u64,
    /// The map settings actor and its `MaxDistance`, to put back.
    saved: Option<(UObjectPtr, f32)>,
    plan: Vec<Step>,
}

impl RangeProbe {
    #[must_use]
    pub fn from_trigger_file() -> RangeProbe {
        let on = crate::boot::dll_path()
            .and_then(|d| d.parent().map(std::path::Path::to_path_buf))
            .is_some_and(|d| d.join("ucb-range-probe.txt").is_file());
        if on {
            crate::log!("range probe: ucb-range-probe.txt found, steps will run");
        }
        RangeProbe {
            on,
            flying_since: None,
            pawn: None,
            step: 0,
            step_since: 0,
            logged: 0,
            saved: None,
            plan: steps(),
        }
    }

    pub fn tick(&mut self, ue: &Ue, now_ms: u64, pawn: Option<UObjectPtr>, steady: bool) {
        if !self.on || self.plan[self.step] == Step::Done && self.saved.is_none() {
            return;
        }
        let Some(pawn) = pawn.filter(|_| steady) else {
            self.flying_since = None;
            return;
        };
        if self.pawn != Some(pawn) {
            self.pawn = Some(pawn);
            self.flying_since = Some(now_ms);
            crate::log!("range probe: drone {pawn:?}");
        }
        let since = *self.flying_since.get_or_insert(now_ms);
        if now_ms < since + START_MS {
            return;
        }
        let Some(map) = offset(ue, pawn, "MapSettingsRef")
            .and_then(|o| mem::ptr(pawn.0 + o))
            .map(UObjectPtr)
        else {
            return;
        };
        if self.saved.is_none() && self.step == 0 && self.step_since == 0 {
            let max = float(ue, map, "MaxDistance").unwrap_or(f32::NAN);
            let size = mem::read::<[f32; 2]>(map.0 + offset(ue, map, "BoxSize2D").unwrap_or(0))
                .filter(|_| offset(ue, map, "BoxSize2D").is_some());
            crate::log!(
                "range probe: map settings {map:?}: MaxDistance {max}, BoxSize2D {size:?}, box at {:?}",
                location(ue, map)
            );
            self.saved = Some((map, max));
            self.begin(ue, pawn, now_ms);
        }
        if now_ms >= self.step_since + STEP_MS {
            self.step += 1;
            self.begin(ue, pawn, now_ms);
        }
        if now_ms >= self.logged + LOG_MS && self.plan[self.step] != Step::Done {
            self.logged = now_ms;
            let f = |n: &str| float(ue, pawn, n).unwrap_or(f32::NAN);
            let pos = location(ue, pawn);
            let out = method(ue, map, "GetOutOfMapRatio", |c| {
                c.set("WorldPos", pos);
            })
            .and_then(|c| c.get::<f32>("OutOfMap"));
            let to_box = method(ue, map, "Get distance to Map Box", |c| {
                c.set("PlayerPos", pos);
            })
            .and_then(|c| c.get::<f32>("Distance"));
            crate::log!(
                "range probe {:?}: pos {pos:?} out of map {out:?} to box {to_box:?} base {:.3} final {:.3} max {:?}",
                self.plan[self.step],
                f("Base_SignalLoss"),
                f("Final Video Signal Loss"),
                float(ue, map, "MaxDistance"),
            );
        }
    }

    /// The step `self.step` begins.
    fn begin(&mut self, ue: &Ue, pawn: UObjectPtr, now_ms: u64) {
        self.step_since = now_ms;
        let step = self.plan[self.step];
        crate::log!("range probe: step {step:?}");
        let Some((map, max)) = self.saved else {
            return;
        };
        match step {
            Step::Distance(d) => place(ue, pawn, d),
            Step::NoLimit(d) => {
                set_float(ue, map, "MaxDistance", 1.0e9);
                place(ue, pawn, d);
            }
            Step::Done => {
                set_float(ue, map, "MaxDistance", max);
                place(ue, pawn, 0.0);
                self.saved = None;
                crate::log!("range probe: done, everything put back");
            }
        }
    }
}

fn place(ue: &Ue, pawn: UObjectPtr, x_m: f32) {
    let ok = method(ue, pawn, "SafeTeleport", |c| {
        c.set("Target", [x_m * 100.0, 0.0, HEIGHT_CM])
            .set("DestRotation", [0.0f32, 0.0, 0.0])
            .set("bSnapToGround", false);
    })
    .and_then(|c| c.get::<bool>("bTeleported"));
    crate::log!("range probe: placed at {x_m} m: {ok:?}");
}

fn location(ue: &Ue, pawn: UObjectPtr) -> [f32; 3] {
    method(ue, pawn, "K2_GetActorLocation", |_| {})
        .and_then(|c| c.get::<[f32; 3]>("ReturnValue"))
        .unwrap_or([f32::NAN; 3])
}

fn offset(ue: &Ue, o: UObjectPtr, name: &str) -> Option<usize> {
    ue.property_offset(ue.class_of(o)?, name)
}

fn float(ue: &Ue, o: UObjectPtr, name: &str) -> Option<f32> {
    mem::read::<f32>(o.0 + offset(ue, o, name)?)
}

fn set_float(ue: &Ue, o: UObjectPtr, name: &str, v: f32) {
    if let Some(off) = offset(ue, o, name) {
        // SAFETY: a live object's reflected float, in memory only.
        unsafe { ((o.0 + off) as *mut f32).write(v) };
    }
}
