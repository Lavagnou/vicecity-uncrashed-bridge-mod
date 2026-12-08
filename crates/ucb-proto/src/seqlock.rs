// SPDX-License-Identifier: GPL-3.0-or-later
//! Sequence lock: a single writer, with readers that never block the writer.
//!
//! It lives in memory shared between two processes: data accesses are volatile and
//! surrounded by fences, and the sequence is odd during a write.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering, fence};

#[repr(C)]
pub struct SeqLock<T: Copy> {
    seq: AtomicU64,
    data: UnsafeCell<T>,
}

// SAFETY: the writer is unique by contract; a reader only returns copies whose sequence
// did not change during the read.
unsafe impl<T: Copy + Send> Sync for SeqLock<T> {}

impl<T: Copy> SeqLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            seq: AtomicU64::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// Publishes `value`. Only one writer at a time (protocol contract).
    pub fn write(&self, value: T) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        // SAFETY: single writer; readers discard any copy taken during the write.
        unsafe { self.data.get().write_volatile(value) };
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// Like [`read`](Self::read), but gives up after `max_tries` attempts: a writer killed in the middle
    /// of a write (Uncrashed process terminated) must never block the client.
    /// Copies the value into `last` if a consistent read succeeds within `max_tries`;
    /// otherwise `last` stays (a writer killed mid-write never blocks the reader).
    pub fn refresh(&self, last: &mut T, max_tries: u32) -> bool {
        match self.try_read(max_tries) {
            Some(v) => {
                *last = v;
                true
            }
            None => false,
        }
    }

    pub fn try_read(&self, max_tries: u32) -> Option<T> {
        for _ in 0..max_tries {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 0 {
                // SAFETY: see `read`.
                let v = unsafe { self.data.get().read_volatile() };
                fence(Ordering::Acquire);
                if self.seq.load(Ordering::Relaxed) == s1 {
                    return Some(v);
                }
            }
            std::hint::spin_loop();
        }
        None
    }

    /// Last published value, never torn.
    pub fn read(&self) -> T {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            // SAFETY: volatile copy; it is returned only if the sequence stayed even and
            // unchanged, i.e. if no write overlapped it.
            let v = unsafe { self.data.get().read_volatile() };
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::DroneState;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn bounded_read_if_writer_dead() {
        let l = SeqLock::new(5u64);
        assert_eq!(l.try_read(10), Some(5));
        // writer killed in the middle of a write: sequence odd forever
        l.seq.store(1, Ordering::Relaxed);
        assert_eq!(l.try_read(1_000), None);
        let h = crate::state::Header::new();
        h.set_message("ready");
        h.message.seq.fetch_add(1, Ordering::Relaxed);
        assert_eq!(
            h.message(),
            "",
            "unreadable message: empty, without blocking"
        );
    }

    /// The review's hang: the other process died in the middle of a write; the reader keeps
    /// what it had instead of spinning forever.
    #[test]
    fn dead_writer_keeps_the_last_copy() {
        let l = SeqLock::new(5u64);
        let mut last = 0u64;
        assert!(l.refresh(&mut last, 10));
        assert_eq!(last, 5);
        l.seq.store(3, Ordering::Relaxed);
        assert!(!l.refresh(&mut last, 1_000));
        assert_eq!(last, 5);
    }

    #[test]
    fn seqlock_reads_the_last_write() {
        let l = SeqLock::new(1u64);
        l.write(2);
        l.write(3);
        assert_eq!(l.read(), 3);
    }

    #[test]
    fn seqlock_never_torn() {
        let l = Arc::new(SeqLock::new(DroneState::default()));
        let done = Arc::new(AtomicBool::new(false));
        let reader = {
            let (l, done) = (l.clone(), done.clone());
            std::thread::spawn(move || {
                let mut reads = 0u64;
                while !done.load(Ordering::Acquire) {
                    let s = l.read();
                    assert_eq!(s.pos_cm[0], s.step as f32);
                    assert_eq!(s.cam_hfov_deg, s.step as f32);
                    reads += 1;
                }
                reads
            })
        };
        for i in 0..100_000u64 {
            let v = i as f32;
            l.write(DroneState {
                step: i,
                sim_time_s: i as f64,
                pos_cm: [v; 3],
                rot_xyzw: [v; 4],
                vel_cm_s: [v; 3],
                cam_pos_cm: [v; 3],
                cam_rot_xyzw: [v; 4],
                cam_hfov_deg: v,
                raw_axes: [v; 8],
                ..DroneState::default()
            });
        }
        done.store(true, Ordering::Release);
        assert!(reader.join().unwrap() > 0);
    }
}
