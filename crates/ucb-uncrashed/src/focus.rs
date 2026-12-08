// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed takes the foreground (and the mouse) while it starts, although the player stays in
//! the game the mod runs in: for its first minute, the bridge gives the foreground back to the
//! game's window, named on the command line (`-ucbreturn=`). Uncrashed may do so while it holds
//! the foreground itself.

use std::time::{Duration, Instant};

/// How long after the bridge is loaded the foreground is given back.
pub const WATCH: Duration = Duration::from_secs(60);
const PERIOD: Duration = Duration::from_millis(50);

/// Watches the foreground on a thread of its own, if the command line names a window.
pub fn give_back_from(command_line: &str) {
    let Some(window) = ucb_launch::process::return_window(command_line) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("ucb-focus".into())
        .spawn(move || watch(window));
}

#[cfg(windows)]
fn watch(window: isize) {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ClipCursor, GetForegroundWindow, GetWindowThreadProcessId, IsWindow, SetForegroundWindow,
    };
    let t0 = Instant::now();
    let mut given = 0u32;
    while t0.elapsed() < WATCH {
        // SAFETY: plain Win32 calls on window handles; a stale handle is rejected by `IsWindow`.
        unsafe {
            let hwnd = window as windows_sys::Win32::Foundation::HWND;
            if IsWindow(hwnd) == 0 {
                crate::log!("focus: the game's window is gone");
                return;
            }
            let fg = GetForegroundWindow();
            let mut pid = 0u32;
            if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut pid);
            }
            if pid == GetCurrentProcessId() {
                ClipCursor(std::ptr::null());
                if SetForegroundWindow(hwnd) != 0 {
                    given += 1;
                    if given <= 3 {
                        crate::log!("focus: foreground given back to the game");
                    }
                }
            }
        }
        std::thread::sleep(PERIOD);
    }
}

#[cfg(not(windows))]
fn watch(_window: isize) {}
