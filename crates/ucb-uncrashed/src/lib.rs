// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge, loaded into the Uncrashed process; overview in `docs/architecture.md`.

pub mod boot;
pub mod builds;
#[cfg(windows)]
#[cfg(feature = "dev-probes")]
pub mod capture_probe;
pub mod city;
pub mod console;
pub mod dev;
pub mod drone;
#[cfg(feature = "dev-probes")]
pub mod explore;
#[cfg(feature = "dev-probes")]
pub mod explore_collisions;
pub mod flight_settings;
pub mod focus;
pub mod icons;
pub mod lens;
#[cfg(feature = "dev-probes")]
pub mod lens_test;
pub mod log;
pub mod map_limit;
pub mod osd;
#[cfg(windows)]
pub mod osd_image;
pub mod presets;
#[cfg(feature = "dev-probes")]
pub mod range_probe;
pub mod rates;
pub mod required;
pub mod respawn;
pub mod retry;
pub mod save_guard;
pub mod session;
#[cfg(windows)]
#[cfg(feature = "dev-probes")]
pub mod signal_test;
pub mod tick;
pub mod tune;
pub mod ue;
pub mod world;

/// Clock shared by the bridge and the client (ms since Windows started).
pub fn now_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}
