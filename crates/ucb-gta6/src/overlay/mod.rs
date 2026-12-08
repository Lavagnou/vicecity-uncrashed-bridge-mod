// SPDX-License-Identifier: GPL-3.0-or-later
//! The display on top of the game image: the Uncrashed lens distortion and
//! the OSD, drawn as each frame goes to the screen (DXGI's
//! `IDXGISwapChain::Present`), hence **after** DLSS frame generation: real
//! and generated frames get exactly the same treatment (choice and reasons:
//! `docs/re-notes.md` § 9).

pub mod frame;
pub mod osd_image;
pub mod present;
pub mod renderer;
pub mod shaders;
