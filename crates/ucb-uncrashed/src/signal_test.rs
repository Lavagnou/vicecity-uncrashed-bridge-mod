// SPDX-License-Identifier: GPL-3.0-or-later
//! Video signal captures (dev tool): inert unless a file `ucb-signal-test.txt` sits next to the
//! bridge DLL. Once the drone stands on the ground, Uncrashed draws its world again for a few
//! seconds and shows the drone camera's view in phases: without any of the camera's effects, as
//! the player set it (analog or digital), the same without the lens, then with the other video
//! system. A few consecutive frames of each are saved next to the bridge, with the camera's
//! effect materials and their values. The mod's own analog and digital effects are fitted to
//! these captures: nothing of Uncrashed's shaders is read. Everything is restored at the end;
//! nothing is written to the player's files. The captures are Uncrashed renders: they stay on
//! the machine, never in the repository.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};

/// Unpaused time with the same drone before the phases (placed, loaded, settled), then one
/// phase every `PHASE_MS`.
const START_MS: u64 = 12_000;
const PHASE_MS: u64 = 4000;
/// Into a phase: time for the effect to settle before the captures.
const SETTLE_MS: u64 = 1500;
/// Consecutive frames saved per phase (the analog noise moves from frame to frame).
pub const FRAMES: u32 = 6;
/// `FPostProcessSettings::WeightedBlendables` (UE 4.27): array of `{ weight, object }`.
const PP_BLENDABLES: usize = 0x550;
/// The lens, among the camera's effects.
const LENS_MATERIAL: &str = "PPM_LensWarp";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Every effect of the camera off: the image as rendered.
    Clean,
    /// The player's video system, as set.
    AsSet,
    /// The same without the lens.
    AsSetNoLens,
    /// The other video system.
    Other,
    /// The same without the lens.
    OtherNoLens,
    /// Every effect off again: the reference at the end.
    CleanEnd,
    /// Everything restored.
    Done,
}

impl Phase {
    /// Its name in the files and the log.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Phase::Clean => "clean",
            Phase::AsSet => "as-set",
            Phase::AsSetNoLens => "as-set-no-lens",
            Phase::Other => "other",
            Phase::OtherNoLens => "other-no-lens",
            Phase::CleanEnd => "clean-end",
            Phase::Done => "done",
        }
    }
}

/// The phase `since_ms` after the drone appeared, and the time spent in it.
#[must_use]
pub fn phase_at(since_ms: u64) -> Option<(Phase, u64)> {
    let t = since_ms.checked_sub(START_MS)?;
    let phase = match t / PHASE_MS {
        0 => Phase::Clean,
        1 => Phase::AsSet,
        2 => Phase::AsSetNoLens,
        3 => Phase::Other,
        4 => Phase::OtherNoLens,
        5 => Phase::CleanEnd,
        _ => Phase::Done,
    };
    Some((phase, t % PHASE_MS))
}

/// Should the frame be captured now: `in_phase_ms` into its phase, `taken` frames of it saved?
#[must_use]
pub fn capture_now(phase: Phase, in_phase_ms: u64, taken: u32) -> bool {
    phase != Phase::Done && in_phase_ms >= SETTLE_MS && taken < FRAMES
}

/// Waiting for a steady flight: the same drone, Uncrashed not paused.
#[derive(Debug, Default)]
pub struct Steady {
    pawn: Option<UObjectPtr>,
    since: Option<u64>,
    started: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    /// No drone, or paused.
    NotYet,
    /// Steady for this long (ms).
    Since(u64),
    /// Uncrashed replaced the drone while the phases ran.
    DroneChanged,
}

impl Steady {
    /// Before the phases, a pause or another drone starts the clock again; once they run, a
    /// pause only holds them and another drone stops them.
    pub fn since(&mut self, pawn: Option<UObjectPtr>, steady: bool, now_ms: u64) -> Wait {
        let Some(p) = pawn else { return Wait::NotYet };
        if self.pawn != Some(p) {
            if self.started {
                return Wait::DroneChanged;
            }
            self.pawn = Some(p);
            self.since = None;
        }
        if !steady {
            if !self.started {
                self.since = None;
            }
            return Wait::NotYet;
        }
        Wait::Since(now_ms - *self.since.get_or_insert(now_ms))
    }

    /// The phases started.
    pub fn started(&mut self) {
        self.started = true;
    }
}

/// What the engine calls need, found once.
struct Found {
    camera: UObjectPtr,
    camera_class: UObjectPtr,
    controller: UObjectPtr,
    /// The camera's effects and their weights as set.
    blendables: Vec<(UObjectPtr, f32)>,
    signal_type: u8,
}

pub struct SignalTest {
    dir: Option<PathBuf>,
    steady: Steady,
    current: Option<Phase>,
    taken: u32,
    found: Option<Found>,
    world_was_off: bool,
}

impl SignalTest {
    #[must_use]
    pub fn from_trigger_file() -> SignalTest {
        let dir = crate::boot::dll_path()
            .and_then(|d| d.parent().map(std::path::Path::to_path_buf))
            .filter(|d| d.join("ucb-signal-test.txt").is_file());
        if dir.is_some() {
            crate::log!("signal test: ucb-signal-test.txt found, phases will run");
        }
        SignalTest {
            dir,
            steady: Steady::default(),
            current: None,
            taken: 0,
            found: None,
            world_was_off: false,
        }
    }

    /// One tick (`pawn`: the drone; `steady`: Uncrashed not paused).
    pub fn tick(&mut self, ue: &Ue, now_ms: u64, pawn: Option<UObjectPtr>, steady: bool) {
        let Some(dir) = self.dir.clone() else { return };
        if self.current == Some(Phase::Done) {
            return;
        }
        let since = match self.steady.since(pawn, steady, now_ms) {
            Wait::NotYet => return,
            Wait::Since(t) => t,
            Wait::DroneChanged => {
                crate::log!("signal test: stopped, Uncrashed replaced the drone");
                self.current = Some(Phase::Done);
                return;
            }
        };
        let (Some(pawn), Some((phase, in_phase))) = (pawn, phase_at(since)) else {
            return;
        };
        if self.found.is_none() {
            self.steady.started();
            match find(ue, pawn) {
                Ok(f) => {
                    if let Err(e) = crate::capture_probe::install() {
                        crate::log!("signal test: no captures ({e})");
                        self.current = Some(Phase::Done);
                        return;
                    }
                    self.world_was_off = crate::boot::osd_image_mode();
                    if self.world_was_off {
                        crate::console::world_rendering(ue, pawn, true);
                    }
                    self.found = Some(f);
                }
                Err(e) => {
                    crate::log!("signal test: {e}");
                    self.current = Some(Phase::Done);
                    return;
                }
            }
        }
        let Some(f) = self.found.as_ref() else { return };
        if self.current != Some(phase) {
            apply(ue, pawn, f, phase);
            self.current = Some(phase);
            self.taken = 0;
            crate::log!("signal test: {}", phase.label());
            let mut text = format!("# {}\n", phase.label());
            describe(ue, f, &mut text);
            append(&dir.join("ucb-signal-test-values.txt"), &text);
            if phase == Phase::Done {
                if self.world_was_off {
                    crate::console::world_rendering(ue, pawn, false);
                }
                for line in crate::capture_probe::take_report() {
                    crate::log!("signal test: {line}");
                }
                return;
            }
        }
        if capture_now(phase, in_phase, self.taken) && !crate::capture_probe::pending() {
            let name = format!("signal-{}-{}", phase.label(), self.taken);
            crate::capture_probe::request_full(&name, dir);
            self.taken += 1;
        }
    }
}

fn find(ue: &Ue, pawn: UObjectPtr) -> Result<Found, &'static str> {
    let pk = ue.class_of(pawn).ok_or("no pawn class")?;
    let object = |owner: UObjectPtr, class: UObjectPtr, name: &str| {
        ue.property_offset(class, name)
            .and_then(|o| mem::ptr(owner.0 + o))
            .map(UObjectPtr)
    };
    let camera = object(pawn, pk, "CameraFPV").ok_or("no CameraFPV")?;
    let controller = object(pawn, pk, "Controller").ok_or("no controller")?;
    let camera_class = ue.class_of(camera).ok_or("no camera class")?;
    let signal_type = ue
        .class_of(controller)
        .and_then(|k| ue.property_offset(k, "VideoSignalType"))
        .and_then(|o| mem::read::<u8>(controller.0 + o))
        .ok_or("no VideoSignalType on the controller")?;
    let blendables = blendables(ue, camera, camera_class).ok_or("no camera effects")?;
    Ok(Found {
        camera,
        camera_class,
        controller,
        blendables,
        signal_type,
    })
}

/// The camera's effects and their weights.
fn blendables(ue: &Ue, camera: UObjectPtr, class: UObjectPtr) -> Option<Vec<(UObjectPtr, f32)>> {
    let pp = ue.property_offset(class, "PostProcessSettings")?;
    let arr = camera.0 + pp + PP_BLENDABLES;
    let data = mem::ptr(arr)?;
    let num = mem::read::<i32>(arr + 8)?.clamp(0, 32) as usize;
    Some(
        (0..num)
            .filter_map(|i| {
                let weight = mem::read::<f32>(data + 16 * i)?;
                Some((UObjectPtr(mem::ptr(data + 16 * i + 8)?), weight))
            })
            .collect(),
    )
}

fn set_weight(ue: &Ue, f: &Found, material: UObjectPtr, weight: f32) {
    if let Some(mut c) = Call::new(ue, f.camera_class, "AddOrUpdateBlendable") {
        // TScriptInterface: the object, then its interface pointer (only the object is read)
        c.set("InBlendableObject", [material.0, 0usize])
            .set("InWeight", weight);
        // SAFETY: game thread; the camera is the drone's live component.
        unsafe { c.invoke(f.camera) };
    }
}

/// Uncrashed's video system set to `value`, its camera refreshed as its options do.
fn set_signal_type(ue: &Ue, pawn: UObjectPtr, f: &Found, value: u8) {
    if let Some(o) = ue
        .class_of(f.controller)
        .and_then(|k| ue.property_offset(k, "VideoSignalType"))
    {
        // SAFETY: the controller's own byte property, on the game thread.
        unsafe { ((f.controller.0 + o) as *mut u8).write(value) };
    }
    if let Some(mut c) = ue
        .class_of(pawn)
        .and_then(|k| Call::new(ue, k, "Refresh Cam Video Mode"))
    {
        c.set("#EffectiveSignalLoss", 0u8);
        // SAFETY: game thread; the drone's own function.
        unsafe { c.invoke(pawn) };
    }
}

/// Sets the camera for `phase`. Uncrashed's own switch of video system adds and removes its
/// effect: the mod only turns effects off and back to their weights as set, never adds one.
fn apply(ue: &Ue, pawn: UObjectPtr, f: &Found, phase: Phase) {
    let now = || blendables(ue, f.camera, f.camera_class).unwrap_or_default();
    let is_lens = |m: UObjectPtr| ue.name_of(m).as_deref() == Some(LENS_MATERIAL);
    let as_set = |m: UObjectPtr| f.blendables.iter().find(|(o, _)| *o == m).map(|(_, w)| *w);
    match phase {
        Phase::Clean | Phase::CleanEnd => {
            for (m, _) in now() {
                set_weight(ue, f, m, 0.0);
            }
        }
        Phase::AsSet => {
            for (m, _) in now() {
                if let Some(w) = as_set(m) {
                    set_weight(ue, f, m, w);
                }
            }
        }
        Phase::Other => {
            set_signal_type(ue, pawn, f, u8::from(f.signal_type == 0));
            for (m, _) in now() {
                if is_lens(m) {
                    set_weight(ue, f, m, as_set(m).unwrap_or(1.0));
                }
            }
        }
        Phase::AsSetNoLens | Phase::OtherNoLens => {
            for (m, _) in now() {
                if is_lens(m) {
                    set_weight(ue, f, m, 0.0);
                }
            }
        }
        Phase::Done => {
            set_signal_type(ue, pawn, f, f.signal_type);
            for (m, _) in now() {
                if let Some(w) = as_set(m) {
                    set_weight(ue, f, m, w);
                }
            }
        }
    }
}

/// The video system and the camera's effects with their values, for the fit.
fn describe(ue: &Ue, f: &Found, out: &mut String) {
    let signal = ue
        .class_of(f.controller)
        .and_then(|k| ue.property_offset(k, "VideoSignalType"))
        .and_then(|o| mem::read::<u8>(f.controller.0 + o));
    let _ = writeln!(out, "VideoSignalType = {signal:?} (as set: {})", f.signal_type);
    for name in ["FieldOfView", "AspectRatio"] {
        let v = ue
            .property_offset(f.camera_class, name)
            .and_then(|o| mem::read::<f32>(f.camera.0 + o));
        let _ = writeln!(out, "{name} = {v:?}");
    }
    for (m, w) in blendables(ue, f.camera, f.camera_class).unwrap_or_default() {
        let _ = writeln!(out, "effect {} weight {w}", ue.full_name(m));
        crate::explore::object_values(ue, out, m);
    }
}

fn append(path: &std::path::Path, text: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_in_order_then_done() {
        assert_eq!(phase_at(START_MS - 1), None);
        let seq: Vec<_> = (0..8)
            .map(|i| phase_at(START_MS + i * PHASE_MS + 10).map(|(p, _)| p))
            .collect();
        assert_eq!(
            seq,
            [
                Some(Phase::Clean),
                Some(Phase::AsSet),
                Some(Phase::AsSetNoLens),
                Some(Phase::Other),
                Some(Phase::OtherNoLens),
                Some(Phase::CleanEnd),
                Some(Phase::Done),
                Some(Phase::Done),
            ]
        );
        assert_eq!(phase_at(START_MS + PHASE_MS + 250), Some((Phase::AsSet, 250)));
    }

    #[test]
    fn waits_for_a_steady_flight_of_one_drone() {
        let mut w = Steady::default();
        let a = UObjectPtr(0x1000);
        // paused: no clock
        assert_eq!(w.since(Some(a), false, 0), Wait::NotYet);
        assert_eq!(w.since(Some(a), true, 100), Wait::Since(0));
        assert_eq!(w.since(Some(a), true, 5100), Wait::Since(5000));
        // paused before the phases: the clock starts again
        assert_eq!(w.since(Some(a), false, 6000), Wait::NotYet);
        assert_eq!(w.since(Some(a), true, 7000), Wait::Since(0));
        // another drone (Uncrashed reloaded it) before the phases: again
        let b = UObjectPtr(0x2000);
        assert_eq!(w.since(Some(b), true, 8000), Wait::Since(0));
        w.started();
        // once the phases run: a pause only holds the captures, another drone stops them
        assert_eq!(w.since(Some(b), false, 9000), Wait::NotYet);
        assert_eq!(w.since(Some(b), true, 9500), Wait::Since(1500));
        assert_eq!(w.since(Some(a), true, 9600), Wait::DroneChanged);
        assert_eq!(w.since(None, true, 9700), Wait::NotYet);
    }

    #[test]
    fn frames_captured_once_settled_up_to_the_count() {
        assert!(!capture_now(Phase::AsSet, SETTLE_MS - 1, 0), "settling");
        assert!(capture_now(Phase::AsSet, SETTLE_MS, 0));
        assert!(capture_now(Phase::Clean, PHASE_MS - 1, FRAMES - 1));
        assert!(!capture_now(Phase::Clean, SETTLE_MS, FRAMES), "all taken");
        assert!(!capture_now(Phase::Done, SETTLE_MS, 0), "nothing once done");
    }
}
