// SPDX-License-Identifier: GPL-3.0-or-later
//! The tick hook: a copy of the engine object's (`GEngine`) virtual table, `Tick` entry
//! replaced, vtable pointer of **this object only** swapped. No byte of Uncrashed's code is
//! modified; the original is called first.

use crate::ue::{Ue, mem};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Maximum entries copied (`GameEngine`'s table has far fewer; the copy stops at the first
/// unreadable or null entry).
const MAX_ENTRIES: usize = 1024;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ON_TICK: AtomicUsize = AtomicUsize::new(0);
/// Called once if the callback panics (publishes the `Failed` status).
static ON_PANIC: AtomicUsize = AtomicUsize::new(0);

/// Function to call if the tick callback panics.
pub fn set_on_panic(f: fn()) {
    ON_PANIC.store(f as usize, Ordering::Release);
}

/// Calls the tick callback; a panic disables it and is reported, without ever crossing
/// Uncrashed's code.
fn run_callback(delta: f32) {
    let cb = ON_TICK.load(Ordering::Acquire);
    if cb == 0 {
        return;
    }
    // SAFETY: `cb` comes from an `fn(f32)` given to `install`.
    let f = unsafe { std::mem::transmute::<usize, fn(f32)>(cb) };
    if std::panic::catch_unwind(|| f(delta)).is_err() {
        ON_TICK.store(0, Ordering::Release);
        crate::log!("panic in the bridge tick: bridge disabled");
        let p = ON_PANIC.load(Ordering::Acquire);
        if p != 0 {
            // SAFETY: `p` comes from an `fn()` given to `set_on_panic`.
            let report = unsafe { std::mem::transmute::<usize, fn()>(p) };
            let _ = std::panic::catch_unwind(report);
        }
    }
}
/// Forced frame duration (ns), 0: Uncrashed's own frame rate left free.
static PERIOD_NS: AtomicU64 = AtomicU64::new(0);
/// Expected end of the current frame (ns since `CLOCK`), game thread only.
static DEADLINE_NS: AtomicU64 = AtomicU64::new(0);
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn clock_ns() -> u64 {
    // +1: 0 means "no deadline"
    CLOCK.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

/// `-ucbfps=N` frame rate from the command line (1 to 1000), for tests.
pub fn fps_from_command_line(cmd: &str) -> Option<u32> {
    cmd.split_whitespace()
        .find_map(|a| {
            // Steam quotes arguments that contain "="
            a.trim_matches('"')
                .to_ascii_lowercase()
                .strip_prefix("-ucbfps=")
                .map(str::to_owned)
        })
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=1000).contains(n))
}

/// Forces `fps` frames per second (`None`: free frame rate).
pub fn set_fps(fps: Option<u32>) {
    PERIOD_NS.store(
        fps.map_or(0, |n| 1_000_000_000 / u64::from(n)),
        Ordering::Release,
    );
}

/// End of the current frame: the previous one + one period if on time (no drift), now if late,
/// now + one period if there is no deadline.
pub fn next_deadline(prev_ns: u64, now_ns: u64, period_ns: u64) -> u64 {
    if prev_ns == 0 {
        now_ns + period_ns
    } else if now_ns < prev_ns + period_ns {
        prev_ns + period_ns
    } else {
        now_ns
    }
}

/// Waits for the end of the frame (sleep, then busy-wait for precision).
fn pace() {
    let period = PERIOD_NS.load(Ordering::Acquire);
    if period == 0 {
        return;
    }
    let deadline = next_deadline(DEADLINE_NS.load(Ordering::Relaxed), clock_ns(), period);
    loop {
        let now = clock_ns();
        if now >= deadline {
            break;
        }
        let left = deadline - now;
        if left > 2_000_000 {
            std::thread::sleep(Duration::from_nanos(left - 2_000_000));
        } else {
            std::hint::spin_loop();
        }
    }
    DEADLINE_NS.store(deadline, Ordering::Relaxed);
}

#[derive(Debug, PartialEq, Eq)]
pub enum TickError {
    NoEngine,
    VtableUnreadable,
    AlreadyInstalled,
}

type EngineTick = unsafe extern "system" fn(*mut u8, f32, bool);

unsafe extern "system" fn hooked_tick(this: *mut u8, delta: f32, idle: bool) {
    let original = ORIGINAL.load(Ordering::Acquire);
    // SAFETY: `original` is the `Tick` entry of the real table, same signature.
    unsafe { std::mem::transmute::<usize, EngineTick>(original)(this, delta, idle) };
    run_callback(delta);
    pace();
}

/// Installs the hook on the engine object.
///
/// # Safety
/// `GEngine` must be fully built; call only once.
pub unsafe fn install(ue: &Ue, on_tick: fn(f32)) -> Result<(), TickError> {
    let engine = ue.gengine().ok_or(TickError::NoEngine)?;
    let vtable = mem::ptr(engine.0).ok_or(TickError::VtableUnreadable)?;
    let index = ue.layout().vt_engine_tick;
    let mut copy: Vec<usize> = Vec::new();
    while copy.len() < MAX_ENTRIES {
        match mem::ptr(vtable + 8 * copy.len()) {
            Some(e) => copy.push(e),
            None => break,
        }
    }
    if copy.len() <= index {
        return Err(TickError::VtableUnreadable);
    }
    if ORIGINAL
        .compare_exchange(0, copy[index], Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(TickError::AlreadyInstalled);
    }
    ON_TICK.store(on_tick as usize, Ordering::Release);
    copy[index] = hooked_tick as *const () as usize;
    // the copy lives as long as the process
    let new_table = Box::leak(copy.into_boxed_slice()).as_ptr() as usize;
    // SAFETY: first word of the object = table pointer; aligned atomic write.
    unsafe { (*(engine.0 as *const AtomicUsize)).store(new_table, Ordering::Release) };
    Ok(())
}

/// Disables the callback (the hook stays installed and calls only the original).
pub fn disable() {
    ON_TICK.store(0, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    static SIGNALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn signal() {
        SIGNALED.store(true, Ordering::SeqCst);
    }

    fn panics(_: f32) {
        panic!("test");
    }

    #[test]
    fn panic_reported_and_callback_disabled() {
        set_on_panic(signal);
        ON_TICK.store(panics as fn(f32) as usize, Ordering::Release);
        run_callback(0.01);
        assert_eq!(ON_TICK.load(Ordering::Acquire), 0, "callback disabled");
        assert!(
            SIGNALED.load(Ordering::SeqCst),
            "panic reported (Failed status)"
        );
    }

    #[test]
    fn forced_frame_rate() {
        let p = 16_667_000; // ns
        // on time: the next deadline follows the previous one (no drift)
        assert_eq!(next_deadline(1_000, 1_000 + 5_000_000, p), 1_000 + p);
        // a frame or more late: restart from now
        assert_eq!(next_deadline(1_000, 1_000 + p + 1, p), 1_000 + p + 1);
        // no previous deadline
        assert_eq!(next_deadline(0, 42, p), 42 + p);
    }

    #[test]
    fn frame_rate_read_from_command_line() {
        assert_eq!(
            fps_from_command_line("x.exe -windowed -ucbfps=60 -nosplash"),
            Some(60)
        );
        assert_eq!(fps_from_command_line("x.exe -UCBFPS=144"), Some(144));
        assert_eq!(fps_from_command_line("x.exe -ucbfps=0"), None);
        assert_eq!(fps_from_command_line("x.exe -ucbfps=abc"), None);
        assert_eq!(fps_from_command_line("x.exe"), None);
        // Steam quotes arguments that contain "="
        assert_eq!(
            fps_from_command_line(r#""C:\a b\x.exe" Uncrashed -windowed "-ResX=320" "-ucbfps=60""#),
            Some(60)
        );
    }
}
