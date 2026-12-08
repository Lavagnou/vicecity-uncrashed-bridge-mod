// SPDX-License-Identifier: GPL-3.0-or-later
//! Cutting the keyboard and mouse off from the game while the F11 menu is
//! open, and during flight (except Escape): the character no longer moves.
//!
//! Darner reads the keyboard and mouse buttons through `GetAsyncKeyState`,
//! mouse movement through `WM_INPUT` and the wheel through `WM_MOUSEWHEEL`
//! in its window procedure (clone `ea0c360`, `gameinput.rs`, `mnk.rs`,
//! `lifecycle.rs`). The mod cuts:
//! - `GetAsyncKeyState`: a detour returns "nothing pressed" to callers
//!   outside the mod, while the menu is open;
//! - the window messages: the mod's procedure (`wndproc.rs`), placed in
//!   front of Darner's, keeps them for the menu.
//!
//! Escape, which closes the menu, stays hidden from the game until it is
//! released (otherwise the game would open its pause menu).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::hook::{HookError, HookSpec, install_all};

const VK_ESCAPE: i32 = 0x1B;

static OPEN: AtomicBool = AtomicBool::new(false);
/// In flight: the game only sees Escape.
static FLYING: AtomicBool = AtomicBool::new(false);
static ESCAPE_HIDDEN: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

type GetAsyncKeyState = unsafe extern "system" fn(i32) -> i16;

/// Menu open (`true`): the game no longer receives keyboard or mouse.
pub fn set(open: bool) {
    if !open && OPEN.load(Ordering::Acquire) {
        ESCAPE_HIDDEN.store(true, Ordering::Release);
    }
    OPEN.store(open, Ordering::Release);
}

/// In flight (`true`): the game no longer sees keys or mouse buttons,
/// except Escape (its pause menu) and F1 to F12 (launcher panels), so that
/// the character does not move.
pub fn set_flying(flying: bool) {
    FLYING.store(flying, Ordering::Release);
}

/// In flight (see [`set_flying`]).
#[must_use]
pub fn is_flying() -> bool {
    FLYING.load(Ordering::Acquire)
}

#[must_use]
pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// What a caller outside the mod sees, for the key `vk` whose real state is
/// `real`.
fn seen(vk: i32, real: i16) -> i16 {
    if OPEN.load(Ordering::Acquire) {
        return 0;
    }
    // Escape (the game's pause menu) and F1 to F12 (launcher panels) stay visible
    if FLYING.load(Ordering::Acquire) && vk != VK_ESCAPE && !(0x70..=0x7B).contains(&vk) {
        return 0;
    }
    if vk == VK_ESCAPE && ESCAPE_HIDDEN.load(Ordering::Acquire) {
        if real >= 0 {
            // released: the next read is the real one
            ESCAPE_HIDDEN.store(false, Ordering::Release);
        }
        return 0;
    }
    real
}

extern "system" fn filtered(vk: i32, ret: usize) -> i16 {
    // SAFETY: trampoline set by `install` before the detour is reachable;
    // same signature as `GetAsyncKeyState`.
    let original: GetAsyncKeyState =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    // SAFETY: the caller's argument, passed as is.
    let real = unsafe { original(vk) };
    if crate::game::own::called_from_mod(ret) {
        real
    } else {
        seen(vk, real)
    }
}

/// The detour: passes the caller's return address as the 2nd argument, then
/// continues into `filtered` (which hands control straight back to the
/// caller).
#[unsafe(naked)]
extern "system" fn detour() {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {f}", f = sym filtered)
}

/// Installs the detour of `user32!GetAsyncKeyState`.
pub fn install() -> Result<(), HookError> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let name: Vec<u16> = "user32.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: zero-terminated string; handle not owned.
    let target = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return Err(HookError::Unsupported {
                name: "user32!GetAsyncKeyState",
                why: "user32.dll missing".to_owned(),
            });
        }
        GetProcAddress(module, c"GetAsyncKeyState".as_ptr().cast()).ok_or_else(|| {
            HookError::Unsupported {
                name: "user32!GetAsyncKeyState",
                why: "function not found".to_owned(),
            }
        })? as usize
    };
    let _ = crate::game::own::bounds();
    install_all(
        |va| va as usize,
        &[HookSpec {
            name: "user32!GetAsyncKeyState",
            preferred_va: target as u64,
            prologue: &[],
            detour: detour as *const () as usize,
            original: &ORIGINAL,
        }],
    )
}

/// Serializes the tests that touch the global state.
#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: i16 = i16::MIN;

    #[test]
    fn open_hides_everything() {
        let _t = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set(true);
        assert_eq!(seen(0x57, DOWN), 0);
        assert_eq!(seen(0x01, DOWN | 1), 0);
        set(false);
        // closed: everything passes (Escape released first)
        assert_eq!(seen(VK_ESCAPE, 0), 0);
        assert_eq!(seen(0x57, DOWN), DOWN);
    }

    /// In flight the character does not move: no keys or mouse buttons for
    /// the game, except Escape (the game's pause menu stays available) and
    /// the F keys (launcher panels).
    #[test]
    fn flight_hides_all_but_escape() {
        let _t = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_flying(true);
        assert_eq!(seen(0x57, DOWN), 0, "Z/W");
        assert_eq!(seen(0x20, DOWN), 0, "space");
        assert_eq!(seen(0x01, DOWN | 1), 0, "left button");
        assert_eq!(seen(VK_ESCAPE, DOWN), DOWN);
        assert_eq!(seen(0x79, DOWN), DOWN, "F10: larp menu");
        set_flying(false);
        assert_eq!(seen(0x57, DOWN), DOWN);
    }

    #[test]
    fn escape_hidden_until_released() {
        let _t = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set(true);
        set(false);
        // still held after closing: hidden
        assert_eq!(seen(VK_ESCAPE, DOWN), 0);
        assert_eq!(seen(VK_ESCAPE, DOWN), 0);
        // released, then pressed again: the game sees it
        assert_eq!(seen(VK_ESCAPE, 0), 0);
        assert_eq!(seen(VK_ESCAPE, DOWN), DOWN);
    }
}
