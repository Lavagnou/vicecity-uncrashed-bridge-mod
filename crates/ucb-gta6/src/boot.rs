// SPDX-License-Identifier: GPL-3.0-or-later
//! Boot, on its own thread: the launcher loads the mods before mapping the
//! game image (Darner itself, larp through the `winmm.dll` loader of
//! `ucb-loader`), and nothing runs under the Windows loader lock.

use std::time::{Duration, Instant};

use crate::image::TitleImage;

/// Interval between two searches for the game image.
const POLL: Duration = Duration::from_millis(100);
/// Past this, the mod gives up (the game has not started).
const GIVE_UP: Duration = Duration::from_secs(600);

/// Body of the boot thread started by `DllMain`.
pub fn run() {
    let log = crate::log::init();
    tracing::info!(
        mod_version = env!("CARGO_PKG_VERSION"),
        log = ?log,
        "ucb-gta6 loaded"
    );
    // before the launcher creates its swap chain (about 4 s after the mods
    // load): the mod must see it being created to learn its queue
    match crate::overlay::present::install() {
        Ok(()) => tracing::info!("present hook installed: menu and messages ready"),
        Err(e) => tracing::error!("present hook not installed, no menu and no messages: {e}"),
    }
    let Some(image) = wait_for_image() else {
        tracing::warn!(
            "game image not found after {} s: mod inactive",
            GIVE_UP.as_secs()
        );
        return;
    };
    tracing::info!(
        base = format_args!("{:#x}", image.base),
        size = format_args!("{:#x}", image.size),
        "game image found"
    );
    match crate::game::install(&image) {
        Ok(()) => tracing::info!("image hook installed: F11 opens the mod menu"),
        Err(e) => tracing::error!("hook not installed, mod inactive: {e:?}"),
    }
}

/// Waits until the launcher has loaded the game image.
fn wait_for_image() -> Option<TitleImage> {
    let start = Instant::now();
    while start.elapsed() < GIVE_UP {
        if let Some(image) = TitleImage::find() {
            return Some(image);
        }
        std::thread::sleep(POLL);
    }
    None
}
