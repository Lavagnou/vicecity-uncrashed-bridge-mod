// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's menu (F11): Uncrashed's state always on top, then one section
//! per topic. In 2a: the flight and the FPV mode binding; phase 2b will add
//! the drone choice and the settings, in the same structure.

use crate::binding::{self, Binding, PadSnapshot, Rejection};
use crate::bridge::Uncrashed;
use crate::config::Settings;
use crate::controls::{self, Slot};
use crate::uncrashed_files::DroneEntry;

/// Escape: cancels an assignment in progress.
const VK_ESCAPE: u16 = 0x1B;

/// What the player asked for in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    StartFpv,
    StopFpv,
    /// Launch Uncrashed without taking off.
    Prepare,
    /// Close Uncrashed (its memory back), on the ground.
    CloseUncrashed,
    /// Wait for the next key, button or axis.
    Assign,
    ClearBinding,
    /// A setting changed: save.
    SaveSettings,
    /// Take Uncrashed's current rates again.
    ReimportRates,
    /// Fly this official drone (row of Uncrashed's presets), or `None`: the player's build.
    ChooseDrone(Option<String>),
    /// The device flying, or `None`: Uncrashed reads the devices with its own settings.
    ChooseDevice(Option<String>),
    SetMode(u8),
    /// Wait for a stick, button or switch of the device flying.
    AssignControl(Slot),
    ClearControl(Slot),
    ToggleInvert(usize),
    StartCalibration,
    FinishCalibration,
    CancelCalibration,
    /// The device's mapping taken from Uncrashed's settings again.
    ReimportControls,
    /// Open the mod's releases page in the browser.
    OpenReleases,
    /// No update notice for this version any more (the Updates tab still lists it).
    DismissUpdate(crate::update::Version),
}

/// The state of the controls at the start of an assignment: only what
/// changes afterwards counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub pads: Vec<PadSnapshot>,
    pub keys: Vec<u16>,
}

/// The menu, without the game.
#[derive(Debug, Default)]
pub struct MenuModel {
    pub open: bool,
    pub tab: Tab,
    /// Assignment in progress.
    pub capturing: Option<Capture>,
    /// A line under the binding (rejection, assignment done).
    pub message: Option<String>,
    /// What the assignment in progress is for: a flight control, or (`None`) the FPV mode.
    pub capture_slot: Option<Slot>,
    /// Calibration in progress: the extents (min, max) each axis of the device reached.
    pub calibrating: Option<Vec<(f32, f32)>>,
    /// A line under the flight controls (assignment, calibration).
    pub controls_message: Option<String>,
    /// The version whose notes the Updates tab shows (`None`: the newest).
    pub release_shown: Option<crate::update::Version>,
}

impl MenuModel {
    /// F11: opens or closes; closing cancels an assignment.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.close();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.capturing = None;
        self.capture_slot = None;
        self.calibrating = None;
        self.message = None;
        self.controls_message = None;
    }

    /// Shows `tab`; changing tab cancels an assignment in progress.
    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.capturing = None;
        self.capture_slot = None;
    }

    /// The next (`step` 1) or previous (−1) tab, wrapping around.
    pub fn step_tab(&mut self, step: isize) {
        let n = Tab::ALL.len() as isize;
        let at = Tab::ALL.iter().position(|t| *t == self.tab).unwrap_or(0) as isize;
        self.set_tab(Tab::ALL[(at + step).rem_euclid(n) as usize]);
    }

    pub fn start_capture(&mut self, pads: Vec<PadSnapshot>, keys: Vec<u16>) {
        self.capturing = Some(Capture { pads, keys });
        self.message = None;
    }

    /// One assignment frame: the chosen binding, if there is one.
    pub fn capture_step(&mut self, pads: &[PadSnapshot], keys_down: &[u16]) -> Option<Binding> {
        let rest = self.capturing.as_ref()?;
        // keys already held at the start do not count
        let fresh: Vec<u16> = keys_down
            .iter()
            .copied()
            .filter(|k| !rest.keys.contains(k))
            .collect();
        if fresh.contains(&VK_ESCAPE) {
            self.capturing = None;
            self.message = Some("assignment cancelled".into());
            return None;
        }
        match binding::capture(&rest.pads, pads, &fresh) {
            Some(Ok(b)) => {
                self.capturing = None;
                self.message = Some(format!("assigned: {}", binding::label(&b)));
                Some(b)
            }
            Some(Err(Rejection::Reserved)) => {
                self.message = Some("reserved key (F9, F10, F11, Esc): pick another one".into());
                None
            }
            None => None,
        }
    }
}

/// Uncrashed's state, at the top of the menu.
#[must_use]
pub fn status_text(s: &Uncrashed) -> String {
    match s {
        Uncrashed::Idle => "not started yet".into(),
        Uncrashed::NotInstalled => "not found in Steam".into(),
        Uncrashed::Starting => "starting…".into(),
        Uncrashed::Ready => "ready".into(),
        Uncrashed::Refused(m) => format!("refused: {m}"),
        Uncrashed::Incompatible(m) => format!("incompatible: {m}"),
        Uncrashed::Lost(m) => format!("stopped: {m}"),
    }
}

/// Colour of Uncrashed's state.
fn status_color(s: &Uncrashed) -> egui::Color32 {
    match s {
        Uncrashed::Ready => egui::Color32::from_rgb(92, 214, 128),
        Uncrashed::Starting => egui::Color32::from_rgb(240, 196, 80),
        Uncrashed::Idle => egui::Color32::from_rgb(150, 156, 170),
        _ => egui::Color32::from_rgb(240, 100, 92),
    }
}

/// The menu's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Flight,
    Drone,
    Rates,
    Controls,
    Settings,
    Updates,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Flight,
        Tab::Drone,
        Tab::Rates,
        Tab::Controls,
        Tab::Settings,
        Tab::Updates,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Tab::Flight => "Flight",
            Tab::Drone => "Drone",
            Tab::Rates => "Rates",
            Tab::Controls => "Controls",
            Tab::Settings => "Settings",
            Tab::Updates => "Updates",
        }
    }
}

/// A player's drone, ready to show.
#[derive(Clone)]
pub struct DroneCard {
    pub entry: DroneEntry,
    pub texture: Option<egui::TextureHandle>,
}

/// An official drone, with its icon once the player's Uncrashed has drawn it.
#[derive(Clone)]
pub struct PresetCard {
    pub preset: ucb_proto::Preset,
    pub icon: Option<egui::TextureHandle>,
}

/// What the menu shows and edits in one frame.
/// Uncrashed's own view, as last seen in flight.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UncrashedView {
    /// Horizontal field of view, degrees.
    pub fov_deg: Option<f32>,
    /// Lens strength (unknown for official drones, whose look is 1).
    pub lens: Option<f32>,
    /// Propeller damage level (0 None … 3 High).
    pub damage: Option<u8>,
    pub infinite_battery: Option<bool>,
    /// Camera uptilt, degrees.
    pub cam_angle_deg: Option<f32>,
    /// Drone sound volume, 0..1.
    pub volume: Option<f32>,
    /// The camera's video system is analog.
    pub analog_video: Option<bool>,
}

pub struct MenuData<'a> {
    pub state: &'a Uncrashed,
    pub flying: bool,
    pub settings: &'a mut Settings,
    pub drones: &'a [DroneCard],
    /// Uncrashed's official drones (empty until Uncrashed has started once).
    pub presets: &'a [PresetCard],
    /// The devices connected (read while the Controls tab shows).
    pub pads: &'a [PadSnapshot],
    /// Uncrashed's own field of view and lens, as last seen in flight.
    pub uncrashed_view: UncrashedView,
    /// The release notes and the update check.
    pub updates: &'a crate::update::UpdatesView,
}

impl MenuData<'_> {
    /// A newer version to announce: published, and not set aside by the player.
    #[must_use]
    pub fn update_notice(&self) -> Option<crate::update::Version> {
        self.updates
            .newer()
            .filter(|v| self.settings.update_dismissed != Some(v.to_string()))
    }
}

const ACCENT: egui::Color32 = egui::Color32::from_rgb(255, 138, 48);
const PANEL: egui::Color32 = egui::Color32::from_rgba_premultiplied(15, 17, 22, 246);
const SIDEBAR: egui::Color32 = egui::Color32::from_rgb(21, 24, 31);
const CARD: egui::Color32 = egui::Color32::from_rgb(28, 32, 41);
const TEXT: egui::Color32 = egui::Color32::from_rgb(226, 230, 238);
const WEAK: egui::Color32 = egui::Color32::from_rgb(140, 147, 162);
const GOOD: egui::Color32 = egui::Color32::from_rgb(92, 200, 120);
/// Text on an orange (accent) fill.
const ON_ACCENT: egui::Color32 = egui::Color32::from_rgb(20, 14, 8);
/// The menu's size on a screen 720 points high (its 0.1.0 design).
const MENU_SIZE: egui::Vec2 = egui::vec2(780.0, 470.0);

/// The menu's size in points on a screen of `screen` points: always the same share of the
/// screen as [`MENU_SIZE`] on 720 points, so the UI size changes the text and controls, not the
/// window (never smaller than its design, never wider or taller than the screen).
#[must_use]
pub fn menu_size_for(screen: egui::Vec2) -> egui::Vec2 {
    let wanted = MENU_SIZE * (screen.y / 720.0).max(1.0);
    egui::vec2(wanted.x.min(screen.x * 0.96), wanted.y.min(screen.y * 0.96))
}

fn menu_size(ctx: &egui::Context) -> egui::Vec2 {
    menu_size_for(ctx.viewport_rect().size())
}
const SIDEBAR_W: f32 = 170.0;

/// The menu's style (dark, orange accent, spaced out).
fn style(ctx: &egui::Context) {
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    let mut s = (*ctx.global_style()).clone();
    s.text_styles = [
        (TextStyle::Heading, FontId::new(19.0, Proportional)),
        (TextStyle::Body, FontId::new(14.5, Proportional)),
        (TextStyle::Button, FontId::new(14.5, Proportional)),
        (TextStyle::Small, FontId::new(12.0, Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(13.5, egui::FontFamily::Monospace),
        ),
    ]
    .into();
    s.spacing.item_spacing = egui::vec2(10.0, 9.0);
    s.spacing.button_padding = egui::vec2(14.0, 7.0);
    s.spacing.interact_size.y = 30.0;
    let v = &mut s.visuals;
    v.override_text_color = Some(TEXT);
    v.window_fill = PANEL;
    v.panel_fill = PANEL;
    v.extreme_bg_color = egui::Color32::from_rgb(12, 14, 18);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = egui::Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    let r = egui::CornerRadius::same(7);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(38, 43, 54);
    v.widgets.inactive.bg_fill = egui::Color32::from_rgb(38, 43, 54);
    v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(52, 58, 72);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
    v.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.8);
    v.widgets.noninteractive.bg_stroke =
        egui::Stroke::new(1.0, egui::Color32::from_rgb(40, 45, 56));
    ctx.set_global_style(s);
}

/// A primary button (accent background).
fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .strong()
                .color(egui::Color32::from_rgb(20, 14, 8)),
        )
        .fill(ACCENT)
        .min_size(egui::vec2(230.0, 40.0)),
    )
}

/// A section box.
fn card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(10.0)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(title).heading().strong());
            ui.add_space(2.0);
            body(ui);
        });
    ui.add_space(6.0);
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().color(WEAK));
}

/// Draws the menu; returns what the player asked for in this frame.
pub fn show(ctx: &egui::Context, m: &mut MenuModel, d: MenuData<'_>) -> Vec<MenuAction> {
    let mut actions = Vec::new();
    if !m.open {
        return actions;
    }
    style(ctx);
    egui::Window::new("ucb-menu")
        .title_bar(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .fixed_size(menu_size(ctx))
        .frame(
            egui::Frame::window(&ctx.global_style())
                .fill(PANEL)
                .corner_radius(14.0)
                .inner_margin(egui::Margin::ZERO)
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(48, 54, 66))),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let notice = d.update_notice();
            header(ui, m, d.state, notice);
            // the sidebar's colour down to the footer, however tall the tab is
            let sidebar_bg = ui.painter().add(egui::Shape::Noop);
            let row = ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                sidebar(ui, m, notice.is_some());
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(20, 16))
                    .show(ui, |ui| {
                        ui.set_width(menu_size(ui.ctx()).x - SIDEBAR_W - 40.0);
                        ui.set_min_height(menu_size(ui.ctx()).y - 110.0);
                        ui.spacing_mut().item_spacing = egui::vec2(10.0, 9.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.vertical(|ui| match m.tab {
                                    Tab::Flight => tab_flight(ui, &d, &mut actions),
                                    Tab::Drone => tab_drone(ui, &d, &mut actions),
                                    Tab::Rates => tab_rates(ui, d.settings, &mut actions),
                                    Tab::Controls => tab_controls(ui, m, &d, &mut actions),
                                    Tab::Settings => {
                                        tab_settings(ui, d.settings, d.uncrashed_view, &mut actions)
                                    }
                                    Tab::Updates => tab_updates(ui, m, &d, &mut actions),
                                })
                            });
                    });
            });
            let r = row.response.rect;
            ui.painter().set(
                sidebar_bg,
                egui::Shape::rect_filled(
                    egui::Rect::from_min_size(r.min, egui::vec2(SIDEBAR_W, r.height())),
                    0.0,
                    SIDEBAR,
                ),
            );
            footer(ui, d.updates.installed);
        });
    actions
}

fn header(
    ui: &mut egui::Ui,
    m: &mut MenuModel,
    s: &Uncrashed,
    notice: Option<crate::update::Version>,
) {
    egui::Frame::new()
        .fill(SIDEBAR)
        .corner_radius(egui::CornerRadius {
            nw: 14,
            ne: 14,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.set_width(menu_size(ui.ctx()).x - 40.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Uncrashed")
                        .size(20.0)
                        .strong()
                        .color(ACCENT),
                );
                ui.label(egui::RichText::new("Bridge Mod").size(20.0).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let c = status_color(s);
                    egui::Frame::new()
                        .fill(c.gamma_multiply(0.16))
                        .corner_radius(20.0)
                        .inner_margin(egui::Margin::symmetric(12, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("Uncrashed: {}", status_text(s)))
                                        .color(c)
                                        .strong(),
                                );
                                let (r, _) = ui.allocate_exact_size(
                                    egui::vec2(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(r.center(), 4.5, c);
                            });
                        });
                    if let Some(v) = notice {
                        ui.add_space(10.0);
                        let badge = egui::Button::new(
                            egui::RichText::new(format!("     Update {v} available"))
                                .color(ON_ACCENT)
                                .strong(),
                        )
                        .fill(ACCENT)
                        .corner_radius(20.0)
                        .min_size(egui::vec2(0.0, 28.0));
                        let r = ui.add(badge);
                        // the dot (the font has no round bullet)
                        ui.painter().circle_filled(
                            egui::pos2(r.rect.left() + 16.0, r.rect.center().y),
                            4.0,
                            ON_ACCENT,
                        );
                        if r.clicked() {
                            m.set_tab(Tab::Updates);
                            m.release_shown = Some(v);
                        }
                    }
                });
            });
        });
}

fn sidebar(ui: &mut egui::Ui, m: &mut MenuModel, update_dot: bool) {
    egui::Frame::new()
        .fill(SIDEBAR)
        .inner_margin(egui::Margin::symmetric(10, 14))
        .show(ui, |ui| {
            ui.set_width(SIDEBAR_W - 20.0);
            ui.set_min_height(menu_size(ui.ctx()).y - 110.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.vertical(|ui| {
                for tab in Tab::ALL {
                    let selected = m.tab == tab;
                    let text = egui::RichText::new(tab.label())
                        .size(15.5)
                        .color(if selected { TEXT } else { WEAK });
                    let button = egui::Button::new(text)
                        .fill(if selected {
                            ACCENT.gamma_multiply(0.22)
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .stroke(if selected {
                            egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.8))
                        } else {
                            egui::Stroke::NONE
                        })
                        .min_size(egui::vec2(SIDEBAR_W - 20.0, 36.0))
                        // not in the gamepad's path: the shoulder buttons change tab
                        .sense(egui::Sense::CLICK);
                    let r = ui.add(button);
                    if tab == Tab::Updates && update_dot {
                        let at = egui::pos2(r.rect.right() - 16.0, r.rect.center().y);
                        ui.painter().circle_filled(at, 4.5, ACCENT);
                    }
                    if r.clicked() && !selected {
                        m.set_tab(tab);
                    }
                }
            });
        });
}

fn footer(ui: &mut egui::Ui, installed: crate::update::Version) {
    egui::Frame::new()
        .fill(SIDEBAR)
        .corner_radius(egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 14,
            se: 14,
        })
        .inner_margin(egui::Margin::symmetric(20, 8))
        .show(ui, |ui| {
            ui.set_width(menu_size(ui.ctx()).x - 40.0);
            ui.horizontal(|ui| {
                note(
                    ui,
                    "F11: menu · Gamepad: D-pad, A choose, B close, LB/RB tabs",
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    note(
                        ui,
                        &format!("Mod settings, never written to Uncrashed · v{installed}"),
                    )
                });
            });
        });
}

fn tab_flight(ui: &mut egui::Ui, d: &MenuData<'_>, actions: &mut Vec<MenuAction>) {
    card(ui, "FPV mode", |ui| {
        note(
            ui,
            "The Uncrashed drone takes off 2 m in front of the character; its camera replaces the game's.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if d.flying {
                if primary(ui, "Stop FPV mode").clicked() {
                    actions.push(MenuAction::StopFpv);
                }
            } else if primary(ui, "Start FPV mode").clicked() {
                actions.push(MenuAction::StartFpv);
            }
            if ui
                .add_enabled(
                    d.state.is_settled(),
                    egui::Button::new("Prepare Uncrashed").min_size(egui::vec2(0.0, 40.0)),
                )
                .on_hover_text("Launch Uncrashed without taking off")
                .clicked()
            {
                actions.push(MenuAction::Prepare);
            }
            let running = matches!(d.state, Uncrashed::Starting | Uncrashed::Ready);
            if ui
                .add_enabled(
                    running && !d.flying,
                    egui::Button::new("Close Uncrashed").min_size(egui::vec2(0.0, 40.0)),
                )
                .on_hover_text(
                    "Close Uncrashed to get its memory back (relaunched at the next flight)",
                )
                .clicked()
            {
                actions.push(MenuAction::CloseUncrashed);
            }
        });
    });
    card(ui, "Uncrashed", |ui| {
        ui.label(egui::RichText::new(status_text(d.state)).color(status_color(d.state)));
        let binding_label = d
            .settings
            .fpv_toggle
            .as_ref()
            .map_or_else(|| "none (Controls tab)".to_owned(), binding::label);
        ui.label(format!("FPV mode control: {binding_label}"));
    });
}

/// The mark under the drone that flies.
pub const FLYING_BADGE: &str = "FLYING";

/// Width of a drone card: five per row.
const CARD_W: f32 = 100.0;
/// The picture's cell in a card.
const PICTURE: egui::Vec2 = egui::vec2(CARD_W - 12.0, 60.0);
/// Widest picture decoded, in pixels: the cell at the largest screen and menu size.
pub const PICTURE_PX: usize = 512;

/// The size of a picture of size `image` fitted into `room`, its proportions kept.
#[must_use]
pub fn fitted(image: egui::Vec2, room: egui::Vec2) -> egui::Vec2 {
    if image.x <= 0.0 || image.y <= 0.0 {
        return room;
    }
    image * (room.x / image.x).min(room.y / image.y)
}

/// How a drone card answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// The drone flying: outlined, marked.
    Flying,
    /// A click chooses it.
    Choosable,
}

/// A drone: picture on top (a dark cell while none), name, then the flying mark or `caption`.
/// The whole card is the button.
fn drone_card(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    picture: Option<&egui::TextureHandle>,
    name: &str,
    caption: &str,
    pick: Pick,
) -> Option<egui::Response> {
    let stroke = match pick {
        Pick::Flying => egui::Stroke::new(2.0, ACCENT),
        _ => egui::Stroke::new(1.0, egui::Color32::from_rgb(44, 50, 62)),
    };
    let frame = egui::Frame::new()
        .fill(CARD)
        .corner_radius(10.0)
        .stroke(stroke)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(CARD_W - 12.0);
            ui.vertical_centered(|ui| {
                let (cell, _) = ui.allocate_exact_size(PICTURE, egui::Sense::hover());
                match picture {
                    Some(t) => {
                        let size = fitted(t.size_vec2(), PICTURE);
                        egui::Image::new(t)
                            .corner_radius(4.0)
                            .paint_at(ui, egui::Rect::from_center_size(cell.center(), size));
                    }
                    None => {
                        ui.painter()
                            .rect_filled(cell, 6.0, egui::Color32::from_rgb(20, 23, 29));
                    }
                }
                ui.add(
                    egui::Label::new(egui::RichText::new(name).size(12.0))
                        .selectable(false)
                        .truncate(),
                );
                if pick == Pick::Flying {
                    ui.label(
                        egui::RichText::new(FLYING_BADGE)
                            .small()
                            .strong()
                            .color(ACCENT),
                    );
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(caption).small().color(WEAK))
                            .selectable(false)
                            .truncate(),
                    );
                }
            });
        });
    (pick == Pick::Choosable).then(|| {
        let id = ui.id().with(("ucb-drone", id));
        let r = ui
            .interact(frame.response.rect, id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        // reached with the gamepad: outlined
        if r.has_focus() {
            ui.painter().rect_stroke(
                frame.response.rect,
                10.0,
                egui::Stroke::new(2.0, ACCENT.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
        }
        r
    })
}

/// Cards in rows sized to the panel (a frame does not wrap by itself).
fn card_rows<T>(ui: &mut egui::Ui, items: &[T], mut each: impl FnMut(&mut egui::Ui, &T)) {
    const GAP: f32 = 10.0;
    let per_row = ((ui.available_width() + GAP) / (CARD_W + GAP))
        .floor()
        .max(1.0) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
    for line in items.chunks(per_row) {
        ui.horizontal(|ui| {
            for item in line {
                each(ui, item);
            }
        });
    }
}

/// The name of the drone flying.
fn flying_name(d: &MenuData<'_>) -> String {
    if let Some(name) = crate::config::user_build_of(d.settings.drone.as_deref()) {
        return name.to_owned();
    }
    match d.settings.drone.as_deref() {
        Some(row) => d
            .presets
            .iter()
            .find(|c| c.preset.row == row)
            .map_or_else(|| row.to_owned(), |c| c.preset.name.clone()),
        None => d
            .drones
            .iter()
            .find(|c| c.entry.current)
            .map_or_else(|| CURRENT_BUILD.to_owned(), |c| c.entry.name.clone()),
    }
}

/// The card of the build selected in Uncrashed when the builds could not be read.
const CURRENT_BUILD: &str = "Current Uncrashed build";

fn tab_drone(ui: &mut egui::Ui, d: &MenuData<'_>, actions: &mut Vec<MenuAction>) {
    let chosen = d.settings.drone.as_deref();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("Flying: {}", flying_name(d)))
                .size(16.0)
                .strong()
                .color(ACCENT),
        );
        note(ui, "  Click a drone to fly it.");
    });
    card(ui, "Official drones", |ui| {
        if d.presets.is_empty() {
            note(
                ui,
                "Uncrashed's official drones are listed once Uncrashed has started.",
            );
            if ui.button("Start Uncrashed").clicked() {
                actions.push(MenuAction::Prepare);
            }
            return;
        }
        card_rows(ui, d.presets, |ui, c| {
            let row = c.preset.row.as_str();
            let pick = if chosen == Some(row) {
                Pick::Flying
            } else {
                Pick::Choosable
            };
            if drone_card(
                ui,
                ("official", row),
                c.icon.as_ref(),
                &c.preset.name,
                "Official",
                pick,
            )
            .is_some_and(|r| r.clicked())
            {
                actions.push(MenuAction::ChooseDrone(Some(row.to_owned())));
            }
        });
    });
    card(ui, "My builds", |ui| {
        note(ui, "Loaded by Uncrashed itself, as in its own drone menu.");
        let current = if chosen.is_none() {
            Pick::Flying
        } else {
            Pick::Choosable
        };
        if d.drones.iter().all(|c| !c.entry.current)
            && drone_card(
                ui,
                "current",
                None,
                CURRENT_BUILD,
                "Selected in Uncrashed",
                current,
            )
            .is_some_and(|r| r.clicked())
        {
            actions.push(MenuAction::ChooseDrone(None));
        }
        card_rows(ui, d.drones, |ui, c| {
            let mine = crate::config::user_build_choice(&c.entry.name);
            let pick = if chosen == Some(mine.as_str()) {
                Pick::Flying
            } else if c.entry.current && chosen.is_none() {
                current
            } else {
                Pick::Choosable
            };
            let caption = if c.entry.current {
                "Selected in Uncrashed"
            } else {
                "Saved build"
            };
            if drone_card(
                ui,
                ("build", &c.entry.name),
                c.texture.as_ref(),
                &c.entry.name,
                caption,
                pick,
            )
            .is_some_and(|r| r.clicked())
            {
                // the build selected in Uncrashed follows it; another one is asked by name
                actions.push(MenuAction::ChooseDrone((!c.entry.current).then_some(mine)));
            }
        });
    });
}

/// Uncrashed's rates types (`ERatesType`), in its order.
pub const RATES_TYPE_NAMES: [&str; 5] = ["Betaflight", "Actual", "Raceflight", "Kiss", "Quickrate"];

/// One rates column: values in Uncrashed's units (those its rates screen shows).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateColumn {
    pub label: &'static str,
    pub max: f32,
    pub speed: f64,
    pub decimals: usize,
    pub default: f32,
}

const fn col(
    label: &'static str,
    max: f32,
    speed: f64,
    decimals: usize,
    default: f32,
) -> RateColumn {
    RateColumn {
        label,
        max,
        speed,
        decimals,
        default,
    }
}

/// The three columns of a type, in the order `[rc_rate, rate, expo]`; Betaflight's names and
/// defaults. Betaflight and Actual are confirmed by Uncrashed's values (RE notes § 14); the units
/// of Raceflight, Kiss and Quickrate follow Betaflight's screen, unverified.
#[must_use]
pub fn rate_columns(kind: i32) -> [RateColumn; 3] {
    let ratio = |l, d| col(l, 2.55, 0.01, 2, d);
    let unit = |l, d| col(l, 1.0, 0.005, 2, d);
    let degs = |l, d| col(l, 2000.0, 2.0, 0, d);
    match kind {
        1 => [
            degs("Center sensitivity", 70.0),
            degs("Max rate", 670.0),
            unit("Expo", 0.54),
        ],
        2 => [
            degs("Rate", 370.0),
            col("Acro+", 255.0, 1.0, 0, 80.0),
            col("Expo", 100.0, 1.0, 0, 50.0),
        ],
        3 => [
            ratio("RC rate", 1.0),
            unit("Rate", 0.7),
            unit("RC curve", 0.0),
        ],
        4 => [
            ratio("RC rate", 1.0),
            degs("Max rate", 670.0),
            unit("Expo", 0.0),
        ],
        _ => [
            ratio("RC rate", 1.0),
            unit("Super rate", 0.7),
            unit("RC expo", 0.0),
        ],
    }
}

/// Changes the rates type; the values of another type mean nothing in this one, so all axes
/// take the new type's defaults. `false` if it was already that type.
pub fn set_rates_type(r: &mut crate::uncrashed_files::Rates, kind: i32) -> bool {
    if r.kind == kind {
        return false;
    }
    let [c, s, e] = rate_columns(kind).map(|c| c.default);
    let axis = crate::uncrashed_files::AxisRates {
        rc_rate: c,
        rate: s,
        expo: e,
    };
    r.kind = kind;
    (r.roll, r.pitch, r.yaw) = (axis, axis, axis);
    true
}

fn drag(v: &mut f32, c: RateColumn) -> egui::DragValue<'_> {
    egui::DragValue::new(v)
        .range(0.0..=c.max)
        .speed(c.speed)
        .fixed_decimals(c.decimals)
}

fn tab_rates(ui: &mut egui::Ui, r: &mut Settings, actions: &mut Vec<MenuAction>) {
    let Some(rates) = r.rates.as_mut() else {
        card(ui, "Rates", |ui| {
            ui.label("Uncrashed rates not found.");
            if ui.button("Import from Uncrashed").clicked() {
                actions.push(MenuAction::ReimportRates);
            }
        });
        return;
    };
    let mut changed = false;
    card(ui, "Drone rates", |ui| {
        if !rates.preset.is_empty() {
            note(
                ui,
                &format!(
                    "Imported from Uncrashed (preset \"{}\"), now kept by the mod.",
                    rates.preset
                ),
            );
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Type").color(WEAK));
            let current = usize::try_from(rates.kind)
                .ok()
                .and_then(|k| RATES_TYPE_NAMES.get(k))
                .copied()
                .unwrap_or("Betaflight");
            let mut kind = rates.kind;
            egui::ComboBox::from_id_salt("ucb-rates-type")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (k, name) in (0..).zip(RATES_TYPE_NAMES) {
                        ui.selectable_value(&mut kind, k, name);
                    }
                });
            changed |= set_rates_type(rates, kind);
        });
        ui.add_space(4.0);
        let cols = rate_columns(rates.kind);
        egui::Grid::new("ucb-rates")
            .num_columns(4)
            .spacing(egui::vec2(18.0, 10.0))
            .show(ui, |ui| {
                ui.label("");
                for c in cols {
                    ui.label(egui::RichText::new(c.label).color(WEAK));
                }
                ui.end_row();
                for (name, axis) in [
                    ("Roll", &mut rates.roll),
                    ("Pitch", &mut rates.pitch),
                    ("Yaw", &mut rates.yaw),
                ] {
                    ui.label(egui::RichText::new(name).strong());
                    changed |= ui.add(drag(&mut axis.rc_rate, cols[0])).changed();
                    changed |= ui.add(drag(&mut axis.rate, cols[1])).changed();
                    changed |= ui.add(drag(&mut axis.expo, cols[2])).changed();
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let unit = col("", 1.0, 0.005, 2, 0.0);
            for (name, v) in [
                ("Throttle mid", &mut rates.throttle_mid),
                ("Hover point", &mut rates.throttle_hover),
                ("Throttle expo", &mut rates.throttle_expo),
            ] {
                ui.label(egui::RichText::new(name).strong());
                changed |= ui.add(drag(v, unit)).changed();
                ui.add_space(14.0);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Re-import from Uncrashed").clicked() {
                actions.push(MenuAction::ReimportRates);
            }
            note(ui, "Drag, or double-click to type a value.");
        });
    });
    if changed {
        actions.push(MenuAction::SaveSettings);
    }
    note(
        ui,
        "Applied to the drone at each takeoff, and right away during a flight.",
    );
}

/// The device choice that leaves the devices to Uncrashed.
pub const UNCRASHED_READS: &str = "Uncrashed's own settings";

fn tab_controls(ui: &mut egui::Ui, m: &MenuModel, d: &MenuData<'_>, actions: &mut Vec<MenuAction>) {
    let r = &*d.settings;
    let fpv_capture = m.capturing.is_some() && m.capture_slot.is_none();
    card(ui, "Start / stop FPV mode", |ui| {
        ui.horizontal(|ui| {
            ui.label("Control:");
            ui.label(
                egui::RichText::new(
                    r.fpv_toggle
                        .as_ref()
                        .map_or_else(|| "none".into(), binding::label),
                )
                .strong()
                .color(ACCENT),
            );
        });
        if fpv_capture {
            ui.label(egui::RichText::new("Press a key or button, or flip a switch…").color(ACCENT));
            note(ui, "Esc: cancel");
        } else {
            ui.horizontal(|ui| {
                if ui.button("Assign…").clicked() {
                    actions.push(MenuAction::Assign);
                }
                if ui
                    .add_enabled(r.fpv_toggle.is_some(), egui::Button::new("Clear"))
                    .clicked()
                {
                    actions.push(MenuAction::ClearBinding);
                }
            });
            note(
                ui,
                "Key or button: each press toggles. Radio switch: its position is the mode.",
            );
        }
        if let Some(text) = &m.message {
            ui.label(egui::RichText::new(text).italics());
        }
    });
    card(ui, "Flight device", |ui| {
        let chosen = r.controls.device.as_deref();
        if ui
            .selectable_label(chosen.is_none(), UNCRASHED_READS)
            .clicked()
            && chosen.is_some()
        {
            actions.push(MenuAction::ChooseDevice(None));
        }
        let mut names: Vec<(String, bool)> =
            d.pads.iter().map(|p| (p.device.clone(), true)).collect();
        names.dedup();
        if let Some(c) = chosen
            && !names.iter().any(|(n, _)| n == c)
        {
            names.push((c.to_owned(), false));
        }
        for (name, connected) in &names {
            let text = if *connected {
                name.clone()
            } else {
                format!("{name} (not connected)")
            };
            if ui.selectable_label(chosen == Some(name), text).clicked() && chosen != Some(name) {
                actions.push(MenuAction::ChooseDevice(Some(name.clone())));
            }
        }
        if names.is_empty() {
            note(ui, "No gamepad or radio connected.");
        }
        note(
            ui,
            "The device that flies the drone. Its mapping is taken from Uncrashed the first time, then it is the mod's own.",
        );
    });
    let Some((device, c)) = r.controls.active() else {
        return;
    };
    let live = controls::sample(device, c, d.pads);
    let waiting = |slot: Slot| m.capturing.is_some() && m.capture_slot == Some(slot);
    card(ui, "Sticks", |ui| {
        ui.horizontal(|ui| {
            ui.label("Mode");
            for n in 1..=4u8 {
                if ui
                    .selectable_label(c.mode == n, format!("Mode {n}"))
                    .clicked()
                    && c.mode != n
                {
                    actions.push(MenuAction::SetMode(n));
                }
            }
        });
        for (i, a) in c.axes.iter().enumerate() {
            let slot = Slot::Axis(i);
            ui.horizontal(|ui| {
                ui.add_sized([64.0, 18.0], egui::Label::new(controls::STICKS[i]));
                stick_bar(ui, live.map(|s| s.axes[i]), i == 0);
                if waiting(slot) {
                    ui.label(egui::RichText::new(slot.gesture()).color(ACCENT));
                    return;
                }
                ui.add_sized(
                    [56.0, 18.0],
                    egui::Label::new(
                        a.index
                            .map_or_else(|| "none".into(), |n| format!("axis {}", n + 1)),
                    ),
                );
                let mut inv = a.invert;
                if ui.checkbox(&mut inv, "Invert").changed() {
                    actions.push(MenuAction::ToggleInvert(i));
                }
                if ui.button("Assign").clicked() {
                    actions.push(MenuAction::AssignControl(slot));
                }
            });
        }
        if m.calibrating.is_some() {
            ui.label(
                egui::RichText::new(
                    "Move every stick to all its ends, then let them go (throttle down) and press Done.",
                )
                .color(ACCENT),
            );
            ui.horizontal(|ui| {
                if ui.button("Done").clicked() {
                    actions.push(MenuAction::FinishCalibration);
                }
                if ui.button("Cancel").clicked() {
                    actions.push(MenuAction::CancelCalibration);
                }
            });
        } else if ui.button("Calibrate").clicked() {
            actions.push(MenuAction::StartCalibration);
        }
        if live.is_none() {
            note(ui, &format!("{device} is not connected."));
        }
    });
    card(ui, "Buttons", |ui| {
        let rows = [
            (Slot::Arm, &c.arm, live.map(|s| s.arm)),
            (Slot::Turtle, &c.turtle, live.map(|s| s.turtle)),
            (Slot::Reset, &c.reset, live.map(|s| s.reset)),
            (
                Slot::SaveLocation,
                &c.save_location,
                live.map(|s| s.save_location),
            ),
        ];
        for (slot, b, on) in rows {
            ui.horizontal(|ui| {
                ui.add_sized([120.0, 18.0], egui::Label::new(slot.name()));
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                let fill = if on == Some(true) {
                    ACCENT
                } else {
                    egui::Color32::from_rgb(52, 58, 70)
                };
                ui.painter().circle_filled(dot.center(), 5.0, fill);
                if waiting(slot) {
                    ui.label(egui::RichText::new(slot.gesture()).color(ACCENT));
                    return;
                }
                ui.add_sized(
                    [170.0, 18.0],
                    egui::Label::new(b.as_ref().map_or_else(|| "none".into(), binding::label))
                        .truncate(),
                );
                if ui.button("Assign").clicked() {
                    actions.push(MenuAction::AssignControl(slot));
                }
                if ui
                    .add_enabled(b.is_some(), egui::Button::new("Clear"))
                    .clicked()
                {
                    actions.push(MenuAction::ClearControl(slot));
                }
            });
        }
        note(
            ui,
            "Reset: a first press resets after a crash, a second press within 3 s brings the drone back to its takeoff point.",
        );
    });
    if m.capture_slot.is_some() {
        note(ui, "Esc: cancel the assignment");
    }
    if let Some(text) = &m.controls_message {
        ui.label(egui::RichText::new(text).italics());
    }
    if ui.button("Take the mapping from Uncrashed again").clicked() {
        actions.push(MenuAction::ReimportControls);
    }
}

/// A stick's live position: from the centre (throttle: from the left); dashes when unknown.
fn stick_bar(ui: &mut egui::Ui, value: Option<f32>, throttle: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(120.0, 10.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 3.0, egui::Color32::from_rgb(20, 23, 29));
    let Some(v) = value else { return };
    let v = v.clamp(-1.0, 1.0);
    let x = r.left() + (v + 1.0) / 2.0 * r.width();
    let from = if throttle { r.left() } else { r.center().x };
    let fill = egui::Rect::from_x_y_ranges(from.min(x)..=from.max(x), r.y_range());
    p.rect_filled(fill, 3.0, ACCENT);
    if !throttle {
        p.line_segment(
            [
                egui::pos2(r.center().x, r.top()),
                egui::pos2(r.center().x, r.bottom()),
            ],
            egui::Stroke::new(1.0, WEAK),
        );
    }
}

/// The field of view shown before any is known (Uncrashed's never seen).
const DEFAULT_FOV_DEG: f32 = 120.0;
/// The camera angle shown before any is known.
const DEFAULT_CAM_ANGLE_DEG: f32 = 25.0;

/// One FPV view setting, a row of a three-column grid: a slider over the mod's value
/// (Uncrashed's or `default` until set), and Uncrashed's value as a button that takes it back.
#[allow(clippy::too_many_arguments)]
fn view_setting(
    ui: &mut egui::Ui,
    label: &str,
    setting: &mut Option<f32>,
    uncrashed: Option<f32>,
    default: f32,
    range: std::ops::RangeInclusive<f32>,
    shown: fn(f32) -> String,
    actions: &mut Vec<MenuAction>,
) {
    {
        ui.label(label);
        let mut v = setting.or(uncrashed).unwrap_or(default);
        let resp = ui.add(
            egui::Slider::new(&mut v, range)
                .show_value(true)
                .custom_formatter(move |v, _| shown(v as f32)),
        );
        if resp.changed() {
            *setting = Some(v);
        }
        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
            actions.push(MenuAction::SaveSettings);
        }
        if let Some(u) = uncrashed
            && ui
                .button(format!("Uncrashed: {}", shown(u)))
                .on_hover_text("Use Uncrashed's value")
                .clicked()
        {
            *setting = Some(u);
            actions.push(MenuAction::SaveSettings);
        }
        ui.end_row();
    }
}

/// One choice among a few, a row of a three-column grid like [`view_setting`].
fn choice_setting<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    label: &str,
    setting: &mut Option<T>,
    uncrashed: Option<T>,
    options: &[(T, &str)],
    actions: &mut Vec<MenuAction>,
) {
    ui.label(label);
    let current = setting.or(uncrashed);
    ui.horizontal(|ui| {
        // tight: the choices share one grid cell
        ui.spacing_mut().button_padding = egui::vec2(8.0, 5.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        for &(v, name) in options {
            if ui.selectable_label(current == Some(v), name).clicked() {
                *setting = Some(v);
                actions.push(MenuAction::SaveSettings);
            }
        }
    });
    let name = |v: T| options.iter().find(|o| o.0 == v).map_or("?", |o| o.1);
    if let Some(u) = uncrashed
        && ui
            .button(format!("Uncrashed: {}", name(u)))
            .on_hover_text("Use Uncrashed's value")
            .clicked()
    {
        *setting = Some(u);
        actions.push(MenuAction::SaveSettings);
    }
    ui.end_row();
}

/// Uncrashed's propeller damage levels (`EDamageSensitivity`).
const DAMAGE_LEVELS: [(u8, &str); 4] = [(0, "None"), (1, "Low"), (2, "Medium"), (3, "High")];

/// The rows of the Flight card.
fn flight_rows(
    ui: &mut egui::Ui,
    r: &mut Settings,
    view: UncrashedView,
    actions: &mut Vec<MenuAction>,
) {
    choice_setting(
        ui,
        "Propeller damage",
        &mut r.damage,
        view.damage,
        &DAMAGE_LEVELS,
        actions,
    );
    choice_setting(
        ui,
        "Infinite battery",
        &mut r.infinite_battery,
        view.infinite_battery,
        &[(false, "Off"), (true, "On")],
        actions,
    );
    view_setting(
        ui,
        "Drone volume",
        &mut r.drone_volume,
        view.volume,
        1.0,
        0.0..=1.0,
        |v| format!("{:.0} %", v * 100.0),
        actions,
    );
}

/// The rows of the FPV view card.
fn fpv_view_rows(
    ui: &mut egui::Ui,
    r: &mut Settings,
    view: UncrashedView,
    actions: &mut Vec<MenuAction>,
) {
    view_setting(
        ui,
        "Field of view",
        &mut r.fov_deg,
        view.fov_deg,
        DEFAULT_FOV_DEG,
        60.0..=150.0,
        |v| format!("{v:.0}°"),
        actions,
    );
    // an official drone: Uncrashed does not set its lens, and draws it at full strength
    let lens = view.lens.or(view.fov_deg.map(|_| 1.0));
    view_setting(
        ui,
        "Lens distortion",
        &mut r.lens_strength,
        lens,
        1.0,
        0.0..=1.5,
        |v| format!("{:.0} %", v * 100.0),
        actions,
    );
    view_setting(
        ui,
        "Camera angle",
        &mut r.cam_angle_deg,
        view.cam_angle_deg,
        DEFAULT_CAM_ANGLE_DEG,
        0.0..=60.0,
        |v| format!("{v:.0}°"),
        actions,
    );
    choice_setting(
        ui,
        "Video",
        &mut r.analog_video,
        view.analog_video,
        &[(false, "Digital"), (true, "Analog")],
        actions,
    );
}

/// Warning colour (the launch with the game).
const WARNING: egui::Color32 = egui::Color32::from_rgb(255, 170, 60);

/// When Uncrashed is closed and launched besides the FPV mode.
fn background_rows(ui: &mut egui::Ui, r: &mut Settings, actions: &mut Vec<MenuAction>) {
    use crate::lifecycle::{DEFAULT_IDLE_MINUTES, IDLE_MINUTES};
    ui.horizontal(|ui| {
        let mut on = r.close_after_min.is_some();
        if ui
            .checkbox(&mut on, "Close Uncrashed after")
            .on_hover_text("Uncrashed, left running without FPV mode, is closed to free its memory")
            .changed()
        {
            r.close_after_min = on.then_some(DEFAULT_IDLE_MINUTES);
            actions.push(MenuAction::SaveSettings);
        }
        let mut minutes = r.close_after_min.unwrap_or(DEFAULT_IDLE_MINUTES);
        let resp = ui.add_enabled(
            on,
            egui::DragValue::new(&mut minutes)
                .range(IDLE_MINUTES)
                .suffix(" min"),
        );
        if on && resp.changed() {
            r.close_after_min = Some(minutes);
        }
        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
            actions.push(MenuAction::SaveSettings);
        }
        ui.label("without FPV mode");
    });
    ui.add_space(6.0);
    if ui
        .checkbox(&mut r.launch_with_game, "Launch Uncrashed with GTA")
        .on_hover_text(
            "Uncrashed starts as soon as your game is loaded: the first flight is instant",
        )
        .changed()
    {
        actions.push(MenuAction::SaveSettings);
    }
    ui.label(
        egui::RichText::new(
            "⚠ Warning: Uncrashed then runs beside GTA for the whole session, even when you do not fly, \
             and uses a lot of memory, processor and graphics card. Only turn it on if your PC runs \
             both games at once with ease.",
        )
        .color(WARNING),
    );
    note(
        ui,
        "Off by default. Close Uncrashed any time from the Flight tab.",
    );
}

/// One line of release notes.
fn note_line(ui: &mut egui::Ui, line: &crate::update::Line) {
    use crate::update::Line;
    match line {
        Line::Heading(t) => {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(t).size(15.0).strong().color(TEXT));
        }
        Line::Bullet { title, text } => {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (r, _) = ui.allocate_exact_size(egui::vec2(6.0, 18.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(egui::pos2(r.center().x, r.top() + 10.0), 2.8, ACCENT);
                let mut job = egui::text::LayoutJob::default();
                let body = egui::FontId::proportional(14.0);
                if let Some(t) = title {
                    // the lead-in in the menu's strong text colour
                    job.append(
                        &format!("{t}: "),
                        0.0,
                        egui::TextFormat::simple(body.clone(), egui::Color32::WHITE),
                    );
                }
                job.append(text, 0.0, egui::TextFormat::simple(body, WEAK));
                job.wrap.max_width = ui.available_width();
                ui.add(egui::Label::new(job).wrap());
            });
        }
        Line::Text(t) => {
            ui.add(egui::Label::new(egui::RichText::new(t).color(WEAK)).wrap());
        }
    }
}

/// The Updates tab: the versions on the left, the chosen one's notes on the right.
fn tab_updates(
    ui: &mut egui::Ui,
    m: &mut MenuModel,
    d: &MenuData<'_>,
    actions: &mut Vec<MenuAction>,
) {
    use crate::update::Status;
    let u = d.updates;
    let newer = u.newer();
    let (status, color) = match u.status {
        Status::Checking => ("Looking for updates…".to_string(), WEAK),
        Status::Unreachable => (
            "GitHub could not be reached: the notes of your version only".to_string(),
            WEAK,
        ),
        Status::Checked { newer: None } => (
            format!("You have the latest version ({})", u.installed),
            GOOD,
        ),
        Status::Checked { newer: Some(v) } => (
            format!("Version {v} is available (you have {})", u.installed),
            ACCENT,
        ),
    };
    ui.label(egui::RichText::new(status).color(color).strong());
    let shown = m
        .release_shown
        .and_then(|v| u.releases.iter().find(|r| r.version == v))
        .or_else(|| u.releases.first());
    let height = (menu_size(ui.ctx()).y - 170.0).max(200.0);
    // the columns' inner widths: the list's, then what is left for the notes (margins taken off)
    const LIST_W: f32 = 120.0;
    let notes_w = (ui.available_width() - LIST_W - 16.0 - 12.0 - 32.0).max(200.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        // the versions
        egui::Frame::new()
            .fill(CARD)
            .corner_radius(10.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(LIST_W);
                    ui.set_min_height(height);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for r in u.releases.iter() {
                        let selected = shown.is_some_and(|s| s.version == r.version);
                        let (tag, tag_color) = if r.version > u.installed {
                            ("new", ACCENT)
                        } else if r.version == u.installed {
                            ("installed", GOOD)
                        } else {
                            ("", WEAK)
                        };
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            &r.version.to_string(),
                            0.0,
                            egui::TextFormat::simple(egui::FontId::proportional(15.5), TEXT),
                        );
                        if !tag.is_empty() {
                            job.append(
                                &format!("\n{tag}"),
                                0.0,
                                egui::TextFormat::simple(
                                    egui::FontId::proportional(12.0),
                                    tag_color,
                                ),
                            );
                        }
                        let button = egui::Button::new(job)
                            .fill(if selected {
                                ACCENT.gamma_multiply(0.18)
                            } else {
                                egui::Color32::TRANSPARENT
                            })
                            .stroke(egui::Stroke::NONE)
                            .min_size(egui::vec2(LIST_W, 40.0));
                        if ui.add(button).clicked() {
                            m.release_shown = Some(r.version);
                        }
                    }
                });
            });
        // the notes
        egui::Frame::new()
            .fill(CARD)
            .corner_radius(10.0)
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(notes_w);
                    ui.set_min_height(height - 8.0);
                    let Some(r) = shown else {
                        ui.label(egui::RichText::new("No release notes").color(WEAK));
                        return;
                    };
                    let title = if r.version > u.installed {
                        format!("What's new in {}", r.version)
                    } else {
                        format!("Version {}", r.version)
                    };
                    ui.label(egui::RichText::new(title).size(17.0).strong().color(TEXT));
                    if !r.date.is_empty() {
                        ui.label(egui::RichText::new(&r.date).size(12.5).color(WEAK));
                    }
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("release-notes")
                        .max_height(height - 112.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            for line in &r.lines {
                                note_line(ui, line);
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if let Some(v) = newer {
                            if primary(ui, "Open the releases page").clicked() {
                                actions.push(MenuAction::OpenReleases);
                            }
                            if d.update_notice().is_some() && ui.button("Later").clicked() {
                                actions.push(MenuAction::DismissUpdate(v));
                            }
                        } else if ui.button("Releases page").clicked() {
                            actions.push(MenuAction::OpenReleases);
                        }
                    });
                });
            });
    });
}

fn tab_settings(
    ui: &mut egui::Ui,
    r: &mut Settings,
    view: UncrashedView,
    actions: &mut Vec<MenuAction>,
) {
    card(ui, "FPV view", |ui| {
        egui::Grid::new("fpv-view")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| fpv_view_rows(ui, r, view, actions));
        note(
            ui,
            "Taken from Uncrashed at the first flight, then the mod's own. Uncrashed's settings are never changed.",
        );
    });

    card(ui, "Flight", |ui| {
        egui::Grid::new("flight")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| flight_rows(ui, r, view, actions));
        note(
            ui,
            "Taken from Uncrashed at the first flight, then the mod's own. Uncrashed's settings are never changed.",
        );
    });
    card(ui, "Uncrashed in the background", |ui| {
        background_rows(ui, r, actions)
    });
    card(ui, "Interface", |ui| {
        ui.horizontal(|ui| {
            ui.label("Menu and message size");
            let resp = ui.add(
                egui::Slider::new(&mut r.ui_scale, 0.75..=1.3)
                    .step_by(0.05)
                    .show_value(true)
                    .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                    .custom_parser(|s| {
                        s.trim_end_matches('%')
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .map(|v| v / 100.0)
                    }),
            );
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                actions.push(MenuAction::SaveSettings);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::PadSnapshot;

    #[test]
    fn state_shown_by_the_menu() {
        let cases = [
            (Uncrashed::Idle, "not started yet"),
            (Uncrashed::NotInstalled, "not found in Steam"),
            (Uncrashed::Starting, "starting…"),
            (Uncrashed::Ready, "ready"),
            (Uncrashed::Refused("m".into()), "refused: m"),
            (
                Uncrashed::Incompatible("m".into()),
                "incompatible: m",
            ),
            (Uncrashed::Lost("m".into()), "stopped: m"),
        ];
        for (s, expected) in cases {
            assert_eq!(status_text(&s), expected);
        }
    }

    fn radio(buttons: &[bool]) -> PadSnapshot {
        PadSnapshot {
            device: "Radio".into(),
            axes: vec![],
            buttons: buttons.to_vec(),
        }
    }

    #[test]
    fn rejected_assignment_shows_a_message() {
        let mut m = MenuModel {
            open: true,
            ..MenuModel::default()
        };
        m.start_capture(vec![], vec![]);
        assert_eq!(m.capture_step(&[], &[0x79]), None);
        assert!(
            m.message.as_deref().is_some_and(|t| t.contains("reserved")),
            "{:?}",
            m.message
        );
        assert!(m.capturing.is_some(), "still waiting for another key");
        // a key already held at the start (Enter on "Assign…") does not count
        m.start_capture(vec![radio(&[false])], vec![0x0D]);
        assert_eq!(m.capture_step(&[radio(&[false])], &[0x0D]), None);
        assert_eq!(
            m.capture_step(&[radio(&[true])], &[0x0D]),
            Some(Binding::Button {
                device: "Radio".into(),
                index: 0
            })
        );
        assert!(m.capturing.is_none());
        // Escape cancels
        m.start_capture(vec![], vec![]);
        assert_eq!(m.capture_step(&[], &[0x1B]), None);
        assert!(m.capturing.is_none());
    }

    #[test]
    fn closing_the_menu_cancels_the_assignment() {
        let mut m = MenuModel::default();
        m.toggle();
        assert!(m.open);
        m.start_capture(vec![], vec![]);
        m.toggle();
        assert!(!m.open && m.capturing.is_none());
    }

    /// The rectangle of a drawn text.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], wanted: &str) -> Option<egui::Rect> {
        fn find_in(s: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
            match s {
                egui::Shape::Text(t) if t.galley.text() == wanted => Some(t.visual_bounding_rect()),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find_in(s, wanted)),
                _ => None,
            }
        }
        shapes.iter().find_map(|c| find_in(&c.shape, wanted))
    }

    /// The player's name for the mod, in the menu's header.
    #[test]
    fn header_names_the_mod() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        image(&ctx, &mut m, &mut r, vec![]);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        let name = text_rect(&shapes, "Uncrashed").expect("Uncrashed");
        let rest = text_rect(&shapes, "Bridge Mod").expect("Bridge Mod");
        assert!(rest.left() > name.right(), "one line: Uncrashed Bridge Mod");
        assert!(text_rect(&shapes, "FPV · GTA VI").is_none());
    }

    /// One off-screen menu frame; returns the drawn shapes and the actions.
    fn image(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        events: Vec<egui::Event>,
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<MenuAction>) {
        image_with(ctx, m, r, events, &[])
    }

    /// [`image`] with Uncrashed's official drones known.
    fn image_with(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        events: Vec<egui::Event>,
        presets: &[PresetCard],
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<MenuAction>) {
        image_full(ctx, m, r, events, presets, &[])
    }

    /// [`image_with`] with the player's builds known.
    fn image_full(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        events: Vec<egui::Event>,
        presets: &[PresetCard],
        drones: &[DroneCard],
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<MenuAction>) {
        image_all(ctx, m, r, events, presets, drones, &[])
    }

    /// [`image_full`] with devices connected.
    fn image_all(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        events: Vec<egui::Event>,
        presets: &[PresetCard],
        drones: &[DroneCard],
        pads: &[PadSnapshot],
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<MenuAction>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events,
            // time moves on (scroll animations)
            time: Some(f64::from(FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) / 60.0),
            ..egui::RawInput::default()
        };
        let mut actions = Vec::new();
        let updates = crate::update::Updates::new().view().clone();
        let mut out = ctx.run_ui(input, |ui| {
            actions = show(
                ui.ctx(),
                m,
                MenuData {
                    updates: &updates,
                    state: &Uncrashed::Ready,
                    flying: false,
                    settings: r,
                    drones,
                    presets,
                    pads,
                    uncrashed_view: UncrashedView {
                        fov_deg: Some(135.0),
                        lens: Some(0.8),
                        damage: Some(2),
                        infinite_battery: Some(false),
                        cam_angle_deg: Some(25.0),
                        volume: Some(0.6),
                        analog_video: Some(true),
                    },
                },
            );
        });
        out.textures_delta.clear();
        (out.shapes, actions)
    }

    fn click(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        at: egui::Pos2,
    ) -> Vec<MenuAction> {
        click_with(ctx, m, r, at, &[])
    }

    fn click_with(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        at: egui::Pos2,
        presets: &[PresetCard],
    ) -> Vec<MenuAction> {
        click_full(ctx, m, r, at, presets, &[])
    }

    fn click_full(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        at: egui::Pos2,
        presets: &[PresetCard],
        drones: &[DroneCard],
    ) -> Vec<MenuAction> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let mut a = image_full(
            ctx,
            m,
            r,
            vec![egui::Event::PointerMoved(at), button(true)],
            presets,
            drones,
        )
        .1;
        a.extend(image_full(ctx, m, r, vec![button(false)], presets, drones).1);
        a
    }

    static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// The menu's content scrolled to its end; returns the last frame's shapes.
    fn scrolled(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        presets: &[PresetCard],
        drones: &[DroneCard],
    ) -> Vec<egui::epaint::ClippedShape> {
        scrolled_by(ctx, m, r, presets, drones, &[], 2000.0)
    }

    /// The menu's content scrolled down by `dy` points.
    fn scrolled_by(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        presets: &[PresetCard],
        drones: &[DroneCard],
        pads: &[PadSnapshot],
        dy: f32,
    ) -> Vec<egui::epaint::ClippedShape> {
        let at = egui::pos2(700.0, 400.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::default(),
        };
        let events = vec![egui::Event::PointerMoved(at), wheel];
        image_all(ctx, m, r, events, presets, drones, pads);
        for _ in 0..60 {
            image_all(ctx, m, r, vec![], presets, drones, pads);
        }
        image_all(ctx, m, r, vec![], presets, drones, pads).0
    }

    /// A click with devices connected.
    fn click_pads(
        ctx: &egui::Context,
        m: &mut MenuModel,
        r: &mut Settings,
        at: egui::Pos2,
        pads: &[PadSnapshot],
    ) -> Vec<MenuAction> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let mut a = image_all(
            ctx,
            m,
            r,
            vec![egui::Event::PointerMoved(at), button(true)],
            &[],
            &[],
            pads,
        )
        .1;
        a.extend(image_all(ctx, m, r, vec![button(false)], &[], &[], pads).1);
        a
    }

    fn all_text_rects(shapes: &[egui::epaint::ClippedShape], wanted: &str) -> Vec<egui::Rect> {
        fn walk(s: &egui::Shape, wanted: &str, out: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == wanted => {
                    out.push(t.visual_bounding_rect());
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, wanted, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, wanted, &mut out));
        out
    }

    /// The `button` text on the row of `row` (same height).
    fn on_row(
        shapes: &[egui::epaint::ClippedShape],
        row: &str,
        button: &str,
    ) -> Option<egui::Pos2> {
        let y = text_rect(shapes, row)?.center().y;
        all_text_rects(shapes, button)
            .into_iter()
            .find(|r| (r.center().y - y).abs() < 8.0)
            .map(|r| r.center())
    }

    fn one_radio() -> Vec<PadSnapshot> {
        vec![PadSnapshot {
            device: "Radio".into(),
            axes: vec![0.0; 6],
            buttons: vec![false; 8],
        }]
    }

    /// The FPV view card: the mod's values, Uncrashed's shown and taken back in one click.
    #[test]
    fn fpv_view_takes_uncrashed_values_back() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Settings,
            ..MenuModel::default()
        };
        let mut r = Settings {
            fov_deg: Some(100.0),
            lens_strength: Some(0.0),
            ..Settings::default()
        };
        image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        assert!(text_rect(&shapes, "FPV view").is_some());
        let fov = text_rect(&shapes, "Uncrashed: 135°").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, fov, &[], &[]);
        assert_eq!(r.fov_deg, Some(135.0));
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let lens = text_rect(&shapes, "Uncrashed: 80 %").unwrap().center();
        click_full(&ctx, &mut m, &mut r, lens, &[], &[]);
        assert_eq!(r.lens_strength, Some(0.8));
    }

    /// The flight settings: chosen in the menu, Uncrashed's taken back in one click.
    /// The video system, in the FPV view card: the mod's own, or Uncrashed's.
    #[test]
    fn video_digital_or_analog() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Settings,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        assert!(text_rect(&shapes, "Video").is_some());
        let digital = text_rect(&shapes, "Digital").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, digital, &[], &[]);
        assert_eq!(r.analog_video, Some(false));
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let back = text_rect(&shapes, "Uncrashed: Analog").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, back, &[], &[]);
        assert_eq!(r.analog_video, Some(true));
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
    }

    #[test]
    fn flight_card_takes_uncrashed_values_back() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Settings,
            ..MenuModel::default()
        };
        let mut r = Settings {
            damage: Some(0),
            infinite_battery: Some(true),
            cam_angle_deg: Some(40.0),
            drone_volume: Some(0.2),
            ..Settings::default()
        };
        image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        // the camera angle is in the FPV view card, at the top
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let angle = text_rect(&shapes, "Uncrashed: 25°").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, angle, &[], &[]);
        assert_eq!(r.cam_angle_deg, Some(25.0));
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
        // scrolled down to the Flight card (other cards follow it)
        let mut shapes = Vec::new();
        for _ in 0..20 {
            shapes = scrolled_by(&ctx, &mut m, &mut r, &[], &[], &[], 100.0);
            if text_rect(&shapes, "Uncrashed: 60 %").is_some() {
                break;
            }
        }
        assert!(text_rect(&shapes, "Flight").is_some());
        // the mod's own choice
        let high = text_rect(&shapes, "High").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, high, &[], &[]);
        assert_eq!(r.damage, Some(3));
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
        // Uncrashed's values: Medium, battery simulated, 60 %
        for (text, check) in [
            ("Uncrashed: Medium", 0),
            ("Uncrashed: Off", 1),
            ("Uncrashed: 60 %", 2),
        ] {
            let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
            let p = text_rect(&shapes, text)
                .unwrap_or_else(|| panic!("{text} not shown"))
                .center();
            let a = click_full(&ctx, &mut m, &mut r, p, &[], &[]);
            assert!(a.contains(&MenuAction::SaveSettings), "{text}: {a:?}");
            match check {
                0 => assert_eq!(r.damage, Some(2)),
                1 => assert_eq!(r.infinite_battery, Some(false)),
                _ => assert_eq!(r.drone_volume, Some(0.6)),
            }
        }
    }

    #[test]
    fn uncrashed_closed_from_the_flight_tab() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Flight,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let p = text_rect(&shapes, "Close Uncrashed").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, p, &[], &[]);
        assert!(a.contains(&MenuAction::CloseUncrashed), "{a:?}");
    }

    #[test]
    fn background_options_off_until_turned_on() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Settings,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        assert_eq!(r.close_after_min, None, "never closed by default");
        assert!(!r.launch_with_game, "not launched with the game by default");
        image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        // scrolled to the bottom (the scroll is animated: a few wheel turns)
        let warned = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.job.text.contains("Warning: Uncrashed then runs"),
                _ => false,
            })
        };
        let mut shapes = Vec::new();
        for _ in 0..5 {
            shapes = scrolled(&ctx, &mut m, &mut r, &[], &[]);
            if warned(&shapes) {
                break;
            }
        }
        assert!(warned(&shapes), "the launch with the game is warned about");
        let p = text_rect(&shapes, "Close Uncrashed after")
            .unwrap()
            .center();
        let a = click_full(&ctx, &mut m, &mut r, p, &[], &[]);
        assert_eq!(
            r.close_after_min,
            Some(crate::lifecycle::DEFAULT_IDLE_MINUTES)
        );
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &[], &[]);
        let p = text_rect(&shapes, "Launch Uncrashed with GTA")
            .unwrap()
            .center();
        let a = click_full(&ctx, &mut m, &mut r, p, &[], &[]);
        assert!(r.launch_with_game);
        assert!(a.contains(&MenuAction::SaveSettings), "{a:?}");
    }

    fn controls_tab() -> MenuModel {
        MenuModel {
            open: true,
            tab: Tab::Controls,
            ..MenuModel::default()
        }
    }

    #[test]
    fn the_device_flying_is_chosen_from_those_connected() {
        let ctx = egui::Context::default();
        let mut m = controls_tab();
        let mut r = Settings::default();
        let pads = one_radio();
        image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        let (shapes, _) = image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        assert!(text_rect(&shapes, UNCRASHED_READS).is_some());
        let p = text_rect(&shapes, "Radio").unwrap().center();
        let a = click_pads(&ctx, &mut m, &mut r, p, &pads);
        assert!(
            a.contains(&MenuAction::ChooseDevice(Some("Radio".into()))),
            "{a:?}"
        );
        // a device remembered but unplugged is still listed
        r.controls.choose(Some("TX16S".into()), |_| None);
        let (shapes, _) = image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        assert!(text_rect(&shapes, "TX16S (not connected)").is_some());
    }

    #[test]
    fn sticks_assigned_and_mode_chosen() {
        let ctx = egui::Context::default();
        let mut m = controls_tab();
        let mut r = Settings::default();
        r.controls.choose(Some("Radio".into()), |_| None);
        let pads = one_radio();
        image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        let shapes = scrolled_by(&ctx, &mut m, &mut r, &[], &[], &pads, 220.0);
        let p = text_rect(&shapes, "Mode 3").unwrap().center();
        let a = click_pads(&ctx, &mut m, &mut r, p, &pads);
        assert!(a.contains(&MenuAction::SetMode(3)), "{a:?}");
        let p = on_row(&shapes, "Throttle", "Assign").unwrap();
        let a = click_pads(&ctx, &mut m, &mut r, p, &pads);
        assert!(
            a.contains(&MenuAction::AssignControl(Slot::Axis(0))),
            "{a:?}"
        );
        // while it waits, the row says what to do
        m.capture_slot = Some(Slot::Axis(0));
        m.capturing = Some(Capture {
            pads: pads.clone(),
            keys: vec![],
        });
        let (shapes, _) = image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        assert!(text_rect(&shapes, Slot::Axis(0).gesture()).is_some());
        assert!(
            text_rect(&shapes, "Press a key or button, or flip a switch…").is_none(),
            "the FPV binding is not the one waiting"
        );
    }

    #[test]
    fn calibration_started_then_done() {
        let ctx = egui::Context::default();
        let mut m = controls_tab();
        let mut r = Settings::default();
        r.controls.choose(Some("Radio".into()), |_| None);
        let pads = one_radio();
        image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        image_all(&ctx, &mut m, &mut r, vec![], &[], &[], &pads);
        let shapes = scrolled_by(&ctx, &mut m, &mut r, &[], &[], &pads, 300.0);
        let p = text_rect(&shapes, "Calibrate").unwrap().center();
        let a = click_pads(&ctx, &mut m, &mut r, p, &pads);
        assert!(a.contains(&MenuAction::StartCalibration), "{a:?}");
        m.calibrating = Some(vec![(0.0, 0.0); 6]);
        let shapes = scrolled_by(&ctx, &mut m, &mut r, &[], &[], &pads, 300.0);
        let p = text_rect(&shapes, "Done").unwrap().center();
        let a = click_pads(&ctx, &mut m, &mut r, p, &pads);
        assert!(a.contains(&MenuAction::FinishCalibration), "{a:?}");
    }

    fn builds() -> Vec<DroneCard> {
        [("My Quad", true), ("Old Build", false)]
            .map(|(name, current)| DroneCard {
                entry: DroneEntry {
                    name: name.into(),
                    thumbnail: None,
                    current,
                },
                texture: None,
            })
            .to_vec()
    }

    /// Any saved build can be flown: a click chooses it, and it is then marked as flying.
    #[test]
    fn saved_builds_can_be_chosen() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mine = builds();
        let mut r = Settings::default();
        image_all(&ctx, &mut m, &mut r, vec![], &[], &mine, &[]);
        let (shapes, _) = image_all(&ctx, &mut m, &mut r, vec![], &[], &mine, &[]);
        let p = text_rect(&shapes, "Old Build").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, p, &[], &mine);
        let old = crate::config::user_build_choice("Old Build");
        assert!(
            a.contains(&MenuAction::ChooseDrone(Some(old.clone()))),
            "{a:?}"
        );
        r.drone = Some(old);
        let (shapes, _) = image_all(&ctx, &mut m, &mut r, vec![], &[], &mine, &[]);
        let badge = text_rect(&shapes, FLYING_BADGE).unwrap();
        let card = text_rect(&shapes, "Old Build").unwrap();
        assert!(
            (badge.center().x - card.center().x).abs() < 40.0,
            "the chosen build is marked"
        );
    }

    fn count_text(shapes: &[egui::epaint::ClippedShape], wanted: &str) -> usize {
        fn count_in(s: &egui::Shape, wanted: &str) -> usize {
            match s {
                egui::Shape::Text(t) if t.galley.text() == wanted => 1,
                egui::Shape::Vec(v) => v.iter().map(|s| count_in(s, wanted)).sum(),
                _ => 0,
            }
        }
        shapes.iter().map(|c| count_in(&c.shape, wanted)).sum()
    }

    /// One drone only is shown as the one flying, whichever list it is in.
    #[test]
    fn a_single_drone_marked_as_flying() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let (list, mine) = (official(), builds());
        let near = |shapes: &[egui::epaint::ClippedShape], name: &str| {
            let badge = text_rect(shapes, FLYING_BADGE).unwrap();
            let card = text_rect(shapes, name).unwrap();
            (badge.center().x - card.center().x).abs() < 40.0
                && badge.top() > card.top()
                && badge.top() - card.bottom() < 40.0
        };
        // an official drone chosen
        let mut r = Settings {
            drone: Some("KM".into()),
            ..Settings::default()
        };
        image_full(&ctx, &mut m, &mut r, vec![], &list, &mine);
        let (shapes, _) = image_full(&ctx, &mut m, &mut r, vec![], &list, &mine);
        assert_eq!(count_text(&shapes, FLYING_BADGE), 1);
        assert!(near(&shapes, "Kayou Mini"));
        assert!(
            text_rect(&shapes, "Flying: Kayou Mini").is_some(),
            "summary on top"
        );
        // the build selected in Uncrashed chosen
        r.drone = None;
        image_full(&ctx, &mut m, &mut r, vec![], &list, &mine);
        let (top, _) = image_full(&ctx, &mut m, &mut r, vec![], &list, &mine);
        assert!(text_rect(&top, "Flying: My Quad").is_some());
        assert_eq!(
            count_text(&top, FLYING_BADGE),
            0,
            "no official drone marked"
        );
        let shapes = scrolled(&ctx, &mut m, &mut r, &list, &mine);
        assert_eq!(count_text(&shapes, FLYING_BADGE), 1);
        assert!(near(&shapes, "My Quad"));
        assert!(
            text_rect(&shapes, "Current Uncrashed build").is_none(),
            "no second button for the same build"
        );
    }

    /// The build selected in Uncrashed is chosen on its card; the others cannot be flown yet.
    #[test]
    fn builds_chosen_from_my_builds() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let (list, mine) = (official(), builds());
        let mut r = Settings {
            drone: Some("KM".into()),
            ..Settings::default()
        };
        let shapes = scrolled(&ctx, &mut m, &mut r, &list, &mine);
        let p = text_rect(&shapes, "My Quad").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, p, &list, &mine);
        assert!(a.contains(&MenuAction::ChooseDrone(None)), "{a:?}");
        // another saved build: asked for by name
        let p = text_rect(&shapes, "Old Build").unwrap().center();
        let a = click_full(&ctx, &mut m, &mut r, p, &list, &mine);
        assert!(
            a.contains(&MenuAction::ChooseDrone(Some(
                crate::config::user_build_choice("Old Build")
            ))),
            "{a:?}"
        );
        // builds not read: the current one still has a card
        let shapes = scrolled(&ctx, &mut m, &mut r, &list, &[]);
        let p = text_rect(&shapes, "Current Uncrashed build")
            .unwrap()
            .center();
        let a = click_full(&ctx, &mut m, &mut r, p, &list, &[]);
        assert!(a.contains(&MenuAction::ChooseDrone(None)), "{a:?}");
    }

    #[test]
    fn click_on_start() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        image(&ctx, &mut m, &mut r, vec![]);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        assert!(
            text_rect(&shapes, "Uncrashed: ready").is_some(),
            "state on top"
        );
        let p = text_rect(&shapes, "Start FPV mode")
            .expect("button drawn")
            .center();
        assert_eq!(click(&ctx, &mut m, &mut r, p), vec![MenuAction::StartFpv]);
    }

    #[test]
    fn tabs() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            ..MenuModel::default()
        };
        let mut r = Settings {
            rates: Some(crate::uncrashed_files::Rates {
                preset: "Neo".into(),
                ..Default::default()
            }),
            ..Settings::default()
        };
        image(&ctx, &mut m, &mut r, vec![]);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        for t in Tab::ALL {
            assert!(text_rect(&shapes, t.label()).is_some(), "tab {t:?}");
        }
        let p = text_rect(&shapes, "Rates").unwrap().center();
        click(&ctx, &mut m, &mut r, p);
        assert_eq!(m.tab, Tab::Rates);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        assert!(text_rect(&shapes, "Roll").is_some() && text_rect(&shapes, "Yaw").is_some());
        // changing tab cancels an assignment in progress
        m.start_capture(vec![], vec![]);
        let p = text_rect(&shapes, "Flight").unwrap().center();
        click(&ctx, &mut m, &mut r, p);
        assert_eq!(m.tab, Tab::Flight);
        assert!(m.capturing.is_none());
    }

    #[test]
    fn rate_columns_follow_the_type() {
        let labels = |k| rate_columns(k).map(|c| c.label);
        assert_eq!(labels(0), ["RC rate", "Super rate", "RC expo"]);
        assert_eq!(labels(1), ["Center sensitivity", "Max rate", "Expo"]);
        assert_eq!(labels(4), ["RC rate", "Max rate", "Expo"]);
        assert_eq!(labels(9), labels(0), "unknown type: Betaflight");
        assert_eq!(RATES_TYPE_NAMES.len(), usize::from(ucb_proto::RATES_TYPES));
    }

    #[test]
    fn changing_type_loads_its_defaults() {
        use crate::uncrashed_files::{AxisRates, Rates};
        let mut r = Rates {
            kind: 0,
            throttle_mid: 0.4,
            ..Rates::default()
        };
        assert!(set_rates_type(&mut r, 1));
        let actual = AxisRates {
            rc_rate: 70.0,
            rate: 670.0,
            expo: 0.54,
        };
        assert_eq!(
            (r.kind, r.roll, r.pitch, r.yaw),
            (1, actual, actual, actual)
        );
        assert_eq!(r.throttle_mid, 0.4, "the throttle stays");
        r.roll.rate = 800.0;
        assert!(!set_rates_type(&mut r, 1), "same type: values kept");
        assert_eq!(r.roll.rate, 800.0);
    }

    #[test]
    fn rates_tab_names_columns_and_throttle() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Rates,
            ..MenuModel::default()
        };
        let mut r = Settings {
            rates: Some(crate::uncrashed_files::Rates {
                kind: 1,
                ..Default::default()
            }),
            ..Settings::default()
        };
        image(&ctx, &mut m, &mut r, vec![]);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        for t in [
            "Actual",
            "Center sensitivity",
            "Max rate",
            "Throttle mid",
            "Hover point",
            "Throttle expo",
        ] {
            assert!(text_rect(&shapes, t).is_some(), "{t}");
        }
    }

    /// The Drone tab holds five cards per row.
    #[test]
    fn cards_five_per_row() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        let list: Vec<PresetCard> = (0..7)
            .map(|i| PresetCard {
                preset: ucb_proto::Preset {
                    row: format!("r{i}"),
                    name: format!("Drone {i}"),
                },
                icon: None,
            })
            .collect();
        image_with(&ctx, &mut m, &mut r, vec![], &list);
        let (shapes, _) = image_with(&ctx, &mut m, &mut r, vec![], &list);
        let y = |i: usize| {
            text_rect(&shapes, &format!("Drone {i}"))
                .unwrap()
                .center()
                .y
        };
        for i in 1..5 {
            assert_eq!(y(i), y(0), "card {i} on the first row");
        }
        assert!(y(5) > y(0), "the sixth on the next row");
    }

    /// A picture is fitted into its cell without being stretched.
    #[test]
    fn picture_keeps_its_proportions() {
        let room = egui::vec2(88.0, 60.0);
        // wide: as wide as the cell
        assert_eq!(
            fitted(egui::vec2(400.0, 100.0), room),
            egui::vec2(88.0, 22.0)
        );
        // square: as tall as the cell
        assert_eq!(
            fitted(egui::vec2(256.0, 256.0), room),
            egui::vec2(60.0, 60.0)
        );
        assert_eq!(fitted(egui::vec2(0.0, 0.0), room), room, "no size known");
    }

    /// The window keeps its share of the screen whatever the UI size.
    #[test]
    fn menu_keeps_its_share_of_the_screen() {
        // 1440p at 100 %: 1.5 pixels a point, a 1706 × 960 point screen
        let s = menu_size_for(egui::vec2(2560.0 / 1.5, 960.0));
        assert!(
            (s.x * 1.5 - 1560.0).abs() < 0.01 && (s.y * 1.5 - 940.0).abs() < 0.01,
            "{s:?}"
        );
        // the design itself on 720 points
        assert_eq!(menu_size_for(egui::vec2(1280.0, 720.0)), MENU_SIZE);
        // a big UI size: never below the design, never beyond the screen
        assert_eq!(menu_size_for(egui::vec2(1000.0, 560.0)), MENU_SIZE);
        assert_eq!(
            menu_size_for(egui::vec2(700.0, 400.0)),
            egui::vec2(672.0, 384.0)
        );
    }

    #[test]
    fn shoulders_step_through_the_tabs() {
        let mut m = MenuModel::default();
        m.set_tab(Tab::Flight);
        m.step_tab(-1);
        assert_eq!(m.tab, Tab::Updates, "wraps around");
        m.step_tab(1);
        m.step_tab(1);
        assert_eq!(m.tab, Tab::Drone);
    }

    /// With a gamepad: moving through the controls then activating one chooses a drone.
    #[test]
    fn gamepad_moves_and_activates() {
        use crate::pad_nav::{Nav, key_events};
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        let list = official();
        image_with(&ctx, &mut m, &mut r, vec![], &list);
        let mut chosen = None;
        for _ in 0..20 {
            image_full(&ctx, &mut m, &mut r, key_events(Nav::Down), &list, &[]);
            let (_, a) = image_full(&ctx, &mut m, &mut r, key_events(Nav::Activate), &list, &[]);
            chosen = a
                .into_iter()
                .find(|a| matches!(a, MenuAction::ChooseDrone(_)));
            if chosen.is_some() {
                break;
            }
        }
        assert_eq!(
            chosen,
            Some(MenuAction::ChooseDrone(Some("air65".into()))),
            "the first official card is reached and chosen"
        );
    }

    fn official() -> Vec<PresetCard> {
        [("air65", "Air 65 II Champion"), ("KM", "Kayou Mini")]
            .map(|(row, name)| PresetCard {
                preset: ucb_proto::Preset {
                    row: row.into(),
                    name: name.into(),
                },
                icon: None,
            })
            .to_vec()
    }

    /// The icon drawn by the player's Uncrashed shows on its card.
    #[test]
    fn official_card_shows_its_icon() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        let mut list = official();
        let icon = ctx.load_texture(
            "icon",
            egui::ColorImage::new([2, 2], vec![egui::Color32::RED; 4]),
            egui::TextureOptions::LINEAR,
        );
        list[1].icon = Some(icon.clone());
        image_with(&ctx, &mut m, &mut r, vec![], &list);
        let (shapes, _) = image_with(&ctx, &mut m, &mut r, vec![], &list);
        // an image is a textured rectangle (or a mesh) carrying the texture's id
        let id = format!("{:?}", icon.id());
        let drawn = shapes
            .iter()
            .any(|s| format!("{:?}", s.shape).contains(&id));
        assert!(drawn, "icon drawn");
    }

    #[test]
    fn official_drones_first_and_chosen_by_click() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        let list = official();
        image_with(&ctx, &mut m, &mut r, vec![], &list);
        let (shapes, _) = image_with(&ctx, &mut m, &mut r, vec![], &list);
        let official_y = text_rect(&shapes, "Official drones").unwrap().top();
        let mine_y = text_rect(&shapes, "My builds").unwrap().top();
        assert!(official_y < mine_y, "official drones first");
        let p = text_rect(&shapes, "Kayou Mini").unwrap().center();
        let a = click_with(&ctx, &mut m, &mut r, p, &list);
        assert!(
            a.contains(&MenuAction::ChooseDrone(Some("KM".into()))),
            "{a:?}"
        );
        // the player's current build is a choice too (once an official drone flies)
        r.drone = Some("KM".into());
        let shapes = scrolled(&ctx, &mut m, &mut r, &list, &[]);
        let p = text_rect(&shapes, "Current Uncrashed build")
            .unwrap()
            .center();
        let a = click_with(&ctx, &mut m, &mut r, p, &list);
        assert!(a.contains(&MenuAction::ChooseDrone(None)), "{a:?}");
    }

    #[test]
    fn official_drones_need_uncrashed_once() {
        let ctx = egui::Context::default();
        let mut m = MenuModel {
            open: true,
            tab: Tab::Drone,
            ..MenuModel::default()
        };
        let mut r = Settings::default();
        image(&ctx, &mut m, &mut r, vec![]);
        let (shapes, _) = image(&ctx, &mut m, &mut r, vec![]);
        let p = text_rect(&shapes, "Start Uncrashed").unwrap().center();
        assert!(click(&ctx, &mut m, &mut r, p).contains(&MenuAction::Prepare));
    }
}
