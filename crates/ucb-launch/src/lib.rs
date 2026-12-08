// SPDX-License-Identifier: GPL-3.0-or-later
//! Client side of the bridge (bench, then the GTA mod): find Uncrashed, launch it **through Steam**,
//! load the bridge DLL into it and create the shared memory.

pub mod adapter;
pub mod config_guard;
pub mod pak;
pub mod paths;
pub mod process;
pub mod shm;
pub mod steam;
pub mod vdf;
