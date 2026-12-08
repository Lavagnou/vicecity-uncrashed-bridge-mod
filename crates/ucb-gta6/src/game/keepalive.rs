// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeping GTA's idle camera away during flight. With the radio cut off, the game reads an idle
//! gamepad and, after a while without input, switches to its idle camera with black bars at the
//! top and bottom (seen in the phase 2a tests). Every `PERIOD_MS`, the idle
//! gamepad the game reads gets a brief right-stick nudge, one way then back: the right stick
//! only turns the game's own camera, which the mod replaces during flight, and the two halves
//! cancel out. The player's real inputs stay cut off.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Time between two nudges (the bars were seen about 80 s after takeoff).
pub const PERIOD_MS: u64 = 20_000;
/// Duration of each half of a nudge (a few frames).
pub const HALF_MS: u64 = 60;
/// Right-stick deflection of a nudge (about 37 %).
pub const AMOUNT: i16 = 12_000;

/// The right stick's horizontal value `ms` after the radio was cut off.
#[must_use]
pub fn nudge(ms: u64) -> i16 {
    if ms < PERIOD_MS {
        return 0;
    }
    match ms % PERIOD_MS {
        p if p < HALF_MS => AMOUNT,
        p if p < 2 * HALF_MS => -AMOUNT,
        _ => 0,
    }
}

fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// When the radio was cut off (`clock_ms`), 0 when it is not.
static SINCE: AtomicU64 = AtomicU64::new(0);

/// Starts (`true`) or stops the nudges, with the radio's cut-off.
pub fn set_active(active: bool) {
    let now = if active { clock_ms() } else { 0 };
    let before = SINCE.load(Ordering::Acquire);
    if active != (before != 0) {
        SINCE.store(now, Ordering::Release);
    }
}

/// The right stick's horizontal value the game reads now from the idle gamepad.
#[must_use]
pub fn right_x() -> i16 {
    match SINCE.load(Ordering::Acquire) {
        0 => 0,
        since => nudge(clock_ms().saturating_sub(since)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nudge_and_back_every_period() {
        // nothing right after takeoff
        assert_eq!(nudge(0), 0);
        assert_eq!(nudge(PERIOD_MS - 1), 0);
        // one way, then back by the same amount, then nothing
        assert_eq!(nudge(PERIOD_MS), AMOUNT);
        assert_eq!(nudge(PERIOD_MS + HALF_MS - 1), AMOUNT);
        assert_eq!(nudge(PERIOD_MS + HALF_MS), -AMOUNT);
        assert_eq!(nudge(PERIOD_MS + 2 * HALF_MS - 1), -AMOUNT);
        assert_eq!(nudge(PERIOD_MS + 2 * HALF_MS), 0);
        // and again a period later
        assert_eq!(nudge(2 * PERIOD_MS + 1), AMOUNT);
        // well past a stick's usual dead zone (about a quarter)
        assert!(f32::from(AMOUNT) / 32767.0 > 0.3);
    }

    #[test]
    fn only_while_the_radio_is_cut_off() {
        set_active(false);
        assert_eq!(right_x(), 0);
    }
}
