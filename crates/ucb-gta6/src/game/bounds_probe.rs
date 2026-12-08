// SPDX-License-Identifier: GPL-3.0-or-later
//! Dev-only probe of GTA's collision bounds, enabled by a `ucb-gta6-probe.txt` file next to the
//! mod's DLL. When the drone is hit (its speed changes abruptly), every bound within
//! [`NEAR_M`] of it goes to the mod log: its kind, type byte and boxes, the first bytes of the
//! primitives (at most [`DUMPS_PER_KIND`] per type), and once per composite its header and the
//! arrays it points to. What is learnt goes to `docs/re-notes.md`; the probe reads only.

use super::bounds::{
    BOUND_MAX, BOUND_MIN, BOUND_TYPE, COMPOSITE_CHILDREN, COMPOSITE_COUNT, COMPOSITE_MATRICES,
    Memory, Vtables, loaded_slots,
};
use super::level;
use crate::world::shapes::Placement;
use glam::DVec3;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::time::{Duration, Instant};

/// The file that enables the probe, next to the mod's DLL.
pub const PROBE_FILE: &str = "ucb-gta6-probe.txt";
/// Bounds this close to the drone (m) are reported.
pub const NEAR_M: f64 = 1.5;
/// Primitives dumped per type byte.
pub const DUMPS_PER_KIND: usize = 20;
/// A hit: the speed changes by more than this (m/s)…
const HIT_DV_M_S: f64 = 2.0;
/// …at more than this (m/s², 15 g).
const HIT_ACCEL_M_S2: f64 = 150.0;
/// At most one report in this time.
const REPORT_GAP: Duration = Duration::from_secs(1);
/// Bytes dumped per bound.
const DUMP_LEN: usize = 0x100;
/// Composite header bytes dumped, and the pointers in it whose targets are dumped too.
const COMPOSITE_HEADER: usize = 0xc0;
const COMPOSITE_POINTERS: [usize; 4] = [0x80, 0x88, 0x90, 0xa0];
const MAX_CHILDREN: usize = 256;

/// Did the drone's velocity (m/s) change like in a hit over `dt_s`?
#[must_use]
pub fn is_hit(before: DVec3, after: DVec3, dt_s: f64) -> bool {
    let dv = (after - before).length();
    dt_s > 0.0 && dv > HIT_DV_M_S && dv / dt_s > HIT_ACCEL_M_S2
}

/// The world box of the local box `min..max` placed by `at`.
#[must_use]
pub fn placed_box(at: &Placement, min: DVec3, max: DVec3) -> (DVec3, DVec3) {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for i in 0..8 {
        let corner = DVec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        );
        let p = at.apply(corner);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (lo, hi)
}

fn distance_to_box(p: DVec3, min: DVec3, max: DVec3) -> f64 {
    (p.clamp(min, max) - p).length()
}

fn read_bytes(mem: &dyn Memory, addr: usize, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0; len];
    mem.read(addr, &mut b).then_some(b)
}

fn read_u64(mem: &dyn Memory, addr: usize) -> Option<usize> {
    read_bytes(mem, addr, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default()) as usize)
}

fn read_vec3(mem: &dyn Memory, addr: usize) -> Option<DVec3> {
    let b = read_bytes(mem, addr, 12)?;
    let f = |i: usize| f64::from(f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]));
    Some(DVec3::new(f(0), f(4), f(8)))
}

fn read_matrix(mem: &dyn Memory, at: usize) -> Option<Placement> {
    Some(Placement {
        cols: [
            read_vec3(mem, at)?,
            read_vec3(mem, at + 0x10)?,
            read_vec3(mem, at + 0x20)?,
        ],
        origin: read_vec3(mem, at + 0x30)?,
    })
    .filter(Placement::is_finite)
}

/// `len` bytes from `addr` as hex rows of 16 (as far as they are readable).
fn dump(mem: &dyn Memory, addr: usize, len: usize, out: &mut Vec<String>) {
    for row in (0..len).step_by(16) {
        let Some(b) = read_bytes(mem, addr + row, 16) else {
            break;
        };
        let mut line = format!("      +{row:03x}:");
        for x in b {
            let _ = write!(line, " {x:02x}");
        }
        out.push(line);
    }
}

fn v(p: DVec3) -> String {
    format!("({:.2}, {:.2}, {:.2})", p.x, p.y, p.z)
}

/// Where the probe reads.
pub struct Probe {
    mem: Box<dyn Memory>,
    store: usize,
    vtables: Vtables,
    /// The physics level (holder, vtable) and the local player's global.
    level: Option<(usize, usize, usize)>,
    dumped: HashMap<u8, usize>,
    composites: HashSet<usize>,
    last: Option<(DVec3, f64)>,
    last_report: Option<Instant>,
}

impl Probe {
    /// In the game, if [`PROBE_FILE`] is next to the mod's DLL.
    #[cfg(windows)]
    #[must_use]
    pub fn start(image: &crate::image::TitleImage) -> Option<Probe> {
        use super::addresses;
        let dll = crate::runner::own_dll()?;
        if !dll.with_file_name(PROBE_FILE).is_file() {
            return None;
        }
        tracing::info!("collision probe on ({PROBE_FILE} found)");
        Some(
            Probe::with_memory(
                Box::new(super::bounds::SelfMemory),
                image.va(addresses::STATIC_BOUNDS),
                Vtables::of(image),
            )
            .with_level(
                image.va(addresses::LEVEL_HOLDER),
                image.va(addresses::LEVEL_VTABLE),
                image.va(addresses::LOCAL_PLAYER),
            ),
        )
    }

    #[must_use]
    pub fn with_memory(mem: Box<dyn Memory>, store: usize, vtables: Vtables) -> Probe {
        Probe {
            mem,
            store,
            vtables,
            level: None,
            dumped: HashMap::new(),
            composites: HashSet::new(),
            last: None,
            last_report: None,
        }
    }

    #[must_use]
    pub fn with_level(mut self, holder: usize, vtable: usize, player: usize) -> Probe {
        self.level = Some((holder, vtable, player));
        self
    }

    /// A new drone state: velocity (m/s), simulated time (s), absolute position. On a hit
    /// (at most one per [`REPORT_GAP`]), the report's lines.
    pub fn on_state(
        &mut self,
        vel: DVec3,
        sim_time_s: f64,
        at: DVec3,
        now: Instant,
    ) -> Option<Vec<String>> {
        let before = self.last.replace((vel, sim_time_s));
        let (v0, t0) = before?;
        if !is_hit(v0, vel, sim_time_s - t0) {
            return None;
        }
        if self
            .last_report
            .is_some_and(|r| now.saturating_duration_since(r) < REPORT_GAP)
        {
            return None;
        }
        self.last_report = Some(now);
        let mut lines = vec![format!(
            "hit at {} (speed {:.1} → {:.1} m/s)",
            v(at),
            v0.length(),
            vel.length()
        )];
        lines.extend(self.report(at));
        Some(lines)
    }

    /// The bounds within [`NEAR_M`] of `at` (absolute).
    pub fn report(&mut self, at: DVec3) -> Vec<String> {
        let mut out = Vec::new();
        let slots = loaded_slots(self.mem.as_ref(), self.store, &self.vtables);
        for slot in slots
            .iter()
            .filter(|s| distance_to_box(at, s.min, s.max) < NEAR_M)
        {
            out.push(format!(
                "  map slot {} composite {:#x} box {}..{}",
                slot.index,
                slot.composite,
                v(slot.min),
                v(slot.max)
            ));
            self.composite(slot.composite, &Placement::IDENTITY, at, &mut out);
        }
        if let Some((holder, vtable, player)) = self.level {
            let excluded = read_u64(self.mem.as_ref(), player).unwrap_or(0);
            for i in level::near(self.mem.as_ref(), holder, vtable, at, NEAR_M, excluded) {
                out.push(format!(
                    "  object {:#x} index {} bound {:#x} at {}",
                    i.address,
                    i.index,
                    i.bound,
                    v(i.at.origin)
                ));
                if read_u64(self.mem.as_ref(), i.bound) == Some(self.vtables.composite) {
                    self.composite(i.bound, &i.at, at, &mut out);
                } else {
                    self.leaf(i.bound, &i.at, "bound", at, &mut out);
                }
            }
        }
        if out.is_empty() {
            out.push(format!("  no GTA bound within {NEAR_M} m"));
        }
        out
    }

    /// A composite's children near `at`; its header the first time.
    fn composite(&mut self, c: usize, frame: &Placement, at: DVec3, out: &mut Vec<String>) {
        let mem = self.mem.as_ref();
        if self.composites.insert(c) {
            out.push(format!("    composite {c:#x} header:"));
            dump(mem, c, COMPOSITE_HEADER, out);
            for off in COMPOSITE_POINTERS {
                if let Some(p) = read_u64(mem, c + off).filter(|p| *p > 0x10000) {
                    out.push(format!("    composite +{off:#x} → {p:#x}:"));
                    dump(mem, p, DUMP_LEN, out);
                }
            }
        }
        let count = read_bytes(mem, c + COMPOSITE_COUNT, 2)
            .map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .min(MAX_CHILDREN);
        let (Some(children), Some(matrices)) = (
            read_u64(mem, c + COMPOSITE_CHILDREN),
            read_u64(mem, c + COMPOSITE_MATRICES),
        ) else {
            return;
        };
        let placed: Vec<(usize, usize, Placement)> = (0..count)
            .filter_map(|k| {
                let child = read_u64(mem, children + k * 8).filter(|p| *p != 0)?;
                let local = if matrices == 0 {
                    Placement::IDENTITY
                } else {
                    read_matrix(mem, matrices + k * 0x40)?
                };
                Some((k, child, local.then(frame)))
            })
            .collect();
        for (k, child, place) in placed {
            self.leaf(child, &place, &format!("child {k}"), at, out);
        }
    }

    /// One bound placed by `place`, if within [`NEAR_M`] of `at`.
    fn leaf(&mut self, b: usize, place: &Placement, label: &str, at: DVec3, out: &mut Vec<String>) {
        let mem = self.mem.as_ref();
        let (Some(vt), Some(min), Some(max)) = (
            read_u64(mem, b),
            read_vec3(mem, b + BOUND_MIN),
            read_vec3(mem, b + BOUND_MAX),
        ) else {
            return;
        };
        let (lo, hi) = placed_box(place, min, max);
        let d = distance_to_box(at, lo, hi);
        if d.is_nan() || d >= NEAR_M {
            return;
        }
        let kind = read_bytes(mem, b + BOUND_TYPE, 1).map_or(0, |t| t[0]);
        let primitive = self.vtables.primitives.iter().position(|p| *p == vt);
        let what = match primitive {
            _ if vt == self.vtables.geometry => "triangles (geometry)".to_owned(),
            _ if vt == self.vtables.bvh => "triangles (BVH)".to_owned(),
            _ if vt == self.vtables.composite => "composite".to_owned(),
            Some(i) => format!("primitive (table {i})"),
            None => format!("unknown vtable {vt:#x}"),
        };
        out.push(format!(
            "    {label} {b:#x}: {what}, type {kind}, {d:.2} m away, local box {}..{}, world box {}..{}",
            v(min),
            v(max),
            v(lo),
            v(hi)
        ));
        if primitive.is_some() {
            let n = self.dumped.entry(kind).or_default();
            if *n < DUMPS_PER_KIND {
                *n += 1;
                dump(mem, b, DUMP_LEN, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::bounds::fake::{CHILDREN, COMPOSITE, FakeMemory, VT, add_store, vec3, world};

    const PRIMITIVE: usize = 0x2000_0000;

    /// A map slot whose composite has one primitive child of type `kind` (a 0.6 m box at the
    /// origin).
    fn memory(kind: u8) -> (FakeMemory, usize) {
        let mut m = world(&[], [0.0; 3]);
        m.set(COMPOSITE, BOUND_MAX, &vec3([0.3, 0.3, 0.3]));
        m.set(COMPOSITE, BOUND_MIN, &vec3([-0.3, -0.3, -0.3]));
        m.put(CHILDREN, (PRIMITIVE as u64).to_le_bytes().to_vec());
        m.block(PRIMITIVE, 0x100);
        m.set(PRIMITIVE, 0, &(VT.primitives[2] as u64).to_le_bytes());
        m.set(PRIMITIVE, BOUND_TYPE, &[kind]);
        m.set(PRIMITIVE, BOUND_MAX, &vec3([0.3, 0.3, 0.3]));
        m.set(PRIMITIVE, BOUND_MIN, &vec3([-0.3, -0.3, -0.3]));
        let store = add_store(&mut m, &[COMPOSITE as u64]);
        (m, store)
    }

    #[test]
    fn hits_are_sudden_speed_changes() {
        let x = DVec3::X;
        assert!(is_hit(x * 10.0, DVec3::ZERO, 0.016), "a wall at 10 m/s");
        assert!(!is_hit(x * 10.0, x * 9.5, 0.016), "braking");
        assert!(
            !is_hit(x * 10.0, x * 7.0, 0.5),
            "a slow change after a hitch"
        );
        assert!(!is_hit(x, DVec3::ZERO, 0.0));
    }

    #[test]
    fn box_placed_by_a_turn() {
        let quarter = glam::DMat3::from_rotation_z(std::f64::consts::FRAC_PI_2);
        let at = Placement {
            cols: [quarter.x_axis, quarter.y_axis, quarter.z_axis],
            origin: DVec3::new(10.0, 0.0, 0.0),
        };
        let (lo, hi) = placed_box(&at, DVec3::new(-2.0, -1.0, 0.0), DVec3::new(2.0, 1.0, 1.0));
        assert!((lo - DVec3::new(9.0, -2.0, 0.0)).length() < 1e-9, "{lo}");
        assert!((hi - DVec3::new(11.0, 2.0, 1.0)).length() < 1e-9, "{hi}");
    }

    #[test]
    fn report_lists_the_primitive_near_the_drone() {
        let (m, store) = memory(3);
        let mut p = Probe::with_memory(Box::new(m), store, VT);
        let lines = p.report(DVec3::new(0.0, 0.0, 0.8));
        let text = lines.join("\n");
        assert!(text.contains("map slot 0"), "{text}");
        assert!(text.contains("primitive (table 2), type 3"), "{text}");
        assert!(text.contains("composite 0x10000000 header:"), "{text}");
        assert!(text.contains("+0f0:"), "the primitive's bytes: {text}");
        let far = p.report(DVec3::new(100.0, 0.0, 0.0));
        assert_eq!(far, vec!["  no GTA bound within 1.5 m".to_owned()]);
    }

    #[test]
    fn primitives_dumped_a_few_times_per_type() {
        let (m, store) = memory(13);
        let mut p = Probe::with_memory(Box::new(m), store, VT);
        let dumps: usize = (0..DUMPS_PER_KIND + 5)
            .map(|_| {
                p.report(DVec3::ZERO)
                    .iter()
                    .filter(|l| l.ends_with("type 13, 0.00 m away, local box (-0.30, -0.30, -0.30)..(0.30, 0.30, 0.30), world box (-0.30, -0.30, -0.30)..(0.30, 0.30, 0.30)"))
                    .count()
            })
            .sum();
        assert_eq!(dumps, DUMPS_PER_KIND + 5, "listed every time");
        assert_eq!(p.dumped[&13], DUMPS_PER_KIND, "dumped 20 times only");
    }

    #[test]
    fn one_report_per_hit() {
        let (m, store) = memory(3);
        let mut p = Probe::with_memory(Box::new(m), store, VT);
        let t0 = Instant::now();
        let at = DVec3::ZERO;
        assert!(
            p.on_state(DVec3::X * 10.0, 1.0, at, t0).is_none(),
            "first state"
        );
        let hit = p.on_state(DVec3::ZERO, 1.016, at, t0).expect("hit");
        assert!(
            hit[0].starts_with("hit at (0.00, 0.00, 0.00) (speed 10.0 → 0.0"),
            "{hit:?}"
        );
        assert!(
            p.on_state(DVec3::X * 10.0, 1.032, at, t0).is_none(),
            "one per second"
        );
        let later = t0 + Duration::from_secs(2);
        assert!(p.on_state(DVec3::ZERO, 1.048, at, later).is_some());
    }
}
