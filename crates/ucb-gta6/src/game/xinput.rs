// SPDX-License-Identifier: GPL-3.0-or-later
//! Cutting off from the game a radio seen as an **Xbox** gamepad (XInput): a
//! radio often presents itself as an "Xbox 360 Controller", which
//! `DARNER_GENERIC_PADS` does not touch (notes § 7). A detour of
//! `xinput1_4!XInputGetState`, which Darner calls for the game: during
//! flight, every caller outside the mod reads an idle gamepad (plugged in,
//! nothing pressed). The radio itself is read by Uncrashed, in its own
//! process.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::UI::Input::XboxController::XINPUT_STATE;

use crate::hook::{HookError, HookSpec, install_all};

/// Idle gamepad for callers other than the mod.
static BLOCKED: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

type GetState = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// Cuts off (`true`) or gives back (`false`) the Xbox gamepads to the game.
pub fn set_blocked(blocked: bool) {
    BLOCKED.store(blocked, Ordering::Release);
}

/// A plugged-in gamepad with nothing pressed; the packet number stays its
/// own.
pub fn neutral(state: &mut XINPUT_STATE) {
    state.Gamepad.wButtons = 0;
    state.Gamepad.bLeftTrigger = 0;
    state.Gamepad.bRightTrigger = 0;
    state.Gamepad.sThumbLX = 0;
    state.Gamepad.sThumbLY = 0;
    state.Gamepad.sThumbRX = 0;
    state.Gamepad.sThumbRY = 0;
}

extern "system" fn filtered(slot: u32, state: *mut XINPUT_STATE, ret: usize) -> u32 {
    // SAFETY: trampoline set by `install` before the detour is reachable;
    // same signature as `XInputGetState`.
    let original: GetState = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    // SAFETY: the caller's arguments, passed as is.
    let result = unsafe { original(slot, state) };
    let own = crate::game::own::called_from_mod(ret);
    if result == 0 && !state.is_null() && !own && BLOCKED.load(Ordering::Acquire) {
        // SAFETY: checked non-null; the caller supplied an `XINPUT_STATE` that
        // the original has just filled.
        let s = unsafe { &mut *state };
        neutral(s);
        // the keep-alive nudge (keepalive.rs)
        s.Gamepad.sThumbRX = crate::game::keepalive::right_x();
    }
    result
}

/// The detour: passes the caller's return address as the 3rd argument, then
/// continues into `filtered` (which hands control straight back to the
/// caller).
#[unsafe(naked)]
extern "system" fn detour() {
    core::arch::naked_asm!("mov r8, [rsp]", "jmp {f}", f = sym filtered)
}

/// Installs the detour, if `xinput1_4.dll` is loaded (Darner links it).
pub fn install() -> Result<bool, HookError> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let name: Vec<u16> = "xinput1_4.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: zero-terminated string; handle not owned.
    let target = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return Ok(false);
        }
        let Some(f) = GetProcAddress(module, c"XInputGetState".as_ptr().cast()) else {
            return Ok(false);
        };
        f as usize
    };
    let _ = crate::game::own::bounds();
    install_all(
        |va| va as usize,
        &[HookSpec {
            name: "xinput1_4!XInputGetState",
            preferred_va: target as u64,
            prologue: &[],
            detour: detour as *const () as usize,
            original: &ORIGINAL,
        }],
    )
    .map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_keeps_the_packet() {
        // SAFETY: plain data structure with no invariant.
        let mut s: XINPUT_STATE = unsafe { std::mem::zeroed() };
        s.dwPacketNumber = 77;
        s.Gamepad.wButtons = 0x1000;
        s.Gamepad.sThumbLX = -32768;
        s.Gamepad.bRightTrigger = 255;
        neutral(&mut s);
        assert_eq!(s.dwPacketNumber, 77);
        assert_eq!(s.Gamepad.wButtons, 0);
        assert_eq!(s.Gamepad.sThumbLX, 0);
        assert_eq!(s.Gamepad.bRightTrigger, 0);
    }
}
