// SPDX-License-Identifier: GPL-3.0-or-later
//! The official drones' icons, drawn by the player's own Uncrashed into a render target and
//! exported as PNG into the mod's cache (`%APPDATA%\ucb-gta6\icons`): Uncrashed's images are
//! never shipped with the mod. Drawn with the engine's `KismetRenderingLibrary` and
//! `Canvas::K2_DrawTexture` (RE notes § 14). The PNG holds linear values with alpha 0: the GTA
//! side encodes them to sRGB.

use std::path::{Path, PathBuf};

use crate::presets::Row;
use crate::ue::call::{Call, TArrayRaw, fstring};
use crate::ue::{UObjectPtr, Ue};

/// Side of an exported icon, in pixels.
const SIZE: i32 = 512;
/// `ETextureRenderTargetFormat::RTF_RGBA8` (exported as PNG; float formats give HDR).
const RTF_RGBA8: u8 = 2;
/// `EBlendMode::BLEND_Translucent`.
const BLEND_TRANSLUCENT: u8 = 2;

/// The rows without an icon in the cache under `data`, with the file to write.
#[must_use]
pub fn missing<'a>(rows: &'a [Row], data: &Path) -> Vec<(&'a Row, PathBuf)> {
    rows.iter()
        .filter_map(|r| Some((r, ucb_launch::paths::icon_file(data, &r.preset.row)?)))
        .filter(|(_, f)| !f.is_file())
        .collect()
}

/// Draws `icon` (a `Texture2D`) and exports it to `file`. `world` gives the world context.
pub fn export(
    ue: &Ue,
    world: UObjectPtr,
    icon: UObjectPtr,
    file: &Path,
) -> Result<(), &'static str> {
    let lib = ue
        .find_class("KismetRenderingLibrary")
        .ok_or("KismetRenderingLibrary missing")?;
    let cdo = ue
        .find_path("/Script/Engine.Default__KismetRenderingLibrary")
        .ok_or("KismetRenderingLibrary missing")?;
    let canvas_class = ue.find_class("Canvas").ok_or("Canvas missing")?;
    let call = |name| Call::new(ue, lib, name).ok_or("rendering function missing");

    let mut create = call("CreateRenderTarget2D")?;
    create
        .set("WorldContextObject", world.0)
        .set("Width", SIZE)
        .set("Height", SIZE)
        .set("Format", RTF_RGBA8)
        .set("ClearColor", [0f32; 4])
        .set("bAutoGenerateMipMaps", false);
    // SAFETY: game thread (bridge tick); static function called on its default object.
    unsafe { create.invoke(cdo) };
    let rt = create
        .get::<usize>("ReturnValue")
        .filter(|&r| r != 0)
        .ok_or("render target not created")?;

    let mut begin = call("BeginDrawCanvasToRenderTarget")?;
    begin
        .set("WorldContextObject", world.0)
        .set("TextureRenderTarget", rt);
    // SAFETY: as above; `rt` was just created by Unreal.
    unsafe { begin.invoke(cdo) };
    let canvas = begin.get::<usize>("Canvas").filter(|&c| c != 0);
    let context = begin.get::<[u64; 2]>("Context").unwrap_or([0; 2]);
    if let Some(canvas) = canvas
        && let Some(mut draw) = Call::new(ue, canvas_class, "K2_DrawTexture")
    {
        draw.set("RenderTexture", icon.0)
            .set("ScreenPosition", [0f32, 0.0])
            .set("ScreenSize", [SIZE as f32, SIZE as f32])
            .set("CoordinatePosition", [0f32, 0.0])
            .set("CoordinateSize", [1f32, 1.0])
            .set("RenderColor", [1f32; 4])
            .set("BlendMode", BLEND_TRANSLUCENT)
            .set("Rotation", 0f32)
            .set("PivotPoint", [0.5f32, 0.5]);
        // SAFETY: game thread; canvas given by BeginDrawCanvasToRenderTarget.
        unsafe { draw.invoke(UObjectPtr(canvas)) };
    }
    // always closed, even when nothing was drawn
    let mut end = call("EndDrawCanvasToRenderTarget")?;
    end.set("WorldContextObject", world.0)
        .set("Context", context);
    // SAFETY: context from the matching Begin call.
    unsafe { end.invoke(cdo) };
    canvas.ok_or("no canvas")?;

    let dir = file.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|_| "cache folder not created")?;
    let name = file.file_name().ok_or("no file name")?;
    let (dir, name) = (
        fstring(&dir.to_string_lossy()),
        fstring(&name.to_string_lossy()),
    );
    let mut export = call("ExportRenderTarget")?;
    export
        .set("WorldContextObject", world.0)
        .set("TextureRenderTarget", rt)
        .set("FilePath", TArrayRaw::of(&dir))
        .set("FileName", TArrayRaw::of(&name));
    // SAFETY: game thread; the FStrings point into `dir` and `name`, alive during the call.
    unsafe { export.invoke(cdo) };
    if file.is_file() {
        Ok(())
    } else {
        Err("not written")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucb_proto::Preset;

    fn row(name: &str) -> Row {
        Row {
            fname: 0,
            preset: Preset {
                row: name.into(),
                name: name.into(),
            },
        }
    }

    #[test]
    fn only_missing_icons() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        let have = ucb_launch::paths::icon_file(data, "air65").unwrap();
        std::fs::create_dir_all(have.parent().unwrap()).unwrap();
        std::fs::write(&have, b"png").unwrap();
        let rows = [row("air65"), row("KM"), row("bad/name")];
        let todo: Vec<_> = missing(&rows, data)
            .into_iter()
            .map(|(r, p)| (r.preset.row.clone(), p))
            .collect();
        assert_eq!(
            todo,
            [(
                "KM".to_string(),
                ucb_launch::paths::icon_file(data, "KM").unwrap()
            )]
        );
    }
}
