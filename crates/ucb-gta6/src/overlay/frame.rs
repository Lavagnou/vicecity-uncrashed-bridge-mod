// SPDX-License-Identifier: GPL-3.0-or-later
//! What the flight loop (≈ 25 game frames/s) leaves for presentation
//! (≈ 50 frames/s with generation): the latest frame to draw, and the egui
//! texture changes accumulated until they are sent to the GPU.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::view::LensPass;

/// What is drawn on every frame presented during flight.
pub struct OverlayFrame {
    pub lens: LensPass,
    /// The mod's screen (OSD, menu, messages), in points of a `screen`-point
    /// screen, stretched over the whole presented frame.
    pub osd: Vec<egui::ClippedPrimitive>,
    pub screen: [f32; 2],
    /// The player is flying: Uncrashed's own OSD image is drawn only then.
    pub flight: bool,
    /// The analog video look over the picture (under the OSD).
    pub analog: bool,
    /// The signal screen's static over the picture and Uncrashed's OSD (1: covered), under
    /// the mod's texts and menu.
    pub signal: Option<f32>,
}

static FRAME: Mutex<Option<Arc<OverlayFrame>>> = Mutex::new(None);
static TEXTURES: Mutex<Option<egui::TexturesDelta>> = Mutex::new(None);
/// Size of the last presented frame (`width << 32 | height`).
static SCREEN: AtomicU64 = AtomicU64::new((2560 << 32) | 1440);

/// New frame to draw (`None`: outside flight, nothing is drawn); texture
/// changes are added to those not yet sent.
pub fn publish(frame: Option<OverlayFrame>, textures: egui::TexturesDelta) {
    *FRAME.lock().unwrap_or_else(PoisonError::into_inner) = frame.map(Arc::new);
    let mut pending = TEXTURES.lock().unwrap_or_else(PoisonError::into_inner);
    match pending.as_mut() {
        Some(p) => p.append(textures),
        None => *pending = Some(textures),
    }
}

/// The frame to draw now.
#[must_use]
pub fn current() -> Option<Arc<OverlayFrame>> {
    FRAME.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The texture changes not yet sent (drained).
#[must_use]
pub fn take_textures() -> Option<egui::TexturesDelta> {
    TEXTURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

/// Gives back changes that were taken but not sent (the GPU was not ready).
pub fn give_back_textures(textures: egui::TexturesDelta) {
    let mut pending = TEXTURES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = textures;
    if let Some(newer) = pending.take() {
        all.append(newer);
    }
    *pending = Some(all);
}

pub fn set_screen_size(width: u32, height: u32) {
    SCREEN.store(
        (u64::from(width) << 32) | u64::from(height),
        Ordering::Relaxed,
    );
}

/// Size of the last presented frame (2560 × 1440 before the first).
#[must_use]
pub fn screen_size() -> [u32; 2] {
    let v = SCREEN.load(Ordering::Relaxed);
    [(v >> 32) as u32, v as u32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_changes_accumulate_until_taken() {
        let delta = |id: u64| {
            let mut d = egui::TexturesDelta::default();
            d.free.insert(egui::TextureId::Managed(id));
            d
        };
        publish(None, delta(1));
        publish(None, delta(2));
        let mut taken = take_textures().unwrap();
        assert_eq!(taken.free.len(), 2);
        give_back_textures(std::mem::take(&mut taken));
        publish(None, delta(3));
        let mut all = take_textures().unwrap();
        assert_eq!(all.free.len(), 3);
        assert!(take_textures().is_none());
        all.clear();
        assert!(current().is_none());
    }

    #[test]
    fn egui_vertices_are_twenty_bytes() {
        // layout expected by shaders/osd.hlsl (position, uv, color)
        assert_eq!(size_of::<egui::epaint::Vertex>(), 20);
    }
}
