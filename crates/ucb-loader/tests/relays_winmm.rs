// SPDX-License-Identifier: GPL-3.0-or-later
//! The built DLL does relay `winmm`: loaded by its path, its
//! functions lead to those of Windows.
#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

/// `target\<profile>\ucb_loader.dll`, next to the test's `deps` folder:
/// `cargo test` does not build the DLL itself, so the test has it
/// built (same profile).
fn built_loader() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile_dir = exe.parent().unwrap().parent().unwrap();
    let mut build = std::process::Command::new(env!("CARGO"));
    build.args(["build", "-p", "ucb-loader"]);
    if profile_dir.file_name().is_some_and(|n| n == "release") {
        build.arg("--release");
    }
    assert!(
        build.status().expect("cargo started").success(),
        "building the loader"
    );
    profile_dir.join("ucb_loader.dll")
}

#[test]
fn every_winmm_function_reaches_windows() {
    let path = built_loader();
    assert!(path.is_file(), "{} missing", path.display());
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: zero-terminated path; the DLL stays loaded.
    let loader = unsafe { LoadLibraryW(wide.as_ptr()) };
    assert!(!loader.is_null(), "loader not loaded");

    // SAFETY: zero-terminated names; modules loaded.
    unsafe {
        let ours =
            GetProcAddress(loader, c"timeGetTime".as_ptr().cast()).expect("timeGetTime relayed");
        let ours: extern "system" fn() -> u32 = std::mem::transmute(ours);
        let system: Vec<u16> = "winmm.dll".encode_utf16().chain(Some(0)).collect();
        // the relay loaded the Windows one
        let windows = GetModuleHandleW(system.as_ptr());
        assert!(!windows.is_null());
        let reference = GetProcAddress(windows, c"timeGetTime".as_ptr().cast()).unwrap();
        let reference: extern "system" fn() -> u32 = std::mem::transmute(reference);
        let (a, b) = (ours(), reference());
        assert!(b.wrapping_sub(a) < 1000, "{a} then {b} ms");

        for name in [
            c"PlaySoundW",
            c"timeBeginPeriod",
            c"timeEndPeriod",
            c"waveOutOpen",
            c"joyGetPosEx",
        ] {
            assert!(
                GetProcAddress(loader, name.as_ptr().cast()).is_some(),
                "{name:?} missing"
            );
        }
    }
}
