// SPDX-License-Identifier: GPL-3.0-or-later
//! The signal screen: from the moment FPV mode is asked for until the drone flies under the
//! player's sticks (Uncrashed launched, the drone held at its takeoff point while GTA's ground
//! is built under it, the drone loaded and its build computed, Uncrashed's image arrived), the
//! screen shows static and "searching for
//! video signal" instead of a frozen picture, an OSD tied to nothing and a drone that jumps.
//! Then the signal locks: the static fades out.

use std::time::{Duration, Instant};

/// Once the drone is let go, how long to wait for Uncrashed's image before showing the flight
/// without it.
pub const IMAGE_WAIT: Duration = Duration::from_millis(3000);
/// Past this, a drone still loading is shown all the same (it may never say it is done).
pub const LOADING_MAX: Duration = Duration::from_millis(10_000);
/// Full static a little longer once all is ready: the drone's first steps after its release.
pub const SETTLE: Duration = Duration::from_millis(250);
/// The static fading out as the signal locks.
pub const FADE: Duration = Duration::from_millis(700);

/// Where the start of FPV mode stands, frame by frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    /// FPV mode asked for (waiting for Uncrashed or flying).
    pub wanted: bool,
    /// The flight started (the camera follows the drone).
    pub flying: bool,
    /// The drone still held at its takeoff point.
    pub holding: bool,
    /// Let go, the drone not yet ready to fly (its settings, its build).
    pub loading: bool,
    /// Uncrashed's OSD image is drawn.
    pub image_live: bool,
}

/// The signal screen's state through one start of FPV mode.
#[derive(Default)]
pub struct Acquire {
    loading_since: Option<Instant>,
    released: Option<Instant>,
    ready: Option<Instant>,
}

impl Acquire {
    /// The static's strength at `now` (1: the screen covered; `None`: no signal screen).
    pub fn update(&mut self, p: Progress, now: Instant) -> Option<f32> {
        if !p.wanted {
            *self = Acquire::default();
            return None;
        }
        if self.ready.is_none() {
            if !p.flying || p.holding {
                self.released = None;
                self.loading_since = None;
                return Some(1.0);
            }
            if p.loading {
                let since = *self.loading_since.get_or_insert(now);
                if now.duration_since(since) < LOADING_MAX {
                    self.released = None;
                    return Some(1.0);
                }
            }
            let released = *self.released.get_or_insert(now);
            if p.image_live || now.duration_since(released) >= IMAGE_WAIT {
                self.ready = Some(now);
            } else {
                return Some(1.0);
            }
        }
        let since = now.duration_since(self.ready?);
        if since < SETTLE {
            Some(1.0)
        } else if since < SETTLE + FADE {
            Some(1.0 - (since - SETTLE).as_secs_f32() / FADE.as_secs_f32())
        } else {
            None
        }
    }
}

/// The line under the title: what the start waits for.
#[must_use]
pub fn status(p: Progress, waiting: Option<&str>) -> String {
    if !p.flying {
        waiting.unwrap_or("Connecting…").to_owned()
    } else if p.holding {
        "Placing the drone…".to_owned()
    } else if p.loading {
        "Loading the drone…".to_owned()
    } else {
        "Receiving the video…".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    const WAITING: Progress = Progress {
        wanted: true,
        flying: false,
        holding: false,
        loading: false,
        image_live: false,
    };
    const HELD: Progress = Progress {
        wanted: true,
        flying: true,
        holding: true,
        loading: false,
        image_live: false,
    };
    const RELEASED: Progress = Progress {
        wanted: true,
        flying: true,
        holding: false,
        loading: false,
        image_live: false,
    };
    const LIVE: Progress = Progress {
        wanted: true,
        flying: true,
        holding: false,
        loading: false,
        image_live: true,
    };

    #[test]
    fn nothing_outside_fpv_mode() {
        let t0 = Instant::now();
        assert_eq!(Acquire::default().update(Progress::default(), t0), None);
    }

    /// From the request on, while Uncrashed starts and while the drone is held, the screen is
    /// covered, even with Uncrashed's image already there.
    #[test]
    fn covered_until_the_drone_is_let_go() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        assert_eq!(a.update(WAITING, t0), Some(1.0));
        assert_eq!(a.update(HELD, at(t0, 5000)), Some(1.0));
        let held_live = Progress {
            image_live: true,
            ..HELD
        };
        assert_eq!(a.update(held_live, at(t0, 9000)), Some(1.0));
    }

    /// Let go, the image there: full static a little longer, then it fades out and stays out,
    /// also when the image stops (Uncrashed paused by the menu).
    #[test]
    fn locks_once_the_image_comes() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        a.update(HELD, t0);
        assert_eq!(a.update(RELEASED, at(t0, 100)), Some(1.0), "no image yet");
        assert_eq!(a.update(LIVE, at(t0, 1000)), Some(1.0));
        let settle = SETTLE.as_millis() as u64;
        let fade = FADE.as_millis() as u64;
        assert_eq!(a.update(LIVE, at(t0, 1000 + settle - 1)), Some(1.0));
        let half = a.update(LIVE, at(t0, 1000 + settle + fade / 2)).unwrap();
        assert!((half - 0.5).abs() < 0.01, "{half}");
        assert_eq!(a.update(LIVE, at(t0, 1000 + settle + fade)), None);
        assert_eq!(a.update(RELEASED, at(t0, 60_000)), None, "image stopped");
        assert_eq!(a.update(HELD, at(t0, 61_000)), None, "held again (respawn)");
    }

    /// Without Uncrashed's image (another graphics card), the flight shows after a while.
    #[test]
    fn gives_up_on_the_image() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        a.update(HELD, t0);
        a.update(RELEASED, at(t0, 10));
        let wait = IMAGE_WAIT.as_millis() as u64;
        assert_eq!(a.update(RELEASED, at(t0, 10 + wait - 1)), Some(1.0));
        assert_eq!(a.update(RELEASED, at(t0, 10 + wait)), Some(1.0), "settling");
        let end = 10 + wait + (SETTLE + FADE).as_millis() as u64;
        assert_eq!(a.update(RELEASED, at(t0, end)), None);
    }

    /// Each start of FPV mode goes through it again.
    #[test]
    fn again_at_the_next_start() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        a.update(LIVE, t0);
        assert_eq!(a.update(LIVE, at(t0, 5000)), None);
        assert_eq!(a.update(Progress::default(), at(t0, 6000)), None);
        assert_eq!(a.update(WAITING, at(t0, 7000)), Some(1.0));
        assert_eq!(a.update(LIVE, at(t0, 7100)), Some(1.0), "settling again");
    }

    const LOADING: Progress = Progress {
        wanted: true,
        flying: true,
        holding: false,
        loading: true,
        image_live: true,
    };

    /// Let go, the drone still loading (its build computed): still covered, the image there or
    /// not; once loaded, the signal locks.
    #[test]
    fn covered_while_the_drone_loads() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        a.update(HELD, t0);
        assert_eq!(a.update(LOADING, at(t0, 100)), Some(1.0));
        assert_eq!(a.update(LOADING, at(t0, 4000)), Some(1.0));
        assert_eq!(a.update(LIVE, at(t0, 4100)), Some(1.0), "settling");
        let end = 4100 + (SETTLE + FADE).as_millis() as u64;
        assert_eq!(a.update(LIVE, at(t0, end)), None);
    }

    /// A drone that never says it is loaded does not keep the screen covered for ever.
    #[test]
    fn loading_given_up_after_a_while() {
        let t0 = Instant::now();
        let mut a = Acquire::default();
        a.update(LOADING, t0);
        let max = LOADING_MAX.as_millis() as u64;
        assert_eq!(a.update(LOADING, at(t0, max - 1)), Some(1.0));
        assert_eq!(a.update(LOADING, at(t0, max)), Some(1.0), "settling");
        let end = max + (SETTLE + FADE).as_millis() as u64;
        assert_eq!(a.update(LOADING, at(t0, end)), None);
    }

    #[test]
    fn status_says_what_the_start_waits_for() {
        assert_eq!(
            status(WAITING, Some("Uncrashed is starting…")),
            "Uncrashed is starting…"
        );
        assert_eq!(status(WAITING, None), "Connecting…");
        assert_eq!(status(HELD, None), "Placing the drone…");
        assert_eq!(status(LOADING, None), "Loading the drone…");
        assert_eq!(status(RELEASED, None), "Receiving the video…");
    }
}
