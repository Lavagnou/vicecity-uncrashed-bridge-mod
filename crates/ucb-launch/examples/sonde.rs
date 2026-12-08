// SPDX-License-Identifier: GPL-3.0-or-later
//! Injection test DLL (never shipped): on load, creates the named event
//! `Local\ucb-sonde-<pid>` and keeps it open until the process ends.
use std::ffi::c_void;
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcessId};

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == 1 {
        // SAFETY: plain Win32 calls, zero-terminated name; the handle is left open on purpose.
        let pid = unsafe { GetCurrentProcessId() };
        let name: Vec<u16> = format!(r"Local\ucb-sonde-{pid}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe { CreateEventW(std::ptr::null(), 1, 1, name.as_ptr()) };
    }
    1
}
