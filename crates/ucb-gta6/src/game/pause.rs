// SPDX-License-Identifier: GPL-3.0-or-later
//! When the flight must stop: the game paused (Darner's globals, notes
//! § 6), or the game window without focus.

use crate::game::addresses::{EXTRA_PAUSE, MENU_PAUSE, SYS_PAUSE, USER_PAUSE};
use crate::image::TitleImage;

/// The game's pause flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseFlags {
    pub user: u8,
    pub menu: u8,
    pub sys: u8,
    pub extra: u32,
}

/// The system flag pauses Uncrashed once set this long without a break.
pub const SYSTEM_STEADY: std::time::Duration = std::time::Duration::from_millis(500);

/// The game's system pause flag, held: in flight it flickers (set 170 ms, clear 60 ms, the
/// game running normally) and must not pause Uncrashed each time; a real pause keeps it set.
/// A freeze of the game (shaders compiled) stops the frames: that pause is the bridge's.
#[derive(Debug, Default)]
pub struct SystemPause {
    since: Option<std::time::Instant>,
}

impl SystemPause {
    /// Is the flag (`set` now) a pause?
    pub fn update(&mut self, set: bool, now: std::time::Instant) -> bool {
        if !set {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        now.saturating_duration_since(since) >= SYSTEM_STEADY
    }
}

impl PauseFlags {
    /// The game is paused by one of its other flags (all but the system one, see
    /// [`SystemPause`]).
    #[must_use]
    pub fn any_but_system(&self) -> bool {
        self.user != 0 || self.menu != 0 || self.extra != 0
    }

    /// The game is paused (one of the flags is non-zero).
    #[must_use]
    pub fn any(&self) -> bool {
        self.user != 0 || self.menu != 0 || self.sys != 0 || self.extra != 0
    }

    /// Reads the flags.
    ///
    /// # Safety
    /// `image` is the game image loaded in this process.
    #[must_use]
    pub unsafe fn read(image: &TitleImage) -> Self {
        // SAFETY: globals of the image (test `addresses_are_in_image`), read
        // byte by byte or 4-aligned.
        unsafe {
            Self {
                user: (image.va(USER_PAUSE) as *const u8).read_volatile(),
                menu: (image.va(MENU_PAUSE) as *const u8).read_volatile(),
                sys: (image.va(SYS_PAUSE) as *const u8).read_volatile(),
                extra: (image.va(EXTRA_PAUSE) as *const u32).read_unaligned(),
            }
        }
    }
}

/// The foreground window belongs to this process (the game's).
#[cfg(windows)]
#[must_use]
pub fn window_focused() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    // SAFETY: calls with no pointer to keep; `pid` is a local `u32`.
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        pid == GetCurrentProcessId()
    }
}

/// The game's window: the foreground one if it is the game's, else the one the menu reads.
#[cfg(windows)]
#[must_use]
pub fn game_window() -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    if window_focused() {
        // SAFETY: no pointer kept.
        let w = unsafe { GetForegroundWindow() } as isize;
        if w != 0 {
            return Some(w);
        }
    }
    crate::game::wndproc::window()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The game's system flag as seen in game (2026-12-08): set about 170 ms, clear about
    /// 60 ms, for half a minute, the game running at 30 frames a second. Uncrashed is not
    /// paused by it (it ran a quarter of the time).
    #[test]
    fn flickering_system_flag_does_not_pause() {
        let t0 = Instant::now();
        let mut held = SystemPause::default();
        let mut paused = false;
        for cycle in 0..130u64 {
            for ms in (0..230u64).step_by(16) {
                let now = t0 + Duration::from_millis(cycle * 230 + ms);
                paused |= held.update(ms < 170, now);
            }
        }
        assert!(!paused);
    }

    /// A real pause (GTA's pause menu, a load) keeps the flag set: it pauses Uncrashed after
    /// [`SYSTEM_STEADY`], and the flag cleared resumes it at once.
    #[test]
    fn steady_system_flag_pauses() {
        let t0 = Instant::now();
        let mut held = SystemPause::default();
        assert!(!held.update(true, t0));
        assert!(!held.update(true, t0 + SYSTEM_STEADY / 2));
        assert!(held.update(true, t0 + SYSTEM_STEADY));
        assert!(held.update(true, t0 + SYSTEM_STEADY * 4));
        assert!(!held.update(false, t0 + SYSTEM_STEADY * 4));
        assert!(!held.update(true, t0 + SYSTEM_STEADY * 5));
    }

    #[test]
    fn any_flag_pauses() {
        assert!(!PauseFlags::default().any());
        assert!(
            PauseFlags {
                menu: 1,
                ..PauseFlags::default()
            }
            .any()
        );
        assert!(
            PauseFlags {
                extra: 2,
                ..PauseFlags::default()
            }
            .any()
        );
    }
}
