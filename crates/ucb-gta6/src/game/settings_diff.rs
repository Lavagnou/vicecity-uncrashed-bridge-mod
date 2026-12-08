// SPDX-License-Identifier: GPL-3.0-or-later
//! Dev probe (probe line `settings-diff`): finds the bytes of the game image's writable data
//! that flip between two values when the player toggles an option of the game's menu (the
//! HUD display, to hide it during the FPV flight).
//!
//! Once on foot, a thread snapshots the image's writable sections every [`PERIOD`] for
//! [`RUN_FOR`]. A byte is kept while it only ever takes two values and each value is held at
//! least [`MIN_HOLD`] (the player toggles every few seconds); counters, timers and per-frame
//! flags drop out. The bytes that changed a few times are logged every [`REPORT_EVERY`]
//! (target `settings`) with the time of each change, to match with the player's toggles.

use std::collections::HashMap;
use std::time::Duration;

/// Time between two snapshots.
pub const PERIOD: Duration = Duration::from_millis(250);
/// How long the probe runs once on foot.
pub const RUN_FOR: Duration = Duration::from_secs(360);
/// Candidates logged this often.
pub const REPORT_EVERY: Duration = Duration::from_secs(30);
/// A value held for less than this is not the player's toggle.
pub const MIN_HOLD: Duration = Duration::from_millis(700);
/// Changes for a byte to be reported: a setting changed then put back.
pub const MIN_CHANGES: u16 = 2;
/// More changes than this is not the player.
pub const MAX_CHANGES: u16 = 40;
/// Candidates per report.
pub const REPORT_TOP: usize = 80;
/// Change times kept per byte.
const TIMES_KEPT: usize = 128;

/// The probe file asks for it with a `settings-diff` line.
#[must_use]
pub fn wanted(probe_text: &str) -> bool {
    probe_text.lines().any(|l| l.trim() == "settings-diff")
}

#[derive(Clone, Debug)]
struct Track {
    /// The value before the first change, then the other one.
    values: [u8; 2],
    changes: u16,
    last_ms: u64,
    /// Milliseconds since the start of each change (the first [`TIMES_KEPT`]).
    times_ms: Vec<u32>,
}

/// One byte that flipped between two values a few times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Offset in the snapshot.
    pub offset: usize,
    /// Its value at the start, then the other one.
    pub values: [u8; 2],
    pub changes: u16,
    /// Milliseconds since the start of each change (the first [`TIMES_KEPT`]).
    pub times_ms: Vec<u32>,
}

/// The bytes flipping between two values, over a run of snapshots.
pub struct Diff {
    prev: Vec<u8>,
    start_ms: u64,
    /// One bit per byte: changed in a way the player does not.
    noisy: Vec<u64>,
    tracks: HashMap<usize, Track>,
}

impl Diff {
    /// The run starts with this snapshot, taken at `now_ms`.
    #[must_use]
    pub fn new(first: Vec<u8>, now_ms: u64) -> Diff {
        let words = first.len().div_ceil(64);
        Diff {
            prev: first,
            start_ms: now_ms,
            noisy: vec![0; words],
            tracks: HashMap::new(),
        }
    }

    fn is_noisy(&self, i: usize) -> bool {
        self.noisy[i / 64] & (1 << (i % 64)) != 0
    }

    fn set_noisy(&mut self, i: usize) {
        self.noisy[i / 64] |= 1 << (i % 64);
        self.tracks.remove(&i);
    }

    /// The next snapshot (same length), taken at `now_ms`.
    pub fn step(&mut self, snap: &[u8], now_ms: u64) {
        let len = self.prev.len().min(snap.len());
        let min_hold = MIN_HOLD.as_millis() as u64;
        let mut i = 0;
        while i < len {
            // whole words that did not change are skipped
            if i + 8 <= len && self.prev[i..i + 8] == snap[i..i + 8] {
                i += 8;
                continue;
            }
            let end = (i + 8).min(len);
            for (k, &new) in snap.iter().enumerate().take(end).skip(i) {
                let old = self.prev[k];
                if old == new || self.is_noisy(k) {
                    continue;
                }
                let start_ms = self.start_ms;
                match self.tracks.get_mut(&k) {
                    None => {
                        self.tracks.insert(
                            k,
                            Track {
                                values: [old, new],
                                changes: 1,
                                last_ms: now_ms,
                                times_ms: vec![(now_ms - start_ms) as u32],
                            },
                        );
                    }
                    Some(t) => {
                        let two = t.values.contains(&new);
                        let held = now_ms.saturating_sub(t.last_ms) >= min_hold;
                        if two && held {
                            t.changes = t.changes.saturating_add(1);
                            t.last_ms = now_ms;
                            if t.times_ms.len() < TIMES_KEPT {
                                t.times_ms.push((now_ms - start_ms) as u32);
                            }
                        } else {
                            self.set_noisy(k);
                        }
                    }
                }
            }
            i = end;
        }
        self.prev[..len].copy_from_slice(&snap[..len]);
    }

    /// The bytes that flipped between [`MIN_CHANGES`] and [`MAX_CHANGES`] times, the most
    /// changes first (offset order otherwise).
    #[must_use]
    pub fn candidates(&self) -> Vec<Candidate> {
        let mut out: Vec<Candidate> = self
            .flips()
            .into_iter()
            .filter(|c| c.changes <= MAX_CHANGES)
            .collect();
        out.sort_by(|a, b| b.changes.cmp(&a.changes).then(a.offset.cmp(&b.offset)));
        out
    }

    /// Every byte that flipped at least [`MIN_CHANGES`] times, in offset order.
    #[must_use]
    pub fn flips(&self) -> Vec<Candidate> {
        let mut out: Vec<Candidate> = self
            .tracks
            .iter()
            .filter(|(_, t)| t.changes >= MIN_CHANGES)
            .map(|(&offset, t)| Candidate {
                offset,
                values: t.values,
                changes: t.changes,
                times_ms: t.times_ms.clone(),
            })
            .collect();
        out.sort_by_key(|c| c.offset);
        out
    }
}

/// The snapshot regions: preferred VA and length of each, laid end to end.
#[derive(Clone, Debug, Default)]
pub struct Regions(pub Vec<(u64, usize)>);

impl Regions {
    /// The preferred VA of a snapshot offset.
    #[must_use]
    pub fn va(&self, mut offset: usize) -> Option<u64> {
        for &(va, len) in &self.0 {
            if offset < len {
                return Some(va + offset as u64);
            }
            offset -= len;
        }
        None
    }
}

/// The report lines for these candidates.
#[must_use]
pub fn report(candidates: &[Candidate], regions: &Regions) -> Vec<String> {
    let mut lines = vec![format!("{} bytes flipped a few times", candidates.len())];
    for c in candidates.iter().take(REPORT_TOP) {
        let va = regions.va(c.offset).unwrap_or(0);
        lines.push(format!(
            "  {va:#x}: {:#04x} <-> {:#04x}, {} changes at {:?} s",
            c.values[0],
            c.values[1],
            c.changes,
            c.times_ms
                .iter()
                .take(16)
                .map(|ms| ms / 1000)
                .collect::<Vec<_>>()
        ));
    }
    lines
}

/// Every flip, one per line: VA, the two values, changes, every change time (ms).
#[must_use]
pub fn dump(flips: &[Candidate], regions: &Regions) -> String {
    let mut out = String::new();
    for c in flips {
        let times: Vec<String> = c.times_ms.iter().map(u32::to_string).collect();
        out.push_str(&format!(
            "{:#x} {:02x} {:02x} {} {}\n",
            regions.va(c.offset).unwrap_or(0),
            c.values[0],
            c.values[1],
            c.changes,
            times.join(",")
        ));
    }
    out
}

/// The writable sections of the image in memory: (preferred VA, length).
#[cfg(windows)]
fn writable_sections(
    image: &crate::image::TitleImage,
    mem: &dyn crate::game::bounds::Memory,
) -> Regions {
    const WRITE: u32 = 0x8000_0000;
    let mut head = [0u8; 0x1000];
    if !mem.read(image.base, &mut head) {
        return Regions::default();
    }
    let u16_at = |o: usize| u16::from_le_bytes([head[o], head[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(head[o..o + 4].try_into().expect("4 bytes"));
    let lfanew = u32_at(0x3c) as usize;
    if lfanew + 24 > head.len() {
        return Regions::default();
    }
    let count = u16_at(lfanew + 6);
    let table = lfanew + 24 + u16_at(lfanew + 20);
    let mut out = Vec::new();
    for s in 0..count {
        let o = table + 40 * s;
        if o + 40 > head.len() {
            break;
        }
        let (size, rva, flags) = (u32_at(o + 8) as usize, u32_at(o + 12), u32_at(o + 36));
        if flags & WRITE != 0 && size > 0 {
            out.push((crate::image::PREFERRED_BASE + u64::from(rva), size));
        }
    }
    Regions(out)
}

/// One snapshot of the regions (a page that cannot be read reads as zeros).
#[cfg(windows)]
fn snapshot(
    image: &crate::image::TitleImage,
    regions: &Regions,
    mem: &dyn crate::game::bounds::Memory,
) -> Vec<u8> {
    const CHUNK: usize = 0x1_0000;
    let total: usize = regions.0.iter().map(|r| r.1).sum();
    let mut out = vec![0u8; total];
    let mut at = 0;
    for &(va, len) in &regions.0 {
        let base = image.va(va);
        let mut done = 0;
        while done < len {
            let n = CHUNK.min(len - done);
            let dst = &mut out[at + done..at + done + n];
            if !mem.read(base + done, dst) {
                dst.fill(0);
            }
            done += n;
        }
        at += len;
    }
    out
}

/// Once per session, on foot: starts the probe's thread.
#[cfg(windows)]
pub fn poll(image: &crate::image::TitleImage) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RAN: AtomicBool = AtomicBool::new(false);
    if RAN.swap(true, Ordering::SeqCst) {
        return;
    }
    let image = crate::image::TitleImage {
        base: image.base,
        size: image.size,
    };
    let spawned = std::thread::Builder::new()
        .name("ucb-gta6-settings-diff".into())
        .spawn(move || {
            let mem = crate::game::bounds::SelfMemory;
            let regions = writable_sections(&image, &mem);
            let mb = regions.0.iter().map(|r| r.1).sum::<usize>() / (1 << 20);
            tracing::warn!(target: "settings", "settings diff on for {} s over {mb} MB (every flip written every {} s): toggle the option a few times, a few seconds apart", RUN_FOR.as_secs(), REPORT_EVERY.as_secs());
            let t0 = std::time::Instant::now();
            let ms = || t0.elapsed().as_millis() as u64;
            let mut diff = Diff::new(snapshot(&image, &regions, &mem), ms());
            let file = std::env::var_os("LOCALAPPDATA").map(|l| {
                std::path::PathBuf::from(l)
                    .join("CNF-Larp")
                    .join("logs")
                    .join("ucb-gta6-settings-diff.txt")
            });
            // written at every report: closing the game early loses nothing
            let write_dump = |diff: &Diff| match &file {
                Some(f) => std::fs::write(f, dump(&diff.flips(), &regions))
                    .map_err(|e| tracing::warn!(target: "settings", "dump not written: {e}"))
                    .is_ok(),
                None => false,
            };
            let mut last_report = std::time::Instant::now();
            while t0.elapsed() < RUN_FOR {
                std::thread::sleep(PERIOD);
                diff.step(&snapshot(&image, &regions, &mem), ms());
                if last_report.elapsed() >= REPORT_EVERY {
                    last_report = std::time::Instant::now();
                    for l in report(&diff.candidates(), &regions) {
                        tracing::info!(target: "settings", "{l}");
                    }
                    write_dump(&diff);
                }
            }
            for l in report(&diff.candidates(), &regions) {
                tracing::info!(target: "settings", "{l}");
            }
            if write_dump(&diff) {
                tracing::warn!(target: "settings", "settings diff over, every flip in logs/ucb-gta6-settings-diff.txt");
            } else {
                tracing::warn!(target: "settings", "settings diff over");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(target: "settings", "settings diff not started: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_on_when_asked_for() {
        assert!(wanted("collision probe on\nsettings-diff\n"));
        assert!(!wanted("collision probe on\n"));
    }

    /// The option's byte (toggled every 3 s) stands out; a counter, a per-snapshot flag and
    /// a byte taking three values drop out.
    #[test]
    fn the_toggled_byte_stands_out() {
        let mut snap = vec![0u8; 32];
        let mut d = Diff::new(snap.clone(), 0);
        for step in 1..=60u64 {
            let ms = step * 250;
            snap[5] = u8::from((ms / 3000) % 2 == 1); // the option
            snap[9] = step as u8; // a counter
            snap[12] = (step % 2) as u8; // a per-frame flag
            snap[20] = [0, 1, 2][((ms / 3000) % 3) as usize]; // three values
            if step <= 10 {
                snap[24] = (step % 2) as u8; // a short burst of fast flips
            }
            d.step(&snap, ms);
        }
        let c = d.candidates();
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].offset, 5);
        assert_eq!(c[0].values, [0, 1]);
        assert_eq!(c[0].changes, 5);
        assert_eq!(c[0].times_ms, vec![3000, 6000, 9000, 12000, 15000]);
    }

    /// A setting changed then put back (one visit) is reported.
    #[test]
    fn there_and_back_is_reported() {
        let mut d = Diff::new(vec![0u8; 16], 0);
        let mut s = vec![0u8; 16];
        s[6] = 2;
        d.step(&s, 10_000);
        s[6] = 0;
        d.step(&s, 20_000);
        let c = d.flips();
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].offset, c[0].values, c[0].changes), (6, [0, 2], 2));
    }

    /// Changed once (a menu opened and left open) is not a toggle.
    #[test]
    fn a_single_change_is_not_reported() {
        let mut d = Diff::new(vec![0u8; 16], 0);
        let mut s = vec![0u8; 16];
        s[3] = 7;
        d.step(&s, 1000);
        d.step(&s, 2000);
        assert!(d.candidates().is_empty());
    }

    #[test]
    fn offsets_become_preferred_vas() {
        let r = Regions(vec![(0x1_467e_2000, 0x100), (0x1_4abc_0000, 0x10)]);
        assert_eq!(r.va(0x10), Some(0x1_467e_2010));
        assert_eq!(r.va(0x104), Some(0x1_4abc_0004));
        assert_eq!(r.va(0x110), None);
        let c = Candidate {
            offset: 0x104,
            values: [0, 1],
            changes: 4,
            times_ms: vec![3000, 6000, 9250, 12000],
        };
        let lines = report(&[c], &r);
        assert_eq!(
            lines[1],
            "  0x14abc0004: 0x00 <-> 0x01, 4 changes at [3, 6, 9, 12] s"
        );
    }

    /// The final dump: every byte that flipped at least [`MIN_CHANGES`] times, even very
    /// often, with every change time (ms) kept, one per line.
    #[test]
    fn dump_lists_every_flip_with_its_times() {
        let mut snap = vec![0u8; 16];
        let mut d = Diff::new(snap.clone(), 0);
        for step in 1..=200u64 {
            snap[2] = (step % 2) as u8; // 200 slow changes: more than a report keeps
            d.step(&snap, step * 1000);
        }
        let all = d.flips();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].changes, 200);
        assert_eq!(all[0].times_ms.len(), TIMES_KEPT);
        let r = Regions(vec![(0x1_4000_1000, 16)]);
        let text = dump(&all, &r);
        assert!(
            text.starts_with("0x140001002 00 01 200 1000,2000,3000,"),
            "{text}"
        );
        assert!(d.candidates().is_empty(), "too many changes for a report");
    }
}
