// SPDX-License-Identifier: GPL-3.0-or-later
//! Dev-only search (on with the probe file, `bounds_probe::PROBE_FILE`): GTA loads its static
//! collisions around a focus that follows the character (`docs/re-notes.md` § 8). This looks
//! in the game image's writable data for the positions that keep following the character
//! while they walk, and for pointers to them: the candidates for that focus, logged with the
//! address the mod would use (target `focus`).

use std::sync::mpsc::{Receiver, Sender, channel};

use glam::DVec3;

use super::bounds::Memory;
use super::camera::cell_offset;

/// A position this close (m) to the character's follows them.
pub const NEAR_M: f64 = 3.0;
/// The candidates are checked again each time the character has moved this far (m).
pub const STEP_M: f64 = 8.0;
/// The survivors are logged once the character has walked this far (m) in all, then again
/// every [`REPORT_EVERY_M`].
pub const FIRST_REPORT_M: f64 = 60.0;
pub const REPORT_EVERY_M: f64 = 100.0;
/// A step longer than this (m) is a jump (load, teleport): it checks, it is not walked.
pub const JUMP_M: f64 = 100.0;
/// A report needs at least this many checks.
pub const MIN_CHECKS: u32 = 5;
/// The character this close (m) to the map's origin is still loading.
const LOADING_M: f64 = 50.0;
/// At most this many candidates of each form in a report.
pub const REPORT_MAX: usize = 40;
/// Preferred base of the game image (the addresses in `addresses.rs`).
const PREFERRED_BASE: usize = 0x1_4000_0000;
/// `IMAGE_SCN_MEM_WRITE`.
const SECTION_WRITE: u32 = 0x8000_0000;
/// Chunk read at a time during the scan.
const CHUNK: usize = 1 << 20;

/// Where the character is: absolute (their centre), within their cell, and their `CPed`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub absolute: DVec3,
    pub cell: (i16, i16),
    pub ped: usize,
}

impl Target {
    #[must_use]
    pub fn local(&self) -> DVec3 {
        self.absolute - cell_offset(self.cell)
    }
}

/// How a candidate holds the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Three `f32`, absolute.
    Absolute,
    /// Three `f32` within the cell, then the cell (two `i16`), as the character's frame.
    InCell,
    /// A pointer to the character.
    Pointer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub addr: usize,
    pub form: Form,
}

/// The writable sections of the PE image at `base`: `(start, length)`.
#[must_use]
pub fn writable_sections(mem: &dyn Memory, base: usize) -> Vec<(usize, usize)> {
    let u16_at = |a: usize| {
        let mut b = [0u8; 2];
        mem.read(a, &mut b).then(|| u16::from_le_bytes(b))
    };
    let u32_at = |a: usize| {
        let mut b = [0u8; 4];
        mem.read(a, &mut b).then(|| u32::from_le_bytes(b))
    };
    let Some(nt) = u32_at(base + 0x3c).map(|v| base + v as usize) else {
        return Vec::new();
    };
    if u32_at(nt) != Some(0x4550) {
        return Vec::new();
    }
    let (Some(count), Some(optional)) = (u16_at(nt + 6), u16_at(nt + 20)) else {
        return Vec::new();
    };
    let table = nt + 24 + optional as usize;
    (0..count as usize)
        .filter_map(|i| {
            let s = table + i * 40;
            let size = u32_at(s + 8)? as usize;
            let rva = u32_at(s + 12)? as usize;
            let flags = u32_at(s + 36)?;
            (flags & SECTION_WRITE != 0 && size > 0).then_some((base + rva, size))
        })
        .collect()
}

fn f32s(b: &[u8]) -> DVec3 {
    let f = |k: usize| f64::from(f32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap()));
    DVec3::new(f(0), f(1), f(2))
}

fn cell_at(b: &[u8]) -> (i16, i16) {
    (
        i16::from_le_bytes([b[0], b[1]]),
        i16::from_le_bytes([b[2], b[3]]),
    )
}

/// Does the 16 bytes at a candidate still follow `t`?
#[must_use]
pub fn follows(bytes: &[u8; 16], form: Form, t: &Target) -> bool {
    match form {
        Form::Absolute => (f32s(bytes) - t.absolute).length() < NEAR_M,
        Form::InCell => {
            let cell = cell_at(&bytes[12..]);
            (cell_offset(cell) + f32s(bytes) - t.absolute).length() < NEAR_M
        }
        Form::Pointer => u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize == t.ped,
    }
}

/// The candidates in `bytes` (read at `start`) for `t`.
#[must_use]
pub fn scan(bytes: &[u8], start: usize, t: &Target) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= bytes.len() {
        let b: &[u8; 16] = bytes[i..i + 16].try_into().unwrap();
        let addr = start + i;
        // quick reject on x before the full checks
        let x = f64::from(f32::from_le_bytes(b[..4].try_into().unwrap()));
        let absolute = (x - t.absolute.x).abs() < NEAR_M && follows(b, Form::Absolute, t);
        if absolute {
            out.push(Candidate {
                addr,
                form: Form::Absolute,
            });
        }
        if !absolute
            && (x - t.local().x).abs() < NEAR_M
            && cell_at(&b[12..]) == t.cell
            && follows(b, Form::InCell, t)
        {
            out.push(Candidate {
                addr,
                form: Form::InCell,
            });
        }
        if i % 8 == 0 && follows(b, Form::Pointer, t) {
            out.push(Candidate {
                addr,
                form: Form::Pointer,
            });
        }
        i += 4;
    }
    out
}

/// The search: the candidates, narrowed as the character walks.
#[derive(Debug, Default)]
pub struct Search {
    /// Before the first scan: the last position, to see the character standing still.
    steady: Option<DVec3>,
    candidates: Option<Vec<Candidate>>,
    last: Option<DVec3>,
    walked_m: f64,
    next_report_m: f64,
    checks: u32,
    /// A report was made: the survivors are followed in flight.
    reported: bool,
}

impl Search {
    /// A new position of the character on foot; the report lines when one is due.
    pub fn sample(
        &mut self,
        mem: &dyn Memory,
        sections: &[(usize, usize)],
        image_base: usize,
        t: &Target,
    ) -> Option<Vec<String>> {
        let Some(candidates) = self.candidates.as_mut() else {
            // loaded and standing still first (a scan at the map's origin finds every zero)
            let still = self
                .steady
                .replace(t.absolute)
                .is_some_and(|p| (t.absolute - p).length() < 1.0);
            if t.absolute.truncate().length() < LOADING_M || !still {
                return None;
            }
            let mut found = Vec::new();
            let mut buf = vec![0u8; CHUNK + 16];
            for &(start, len) in sections {
                let mut at = start;
                while at < start + len {
                    let n = (start + len - at).min(CHUNK + 16);
                    if mem.read(at, &mut buf[..n]) {
                        found.extend(scan(&buf[..n], at, t));
                    }
                    at += CHUNK;
                }
            }
            found.dedup();
            let lines = vec![format!(
                "first scan: {} candidates in {} writable sections ({} MB)",
                found.len(),
                sections.len(),
                sections.iter().map(|s| s.1).sum::<usize>() >> 20
            )];
            self.candidates = Some(found);
            self.last = Some(t.absolute);
            self.next_report_m = FIRST_REPORT_M;
            return Some(lines);
        };
        let last = self.last.unwrap_or(t.absolute);
        let step = (t.absolute - last).length();
        if step < STEP_M {
            return None;
        }
        self.last = Some(t.absolute);
        if step < JUMP_M {
            self.walked_m += step;
        }
        self.checks += 1;
        candidates.retain(|c| {
            let mut b = [0u8; 16];
            mem.read(c.addr, &mut b) && follows(&b, c.form, t)
        });
        if self.walked_m < self.next_report_m || self.checks < MIN_CHECKS {
            return None;
        }
        self.reported = true;
        self.next_report_m = self.walked_m + REPORT_EVERY_M;
        let mut lines = vec![format!(
            "after {:.0} m walked ({} checks): {} candidates",
            self.walked_m,
            self.checks,
            candidates.len()
        )];
        for form in [Form::Absolute, Form::InCell, Form::Pointer] {
            for c in candidates
                .iter()
                .filter(|c| c.form == form)
                .take(REPORT_MAX)
            {
                let mut b = [0u8; 16];
                mem.read(c.addr, &mut b);
                let gap = match form {
                    Form::Absolute => (f32s(&b) - t.absolute).length(),
                    Form::InCell => {
                        (cell_offset(cell_at(&b[12..])) + f32s(&b) - t.absolute).length()
                    }
                    Form::Pointer => 0.0,
                };
                lines.push(format!(
                    "  {form:?} at {:#x} (VA {:#x}), {gap:.2} m from the character",
                    c.addr,
                    c.addr - image_base + PREFERRED_BASE
                ));
            }
        }
        Some(lines)
    }
}

impl Search {
    /// The first scan was made (the character loaded and standing still).
    #[must_use]
    pub fn scanned(&self) -> bool {
        self.candidates.is_some()
    }

    /// In flight: where each survivor is, from the drone and from the hidden character.
    #[must_use]
    pub fn in_flight(&self, mem: &dyn Memory, drone: DVec3, ped: DVec3) -> Vec<String> {
        let Some(candidates) = self.candidates.as_ref().filter(|_| self.reported) else {
            return Vec::new();
        };
        let mut lines = vec![format!(
            "in flight: drone {:.0} m from the character",
            (drone - ped).length()
        )];
        for c in candidates
            .iter()
            .filter(|c| c.form != Form::Pointer)
            .take(REPORT_MAX)
        {
            let mut b = [0u8; 16];
            if !mem.read(c.addr, &mut b) {
                continue;
            }
            let at = match c.form {
                Form::InCell => cell_offset(cell_at(&b[12..])) + f32s(&b),
                _ => f32s(&b),
            };
            lines.push(format!(
                "  {:?} {:#x}: {:.1} m from the drone, {:.1} m from the character",
                c.form,
                c.addr,
                (at - drone).length(),
                (at - ped).length()
            ));
        }
        lines
    }
}

enum Message {
    Foot(Target),
    Flight(FlightSample),
}

/// In flight: the drone, where the mod holds the character, and their takeoff place.
#[derive(Clone, Copy, Debug)]
pub struct FlightSample {
    pub drone: DVec3,
    pub held: DVec3,
    pub home: DVec3,
    pub ped: usize,
    pub cell: (i16, i16),
}

/// The search on its own thread: the game thread only sends the character's positions.
pub struct FocusProbe {
    tx: Sender<Message>,
    /// The character's copies that stayed home in flight (see [`super::ped_probe`]).
    home: std::sync::Arc<std::sync::Mutex<Vec<super::ped_probe::Path>>>,
    home_seen: Vec<super::ped_probe::Path>,
    /// The readers' trace was asked for (see [`super::read_trace::wanted`]).
    trace: bool,
    /// The settings diff was asked for (see [`super::settings_diff::wanted`]).
    settings_diff: bool,
    last_flight: Option<std::time::Instant>,
    last_sent: Option<std::time::Instant>,
}

impl FocusProbe {
    /// Started with the collision probe (same file).
    #[must_use]
    pub fn start(image: &crate::image::TitleImage) -> Option<FocusProbe> {
        let dll = crate::runner::own_dll()?;
        let file = dll.with_file_name(super::bounds_probe::PROBE_FILE);
        if !file.is_file() {
            return None;
        }
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let trace = super::read_trace::wanted(&text);
        let settings_diff = super::settings_diff::wanted(&text);
        let (tx, rx): (Sender<Message>, Receiver<Message>) = channel();
        let base = image.base;
        let home = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let home_out = home.clone();
        std::thread::Builder::new()
            .name("ucb-gta6-focus-probe".into())
            .spawn(move || {
                let mem = super::bounds::SelfMemory;
                let sections = writable_sections(&mem, base);
                let mut search = Search::default();
                let mut copies = super::ped_probe::PedSearch::default();
                while let Ok(m) = rx.recv() {
                    let lines = match m {
                        Message::Foot(t) => {
                            let mut l =
                                search.sample(&mem, &sections, base, &t).unwrap_or_default();
                            if search.scanned() {
                                l.extend(copies.sample(&mem, &t).unwrap_or_default());
                            }
                            l
                        }
                        Message::Flight(f) => {
                            let mut l = search.in_flight(&mem, f.drone, f.held);
                            l.extend(copies.in_flight(&mem, f.ped, f.cell, f.held, f.home));
                            *home_out
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                copies.home_paths();
                            l
                        }
                    };
                    for l in lines {
                        tracing::info!(target: "focus", "{l}");
                    }
                }
            })
            .ok()?;
        tracing::info!(target: "focus", "focus search on: walk around on foot");
        Some(FocusProbe {
            tx,
            home,
            home_seen: Vec::new(),
            trace,
            settings_diff,
            last_flight: None,
            last_sent: None,
        })
    }

    /// The character on foot, at most twice a second.
    pub fn on_foot(&mut self, t: Target) {
        let now = std::time::Instant::now();
        if self
            .last_sent
            .is_some_and(|s| now.duration_since(s) < std::time::Duration::from_millis(500))
        {
            return;
        }
        self.last_sent = Some(now);
        let _ = self.tx.send(Message::Foot(t));
    }

    /// The settings diff was asked for in the probe file.
    #[must_use]
    pub fn settings_diff_wanted(&self) -> bool {
        self.settings_diff
    }

    /// The readers' trace was asked for in the probe file.
    #[must_use]
    pub fn trace_wanted(&self) -> bool {
        self.trace
    }

    /// The character's copies that stayed home in flight, as last known (never waits).
    pub fn home_paths(&mut self) -> &[super::ped_probe::Path] {
        if let Ok(h) = self.home.try_lock() {
            self.home_seen.clone_from(&h);
        }
        &self.home_seen
    }

    /// In flight, every 2 s.
    pub fn in_flight(&mut self, f: FlightSample) {
        let now = std::time::Instant::now();
        if self
            .last_flight
            .is_some_and(|s| now.duration_since(s) < std::time::Duration::from_secs(2))
        {
            return;
        }
        self.last_flight = Some(now);
        let _ = self.tx.send(Message::Flight(f));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::bounds::fake::FakeMemory;

    fn target(x: f64) -> Target {
        Target {
            absolute: DVec3::new(-5307.8 + x, 3562.9, 65.0),
            cell: (-165 - (x / 32.0) as i16, 111),
            ped: 0x7_0000_1230,
        }
    }

    fn absolute_bytes(p: DVec3) -> Vec<u8> {
        [p.x, p.y, p.z]
            .iter()
            .flat_map(|v| (*v as f32).to_le_bytes())
            .chain([0u8; 4])
            .collect()
    }

    fn in_cell_bytes(t: &Target) -> Vec<u8> {
        let l = t.local();
        [l.x, l.y, l.z]
            .iter()
            .flat_map(|v| (*v as f32).to_le_bytes())
            .chain(t.cell.0.to_le_bytes())
            .chain(t.cell.1.to_le_bytes())
            .collect()
    }

    #[test]
    fn scan_finds_the_three_forms() {
        let t = target(0.0);
        let mut bytes = vec![0u8; 64];
        bytes[4..20].copy_from_slice(&absolute_bytes(t.absolute));
        bytes[24..40].copy_from_slice(&in_cell_bytes(&t));
        bytes[48..56].copy_from_slice(&(t.ped as u64).to_le_bytes());
        let found = scan(&bytes, 0x1000, &t);
        assert!(found.contains(&Candidate {
            addr: 0x1004,
            form: Form::Absolute
        }));
        assert!(found.contains(&Candidate {
            addr: 0x1018,
            form: Form::InCell
        }));
        assert!(found.contains(&Candidate {
            addr: 0x1030,
            form: Form::Pointer
        }));
    }

    /// What follows the character survives their walk; a copy of where they started does not.
    #[test]
    fn walking_keeps_what_follows() {
        const DATA: usize = 0x2000_0000;
        let mut mem = FakeMemory::default();
        let t0 = target(0.0);
        let mut data = vec![0u8; 64];
        data[0..16].copy_from_slice(&absolute_bytes(t0.absolute));
        data[16..32].copy_from_slice(&absolute_bytes(t0.absolute));
        mem.put(DATA, data.clone());
        let sections = [(DATA, 64)];
        let mut s = Search::default();
        assert!(
            s.sample(&mem, &sections, DATA, &t0).is_none(),
            "not steady yet"
        );
        assert!(s.sample(&mem, &sections, DATA, &t0).is_some(), "first scan");
        let mut report = None;
        for k in 1..=10 {
            let t = target(10.0 * f64::from(k));
            // the first copy follows, the second stays at the start
            data[0..16].copy_from_slice(&absolute_bytes(t.absolute));
            mem.put(DATA, data.clone());
            if let Some(r) = s.sample(&mem, &sections, DATA, &t) {
                report = Some(r);
            }
        }
        let report = report.expect("a report after 60 m");
        assert!(report[0].contains("1 candidates"), "{report:?}");
        assert!(report[1].contains("Absolute at 0x20000000"), "{report:?}");
    }

    /// The first sample came during the load (the character at the map's origin: 30 million
    /// zero candidates, then a 5.9 km jump counted as walked).
    #[test]
    fn first_scan_waits_for_a_steady_character() {
        const DATA: usize = 0x2000_0000;
        let mut mem = FakeMemory::default();
        mem.put(DATA, vec![0u8; 64]);
        let sections = [(DATA, 64)];
        let mut s = Search::default();
        let origin = Target {
            absolute: DVec3::ZERO,
            cell: (0, 0),
            ped: 1,
        };
        for _ in 0..3 {
            assert!(s.sample(&mem, &sections, DATA, &origin).is_none());
        }
        assert!(s.sample(&mem, &sections, DATA, &target(0.0)).is_none());
        assert!(
            s.sample(&mem, &sections, DATA, &target(20.0)).is_none(),
            "moving"
        );
        assert!(s.sample(&mem, &sections, DATA, &target(20.0)).is_some());
    }

    /// A jump (load, teleport) checks the candidates but is not walked.
    #[test]
    fn jumps_are_not_walked() {
        const DATA: usize = 0x2000_0000;
        let mut mem = FakeMemory::default();
        let mut data = absolute_bytes(target(0.0).absolute);
        mem.put(DATA, data.clone());
        let sections = [(DATA, 16)];
        let mut s = Search::default();
        s.sample(&mem, &sections, DATA, &target(0.0));
        s.sample(&mem, &sections, DATA, &target(0.0));
        for x in [5000.0, 10_000.0] {
            data = absolute_bytes(target(x).absolute);
            mem.put(DATA, data.clone());
            assert!(
                s.sample(&mem, &sections, DATA, &target(x)).is_none(),
                "no report"
            );
        }
    }

    /// An absolute position followed by a zero is one candidate, not two.
    #[test]
    fn absolute_with_a_zero_is_not_also_in_cell() {
        let t = Target {
            absolute: DVec3::new(10.0, 20.0, 30.0),
            cell: (0, 0),
            ped: 1,
        };
        let found = scan(&absolute_bytes(t.absolute), 0, &t);
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn writable_sections_from_the_headers() {
        const BASE: usize = 0x3000_0000;
        let mut h = vec![0u8; 0x400];
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(&0x4550u32.to_le_bytes());
        h[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        h[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
        let table = 0x80 + 24 + 0xf0;
        for (i, (size, rva, flags)) in [
            (0x5000u32, 0x1000u32, 0x6000_0020u32),
            (0x3000, 0x8000, 0xc000_0040),
        ]
        .into_iter()
        .enumerate()
        {
            let s = table + i * 40;
            h[s + 8..s + 12].copy_from_slice(&size.to_le_bytes());
            h[s + 12..s + 16].copy_from_slice(&rva.to_le_bytes());
            h[s + 36..s + 40].copy_from_slice(&flags.to_le_bytes());
        }
        let mut mem = FakeMemory::default();
        mem.put(BASE, h);
        assert_eq!(writable_sections(&mem, BASE), [(BASE + 0x8000, 0x3000)]);
    }
}
