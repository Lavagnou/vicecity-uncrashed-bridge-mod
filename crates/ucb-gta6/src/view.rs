// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's screen on the CPU side: messages and menu drawn by egui
//! off-screen, ready for the D3D12 pass (`overlay/`), and the shader's lens
//! law (`shaders/lens.hlsl`), measured on captures of Uncrashed. Nothing here
//! touches the game.

/// The lens shader's constants (`shaders/lens.hlsl`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensPass {
    /// Distortion `k` (0 to 1.5).
    pub k: f32,
    /// Width / height of the view.
    pub aspect: f32,
    /// Warp and mask; otherwise the image passes through unchanged.
    pub warp: bool,
}

impl LensPass {
    /// No distortion: the game image passes through unchanged.
    pub const NONE: LensPass = LensPass {
        k: 0.0,
        aspect: 1.0,
        warp: false,
    };
}

/// The lens law, measured on captures of Uncrashed (`tools/lens_fit.py`, docs/testing/lens.md):
/// for an output point `c` (from the image centre, `r²` in image heights), the rendered image is
/// read at `c · F(r²) / (F(r_edge²) · (1 + ZOOM·k))` with `F(r²) = 1 + B1·k·r² + B2·k·r⁴`,
/// normalised at the middle of the screen's side.
pub mod lens_law {
    pub const B1: f32 = 0.3940;
    pub const B2: f32 = 0.2559;
    pub const ZOOM: f32 = 0.0529;
    /// Width of the edge fade (in `|2s|` units): `WIDTH.0 + WIDTH.1 · k`.
    pub const WIDTH: (f32, f32) = (0.0012, 0.0193);
    /// Where the fade ends, past the rendered image's edge: `END.0 + END.1 · k`.
    pub const END: (f32, f32) = (0.0002, 0.0006);
    /// Red fades later and blue earlier, by this fraction of the width (the coloured fringe).
    pub const FRINGE: f32 = 0.149;
}

fn shape(k: f32, r2: f32) -> f32 {
    1.0 + lens_law::B1 * k * r2 + lens_law::B2 * k * r2 * r2
}

/// For an output pixel `uv` (0 to 1), the point read in the rendered image, from its centre
/// (`0.5 + result` = its uv), in `f32` as on the GPU. Line-by-line reference for
/// `shaders/lens.hlsl`.
#[must_use]
pub fn lens_source(uv: [f32; 2], k: f32, aspect: f32) -> [f32; 2] {
    let c = [uv[0] - 0.5, uv[1] - 0.5];
    let r2 = (aspect * c[0]) * (aspect * c[0]) + c[1] * c[1];
    let edge = shape(k, (aspect * 0.5) * (aspect * 0.5));
    let scale = shape(k, r2) / (edge * (1.0 + lens_law::ZOOM * k));
    [c[0] * scale, c[1] * scale]
}

/// The darkening at the rendered image's edge for the read point `s` (from [`lens_source`]):
/// `[r, g, b]` factors, 1 inside. Reference for `shaders/lens.hlsl`.
#[must_use]
pub fn lens_mask(s: [f32; 2], k: f32) -> [f32; 3] {
    if k <= 1e-5 {
        return [1.0; 3];
    }
    let d = (2.0 * s[0]).abs().max((2.0 * s[1]).abs()) - 1.0;
    let w = lens_law::WIDTH.0 + lens_law::WIDTH.1 * k;
    let end = lens_law::END.0 + lens_law::END.1 * k;
    let fade = |shift: f32| {
        let t = ((end + shift * w - d) / w).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    [fade(lens_law::FRINGE), fade(0.0), fade(-lens_law::FRINGE)]
}

/// One frame of the mod's screen, ready to composite: egui meshes in points
/// of a `screen`-point screen, and texture changes (the font atlas) to send
/// to the GPU before drawing.
pub struct OsdOutput {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
    /// Screen size in points (pixels / `pixels_per_point`).
    pub screen: [f32; 2],
}

/// The menu drawing, done by its module in the screen's context.
pub type MenuDraw<'a> = Box<dyn FnOnce(&egui::Context) + 'a>;

/// What the mod's screen shows in one frame.
pub struct ScreenContent<'a> {
    /// A message at the top of the screen.
    pub notice: Option<&'a str>,
    /// The F11 menu, drawn by its module.
    pub menu: Option<MenuDraw<'a>>,
    /// Mouse and keyboard for the menu, in points.
    pub events: Vec<egui::Event>,
    /// UI clock (s), for tooltips and blinking.
    pub time_s: f64,
    /// UI size chosen by the player (1 = normal).
    pub scale: f32,
    /// The signal screen's texts while FPV mode starts (its static is the renderer's).
    pub signal: Option<SignalScreen>,
}

/// The signal screen: its strength (1: full, fading out as the signal locks) and the line
/// saying what the start waits for.
#[derive(Clone, Debug, PartialEq)]
pub struct SignalScreen {
    pub strength: f32,
    pub status: String,
}

impl Default for ScreenContent<'_> {
    fn default() -> Self {
        Self {
            notice: None,
            menu: None,
            events: Vec::new(),
            time_s: 0.0,
            scale: 1.0,
            signal: None,
        }
    }
}

/// Points per pixel for a UI size `scale` (clamped).
#[must_use]
pub fn scaled_pixels_per_point(size: [u32; 2], scale: f32) -> f32 {
    pixels_per_point(size) * scale.clamp(0.5, 2.0)
}

/// Lines of the window the UI's text and controls look like at 100 %, whatever the resolution
/// (720 up to 0.2.0: too big). The menu window keeps its share of the screen
/// ([`crate::menu::menu_size_for`]).
pub const REFERENCE_LINES: f32 = 960.0;

/// Points per pixel of the mod's screen: the UI keeps the same apparent size
/// as a [`REFERENCE_LINES`] window, whatever the resolution.
#[must_use]
pub fn pixels_per_point(size: [u32; 2]) -> f32 {
    (size[1] as f32 / REFERENCE_LINES).clamp(0.5, 4.0)
}

/// The mod's screen (menu, messages) drawn by a single off-screen
/// `egui::Context`: one font, one atlas.
pub struct OsdFrame {
    ctx: egui::Context,
}

impl Default for OsdFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl OsdFrame {
    /// The screen's egui context (menu textures).
    #[must_use]
    pub fn ctx(&self) -> &egui::Context {
        &self.ctx
    }

    #[must_use]
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        Self { ctx }
    }

    /// Draws `content` on a `size`-pixel screen and tessellates it into meshes.
    pub fn draw(&mut self, size: [u32; 2], content: ScreenContent) -> OsdOutput {
        let ppp = scaled_pixels_per_point(size, content.scale);
        let points = egui::vec2(size[0] as f32 / ppp, size[1] as f32 / ppp);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, points);
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(content.time_s),
            focused: true,
            events: content.events,
            ..egui::RawInput::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(ppp);
        let (notice, mut menu) = (content.notice, content.menu);
        let signal = content.signal;
        let out = self.ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            if let Some(s) = &signal {
                draw_signal(&ctx, screen, s);
            }
            if let Some(text) = notice {
                draw_notice(&ctx, screen, text);
            }
            if let Some(menu) = menu.take() {
                menu(&ctx);
            }
        });
        let primitives = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        OsdOutput {
            primitives,
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
            screen: [points.x, points.y],
        }
    }
}

/// A readable message at the top of the screen, on a dark background.
fn draw_notice(ctx: &egui::Context, screen: egui::Rect, text: &str) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("ucb-notice"),
    ));
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(20.0),
        egui::Color32::WHITE,
    );
    let at = egui::pos2(
        screen.center().x - galley.size().x / 2.0,
        screen.top() + screen.height() * 0.08,
    );
    let back = egui::Rect::from_min_size(at, galley.size()).expand2(egui::vec2(14.0, 8.0));
    painter.rect_filled(back, 6.0, egui::Color32::from_black_alpha(190));
    painter.galley(at, galley, egui::Color32::WHITE);
}

/// Below this static, the signal screen's texts are gone.
const SIGNAL_TEXT_FROM: f32 = 0.35;

/// The signal screen's texts, in the middle of the static: the title, and what the start waits
/// for under it.
fn draw_signal(ctx: &egui::Context, screen: egui::Rect, s: &SignalScreen) {
    let alpha = ((s.strength - SIGNAL_TEXT_FROM) / (1.0 - SIGNAL_TEXT_FROM)).clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("ucb-signal"),
    ));
    let white = egui::Color32::from_white_alpha((alpha * 255.0) as u8);
    let grey = egui::Color32::from_gray(200).gamma_multiply(alpha);
    let title = painter.layout_no_wrap(
        "SEARCHING FOR VIDEO SIGNAL".to_owned(),
        egui::FontId::monospace(26.0),
        white,
    );
    let status = painter.layout_no_wrap(s.status.clone(), egui::FontId::monospace(15.0), grey);
    let gap = 12.0;
    let height = title.size().y + gap + status.size().y;
    let top = screen.center().y - height / 2.0;
    let title_at = egui::pos2(screen.center().x - title.size().x / 2.0, top);
    let status_at = egui::pos2(
        screen.center().x - status.size().x / 2.0,
        top + title.size().y + gap,
    );
    let back = egui::Rect::from_min_size(title_at, title.size())
        .union(egui::Rect::from_min_size(status_at, status.size()))
        .expand2(egui::vec2(22.0, 14.0));
    painter.rect_filled(
        back,
        2.0,
        egui::Color32::from_black_alpha((alpha * 200.0) as u8),
    );
    painter.galley(title_at, title, white);
    painter.galley(status_at, status, grey);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_produces_meshes() {
        let mut screen = OsdFrame::new();
        let first = screen.draw(
            [1920, 1080],
            ScreenContent {
                notice: Some("Uncrashed is starting…"),
                ..ScreenContent::default()
            },
        );
        assert!(first.primitives.iter().any(|p| match &p.primitive {
            egui::epaint::Primitive::Mesh(m) => !m.indices.is_empty(),
            egui::epaint::Primitive::Callback(_) => false,
        }));
        // the first frame brings the font atlas
        assert!(!first.textures.set.is_empty());
        assert_eq!(first.pixels_per_point, 1.125);
        assert_eq!(first.screen, [1920.0 / 1.125, 960.0]);
        let mut textures = first.textures;
        textures.clear();
    }

    /// At 100 % the menu and messages are drawn as in a 960-line window: three quarters of
    /// the size they had up to 0.2.0 (a 720-line window), which the player found too big.
    #[test]
    fn ui_size_at_one_hundred_percent() {
        assert_eq!(pixels_per_point([2560, 1440]), 1.5);
        assert_eq!(pixels_per_point([1920, 1080]), 1.125);
        assert_eq!(pixels_per_point([3840, 2160]), 2.25);
        assert_eq!(
            pixels_per_point([1280, 720]),
            0.75,
            "the same look on small screens"
        );
        assert_eq!(scaled_pixels_per_point([2560, 1440], 1.5), 2.25);
    }

    fn vertices(out: &OsdOutput) -> usize {
        out.primitives
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                egui::epaint::Primitive::Callback(_) => 0,
            })
            .sum()
    }

    /// The signal screen's title and status, fading out with its static.
    #[test]
    fn signal_screen_texts_fade_with_the_static() {
        let mut screen = OsdFrame::new();
        let signal = |strength| ScreenContent {
            signal: Some(SignalScreen {
                strength,
                status: "Placing the drone…".into(),
            }),
            ..ScreenContent::default()
        };
        let full = screen.draw([1920, 1080], signal(1.0));
        assert!(vertices(&full) > 100, "{} vertices", vertices(&full));
        let gone = screen.draw([1920, 1080], signal(0.1));
        assert_eq!(vertices(&gone), 0, "texts gone before the static");
        let mut textures = full.textures;
        textures.clear();
    }

    #[test]
    fn lens_center_stays_put() {
        assert_eq!(lens_source([0.5, 0.5], 1.0, 16.0 / 9.0), [0.0, 0.0]);
    }

    /// Near the centre, the read point is the output point scaled by the factor measured on
    /// Uncrashed's captures (`tools/lens_fit.py`, docs/testing/lens.md).
    #[test]
    fn lens_matches_the_measured_centre_scale() {
        let a = 16.0 / 9.0;
        for (k, measured) in [(0.5, 0.7883), (1.0, 0.6454), (1.5, 0.5431)] {
            let s = lens_source([0.501, 0.5], k, a);
            let scale = s[0] / 0.001;
            assert!((scale - measured).abs() < 0.002, "k {k}: {scale}");
        }
    }

    /// The middle of the screen's side reads just inside the rendered image (the zoom).
    #[test]
    fn lens_side_reads_inside_the_image() {
        let s = lens_source([1.0, 0.5], 1.0, 16.0 / 9.0);
        assert!((0.47..0.48).contains(&s[0]), "{s:?}");
        assert_eq!(s[1], 0.0);
    }

    /// Clear inside, black past the rendered image's edge, blue fading before red (the fringe).
    #[test]
    fn lens_mask_and_fringe() {
        assert_eq!(lens_mask([0.3, 0.2], 1.0), [1.0, 1.0, 1.0]);
        assert_eq!(lens_mask([0.52, 0.1], 1.0), [0.0, 0.0, 0.0]);
        let [r, g, b] = lens_mask([0.495, 0.495], 1.0);
        assert!(r > g && g > b && b >= 0.0, "{r} {g} {b}");
        // no lens: no mask
        assert_eq!(lens_mask([0.52, 0.1], 0.0), [1.0, 1.0, 1.0]);
    }
}
