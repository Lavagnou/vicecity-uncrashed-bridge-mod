// SPDX-License-Identifier: GPL-3.0-or-later
//! Dev-only trace (a `trace-readers` line in the probe file): which of the game's instructions
//! touch the character's position and its copies (`docs/re-notes.md` § 8), to find the code
//! that decides where the world is streamed. Once per session, on foot: hardware data
//! breakpoints (debug registers) on every thread of the process for [`TRACE_FOR`], counted by
//! a vectored exception handler that never allocates; then the counts are logged (target
//! `trace`) as VAs of the title image. A data breakpoint traps after the instruction: each
//! address logged is the instruction that follows the access.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long the breakpoints stay on.
pub const TRACE_FOR: Duration = Duration::from_secs(5);
/// On foot this long before the trace starts (the character settled).
pub const ON_FOOT_FIRST: Duration = Duration::from_secs(10);
/// Instructions listed per watched place.
pub const REPORT_TOP: usize = 600;

/// The probe file's text asks for the trace.
#[must_use]
pub fn wanted(probe_text: &str) -> bool {
    probe_text.lines().any(|l| l.trim() == "trace-readers")
}

/// The places watched, from the character: own position, then the three copies (pointer
/// offset in the character, field in the structure it points to).
pub const COPIES: [(usize, usize); 3] = [(0x28, 0x190), (0x38, 0x80), (0xf0, 0x0)];
/// The character's own position (`carry::PED_POSITION`).
pub const OWN: usize = 0x70;

/// DR7 for up to four 8-byte read/write watches (slots 0..n).
#[must_use]
pub fn dr7_for(slots: usize) -> u64 {
    let mut v = 0u64;
    for i in 0..slots.min(4) {
        // local enable; RW = 11 (read or write); LEN = 10 (8 bytes)
        v |= 1 << (2 * i);
        v |= 0b11 << (16 + 4 * i);
        v |= 0b10 << (18 + 4 * i);
    }
    v
}

const TABLE: usize = 8192;

/// Counts per (slot, instruction), filled from the exception handler (no allocation, no lock).
pub struct Counts {
    keys: [AtomicU64; TABLE],
    hits: [AtomicU32; TABLE],
    /// The thread of the first hit.
    threads: [AtomicU32; TABLE],
    lost: AtomicU32,
}

impl Counts {
    #[must_use]
    pub const fn new() -> Counts {
        Counts {
            keys: [const { AtomicU64::new(0) }; TABLE],
            hits: [const { AtomicU32::new(0) }; TABLE],
            threads: [const { AtomicU32::new(0) }; TABLE],
            lost: AtomicU32::new(0),
        }
    }

    /// One hit of `slot` (0..4) at `rip`, on thread `tid`.
    pub fn add(&self, slot: usize, rip: u64, tid: u32) {
        let key = (rip & 0x00ff_ffff_ffff_ffff) | ((slot as u64 + 1) << 56);
        let mut i = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 51) as usize % TABLE;
        for _ in 0..TABLE {
            match self.keys[i].compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.threads[i].store(tid, Ordering::Relaxed);
                    self.hits[i].fetch_add(1, Ordering::Relaxed);
                    return;
                }
                Err(k) if k == key => {
                    self.hits[i].fetch_add(1, Ordering::Relaxed);
                    return;
                }
                Err(_) => i = (i + 1) % TABLE,
            }
        }
        self.lost.fetch_add(1, Ordering::Relaxed);
    }

    /// Every (slot, instruction, hits, thread of the first hit).
    #[must_use]
    pub fn entries(&self) -> Vec<(usize, u64, u32, u32)> {
        (0..TABLE)
            .filter_map(|i| {
                let k = self.keys[i].load(Ordering::Acquire);
                (k != 0).then(|| {
                    (
                        (k >> 56) as usize - 1,
                        k & 0x00ff_ffff_ffff_ffff,
                        self.hits[i].load(Ordering::Relaxed),
                        self.threads[i].load(Ordering::Relaxed),
                    )
                })
            })
            .collect()
    }
}

impl Default for Counts {
    fn default() -> Self {
        Counts::new()
    }
}

/// The report lines: per slot, the most frequent instructions inside the image (as VAs at
/// the preferred base), and how many hits came from elsewhere (the mod, the host).
#[must_use]
pub fn report(
    entries: &[(usize, u64, u32, u32)],
    names: &[&str],
    image_base: u64,
    image_size: u64,
    lost: u32,
) -> Vec<String> {
    const PREFERRED: u64 = 0x1_4000_0000;
    let mut lines = Vec::new();
    for (slot, name) in names.iter().enumerate() {
        let mut inside: Vec<(u64, u32, u32)> = entries
            .iter()
            .filter(|(s, rip, _, _)| {
                *s == slot && (image_base..image_base + image_size).contains(rip)
            })
            .map(|(_, rip, n, tid)| (rip - image_base + PREFERRED, *n, *tid))
            .collect();
        let outside: u64 = entries
            .iter()
            .filter(|(s, rip, _, _)| {
                *s == slot && !(image_base..image_base + image_size).contains(rip)
            })
            .map(|(_, _, n, _)| u64::from(*n))
            .sum();
        inside.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        lines.push(format!(
            "{name}: {} instructions of the game, {outside} hits from elsewhere",
            inside.len()
        ));
        for (va, n, tid) in inside.iter().take(REPORT_TOP) {
            lines.push(format!("  after {va:#x}: {n} (thread {tid})"));
        }
    }
    if lost > 0 {
        lines.push(format!("{lost} hits not counted (table full)"));
    }
    lines
}

static COUNTS: Counts = Counts::new();
/// The handler was installed (it stays: a late trap must still be taken).
static HANDLER: AtomicBool = AtomicBool::new(false);
/// A trace ran this session.
static RAN: AtomicBool = AtomicBool::new(false);

/// Starts the trace if due: `ped` the character, `on_foot_since` when they were first seen on
/// foot. Returns at once; the trace runs on its own thread.
pub fn poll(
    ped: usize,
    on_foot_since: Instant,
    image: &crate::image::TitleImage,
    mem: &dyn super::bounds::Memory,
) {
    if ped == 0 || on_foot_since.elapsed() < ON_FOOT_FIRST || RAN.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut places = vec![ped + OWN];
    for (ptr_at, field) in COPIES {
        let mut q = [0u8; 8];
        if mem.read(ped + ptr_at, &mut q) && u64::from_le_bytes(q) != 0 {
            places.push(u64::from_le_bytes(q) as usize + field);
        }
    }
    // 8-byte watches are aligned on 8
    let places: Vec<usize> = places.into_iter().map(|p| p & !7).collect();
    let (base, size) = (image.base as u64, image.size as u64);
    tracing::warn!(target: "trace", "trace of the readers on for {TRACE_FOR:?}: {places:x?}");
    let _ = std::thread::Builder::new()
        .name("ucb-gta6-read-trace".into())
        .spawn(move || {
            #[cfg(windows)]
            run(&places, base, size);
        });
}

#[cfg(windows)]
fn run(places: &[usize], base: u64, size: u64) {
    install_handler();
    let dr7 = dr7_for(places.len());
    let until = Instant::now() + TRACE_FOR;
    let mut armed = 0;
    // threads made meanwhile are armed on the next pass
    while Instant::now() < until {
        armed = set_all(places, dr7);
        std::thread::sleep(Duration::from_millis(500));
    }
    set_all(&[], 0);
    let names: Vec<&str> = [
        "own",
        "[ped+0x28]+0x190",
        "[ped+0x38]+0x80",
        "[ped+0xf0]+0x0",
    ]
    .into_iter()
    .take(places.len())
    .collect();
    let lines = report(
        &COUNTS.entries(),
        &names,
        base,
        size,
        COUNTS.lost.load(Ordering::Relaxed),
    );
    tracing::warn!(target: "trace", "trace of the readers over ({armed} threads armed)");
    for l in lines {
        tracing::info!(target: "trace", "{l}");
    }
}

#[cfg(windows)]
fn install_handler() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    if !HANDLER.swap(true, Ordering::AcqRel) {
        // SAFETY: a handler that only reads the exception and the context it is given.
        unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
    }
}

#[cfg(windows)]
unsafe extern "system" fn handler(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    const CONTINUE_EXECUTION: i32 = -1;
    const CONTINUE_SEARCH: i32 = 0;
    const SINGLE_STEP: i32 = 0x8000_0004_u32 as i32;
    // SAFETY: the system passes valid exception pointers.
    unsafe {
        let rec = (*info).ExceptionRecord;
        let ctx = (*info).ContextRecord;
        if rec.is_null() || ctx.is_null() || (*rec).ExceptionCode != SINGLE_STEP {
            return CONTINUE_SEARCH;
        }
        let dr6 = (*ctx).Dr6;
        if dr6 & 0xf == 0 {
            // a single step that is not a data breakpoint (a debugger's): not ours
            return CONTINUE_SEARCH;
        }
        for slot in 0..4 {
            if dr6 & (1 << slot) != 0 {
                COUNTS.add(
                    slot,
                    (*ctx).Rip,
                    windows_sys::Win32::System::Threading::GetCurrentThreadId(),
                );
            }
        }
        (*ctx).Dr6 = 0;
        CONTINUE_EXECUTION
    }
}

/// Sets the debug registers of every other thread of the process; returns how many.
#[cfg(windows)]
fn set_all(places: &[usize], dr7: u64) -> usize {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, GetThreadContext, SetThreadContext,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
        THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
    };
    #[repr(C, align(16))]
    struct Aligned(CONTEXT);
    let mut done = 0;
    // SAFETY: thread snapshot; each thread suspended while its context is changed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap as isize == -1 {
            return 0;
        }
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snap, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid && entry.th32ThreadID != me {
                let h = OpenThread(
                    THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME,
                    0,
                    entry.th32ThreadID,
                );
                if !h.is_null() {
                    if SuspendThread(h) != u32::MAX {
                        let mut c: Aligned = std::mem::zeroed();
                        c.0.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                        if GetThreadContext(h, &mut c.0) != 0 {
                            let at = |i: usize| places.get(i).map_or(0, |p| *p as u64);
                            c.0.Dr0 = at(0);
                            c.0.Dr1 = at(1);
                            c.0.Dr2 = at(2);
                            c.0.Dr3 = at(3);
                            c.0.Dr7 = dr7;
                            if SetThreadContext(h, &c.0) != 0 {
                                done += 1;
                            }
                        }
                        ResumeThread(h);
                    }
                    CloseHandle(h);
                }
            }
            more = Thread32Next(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asked_for_by_a_line() {
        assert!(wanted("collision probe on\ntrace-readers\n"));
        assert!(!wanted(
            "collision probe on: delete this file to turn it off"
        ));
    }

    #[test]
    fn dr7_enables_8_byte_read_write_watches() {
        assert_eq!(dr7_for(0), 0);
        // slot 0: L0, RW0 = 11, LEN0 = 10
        assert_eq!(dr7_for(1), 0b1 | (0b11 << 16) | (0b10 << 18));
        let all = dr7_for(4);
        for i in 0..4 {
            assert_eq!((all >> (2 * i)) & 0b11, 0b01, "local only");
            assert_eq!(
                (all >> (16 + 4 * i)) & 0b1111,
                0b1011,
                "read/write, 8 bytes"
            );
        }
    }

    #[test]
    fn hits_counted_per_place_and_instruction() {
        let c = Box::new(Counts::new());
        for tid in [7, 8, 8] {
            c.add(0, 0x7ff6_0000_1234, tid);
        }
        c.add(1, 0x7ff6_0000_1234, 9);
        let mut e = c.entries();
        e.sort();
        // the thread of the first hit is kept
        assert_eq!(
            e,
            vec![(0, 0x7ff6_0000_1234, 3, 7), (1, 0x7ff6_0000_1234, 1, 9)]
        );
    }

    /// The code streaming the world reads the position once per frame: far from the top.
    #[test]
    fn rare_readers_are_listed_too() {
        let base = 0x7ff6_0000_0000u64;
        let entries: Vec<_> = (0..100u64)
            .map(|i| (0, base + i * 0x10, 1000 - i as u32, 1))
            .collect();
        let lines = report(&entries, &["own"], base, 0x10_0000, 0);
        assert_eq!(lines.len(), 101, "every instruction, down to the rarest");
    }

    #[test]
    fn report_in_image_vas_most_frequent_first() {
        let base = 0x7ff6_0000_0000u64;
        let entries = [
            (0, base + 0x1000, 5, 11),
            (0, base + 0x2000, 50, 12),
            (0, 0x7ffa_0000_0000, 7, 11),
            (1, base + 0x3000, 1, 11),
        ];
        let lines = report(&entries, &["own", "copy"], base, 0x10_0000, 0);
        assert_eq!(
            lines[0],
            "own: 2 instructions of the game, 7 hits from elsewhere"
        );
        assert_eq!(lines[1], "  after 0x140002000: 50 (thread 12)");
        assert_eq!(lines[2], "  after 0x140001000: 5 (thread 11)");
        assert_eq!(
            lines[3],
            "copy: 1 instructions of the game, 0 hits from elsewhere"
        );
    }
}
