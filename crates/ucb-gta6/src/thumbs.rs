// SPDX-License-Identifier: GPL-3.0-or-later
//! Drone thumbnails (Uncrashed JPEGs, read in place), decoded and shrunk for
//! the menu.

use std::path::Path;

/// Shrinks an RGBA image (`w` × `h`) to at most `max_w` pixels wide, by block
/// averaging; `None` if the buffer is too short.
#[must_use]
pub fn shrink(px: &[u8], w: usize, h: usize, max_w: usize) -> Option<egui::ColorImage> {
    if w == 0 || h == 0 || px.len() < w * h * 4 {
        return None;
    }
    let step = w.div_ceil(max_w.max(1)).max(1);
    let (nw, nh) = (w / step, h / step);
    if nw == 0 || nh == 0 {
        return None;
    }
    let mut pixels = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0u32; 3];
            for dy in 0..step {
                for dx in 0..step {
                    let i = ((y * step + dy) * w + x * step + dx) * 4;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u32::from(px[i + c]);
                    }
                }
            }
            let n = (step * step) as u32;
            pixels.push(egui::Color32::from_rgb(
                (sum[0] / n) as u8,
                (sum[1] / n) as u8,
                (sum[2] / n) as u8,
            ));
        }
    }
    Some(egui::ColorImage::new([nw, nh], pixels))
}

/// Decodes a JPEG and shrinks it to `max_w` pixels wide.
#[must_use]
pub fn load(path: &Path, max_w: usize) -> Option<egui::ColorImage> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let bytes = std::fs::read(path).ok()?;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes.as_slice()), options);
    let px = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    shrink(&px, w, h, max_w)
}

/// Linear 8-bit value to sRGB.
fn srgb(c: u8) -> u8 {
    let l = f32::from(c) / 255.0;
    let s = if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// An official drone's icon, as the bridge exported it (PNG of linear values, alpha 0):
/// sRGB, opaque, at most `max_w` wide.
#[must_use]
pub fn decode_icon(png: &[u8], max_w: usize) -> Option<egui::ColorImage> {
    let mut d = zune_png::PngDecoder::new(zune_core::bytestream::ZCursor::new(png));
    d.decode_headers().ok()?;
    let (w, h) = d.dimensions()?;
    let channels = d.colorspace()?.num_components();
    let zune_core::result::DecodingResult::U8(raw) = d.decode().ok()? else {
        return None;
    };
    let lut: Vec<u8> = (0..=255).map(srgb).collect();
    let mut px = Vec::with_capacity(w * h * 4);
    for p in raw.chunks_exact(channels).take(w * h) {
        // grey (and grey + alpha): the first channel for all three colours
        let g = |i: usize| lut[usize::from(p[if channels < 3 { 0 } else { i }])];
        px.extend_from_slice(&[g(0), g(1), g(2), 255]);
    }
    shrink(&px, w, h, max_w)
}

/// [`decode_icon`] of a file of the mod's icon cache.
#[must_use]
pub fn load_icon(path: &Path, max_w: usize) -> Option<egui::ColorImage> {
    decode_icon(&std::fs::read(path).ok()?, max_w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_average_reduction() {
        // 4 × 2 RGBA: two 2 × 2 squares, black and white
        let mut px = Vec::new();
        for _ in 0..2 {
            px.extend(
                [
                    [0, 0, 0, 255],
                    [0, 0, 0, 255],
                    [255, 255, 255, 255],
                    [255, 255, 255, 255],
                ]
                .concat(),
            );
        }
        let img = shrink(&px, 4, 2, 2).unwrap();
        assert_eq!(img.size, [2, 1]);
        assert_eq!(img.pixels[0], egui::Color32::from_rgb(0, 0, 0));
        assert_eq!(img.pixels[1], egui::Color32::from_rgb(255, 255, 255));
        // already small enough: size kept
        assert_eq!(shrink(&px, 4, 2, 8).unwrap().size, [4, 2]);
        assert!(shrink(&px[..10], 4, 2, 2).is_none(), "buffer too short");
    }

    /// Dev machine: a real Uncrashed thumbnail decodes.
    #[test]
    fn player_thumbnail() {
        let Some(sg) = crate::uncrashed_files::save_games() else {
            return;
        };
        let Some(d) = crate::uncrashed_files::list_drones(&sg.join("Drone"))
            .into_iter()
            .find(|d| d.thumbnail.is_some())
        else {
            eprintln!("no thumbnail: nothing to check");
            return;
        };
        let img = load(d.thumbnail.as_deref().unwrap(), 320).expect("thumbnail decoded");
        assert!(
            img.size[0] <= 320 && img.size[0] > 0 && img.size[1] > 0,
            "{:?}",
            img.size
        );
    }

    /// 2×1 RGBA PNG: (10, 128, 255, 0), (0, 0, 0, 0), as Uncrashed exports linear values.
    const ICON_PNG: [u8; 74] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 244, 34, 127, 138, 0, 0, 0, 17, 73, 68, 65, 84, 120, 218, 99, 224, 106, 248, 207,
        192, 192, 192, 192, 0, 0, 9, 211, 1, 138, 27, 228, 57, 62, 0, 0, 0, 0, 73, 69, 78, 68, 174,
        66, 96, 130,
    ];

    #[test]
    fn icons_made_srgb_and_opaque() {
        let img = decode_icon(&ICON_PNG, 256).unwrap();
        assert_eq!(img.size, [2, 1]);
        assert_eq!(img.pixels[0], egui::Color32::from_rgb(56, 188, 255));
        assert_eq!(img.pixels[1], egui::Color32::from_rgb(0, 0, 0));
        assert!(decode_icon(b"not a png", 256).is_none());
    }
}
