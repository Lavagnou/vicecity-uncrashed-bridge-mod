// SPDX-License-Identifier: GPL-3.0-or-later
//! Searches that walk all of Uncrashed's objects cost it a frame: one that found nothing is
//! tried again later and later.

/// First wait after a search that found nothing.
pub const FIRST_MS: u64 = 2000;
/// Longest wait.
pub const MAX_MS: u64 = 30_000;

/// When the next search may run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Backoff {
    next_ms: u64,
    wait_ms: u64,
}

impl Backoff {
    /// Whether a search may run at `now_ms`; if so, the next one waits twice as long.
    pub fn due(&mut self, now_ms: u64) -> bool {
        if now_ms < self.next_ms {
            return false;
        }
        self.wait_ms = if self.wait_ms == 0 {
            FIRST_MS
        } else {
            (self.wait_ms * 2).min(MAX_MS)
        };
        self.next_ms = now_ms + self.wait_ms;
        true
    }

    /// The search succeeded: the next one (after a loss) starts again from the first wait.
    pub fn reset(&mut self) {
        *self = Backoff::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_spaced_out_then_reset() {
        let mut b = Backoff::default();
        assert!(b.due(0));
        assert!(!b.due(1999));
        assert!(b.due(2000));
        assert!(!b.due(5999), "4 s after the second");
        assert!(b.due(6000));
        let mut t = 6000;
        for _ in 0..10 {
            t += MAX_MS;
            assert!(b.due(t));
        }
        assert!(!b.due(t + MAX_MS - 1), "never longer than the maximum");
        b.reset();
        assert!(b.due(t + 1));
        assert!(!b.due(t + FIRST_MS));
        assert!(b.due(t + 1 + FIRST_MS));
    }
}
