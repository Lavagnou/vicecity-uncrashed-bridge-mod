// SPDX-License-Identifier: GPL-3.0-or-later
//! GTA VI side of the Uncrashed bridge, loaded by larp (CNF-Larp); overview in
//! `docs/architecture.md`.

pub mod adapter;
pub mod analog;
pub mod binding;
pub mod boot;
pub mod bridge;
pub mod config;
pub mod controls;
pub mod dinput;
pub mod flight;
pub mod game;
pub mod hook;
pub mod image;
pub mod lifecycle;
pub mod log;
pub mod menu;
pub mod overlay;
pub mod pad_nav;
pub mod pads;
pub mod perf;
pub mod runner;
pub mod signal;
pub mod thumbs;
pub mod uncrashed_files;
pub mod update;
pub mod view;
pub mod world;

use std::ffi::c_void;

const DLL_PROCESS_ATTACH: u32 = 1;

/// DLL entry point: on load, only starts the boot thread ([`boot::run`]);
/// nothing else runs under the loader lock.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        let _ = std::thread::Builder::new()
            .name("ucb-gta6-boot".into())
            .spawn(boot::run);
    }
    1
}
