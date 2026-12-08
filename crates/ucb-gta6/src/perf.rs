// SPDX-License-Identifier: GPL-3.0-or-later
//! Flight timings: each thread sums what it measures and writes one line every
//! [`PERIOD`] (log target `perf`), to find what slows the game down.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// One line per thread this often.
pub const PERIOD: Duration = Duration::from_secs(2);

thread_local! {
    /// Reads of GTA's memory (`ReadProcessMemory`) made by this thread.
    static READS: Cell<u64> = const { Cell::new(0) };
}

/// One more read of GTA's memory on this thread.
pub fn count_read() {
    READS.with(|r| r.set(r.get() + 1));
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sum {
    count: u32,
    total: Duration,
    max: Duration,
}

/// Durations by name over one period.
#[derive(Debug)]
pub struct Timings {
    since: Instant,
    sums: Vec<(&'static str, Sum)>,
    values: Vec<(&'static str, f64)>,
}

impl Timings {
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            sums: Vec::new(),
            values: Vec::new(),
        }
    }

    pub fn add(&mut self, name: &'static str, d: Duration) {
        let i = match self.sums.iter().position(|(n, _)| *n == name) {
            Some(i) => i,
            None => {
                self.sums.push((name, Sum::default()));
                self.sums.len() - 1
            }
        };
        let s = &mut self.sums[i].1;
        s.count += 1;
        s.total += d;
        s.max = s.max.max(d);
    }

    /// A value shown as is (the last one given in the period).
    pub fn set(&mut self, name: &'static str, v: f64) {
        match self.values.iter_mut().find(|(n, _)| *n == name) {
            Some(e) => e.1 = v,
            None => self.values.push((name, v)),
        }
    }

    /// A value summed over the period.
    pub fn bump(&mut self, name: &'static str, v: f64) {
        match self.values.iter_mut().find(|(n, _)| *n == name) {
            Some(e) => e.1 += v,
            None => self.values.push((name, v)),
        }
    }

    /// A value kept at its highest over the period.
    pub fn peak(&mut self, name: &'static str, v: f64) {
        match self.values.iter_mut().find(|(n, _)| *n == name) {
            Some(e) => e.1 = e.1.max(v),
            None => self.values.push((name, v)),
        }
    }

    /// Once a period is over: its line (`name n× mean/max ms`, then the values), and a
    /// new period begins.
    pub fn report(&mut self, now: Instant) -> Option<String> {
        if now.saturating_duration_since(self.since) < PERIOD {
            return None;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let mut parts: Vec<String> = self
            .sums
            .iter()
            .map(|(n, s)| {
                format!(
                    "{n} {}× {:.2}/{:.1} ms",
                    s.count,
                    ms(s.total) / f64::from(s.count.max(1)),
                    ms(s.max)
                )
            })
            .collect();
        parts.extend(self.values.iter().map(|(n, v)| format!("{n} {v:.0}")));
        *self = Self::new(now);
        Some(parts.join(", "))
    }
}

/// This thread's GTA memory reads since the last call.
pub fn take_reads() -> u64 {
    READS.with(|r| r.replace(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_per_period() {
        let t0 = Instant::now();
        let mut t = Timings::new(t0);
        t.add("frame", Duration::from_millis(10));
        t.add("frame", Duration::from_millis(30));
        t.set("objects", 12.0);
        t.set("objects", 14.0);
        t.bump("reads", 100.0);
        t.bump("reads", 50.0);
        t.peak("drift", 3.0);
        t.peak("drift", 9.0);
        t.peak("drift", 4.0);
        assert_eq!(t.report(t0 + Duration::from_millis(500)), None);
        assert_eq!(
            t.report(t0 + PERIOD).as_deref(),
            Some("frame 2× 20.00/30.0 ms, objects 14, reads 150, drift 9")
        );
        // a new period, empty
        assert_eq!(t.report(t0 + PERIOD * 2).as_deref(), Some(""));
    }

    #[test]
    fn reads_counted_per_thread() {
        take_reads();
        count_read();
        count_read();
        std::thread::spawn(count_read).join().unwrap();
        assert_eq!(take_reads(), 2);
        assert_eq!(take_reads(), 0);
    }
}
