// SPDX-License-Identifier: GPL-3.0-or-later
//! Dev-only search (with the probe file): the copies of the character's position in their own
//! structures. The mod writes one (`carry::PED_POSITION`); past about 160 m from the takeoff
//! GTA puts the character back where another copy (presumably their physics) still is
//! (`docs/re-notes.md` § 8). On foot every copy follows the character; in flight the one
//! that stays at the takeoff is the one GTA goes back to.

use glam::DVec3;

use super::bounds::Memory;
use super::camera::cell_offset;
use super::focus_probe::Target;

/// Bytes of the character's structure searched.
pub const PED_BYTES: usize = 0x2000;
/// Bytes of each structure it points to searched.
pub const POINTEE_BYTES: usize = 0x400;
/// A copy this close (m) to the character's position is one.
pub const NEAR_M: f64 = 0.5;
/// Copies are checked again each time the character has moved this far (m).
pub const STEP_M: f64 = 8.0;
/// Copies are reported after this many checks.
pub const REPORT_AFTER: u32 = 6;
/// In flight, the character held this far (m) from the takeoff tells the copies apart.
pub const FAR_M: f64 = 30.0;
/// A copy this close (m) to the takeoff place, the character held far, stayed home.
pub const HOME_M: f64 = 2.0;
/// Reports a copy must stay home in to be named.
pub const HOME_REPORTS: u32 = 2;

/// How a copy holds the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Form {
    /// Three `f32`, absolute.
    Absolute,
    /// Three `f32` within the cell, then the cell (two `i16`).
    InCell,
    /// Three `f32` within the cell, without it.
    Local,
}

/// Where a copy is: at `field` in the character's structure, or at `field` in the structure
/// whose pointer is at `pointer` in theirs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Path {
    pub pointer: Option<usize>,
    pub field: usize,
    pub form: Form,
}

fn f32s(b: &[u8]) -> DVec3 {
    let f = |k: usize| f64::from(f32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap()));
    DVec3::new(f(0), f(1), f(2))
}

/// The absolute point 16 bytes hold in `form`, for a character in `cell`.
fn point(b: &[u8; 16], form: Form, cell: (i16, i16)) -> DVec3 {
    match form {
        Form::Absolute => f32s(b),
        Form::InCell => {
            let c = (
                i16::from_le_bytes([b[12], b[13]]),
                i16::from_le_bytes([b[14], b[15]]),
            );
            cell_offset(c) + f32s(b)
        }
        Form::Local => cell_offset(cell) + f32s(b),
    }
}

/// The copies of `t`'s position in `bytes` (fields from 0), each in its first matching form.
#[must_use]
pub fn copies_in(bytes: &[u8], t: &Target) -> Vec<(usize, Form)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= bytes.len() {
        let b: &[u8; 16] = bytes[i..i + 16].try_into().unwrap();
        let cell_ok = i16::from_le_bytes([b[12], b[13]]) == t.cell.0
            && i16::from_le_bytes([b[14], b[15]]) == t.cell.1;
        let form = [Form::Absolute, Form::InCell, Form::Local]
            .into_iter()
            .filter(|f| *f != Form::InCell || cell_ok)
            .find(|f| (point(b, *f, t.cell) - t.absolute).length() < NEAR_M);
        if let Some(f) = form {
            out.push((i, f));
        }
        i += 4;
    }
    out
}

/// Reads the 16 bytes a path leads to.
fn read_path(mem: &dyn Memory, ped: usize, p: &Path) -> Option<[u8; 16]> {
    let base = match p.pointer {
        None => ped,
        Some(at) => {
            let mut q = [0u8; 8];
            mem.read(ped + at, &mut q).then_some(())?;
            u64::from_le_bytes(q) as usize
        }
    };
    let mut b = [0u8; 16];
    mem.read(base + p.field, &mut b).then_some(b)
}

fn plausible_pointer(v: u64) -> bool {
    (0x1_0000..0x7fff_ffff_ffff).contains(&v) && v.is_multiple_of(8)
}

/// Up to `len` bytes at `addr`, read by chunks up to the first unreadable one.
fn read_up_to(mem: &dyn Memory, addr: usize, len: usize) -> Vec<u8> {
    const CHUNK: usize = 0x100;
    let mut out = Vec::with_capacity(len);
    let mut chunk = [0u8; CHUNK];
    while out.len() < len && mem.read(addr + out.len(), &mut chunk) {
        out.extend_from_slice(&chunk);
    }
    out.truncate(len);
    out
}

/// Every copy of `t`'s position in their structure and one pointer away.
#[must_use]
pub fn find_paths(mem: &dyn Memory, t: &Target) -> Vec<Path> {
    let ped = read_up_to(mem, t.ped, PED_BYTES);
    let mut out: Vec<Path> = copies_in(&ped, t)
        .into_iter()
        .map(|(field, form)| Path {
            pointer: None,
            field,
            form,
        })
        .collect();
    for at in (0..ped.len().saturating_sub(7)).step_by(8) {
        let v = u64::from_le_bytes(ped[at..at + 8].try_into().unwrap());
        if !plausible_pointer(v) {
            continue;
        }
        let pointee = read_up_to(mem, v as usize, POINTEE_BYTES);
        out.extend(
            copies_in(&pointee, t)
                .into_iter()
                .map(|(field, form)| Path {
                    pointer: Some(at),
                    field,
                    form,
                }),
        );
    }
    out
}

/// The search: the copies, narrowed as the character walks, then followed in flight.
#[derive(Debug, Default)]
pub struct PedSearch {
    paths: Option<Vec<Path>>,
    last: Option<DVec3>,
    checks: u32,
    reported: bool,
    /// In-flight reports each copy stayed home in.
    home_hits: std::collections::HashMap<Path, u32>,
}

impl PedSearch {
    /// The character on foot (loaded and standing still for the first call, see
    /// [`super::focus_probe::Search`]); the report lines when due.
    pub fn sample(&mut self, mem: &dyn Memory, t: &Target) -> Option<Vec<String>> {
        let Some(paths) = self.paths.as_mut() else {
            let found = find_paths(mem, t);
            let line = format!("character copies: {} found", found.len());
            self.paths = Some(found);
            self.last = Some(t.absolute);
            return Some(vec![line]);
        };
        if (t.absolute - self.last.unwrap_or(t.absolute)).length() < STEP_M {
            return None;
        }
        self.last = Some(t.absolute);
        self.checks += 1;
        paths.retain(|p| {
            read_path(mem, t.ped, p)
                .is_some_and(|b| (point(&b, p.form, t.cell) - t.absolute).length() < NEAR_M)
        });
        if self.reported || self.checks < REPORT_AFTER {
            return None;
        }
        self.reported = true;
        let mut lines = vec![format!(
            "character copies after {} checks: {}",
            self.checks,
            paths.len()
        )];
        lines.extend(paths.iter().map(|p| format!("  {}", describe(p))));
        Some(lines)
    }

    /// In flight: each copy, from where the mod holds the character and from their takeoff
    /// place (`home`); counts the copies that stayed home.
    pub fn in_flight(
        &mut self,
        mem: &dyn Memory,
        ped: usize,
        cell: (i16, i16),
        held: DVec3,
        home: DVec3,
    ) -> Vec<String> {
        let Some(paths) = self.paths.as_ref().filter(|_| self.reported) else {
            return Vec::new();
        };
        let far = (held - home).truncate().length() >= FAR_M;
        let mut lines = vec![format!(
            "in flight: held {:.0} m from home",
            (held - home).truncate().length()
        )];
        for p in paths {
            let Some(b) = read_path(mem, ped, p) else {
                lines.push(format!("  {}: unreadable", describe(p)));
                continue;
            };
            let at = point(&b, p.form, cell);
            if far && (at - home).truncate().length() < HOME_M {
                *self.home_hits.entry(*p).or_default() += 1;
            }
            lines.push(format!(
                "  {}: {:.1} m from held, {:.1} m from home",
                describe(p),
                (at - held).truncate().length(),
                (at - home).truncate().length()
            ));
        }
        lines
    }
}

impl PedSearch {
    /// The copies that stayed home in flight: the ones the game may put the character back at.
    #[must_use]
    pub fn home_paths(&self) -> Vec<Path> {
        self.paths
            .iter()
            .flatten()
            .filter(|p| self.home_hits.get(p).is_some_and(|n| *n >= HOME_REPORTS))
            .copied()
            .collect()
    }
}

fn describe(p: &Path) -> String {
    match p.pointer {
        None => format!("ped+{:#x} {:?}", p.field, p.form),
        Some(at) => format!("[ped+{at:#x}]+{:#x} {:?}", p.field, p.form),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::bounds::fake::FakeMemory;

    const PED: usize = 0x5000_0000;
    const NAV: usize = 0x5100_0000;

    fn target(x: f64) -> Target {
        let absolute = DVec3::new(-5307.8 + x, 3562.9, 65.0);
        let cell = (
            (absolute.x / 32.0).trunc() as i16,
            (absolute.y / 32.0).trunc() as i16,
        );
        Target {
            absolute,
            cell,
            ped: PED,
        }
    }

    fn in_cell(t: &Target) -> Vec<u8> {
        let l = t.local();
        [l.x, l.y, l.z]
            .iter()
            .flat_map(|v| (*v as f32).to_le_bytes())
            .chain(t.cell.0.to_le_bytes())
            .chain(t.cell.1.to_le_bytes())
            .collect()
    }

    fn absolute(p: DVec3) -> Vec<u8> {
        [p.x, p.y, p.z]
            .iter()
            .flat_map(|v| (*v as f32).to_le_bytes())
            .chain([0xffu8; 4])
            .collect()
    }

    /// A character with their frame in themselves and a physics copy one pointer away.
    fn world(own: &Target, physics: &Target) -> FakeMemory {
        let mut m = FakeMemory::default();
        m.block(PED, PED_BYTES);
        m.set(PED, 0x70, &in_cell(own));
        m.set(PED, 0x30, &(NAV as u64).to_le_bytes());
        m.block(NAV, POINTEE_BYTES);
        m.set(NAV, 0x50, &absolute(physics.absolute));
        m
    }

    #[test]
    fn copies_found_in_the_character_and_one_pointer_away() {
        let t = target(0.0);
        let paths = find_paths(&world(&t, &t), &t);
        assert!(paths.contains(&Path {
            pointer: None,
            field: 0x70,
            form: Form::InCell
        }));
        assert!(paths.contains(&Path {
            pointer: Some(0x30),
            field: 0x50,
            form: Form::Absolute
        }));
    }

    /// A copy left at the takeoff in two reports, with the character held far from it, is one
    /// the game may go back to; the one the mod writes is not.
    #[test]
    fn copies_left_home_named_after_two_reports() {
        let mut s = PedSearch::default();
        for k in 0..=REPORT_AFTER {
            let t = target(10.0 * f64::from(k));
            s.sample(&world(&t, &t), &t);
        }
        let home = target(60.0);
        let near = target(70.0);
        let held = target(300.0);
        s.in_flight(
            &world(&near, &home),
            PED,
            home.cell,
            near.absolute,
            home.absolute,
        );
        assert!(s.home_paths().is_empty(), "held too close to tell");
        s.in_flight(
            &world(&held, &home),
            PED,
            home.cell,
            held.absolute,
            home.absolute,
        );
        assert!(s.home_paths().is_empty(), "one report");
        s.in_flight(
            &world(&held, &home),
            PED,
            home.cell,
            held.absolute,
            home.absolute,
        );
        assert_eq!(
            s.home_paths(),
            vec![Path {
                pointer: Some(0x30),
                field: 0x50,
                form: Form::Absolute
            }]
        );
        // written by the experiment from then on: still named
        s.in_flight(
            &world(&held, &held),
            PED,
            home.cell,
            held.absolute,
            home.absolute,
        );
        assert_eq!(s.home_paths().len(), 1);
    }

    /// The character's structure near the end of its memory: what can be read is searched.
    #[test]
    fn short_structure_still_searched() {
        let t = target(0.0);
        let mut m = FakeMemory::default();
        m.block(PED, 0x200);
        m.set(PED, 0x70, &in_cell(&t));
        let paths = find_paths(&m, &t);
        assert_eq!(
            paths,
            vec![Path {
                pointer: None,
                field: 0x70,
                form: Form::InCell
            }]
        );
    }

    /// On foot both follow; in flight the mod moves only its own, the other stays home.
    #[test]
    fn the_copy_left_home_shows_in_flight() {
        let mut s = PedSearch::default();
        let t0 = target(0.0);
        assert!(s.sample(&world(&t0, &t0), &t0).is_some());
        let mut report = None;
        for k in 1..=REPORT_AFTER {
            let t = target(10.0 * f64::from(k));
            if let Some(r) = s.sample(&world(&t, &t), &t) {
                report = Some(r);
            }
        }
        let report = report.expect("a report");
        assert!(report[0].contains(": 2"), "{report:?}");
        let home = target(60.0);
        let held = target(300.0);
        let lines = s.in_flight(
            &world(&held, &home),
            PED,
            home.cell,
            held.absolute,
            home.absolute,
        );
        let own = lines.iter().find(|l| l.contains("ped+0x70")).unwrap();
        let physics = lines
            .iter()
            .find(|l| l.contains("[ped+0x30]+0x50"))
            .unwrap();
        assert!(own.contains("0.0 m from held"), "{own}");
        assert!(physics.contains("0.0 m from home"), "{physics}");
    }
}
