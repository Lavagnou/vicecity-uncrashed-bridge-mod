// SPDX-License-Identifier: GPL-3.0-or-later
//! Cutting the radio off from the game during flight. Generic HID gamepad:
//! Darner re-reads `DARNER_GENERIC_PADS` on every gamepad poll, `0` makes it
//! ignore them (notes § 7), the previous value is restored on leaving the
//! flight. Xbox gamepad (XInput, a radio seen as an Xbox gamepad): the
//! detour of `xinput.rs` under Darner, those of `sdl_pads.rs` under larp
//! (which reads through SDL).

use std::ffi::OsString;
use std::sync::Mutex;

use crate::game::addresses::DARNER_GENERIC_PADS;

/// `Some(previous value)` while the radio is cut off.
static SAVED: Mutex<Option<Option<OsString>>> = Mutex::new(None);

fn set_var(value: Option<&std::ffi::OsStr>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Environment::SetEnvironmentVariableW;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let name = wide(std::ffi::OsStr::new(DARNER_GENERIC_PADS));
    let value = value.map(wide);
    // SAFETY: zero-terminated strings, alive during the call; the Windows
    // environment is protected by its own lock (Darner reads it from other
    // threads).
    unsafe {
        SetEnvironmentVariableW(
            name.as_ptr(),
            value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        );
    }
}

/// Cuts off (`true`) or gives back (`false`) the generic gamepads to the
/// game. No effect if the requested state is already the current one.
pub fn set(blocked: bool) {
    crate::game::keepalive::set_active(blocked);
    crate::game::xinput::set_blocked(blocked);
    crate::game::sdl_pads::set_blocked(blocked);
    let mut saved = SAVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match (blocked, saved.is_some()) {
        (true, false) => {
            *saved = Some(std::env::var_os(DARNER_GENERIC_PADS));
            set_var(Some(std::ffi::OsStr::new("0")));
        }
        (false, true) => {
            if let Some(before) = saved.take() {
                set_var(before.as_deref());
            }
        }
        _ => {}
    }
}

/// The radio is cut off from the game.
#[must_use]
pub fn is_blocked() -> bool {
    SAVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some()
}

/// Serializes the tests that touch this variable.
#[cfg(test)]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_then_restores() {
        let _t = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_var(Some(std::ffi::OsStr::new("1")));
        set(true);
        set(true);
        assert_eq!(std::env::var(DARNER_GENERIC_PADS).unwrap(), "0");
        assert!(is_blocked());
        assert!(crate::game::sdl_pads::is_blocked(), "larp gamepads cut off");
        set(false);
        assert_eq!(std::env::var(DARNER_GENERIC_PADS).unwrap(), "1");
        assert!(
            !crate::game::sdl_pads::is_blocked(),
            "larp gamepads given back"
        );
        // absent before: absent after
        set_var(None);
        set(true);
        set(false);
        assert!(std::env::var_os(DARNER_GENERIC_PADS).is_none());
        assert!(!is_blocked());
    }
}
