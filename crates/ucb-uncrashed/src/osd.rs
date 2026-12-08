// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's OSD, read from the live widgets (`W_MainOSD` of the flight UI) through reflection
//! about 20 times a second and published to the client, which draws it again: the texts as
//! Uncrashed shows them, the gauges from their parameters (never with Uncrashed's materials).
//! Only meaningful while Uncrashed draws off screen (`-RenderOffScreen`): a minimised window
//! is neither laid out nor updated.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ucb_proto::{OSD_BLINK, OsdItem, OsdKind, OsdTable};

use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};

/// Time between two reads.
pub const PERIOD_MS: u64 = 50;
/// Between two reads while Uncrashed's own image carries the OSD: only the data is used then.
pub const IMAGE_PERIOD_MS: u64 = 250;
/// `sizeof(FProperty)` in Unreal 4.27: what a struct or array property points to follows it.
const PROP_SIZE: usize = 0x78;
/// `ESlateVisibility`: collapsed, hidden.
const COLLAPSED: u8 = 1;
const HIDDEN: u8 = 2;

/// The gauges the mod knows how to draw, by the material Uncrashed draws them with.
const GAUGES: [(&str, OsdKind); 13] = [
    ("M_UI_Battery", OsdKind::Battery),
    ("M_PropDamage", OsdKind::PropsDamage),
    ("M_sticks", OsdKind::Sticks),
    ("M_Horizon", OsdKind::Horizon),
    ("M_UI_Compass", OsdKind::Compass),
    ("M_UI_RotatingArrow", OsdKind::Arrow),
    ("M_SignalIndicator", OsdKind::Signal),
    ("M_MotorIndicator", OsdKind::Motors),
    ("MI_Crosshair", OsdKind::Crosshair),
    ("MI_IconHome", OsdKind::Home),
    ("M_UI_Camtilt", OsdKind::CamTilt),
    ("MI_HorizonSidebars", OsdKind::Sidebars),
    ("MI_DownIcon", OsdKind::DownIcon),
];

/// The gauge drawn with the material at `path` (`/Game/.../M_X.M_X`).
#[must_use]
pub fn kind_of_material(path: &str) -> Option<OsdKind> {
    let name = path.rsplit('.').next()?;
    GAUGES
        .iter()
        .find(|(m, _)| m.eq_ignore_ascii_case(name))
        .map(|(_, k)| *k)
}

/// A gauge's values from its material's parameters (names without case).
#[must_use]
pub fn values_of(
    kind: OsdKind,
    scalars: &[(String, f32)],
    vectors: &[(String, [f32; 4])],
) -> [f32; 4] {
    let s = |name: &str| {
        scalars
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or(0.0, |(_, v)| *v)
    };
    let v = |name: &str| {
        vectors
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or([0.0; 4], |(_, v)| *v)
    };
    match kind {
        OsdKind::Battery => [s("Voltage"), 0.0, 0.0, 0.0],
        OsdKind::PropsDamage => v("PropsDamage"),
        OsdKind::Sticks => [s("XAxis"), s("YAxis"), 0.0, 0.0],
        OsdKind::Horizon => [s("Roll"), s("Pitch"), s("MaxPitch"), 0.0],
        OsdKind::Compass => [s("Heading"), 0.0, 0.0, 0.0],
        OsdKind::Arrow => [s("Angle"), 0.0, 0.0, 0.0],
        OsdKind::Signal => [s("SignalStrength"), 0.0, 0.0, 0.0],
        OsdKind::Motors => v("MotorsInputs"),
        _ => [0.0; 4],
    }
}

/// A rectangle in viewport pixels as fractions of the viewport.
#[must_use]
pub fn fraction(px: [f32; 4], viewport: [f32; 2]) -> [f32; 4] {
    if viewport[0] <= 0.0 || viewport[1] <= 0.0 {
        return [0.0; 4];
    }
    [
        px[0] / viewport[0],
        px[1] / viewport[1],
        px[2] / viewport[0],
        px[3] / viewport[1],
    ]
}

/// A Slate font size (points at 96 dots per inch) at UI scale `scale`, as a fraction of the
/// viewport height.
#[must_use]
pub fn font_fraction(points: i32, scale: f32, viewport_h: f32) -> f32 {
    if viewport_h <= 0.0 {
        return 0.0;
    }
    points as f32 * 96.0 / 72.0 * scale / viewport_h
}

/// A font face's file in the game's paks and its name, from its `SourceFilename`
/// (`../../../Engine/Content/.../RobotoBold.ufont`).
#[must_use]
pub fn face_file(source: &str) -> Option<(String, String)> {
    let path = source.strip_prefix("../../../")?;
    let stem = path.rsplit('/').next()?.strip_suffix(".ufont")?;
    let plain = !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    plain.then(|| (path.to_string(), stem.to_string()))
}

/// `<install>\Uncrashed\Content\Paks`, from the game's executable
/// (`<install>\Uncrashed\Binaries\Win64\...exe`).
#[must_use]
pub fn paks_dir(exe: &Path) -> Option<PathBuf> {
    Some(
        exe.parent()?
            .parent()?
            .parent()?
            .join("Content")
            .join("Paks"),
    )
}

#[derive(Default)]
pub struct OsdReader {
    next_ms: u64,
    /// Between two reads (0: [`PERIOD_MS`]).
    period_ms: u64,
    /// Searches of the OSD widget (rebuilt with each flight level), spaced out while it is
    /// missing (the player may have turned it off).
    find: crate::retry::Backoff,
    main: Option<UObjectPtr>,
    /// (font object, typeface name) → face name.
    faces: HashMap<(usize, String), Option<String>>,
    /// Faces already looked for in the mod's cache.
    exported: HashSet<String>,
    pub last: Option<OsdTable>,
}

impl OsdReader {
    fn due(&mut self, now_ms: u64) -> bool {
        if now_ms < self.next_ms {
            return false;
        }
        self.next_ms = now_ms
            + if self.period_ms == 0 {
                PERIOD_MS
            } else {
                self.period_ms
            };
        true
    }

    /// The time between two reads from now on.
    pub fn set_period_ms(&mut self, ms: u64) {
        self.period_ms = ms;
    }

    /// The OSD, read again when due; `ctx` is the drone (a live object of the flight level).
    pub fn tick(&mut self, ue: &Ue, now_ms: u64, ctx: UObjectPtr) -> Option<OsdTable> {
        if !self.due(now_ms) {
            return None;
        }
        if self.main.is_none_or(|m| !ue.is_live(m)) {
            self.main = None;
            if self.find.due(now_ms) {
                self.main = find_main(ue);
                if self.main.is_some() {
                    self.find.reset();
                }
            }
        }
        let main = self.main?;
        let table = self.read(ue, ctx, main)?;
        self.last = Some(table);
        Some(table)
    }

    fn read(&mut self, ue: &Ue, ctx: UObjectPtr, main: UObjectPtr) -> Option<OsdTable> {
        let viewport = viewport(ue, ctx)?;
        let mut w = Walk {
            ue,
            ctx,
            viewport: viewport.size,
            scale: viewport.scale,
            table: OsdTable::default(),
            blink: false,
        };
        w.table.aspect = viewport.size[0] / viewport.size[1].max(1.0);
        let mk = ue.class_of(main)?;
        if let Some(period) = ue
            .property_offset(mk, "BlinkPeriod")
            .and_then(|o| mem::read::<f32>(main.0 + o))
        {
            w.table.blink_ms = (period.clamp(0.05, 10.0) * 1000.0) as u32;
        }
        let list = ue.property_offset(mk, "WidgetList")?;
        let data = mem::ptr(main.0 + list)?;
        let num = mem::read::<i32>(main.0 + list + 8)?.clamp(0, 128) as usize;
        for i in 0..num {
            let Some(e) = mem::ptr(data + 8 * i).map(UObjectPtr) else {
                continue;
            };
            let Some(ek) = ue.class_of(e) else { continue };
            w.blink = field_bool(ue, ek, e, "Blink");
            w.leaves(self, e, 0);
        }
        Some(w.table)
    }

    /// The face name of `font` (a `UFont`) for `typeface`, its file exported to the mod's cache
    /// on first sight.
    fn face(&mut self, ue: &Ue, font: usize, typeface: &str) -> Option<String> {
        let key = (font, typeface.to_string());
        if let Some(f) = self.faces.get(&key) {
            return f.clone();
        }
        let found = face_source(ue, UObjectPtr(font), typeface).and_then(|s| face_file(&s));
        let name = found.as_ref().map(|(_, n)| n.clone());
        if let Some((path, stem)) = found
            && self.exported.insert(stem.clone())
        {
            export_face(path, stem);
        }
        self.faces.insert(key, name.clone());
        name
    }
}

/// The OSD of the flight UI (not the options' editor copy).
fn find_main(ue: &Ue) -> Option<UObjectPtr> {
    let k = ue.find_class("W_MainOSD_C")?;
    ue.all_of(k).into_iter().find(|&o| {
        let p = ue.path_name(o);
        p.contains("Transient") && p.contains("UI_DroneFPV")
    })
}

struct Viewport {
    size: [f32; 2],
    scale: f32,
}

fn viewport(ue: &Ue, ctx: UObjectPtr) -> Option<Viewport> {
    let k = ue.find_class("WidgetLayoutLibrary")?;
    let cdo = ue.find_path("/Script/UMG.Default__WidgetLayoutLibrary")?;
    let mut s = Call::new(ue, k, "GetViewportSize")?;
    s.set("WorldContextObject", ctx.0);
    // SAFETY: game thread; static function on its default object.
    unsafe { s.invoke(cdo) };
    let size = s.get::<[f32; 2]>("ReturnValue")?;
    let mut c = Call::new(ue, k, "GetViewportScale")?;
    c.set("WorldContextObject", ctx.0);
    // SAFETY: as above.
    unsafe { c.invoke(cdo) };
    let scale = c.get::<f32>("ReturnValue")?;
    (size[0] > 0.0 && size[1] > 0.0 && scale > 0.0).then_some(Viewport { size, scale })
}

struct Walk<'a> {
    ue: &'a Ue,
    ctx: UObjectPtr,
    viewport: [f32; 2],
    scale: f32,
    table: OsdTable,
    /// The current element blinks.
    blink: bool,
}

impl Walk<'_> {
    fn leaves(&mut self, r: &mut OsdReader, w: UObjectPtr, depth: usize) {
        let ue = self.ue;
        if depth > 12 {
            return;
        }
        let Some(k) = ue.class_of(w) else { return };
        let vis = ue
            .property_offset(k, "Visibility")
            .and_then(|o| mem::read::<u8>(w.0 + o))
            .unwrap_or(0);
        if vis == COLLAPSED || vis == HIDDEN {
            return;
        }
        match ue.name_of(k).unwrap_or_default().as_str() {
            "W_OSDWidget_EditorGizmo_C" => return,
            "TextBlock" => {
                if let Some(item) = self.text(r, w, k) {
                    self.table.push(item);
                }
                return;
            }
            "Image" => {
                if let Some(item) = self.image(w, k) {
                    self.table.push(item);
                }
                return;
            }
            _ => {}
        }
        if let Some(root) = ue
            .property_offset(k, "WidgetTree")
            .and_then(|o| mem::ptr(w.0 + o))
            .and_then(|tree| {
                let tk = ue.class_of(UObjectPtr(tree))?;
                mem::ptr(tree + ue.property_offset(tk, "RootWidget")?)
            })
        {
            self.leaves(r, UObjectPtr(root), depth + 1);
        }
        if let Some(off) = ue.property_offset(k, "Slots") {
            let data = mem::ptr(w.0 + off).unwrap_or(0);
            let num = mem::read::<i32>(w.0 + off + 8).unwrap_or(0).clamp(0, 128) as usize;
            for i in 0..num {
                let content = mem::ptr(data + 8 * i).and_then(|slot| {
                    ue.class_of(UObjectPtr(slot))
                        .and_then(|sk| ue.property_offset(sk, "Content"))
                        .and_then(|o| mem::ptr(slot + o))
                });
                if let Some(c) = content {
                    self.leaves(r, UObjectPtr(c), depth + 1);
                }
            }
        }
    }

    fn rect(&self, w: UObjectPtr, k: UObjectPtr) -> Option<[f32; 4]> {
        rect_px(self.ue, self.ctx, w, k).map(|px| fraction(px, self.viewport))
    }

    fn text(&mut self, r: &mut OsdReader, w: UObjectPtr, k: UObjectPtr) -> Option<OsdItem> {
        let ue = self.ue;
        let s = text_of(ue, w, k)?;
        if s.trim().is_empty() {
            return None;
        }
        let rect = self.rect(w, k)?;
        let mut item = OsdItem::new(OsdKind::Text, rect);
        item.set_text(&s);
        item.color = slate_color(ue, k, w, "ColorAndOpacity").unwrap_or([1.0; 4]);
        item.justify = ue
            .property_offset(k, "Justification")
            .and_then(|o| mem::read::<u8>(w.0 + o))
            .unwrap_or(0)
            .min(2);
        if self.blink {
            item.flags |= OSD_BLINK;
        }
        // Font: FSlateFontInfo
        let font = ue.property(k, "Font")?;
        let fs = mem::ptr(font + PROP_SIZE).map(UObjectPtr)?;
        let at = w.0 + prop_offset(ue, font);
        let size = ue
            .property_offset(fs, "Size")
            .and_then(|o| mem::read::<i32>(at + o))
            .unwrap_or(24);
        item.size = font_fraction(size, self.scale, self.viewport[1]);
        if let Some(outline) = ue.property(fs, "OutlineSettings")
            && let Some(os) = mem::ptr(outline + PROP_SIZE).map(UObjectPtr)
            && let Some(o) = ue.property_offset(os, "OutlineSize")
            && let Some(px) = mem::read::<i32>(at + prop_offset(ue, outline) + o)
        {
            item.outline = font_fraction(px.max(0), self.scale, self.viewport[1]) * 0.75;
        }
        let object = ue
            .property_offset(fs, "FontObject")
            .and_then(|o| mem::ptr(at + o));
        let typeface = ue
            .property_offset(fs, "TypefaceFontName")
            .and_then(|o| ue.fname_at(at + o))
            .unwrap_or_default();
        if let Some(font) = object
            && let Some(face) = r.face(ue, font, &typeface)
            && let Some(i) = self.table.face(&face)
        {
            item.face = i;
        }
        Some(item)
    }

    fn image(&self, w: UObjectPtr, k: UObjectPtr) -> Option<OsdItem> {
        let ue = self.ue;
        let brush = ue.property(k, "Brush")?;
        let bs = mem::ptr(brush + PROP_SIZE).map(UObjectPtr)?;
        let at = w.0 + prop_offset(ue, brush);
        let resource = ue
            .property_offset(bs, "ResourceObject")
            .and_then(|o| mem::ptr(at + o))
            .map(UObjectPtr)?;
        let rk = ue.class_of(resource)?;
        let parent = ue
            .property_offset(rk, "Parent")
            .and_then(|o| mem::ptr(resource.0 + o))
            .map(UObjectPtr)?;
        let kind = kind_of_material(&ue.path_name(parent))?;
        let rect = self.rect(w, k)?;
        let mut item = OsdItem::new(kind, rect);
        let scalars = parameters(ue, rk, resource, "ScalarParameterValues", |a| {
            mem::read::<f32>(a)
        });
        let vectors = parameters(ue, rk, resource, "VectorParameterValues", |a| {
            mem::read::<[f32; 4]>(a)
        });
        item.values = values_of(kind, &scalars, &vectors);
        let tint = ue
            .property(bs, "TintColor")
            .and_then(|p| {
                let sc = mem::ptr(p + PROP_SIZE).map(UObjectPtr)?;
                let o = ue.property_offset(sc, "SpecifiedColor")?;
                mem::read::<[f32; 4]>(at + prop_offset(ue, p) + o)
            })
            .unwrap_or([1.0; 4]);
        let color = ue
            .property_offset(k, "ColorAndOpacity")
            .and_then(|o| mem::read::<[f32; 4]>(w.0 + o))
            .unwrap_or([1.0; 4]);
        item.color = std::array::from_fn(|i| tint[i] * color[i]);
        if self.blink {
            item.flags |= OSD_BLINK;
        }
        Some(item)
    }
}

fn prop_offset(ue: &Ue, p: usize) -> usize {
    mem::read::<u32>(p + ue.layout().prop_offset).unwrap_or(0) as usize
}

fn field_bool(ue: &Ue, k: UObjectPtr, o: UObjectPtr, name: &str) -> bool {
    let Some(p) = ue.property(k, name) else {
        return false;
    };
    let byte = mem::read::<u8>(p + PROP_SIZE + 1).unwrap_or(0) as usize;
    let mask = mem::read::<u8>(p + PROP_SIZE + 3).unwrap_or(0xff);
    mem::read::<u8>(o.0 + prop_offset(ue, p) + byte).is_some_and(|b| b & mask != 0)
}

/// A `FSlateColor` property's colour (`SpecifiedColor`).
fn slate_color(ue: &Ue, k: UObjectPtr, w: UObjectPtr, name: &str) -> Option<[f32; 4]> {
    let p = ue.property(k, name)?;
    let sc = mem::ptr(p + PROP_SIZE).map(UObjectPtr)?;
    let o = ue.property_offset(sc, "SpecifiedColor")?;
    mem::read::<[f32; 4]>(w.0 + prop_offset(ue, p) + o)
}

/// A material instance's parameters (`TArray<F*ParameterValue>`): name and value.
fn parameters<T>(
    ue: &Ue,
    k: UObjectPtr,
    m: UObjectPtr,
    array: &str,
    read: impl Fn(usize) -> Option<T>,
) -> Vec<(String, T)> {
    let Some(p) = ue.property(k, array) else {
        return Vec::new();
    };
    let Some(inner) = mem::ptr(p + PROP_SIZE) else {
        return Vec::new();
    };
    let size = mem::read::<i32>(inner + ue.layout().prop_element_size).unwrap_or(0) as usize;
    let Some(st) = mem::ptr(inner + PROP_SIZE).map(UObjectPtr) else {
        return Vec::new();
    };
    let (Some(info), Some(value)) = (
        ue.property_offset(st, "ParameterInfo"),
        ue.property_offset(st, "ParameterValue"),
    ) else {
        return Vec::new();
    };
    let at = m.0 + prop_offset(ue, p);
    let data = mem::ptr(at).unwrap_or(0);
    let num = mem::read::<i32>(at + 8).unwrap_or(0).clamp(0, 32) as usize;
    if size == 0 {
        return Vec::new();
    }
    (0..num)
        .filter_map(|i| {
            let e = data + i * size;
            // FMaterialParameterInfo starts with its name
            Some((ue.fname_at(e + info)?, read(e + value)?))
        })
        .collect()
}

/// The widget's rectangle in viewport pixels, from Slate's geometry of the last frame.
fn rect_px(ue: &Ue, ctx: UObjectPtr, w: UObjectPtr, k: UObjectPtr) -> Option<[f32; 4]> {
    let mut g = Call::new(ue, k, "GetCachedGeometry")?;
    // SAFETY: game thread; live widget.
    unsafe { g.invoke(w) };
    let geometry = g.get_bytes("ReturnValue")?;
    let lib = ue.find_class("SlateBlueprintLibrary")?;
    let cdo = ue.find_path("/Script/UMG.Default__SlateBlueprintLibrary")?;
    let mut s = Call::new(ue, lib, "GetLocalSize")?;
    s.set_bytes("Geometry", &geometry);
    // SAFETY: static function on its default object.
    unsafe { s.invoke(cdo) };
    let size = s.get::<[f32; 2]>("ReturnValue")?;
    let corner = |local: [f32; 2]| {
        let mut c = Call::new(ue, lib, "LocalToViewport")?;
        c.set("WorldContextObject", ctx.0)
            .set_bytes("Geometry", &geometry)
            .set("LocalCoordinate", local);
        // SAFETY: as above.
        unsafe { c.invoke(cdo) };
        c.get::<[f32; 2]>("PixelPosition")
    };
    let a = corner([0.0, 0.0])?;
    let b = corner(size)?;
    (b[0] > a[0] && b[1] > a[1]).then_some([a[0], a[1], b[0], b[1]])
}

/// A text block's text, through `GetText` and `KismetTextLibrary::Conv_TextToString`.
fn text_of(ue: &Ue, w: UObjectPtr, k: UObjectPtr) -> Option<String> {
    let mut g = Call::new(ue, k, "GetText")?;
    // SAFETY: game thread; live widget.
    unsafe { g.invoke(w) };
    let text = g.get_bytes("ReturnValue")?;
    let lib = ue.find_class("KismetTextLibrary")?;
    let cdo = ue.find_path("/Script/Engine.Default__KismetTextLibrary")?;
    let mut c = Call::new(ue, lib, "Conv_TextToString")?;
    c.set_bytes("InText", &text);
    // SAFETY: static function on its default object.
    unsafe { c.invoke(cdo) };
    let s = c.get::<[u64; 2]>("ReturnValue")?;
    mem::read_fstring(std::ptr::addr_of!(s) as usize)
}

/// `SourceFilename` of the face of `font` named `typeface` (`CompositeFont.DefaultTypeface`,
/// the first face when no name matches).
fn face_source(ue: &Ue, font: UObjectPtr, typeface: &str) -> Option<String> {
    let fk = ue.class_of(font)?;
    let composite = ue.property(fk, "CompositeFont")?;
    let cs = mem::ptr(composite + PROP_SIZE).map(UObjectPtr)?;
    let default = ue.property(cs, "DefaultTypeface")?;
    let ts = mem::ptr(default + PROP_SIZE).map(UObjectPtr)?;
    let fonts = ue.property(ts, "Fonts")?;
    let entry = mem::ptr(fonts + PROP_SIZE)?;
    let es = mem::ptr(entry + PROP_SIZE).map(UObjectPtr)?;
    let size = mem::read::<i32>(entry + ue.layout().prop_element_size)? as usize;
    let name_off = ue.property_offset(es, "Name")?;
    let data_p = ue.property(es, "Font")?;
    let ds = mem::ptr(data_p + PROP_SIZE).map(UObjectPtr)?;
    let asset_off = ue.property_offset(ds, "FontFaceAsset")?;
    let at =
        font.0 + prop_offset(ue, composite) + prop_offset(ue, default) + prop_offset(ue, fonts);
    let data = mem::ptr(at)?;
    let num = mem::read::<i32>(at + 8)?.clamp(0, 16) as usize;
    let entries: Vec<usize> = (0..num).map(|i| data + i * size).collect();
    let chosen = entries
        .iter()
        .find(|&&e| {
            ue.fname_at(e + name_off)
                .is_some_and(|n| n.eq_ignore_ascii_case(typeface))
        })
        .or(entries.first())?;
    let face = mem::ptr(chosen + prop_offset(ue, data_p) + asset_off).map(UObjectPtr)?;
    let k = ue.class_of(face)?;
    mem::read_fstring(face.0 + ue.property_offset(k, "SourceFilename")?)
}

/// Copies a font face from the game's paks to the mod's cache, if not there yet, on a thread
/// of its own (never on the game thread).
fn export_face(pak_path: String, stem: String) {
    let Some(data) = ucb_launch::paths::mod_data_dir() else {
        return;
    };
    let Some(file) = ucb_launch::paths::font_file(&data, &stem) else {
        return;
    };
    if file.is_file() {
        return;
    }
    let name = stem.clone();
    let spawned = std::thread::Builder::new()
        .name("ucb-font".into())
        .spawn(move || {
            let Some(paks) = std::env::current_exe().ok().and_then(|e| paks_dir(&e)) else {
                return;
            };
            match ucb_launch::pak::find_in_paks(&paks, &pak_path) {
                Some(bytes) => {
                    let written = file
                        .parent()
                        .map(std::fs::create_dir_all)
                        .transpose()
                        .and_then(|_| std::fs::write(&file, &bytes));
                    crate::log!("font {stem}: {} bytes cached ({written:?})", bytes.len());
                }
                None => crate::log!("font {stem}: not found in the paks ({pak_path})"),
            }
        });
    if let Err(e) = spawned {
        crate::log!("font {name}: thread not started: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauges_known_by_their_material() {
        let k = |p: &str| kind_of_material(p);
        assert_eq!(
            k("/Game/BASE_FPV_PAWN/UI/OSD/OSDWidgets/M_UI_Battery.M_UI_Battery"),
            Some(OsdKind::Battery)
        );
        assert_eq!(
            k("/Game/BASE_FPV_PAWN/UI/Materials/StickUI/M_sticks.M_sticks"),
            Some(OsdKind::Sticks)
        );
        assert_eq!(
            k("/Game/BASE_FPV_PAWN/UI/OSD/OSDWidgets/MI_Crosshair.MI_Crosshair"),
            Some(OsdKind::Crosshair)
        );
        assert_eq!(
            k("/Game/BASE_FPV_PAWN/UI/Materials/Damage/M_PropDamage.M_PropDamage"),
            Some(OsdKind::PropsDamage)
        );
        assert_eq!(k("/Game/Somewhere/M_Unknown.M_Unknown"), None);
        assert_eq!(k(""), None);
    }

    #[test]
    fn gauge_values_from_parameters() {
        let s = |n: &str, v: f32| (n.to_string(), v);
        let scalars = [s("Outline", 0.0), s("Voltage", 4.35)];
        assert_eq!(values_of(OsdKind::Battery, &scalars, &[])[0], 4.35);
        let sticks = [s("YAxis", -0.5), s("XAxis", 0.25)];
        assert_eq!(values_of(OsdKind::Sticks, &sticks, &[])[..2], [0.25, -0.5]);
        let horizon = [s("Roll", 10.0), s("Pitch", -3.0), s("MaxPitch", 30.0)];
        assert_eq!(
            values_of(OsdKind::Horizon, &horizon, &[])[..3],
            [10.0, -3.0, 30.0]
        );
        let damage = [("PropsDamage".to_string(), [0.1, 0.2, 0.3, 0.4])];
        assert_eq!(
            values_of(OsdKind::PropsDamage, &[], &damage),
            [0.1, 0.2, 0.3, 0.4]
        );
        // names compare without case, as Unreal's
        assert_eq!(
            values_of(OsdKind::Compass, &[s("heading", 90.0)], &[])[0],
            90.0
        );
        assert_eq!(values_of(OsdKind::Crosshair, &scalars, &[]), [0.0; 4]);
    }

    #[test]
    fn rectangles_and_font_sizes_in_fractions() {
        assert_eq!(
            fraction([480.0, 270.0, 960.0, 540.0], [1920.0, 1080.0]),
            [0.25, 0.25, 0.5, 0.5]
        );
        assert_eq!(fraction([1.0, 1.0, 2.0, 2.0], [0.0, 0.0]), [0.0; 4]);
        // Slate font sizes are points at 96 dots per inch, then the UI scale
        let f = font_fraction(36, 1.0, 1080.0);
        assert!((f - 48.0 / 1080.0).abs() < 1e-6, "{f}");
        assert!((font_fraction(36, 0.5, 1080.0) - f / 2.0).abs() < 1e-6);
        assert_eq!(font_fraction(36, 1.0, 0.0), 0.0);
    }

    #[test]
    fn font_faces_from_their_source_file() {
        assert_eq!(
            face_file("../../../Engine/Content/EngineFonts/Faces/RobotoBold.ufont"),
            Some((
                "Engine/Content/EngineFonts/Faces/RobotoBold.ufont".to_string(),
                "RobotoBold".to_string()
            ))
        );
        assert_eq!(
            face_file(
                "../../../Uncrashed/Content/BASE_FPV_PAWN/UI/OSD/Font/ShareTechMono-Regular.ufont"
            ),
            Some((
                "Uncrashed/Content/BASE_FPV_PAWN/UI/OSD/Font/ShareTechMono-Regular.ufont"
                    .to_string(),
                "ShareTechMono-Regular".to_string()
            ))
        );
        assert_eq!(face_file("C:/fonts/x.ttf"), None, "only files of the game");
        assert_eq!(face_file("../../../Engine/Content/a b.ufont"), None);
    }

    #[test]
    fn paks_next_to_the_game() {
        assert_eq!(
            paks_dir(std::path::Path::new(
                r"D:\Steam\common\Uncrashed FPV Drone Sim\Uncrashed\Binaries\Win64\Uncrashed-Win64-Shipping.exe"
            )),
            Some(std::path::PathBuf::from(
                r"D:\Steam\common\Uncrashed FPV Drone Sim\Uncrashed\Content\Paks"
            ))
        );
    }

    /// While Uncrashed's image carries the OSD, the widgets are only read for the data.
    #[test]
    fn slower_reads_while_the_image_is_live() {
        let mut r = OsdReader::default();
        r.set_period_ms(IMAGE_PERIOD_MS);
        assert!(r.due(1000));
        assert!(!r.due(1000 + PERIOD_MS));
        assert!(r.due(1000 + IMAGE_PERIOD_MS));
        // back to the normal period from the read already planned
        r.set_period_ms(PERIOD_MS);
        assert!(r.due(1000 + 2 * IMAGE_PERIOD_MS));
        assert!(r.due(1000 + 2 * IMAGE_PERIOD_MS + PERIOD_MS));
    }

    #[test]
    fn a_read_every_period() {
        let mut r = OsdReader::default();
        assert!(r.due(1000));
        assert!(!r.due(1000 + PERIOD_MS - 1));
        assert!(r.due(1000 + PERIOD_MS));
    }
}
