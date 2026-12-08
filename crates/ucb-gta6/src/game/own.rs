// SPDX-License-Identifier: GPL-3.0-or-later
//! The image of this DLL in memory: the detours of Windows functions
//! (gamepads, keyboard) let the mod itself through and cut off the other
//! callers (the game, Darner).

use std::sync::OnceLock;

static BOUNDS: OnceLock<(usize, usize)> = OnceLock::new();

/// Start and end of this DLL's image (`(0, 0)` if Windows does not give it).
#[must_use]
pub fn bounds() -> (usize, usize) {
    *BOUNDS.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            GetModuleHandleExW,
        };
        use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut own = std::ptr::null_mut();
        // SAFETY: address of a function of this DLL; handle not owned (no
        // reference count taken); output structure is ours.
        unsafe {
            let mut info: MODULEINFO = std::mem::zeroed();
            if GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                (bounds as *const ()).cast(),
                &mut own,
            ) != 0
                && GetModuleInformation(
                    GetCurrentProcess(),
                    own,
                    &mut info,
                    size_of::<MODULEINFO>() as u32,
                ) != 0
            {
                let start = info.lpBaseOfDll as usize;
                (start, start + info.SizeOfImage as usize)
            } else {
                (0, 0)
            }
        }
    })
}

/// `ret` (return address) is within the code of `start..end`.
#[must_use]
pub fn is_own(ret: usize, start: usize, end: usize) -> bool {
    (start..end).contains(&ret)
}

/// `ret` is within this DLL's code.
#[must_use]
pub fn called_from_mod(ret: usize) -> bool {
    let (start, end) = bounds();
    is_own(ret, start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_range() {
        assert!(is_own(0x1500, 0x1000, 0x2000));
        assert!(!is_own(0x2000, 0x1000, 0x2000));
        assert!(!is_own(0x10, 0x1000, 0x2000));
    }

    #[test]
    fn this_code_is_ours() {
        assert!(called_from_mod(own_range as *const () as usize));
        assert!(!called_from_mod(0x10));
    }
}
