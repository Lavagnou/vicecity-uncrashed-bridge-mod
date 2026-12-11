// SPDX-License-Identifier: GPL-3.0-or-later
//! When Uncrashed is launched and closed besides the FPV mode itself: launched with the game
//! (optional), closed after some minutes without FPV mode (optional). Both off by default.

use std::time::{Duration, Instant};

/// Minutes offered for the automatic closing.
pub const IDLE_MINUTES: std::ops::RangeInclusive<u32> = 1..=240;
/// Minutes proposed when the automatic closing is turned on.
pub const DEFAULT_IDLE_MINUTES: u32 = 15;

/// Closes Uncrashed after it ran a while without FPV mode.
#[derive(Debug, Default)]
pub struct IdleClose {
    /// Since when Uncrashed has been open without flying.
    since: Option<Instant>,
}

impl IdleClose {
    /// One frame: `running`, Uncrashed open (starting or ready); `flying`, in FPV mode;
    /// `minutes`, the player's setting (`None`: never closed). `true` once, when it is time to
    /// close Uncrashed.
    pub fn update(
        &mut self,
        minutes: Option<u32>,
        running: bool,
        flying: bool,
        now: Instant,
    ) -> bool {
        if !running || flying {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        let Some(m) = minutes else {
            return false;
        };
        if now.duration_since(since) >= Duration::from_secs(u64::from(m) * 60) {
            self.since = None;
            return true;
        }
        false
    }
}

/// Launches Uncrashed once, as soon as the player's game is loaded, if the player asked for it.
#[derive(Debug, Default)]
pub struct LaunchWithGame {
    done: bool,
}

impl LaunchWithGame {
    /// One frame: `enabled`, the player's setting; `in_game`, the player's character is there.
    /// `true` once per game session (closed by the player afterwards, Uncrashed stays closed).
    pub fn update(&mut self, enabled: bool, in_game: bool) -> bool {
        if self.done || !enabled || !in_game {
            return false;
        }
        self.done = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn closed_after_the_minutes_without_flying() {
        let t0 = Instant::now();
        let mut c = IdleClose::default();
        assert!(!c.update(Some(10), true, false, t0));
        assert!(!c.update(Some(10), true, false, t0 + 9 * MIN));
        assert!(c.update(Some(10), true, false, t0 + 10 * MIN));
        // once
        assert!(!c.update(Some(10), true, false, t0 + 10 * MIN));
    }

    #[test]
    fn a_flight_starts_the_count_again() {
        let t0 = Instant::now();
        let mut c = IdleClose::default();
        c.update(Some(10), true, false, t0);
        assert!(!c.update(Some(10), true, true, t0 + 8 * MIN), "flying");
        assert!(
            !c.update(Some(10), true, false, t0 + 12 * MIN),
            "landed at 12 min"
        );
        assert!(!c.update(Some(10), true, false, t0 + 21 * MIN));
        assert!(c.update(Some(10), true, false, t0 + 22 * MIN));
    }

    #[test]
    fn never_closed_when_off_or_not_running() {
        let t0 = Instant::now();
        let mut c = IdleClose::default();
        c.update(None, true, false, t0);
        assert!(
            !c.update(None, true, false, t0 + 600 * MIN),
            "off by default"
        );
        let mut c = IdleClose::default();
        c.update(Some(1), false, false, t0);
        assert!(
            !c.update(Some(1), false, false, t0 + 5 * MIN),
            "Uncrashed closed"
        );
        // turned on later: counted from when Uncrashed was left without flying
        let mut c = IdleClose::default();
        c.update(None, true, false, t0);
        assert!(c.update(Some(5), true, false, t0 + 6 * MIN));
    }

    #[test]
    fn launched_with_the_game_once() {
        let mut l = LaunchWithGame::default();
        assert!(!l.update(false, true), "off by default");
        assert!(!l.update(true, false), "the game still loading");
        assert!(l.update(true, true));
        assert!(
            !l.update(true, true),
            "once: closed by the player, it stays closed"
        );
    }
}
