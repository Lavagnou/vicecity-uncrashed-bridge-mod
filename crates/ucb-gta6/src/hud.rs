// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's OSD drawn again over GTA: the layout, texts and values the bridge read from the
//! player's Uncrashed (any layout, any style), in the font faces copied from their game to the
//! mod's cache. Gauges are the mod's own drawings, from their values.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui::{Color32, FontFamily, FontId, Painter, Rect, Shape, Stroke, Vec2, pos2, vec2};
use ucb_proto::{OSD_BLINK, OsdItem, OsdKind, OsdTable};

/// Voltage per cell drawn as empty and as full.
const CELL_EMPTY: f32 = 3.3;
const CELL_FULL: f32 = 4.35;

/// The font faces of the cache loaded in the screen's context.
#[derive(Default)]
pub struct HudFonts {
    loaded: BTreeSet<String>,
    /// Faces looked for and not found (looked for again after a while).
    missing: BTreeSet<String>,
    missing_since: Option<std::time::Instant>,
}

impl HudFonts {
    /// Loads the faces of `faces` found in `<dir>\fonts`; each gets a family of its name, with
    /// egui's own fonts behind it for the characters it lacks.
    pub fn ensure(&mut self, ctx: &egui::Context, faces: &[String], dir: Option<&Path>) {
        if self
            .missing_since
            .is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(2))
        {
            self.missing.clear();
            self.missing_since = None;
        }
        let new: Vec<&String> = faces
            .iter()
            .filter(|f| !self.loaded.contains(*f) && !self.missing.contains(*f))
            .collect();
        if new.is_empty() {
            return;
        }
        let mut added = false;
        for face in new {
            let bytes = dir
                .and_then(|d| ucb_launch::paths::font_file(d, face))
                .and_then(|f| std::fs::read(f).ok());
            match bytes {
                Some(b) if !b.is_empty() => {
                    self.loaded.insert(face.clone());
                    FONT_DATA.with(|m| m.borrow_mut().insert(face.clone(), b));
                    added = true;
                }
                _ => {
                    self.missing.insert(face.clone());
                    self.missing_since
                        .get_or_insert_with(std::time::Instant::now);
                }
            }
        }
        if added {
            let mut defs = egui::FontDefinitions::default();
            let fallback = defs
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default();
            FONT_DATA.with(|m| {
                for (face, bytes) in m.borrow().iter() {
                    if !self.loaded.contains(face) {
                        continue;
                    }
                    let name = family_name(face);
                    defs.font_data.insert(
                        name.clone(),
                        std::sync::Arc::new(egui::FontData::from_owned(bytes.clone())),
                    );
                    let mut list = vec![name.clone()];
                    list.extend(fallback.iter().cloned());
                    defs.families.insert(FontFamily::Name(name.into()), list);
                }
            });
            ctx.set_fonts(defs);
        }
    }

    /// The family to draw `face` with: its own once loaded, egui's otherwise.
    #[must_use]
    pub fn family(&self, face: Option<&str>) -> FontFamily {
        match face {
            Some(f) if self.loaded.contains(f) => FontFamily::Name(family_name(f).into()),
            _ => FontFamily::Proportional,
        }
    }
}

thread_local! {
    /// The faces' bytes, kept to build the font definitions again when a face is added.
    static FONT_DATA: std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>> =
        std::cell::RefCell::default();
}

fn family_name(face: &str) -> String {
    format!("ucb-{face}")
}

/// The mod's cache folder (`%APPDATA%\ucb-gta6`).
#[must_use]
pub fn cache_dir() -> Option<PathBuf> {
    ucb_launch::paths::mod_data_dir()
}

/// A rectangle in fractions of the screen, in points of `screen`.
#[must_use]
pub fn screen_rect(fraction: [f32; 4], screen: Rect) -> Rect {
    Rect::from_min_max(
        pos2(
            screen.left() + fraction[0] * screen.width(),
            screen.top() + fraction[1] * screen.height(),
        ),
        pos2(
            screen.left() + fraction[2] * screen.width(),
            screen.top() + fraction[3] * screen.height(),
        ),
    )
}

/// Whether a blinking item shows at `time_s` (shown the first half of each period).
#[must_use]
pub fn shown(item: &OsdItem, blink_ms: u32, time_s: f64) -> bool {
    if item.flags & OSD_BLINK == 0 || blink_ms == 0 {
        return true;
    }
    let ms = (time_s * 1000.0) as u64;
    (ms / u64::from(blink_ms)).is_multiple_of(2)
}

/// A linear colour (Unreal's) as egui's sRGB colour.
#[must_use]
pub fn color(linear: [f32; 4]) -> Color32 {
    let [r, g, b, a] = linear.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, 1.0)
        } else {
            1.0
        }
    });
    egui::Rgba::from_rgba_unmultiplied(r, g, b, a).into()
}

/// Draws `table` over `screen` (points).
pub fn draw(painter: &Painter, fonts: &HudFonts, table: &OsdTable, screen: Rect, time_s: f64) {
    let faces = table.faces();
    for item in table.items() {
        if !shown(item, table.blink_ms, time_s) {
            continue;
        }
        let r = screen_rect(item.rect, screen);
        let c = color(item.color);
        match item.kind() {
            Some(OsdKind::Text) => {
                let face = faces.get(item.face as usize).map(String::as_str);
                text(painter, fonts.family(face), item, r, c, screen.height());
            }
            Some(kind) => gauge(painter, kind, item.values, r, c),
            None => {}
        }
    }
}

fn text(painter: &Painter, family: FontFamily, item: &OsdItem, r: Rect, c: Color32, h: f32) {
    let size = (item.size * h).clamp(1.0, 400.0);
    let font = FontId::new(size, family);
    let galley = painter.layout_no_wrap(item.text(), font.clone(), c);
    let x = match item.justify {
        1 => r.center().x - galley.size().x / 2.0,
        2 => r.right() - galley.size().x,
        _ => r.left(),
    };
    let at = pos2(x, r.top());
    let outline = item.outline * h;
    if outline > 0.0 {
        let dark = Color32::from_black_alpha(c.a());
        let back = painter.layout_no_wrap(item.text(), font, dark);
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            painter.galley(at + vec2(dx, dy) * outline, back.clone(), dark);
        }
    }
    painter.galley(at, galley, c);
}

fn gauge(p: &Painter, kind: OsdKind, v: [f32; 4], r: Rect, c: Color32) {
    let side = r.width().min(r.height());
    let w = (side * 0.06).max(1.0);
    let stroke = Stroke::new(w, c);
    let mid = r.center();
    let finite = |x: f32| if x.is_finite() { x } else { 0.0 };
    match kind {
        OsdKind::Battery => {
            let body =
                Rect::from_center_size(mid - vec2(side * 0.05, 0.0), vec2(side * 0.8, side * 0.45));
            let nub = Rect::from_min_size(
                pos2(body.right(), mid.y - side * 0.1),
                vec2(side * 0.1, side * 0.2),
            );
            let level = ((finite(v[0]) - CELL_EMPTY) / (CELL_FULL - CELL_EMPTY)).clamp(0.0, 1.0);
            let fill = Rect::from_min_size(
                body.min + vec2(w * 1.5, w * 1.5),
                vec2((body.width() - w * 3.0) * level, body.height() - w * 3.0),
            );
            let fc = if level < 0.2 {
                Color32::from_rgb(230, 40, 40)
            } else {
                c
            };
            p.rect_filled(fill, 0.0, fc);
            p.rect_stroke(body, 0.0, stroke, egui::StrokeKind::Middle);
            p.rect_filled(nub, 0.0, c);
        }
        OsdKind::Sticks => {
            let sq = Rect::from_center_size(mid, Vec2::splat(side));
            p.rect_stroke(sq, 0.0, stroke, egui::StrokeKind::Inside);
            let dot = side * 0.08;
            let reach = side / 2.0 - dot - w;
            let at = mid
                + vec2(
                    finite(v[0]).clamp(-1.0, 1.0),
                    -finite(v[1]).clamp(-1.0, 1.0),
                ) * reach;
            p.circle_filled(at, dot, c);
        }
        OsdKind::PropsDamage | OsdKind::Motors => {
            let q = side / 4.0;
            let centres = [
                mid + vec2(-q, -q),
                mid + vec2(q, -q),
                mid + vec2(-q, q),
                mid + vec2(q, q),
            ];
            for (i, at) in centres.into_iter().enumerate() {
                let x = finite(v[i]).clamp(0.0, 1.0);
                if kind == OsdKind::PropsDamage {
                    let fc = lerp(c, Color32::from_rgb(230, 40, 40), x);
                    p.circle_stroke(at, q * 0.8, Stroke::new(w, fc));
                    if x > 0.0 {
                        p.circle_filled(at, q * 0.8 * x, fc);
                    }
                } else {
                    let bar = Rect::from_center_size(at, vec2(q * 0.5, q * 1.6));
                    p.rect_stroke(bar, 0.0, stroke, egui::StrokeKind::Inside);
                    let fill = Rect::from_min_max(
                        pos2(bar.left(), bar.bottom() - bar.height() * x),
                        bar.max,
                    );
                    p.rect_filled(fill, 0.0, c);
                }
            }
        }
        OsdKind::Horizon => {
            let (roll, pitch, max) = (finite(v[0]), finite(v[1]), finite(v[2]));
            let dy = if max > 0.0 {
                (pitch / max).clamp(-1.0, 1.0) * r.height() / 2.0
            } else {
                0.0
            };
            let half = r.width() * 0.3;
            let dir = Vec2::angled(-roll.to_radians());
            let at = mid + vec2(0.0, dy);
            p.line_segment([at - dir * half, at + dir * half], stroke);
        }
        OsdKind::Compass => {
            let rad = side * 0.4;
            p.circle_stroke(mid, rad, stroke);
            p.line_segment([mid, mid + up_rotated(finite(v[0])) * rad], stroke);
        }
        OsdKind::Arrow => {
            let d = up_rotated(finite(v[0]));
            let n = vec2(-d.y, d.x);
            let l = side * 0.4;
            p.add(Shape::convex_polygon(
                vec![
                    mid + d * l,
                    mid - d * l * 0.6 + n * l * 0.6,
                    mid - d * l * 0.6 - n * l * 0.6,
                ],
                c,
                Stroke::NONE,
            ));
        }
        OsdKind::Signal => {
            let bars = (finite(v[0]).clamp(0.0, 1.0) * 4.0).ceil() as usize;
            let bw = r.width() / 9.0;
            for i in 0..4 {
                let hh = r.height() * (0.25 + 0.25 * i as f32);
                let b = Rect::from_min_max(
                    pos2(r.left() + bw * (2 * i) as f32 + bw / 2.0, r.bottom() - hh),
                    pos2(r.left() + bw * (2 * i + 1) as f32 + bw / 2.0, r.bottom()),
                );
                if i < bars {
                    p.rect_filled(b, 0.0, c);
                } else {
                    p.rect_stroke(b, 0.0, Stroke::new(w * 0.5, c), egui::StrokeKind::Inside);
                }
            }
        }
        OsdKind::Crosshair => {
            let l = side * 0.3;
            let gap = side * 0.08;
            for d in [
                vec2(1.0, 0.0),
                vec2(-1.0, 0.0),
                vec2(0.0, 1.0),
                vec2(0.0, -1.0),
            ] {
                p.line_segment([mid + d * gap, mid + d * l], stroke);
            }
        }
        OsdKind::Home => {
            let s = side * 0.35;
            let roof = [mid + vec2(-s, 0.0), mid + vec2(0.0, -s), mid + vec2(s, 0.0)];
            p.add(Shape::line(roof.to_vec(), stroke));
            p.rect_stroke(
                Rect::from_min_max(mid + vec2(-s * 0.7, 0.0), mid + vec2(s * 0.7, s)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        OsdKind::CamTilt => {
            let body = Rect::from_center_size(mid, vec2(side * 0.6, side * 0.4));
            p.rect_stroke(body, 0.0, stroke, egui::StrokeKind::Middle);
            p.circle_stroke(mid, side * 0.12, stroke);
        }
        OsdKind::Sidebars => {
            for x in [r.left() + w, r.right() - w] {
                p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], stroke);
            }
        }
        OsdKind::DownIcon => {
            let s = side * 0.3;
            p.add(Shape::convex_polygon(
                vec![
                    mid + vec2(-s, -s * 0.5),
                    mid + vec2(s, -s * 0.5),
                    mid + vec2(0.0, s * 0.7),
                ],
                c,
                Stroke::NONE,
            ));
        }
        OsdKind::Text => {}
    }
}

/// The direction of `degrees` clockwise from up (screen coordinates).
fn up_rotated(degrees: f32) -> Vec2 {
    let a = degrees.to_radians();
    vec2(a.sin(), -a.cos())
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), a.a())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    fn run(
        table: &OsdTable,
        fonts: &mut HudFonts,
        dir: Option<&Path>,
        time_s: f64,
    ) -> Vec<egui::epaint::ClippedShape> {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..egui::RawInput::default()
        };
        let mut shapes = Vec::new();
        // twice: fonts set during the first pass apply to the second
        for _ in 0..2 {
            fonts.ensure(&ctx, &table.faces(), dir);
            let out = ctx.run_ui(input.clone(), |ui| {
                let painter = ui.ctx().layer_painter(egui::LayerId::background());
                draw(&painter, fonts, table, screen, time_s);
            });
            let mut out = out;
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        shapes
    }

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
        shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((t.galley.text().to_string(), t.visual_bounding_rect())),
                _ => None,
            })
            .collect()
    }

    fn acro(justify: u8) -> OsdItem {
        let mut i = OsdItem::new(OsdKind::Text, [0.75, 0.1, 0.95, 0.15]);
        i.set_text("ACRO");
        i.size = 0.04;
        i.justify = justify;
        i
    }

    #[test]
    fn texts_placed_by_their_justification() {
        for (justify, check) in [(0u8, 0usize), (1, 1), (2, 2)] {
            let mut t = OsdTable::default();
            t.push(acro(justify));
            let found = texts(&run(&t, &mut HudFonts::default(), None, 0.0));
            assert_eq!(found.len(), 1, "{found:?}");
            let (s, b) = &found[0];
            assert_eq!(s, "ACRO");
            let (left, right, centre) = (1440.0, 1824.0, 1632.0);
            match check {
                0 => assert!((b.left() - left).abs() < 6.0, "{b:?}"),
                1 => assert!((b.center().x - centre).abs() < 6.0, "{b:?}"),
                _ => assert!((b.right() - right).abs() < 6.0, "{b:?}"),
            }
            assert!(b.top() >= 108.0 - 1.0 && b.top() < 140.0, "{b:?}");
            // 0.04 of 1080 points
            assert!(b.height() > 25.0 && b.height() < 60.0, "{b:?}");
        }
    }

    #[test]
    fn blinking_items_hidden_every_other_period() {
        let mut i = acro(0);
        i.flags = OSD_BLINK;
        assert!(shown(&i, 500, 0.2));
        assert!(!shown(&i, 500, 0.7));
        assert!(shown(&i, 500, 1.1));
        assert!(shown(&acro(0), 500, 0.7), "not blinking");
        let mut t = OsdTable::default();
        t.push(i);
        assert!(texts(&run(&t, &mut HudFonts::default(), None, 0.7)).is_empty());
    }

    #[test]
    fn colours_from_linear() {
        assert_eq!(color([1.0, 1.0, 1.0, 1.0]), Color32::WHITE);
        assert_eq!(color([0.0, 0.0, 0.0, 1.0]), Color32::BLACK);
        // linear 0.2 is sRGB 124
        assert_eq!(color([0.2, 0.2, 0.2, 1.0]).r(), 124);
        assert_eq!(
            color([f32::NAN, 2.0, -1.0, 1.0]),
            Color32::from_rgb(255, 255, 0)
        );
    }

    #[test]
    fn stick_dot_follows_its_values() {
        let mut t = OsdTable::default();
        let mut s = OsdItem::new(OsdKind::Sticks, [0.25, 0.5, 0.35, 0.5 + 0.1 * 16.0 / 9.0]);
        s.values = [1.0, 1.0, 0.0, 0.0];
        t.push(s);
        let shapes = run(&t, &mut HudFonts::default(), None, 0.0);
        let dot = shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Circle(c) if c.fill != Color32::TRANSPARENT => Some(c.center),
                _ => None,
            })
            .expect("a dot");
        let r = screen_rect(
            s.rect,
            Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)),
        );
        assert!(
            dot.x > r.center().x + r.width() * 0.3,
            "right: {dot:?} in {r:?}"
        );
        assert!(
            dot.y < r.center().y - r.height() * 0.3,
            "stick up is up: {dot:?} in {r:?}"
        );
    }

    #[test]
    fn every_gauge_draws_something() {
        for kind in [
            OsdKind::Battery,
            OsdKind::PropsDamage,
            OsdKind::Sticks,
            OsdKind::Horizon,
            OsdKind::Compass,
            OsdKind::Arrow,
            OsdKind::Signal,
            OsdKind::Motors,
            OsdKind::Crosshair,
            OsdKind::Home,
            OsdKind::CamTilt,
            OsdKind::Sidebars,
            OsdKind::DownIcon,
        ] {
            let mut t = OsdTable::default();
            let mut i = OsdItem::new(kind, [0.4, 0.4, 0.45, 0.48]);
            i.values = [f32::NAN, 0.5, 30.0, 1.0];
            t.push(i);
            assert!(
                !run(&t, &mut HudFonts::default(), None, 0.0).is_empty(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn faces_loaded_from_the_cache() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("fonts")).unwrap();
        // a face of egui's own, standing for one of the player's
        let bytes = egui::FontDefinitions::default()
            .font_data
            .values()
            .next()
            .unwrap()
            .font
            .to_vec();
        std::fs::write(d.path().join("fonts").join("RobotoBold.ttf"), bytes).unwrap();
        let mut t = OsdTable::default();
        let face = t.face("RobotoBold").unwrap();
        let other = t.face("NotCached").unwrap();
        let mut a = acro(0);
        a.face = face;
        let mut b = acro(0);
        b.face = other;
        t.push(a);
        t.push(b);
        let mut fonts = HudFonts::default();
        let found = texts(&run(&t, &mut fonts, Some(d.path()), 0.0));
        assert_eq!(found.len(), 2, "a face missing falls back to egui's");
        assert_eq!(
            fonts.family(Some("RobotoBold")),
            FontFamily::Name("ucb-RobotoBold".into())
        );
        assert_eq!(fonts.family(Some("NotCached")), FontFamily::Proportional);
        assert_eq!(fonts.family(None), FontFamily::Proportional);
    }
}
