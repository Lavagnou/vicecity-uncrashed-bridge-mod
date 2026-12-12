// SPDX-License-Identifier: GPL-3.0-or-later
//! What the mod knows about the game (build 1.0.2.1): addresses and
//! structures, established in `docs/re-notes.md`, and the per-frame hook.

pub mod addresses;
pub mod bounds;
#[cfg(feature = "dev-probes")]
pub mod bounds_probe;
pub mod camera;
pub mod collision;
pub mod dev;
#[cfg(feature = "dev-probes")]
pub mod focus_probe;
pub mod frame;
pub mod game_move;
pub mod hud;
pub mod input_block;
pub mod input_gate;
pub mod keepalive;
pub mod level;
pub mod own;
pub mod pause;
#[cfg(feature = "dev-probes")]
pub mod ped_probe;
pub mod player;
#[cfg(feature = "dev-probes")]
pub mod read_trace;
pub mod saves;
pub mod sdl_pads;
#[cfg(feature = "dev-probes")]
pub mod settings_diff;
pub mod state;
pub mod stay;
pub mod stream_focus;
pub mod wndproc;
pub mod xinput;

use crate::hook::{HookError, HookSpec, install_all};
use crate::image::TitleImage;

/// Prepares the mod state and installs the per-frame hook (all or nothing).
pub fn install(image: &TitleImage) -> Result<(), HookError> {
    *state::MOD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state::ModState::new(*image));
    let specs = [HookSpec {
        name: "camera frame publication",
        preferred_va: addresses::CAM_FRAME_PUBLISH,
        prologue: addresses::CAM_FRAME_PUBLISH_PROLOGUE,
        detour: frame::detour as *const () as usize,
        original: &frame::ORIGINAL,
    }];
    let result = install_all(|va| image.va(va), &specs);
    if result.is_err() {
        *state::MOD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        return result;
    }
    match xinput::install() {
        Ok(true) => tracing::info!("Xbox gamepads: cut off from the game during flight"),
        Ok(false) => tracing::warn!(
            "xinput1_4.dll missing: a radio seen as an Xbox gamepad is not cut off from the game"
        ),
        Err(e) => tracing::error!("Xbox gamepads not cut off from the game: {e}"),
    }
    // larp: its SDL is loaded a few seconds later
    #[cfg(windows)]
    sdl_pads::watch();
    Ok(())
}
