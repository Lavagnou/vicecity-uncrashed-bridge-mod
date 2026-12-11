// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's state in the game, called once per frame from the detour of the
//! camera frame publication (`frame.rs`). A panic disables the mod for the
//! session and hands everything back to the game.

use crate::pad_nav::Nav;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ucb_proto::DroneState;

use crate::binding::{self, Trigger};
use crate::bridge::{Bridge, Request};
use crate::config::{self, Settings};
use crate::controls;
use crate::flight::{
    Flight, FrameAction, PauseSync, Waiting, after_state, pause_wanted, waiting_next,
};
use crate::game::carry::{self, Carry};
use crate::game::pause::{self, PauseFlags};
use crate::game::player::PlayerPose;
use crate::game::wndproc::Input;
use crate::game::{addresses, camera, input_block, input_gate, player, wndproc};
use crate::image::TitleImage;
use crate::menu::{self, MenuAction, MenuModel};
use crate::overlay::frame::{self as overlay, OverlayFrame};
use crate::view::{self, LensPass, OsdFrame, ScreenContent};

/// Duration of a transient message (error, end of flight).
const NOTICE_FOR: Duration = Duration::from_secs(6);

/// The mod's single state; `None`: not installed yet, or disabled.
pub static MOD: Mutex<Option<ModState>> = Mutex::new(None);

/// On foot, waiting for Uncrashed, or flying.
enum Mode {
    Ground,
    Waiting,
    Flying(Flight),
}

pub struct ModState {
    image: TitleImage,
    /// The character carried under the drone during the flight (the map
    /// loads around them), given back at the end.
    carry: Option<Carry>,
    /// The `GetAsyncKeyState` filter is installed.
    gate_installed: bool,
    /// The game window's procedure is subclassed.
    window_hooked: bool,
    /// Settings read and bridge client launched (first frame).
    prepared: bool,
    settings: Settings,
    bridge: Option<Bridge>,
    trigger: Trigger,
    mode: Mode,
    pause: PauseSync,
    /// The last drone state read (kept if a read fails).
    last_drone: Option<DroneState>,
    /// Uncrashed's own field of view and lens, as last seen in flight (shown by the menu).
    uncrashed_view: menu::UncrashedView,
    /// Transient message and its time.
    notice: Option<(String, Instant)>,
    /// The mod's menu (F11).
    menu: MenuModel,
    f11_was_down: bool,
    /// The menu with an Xbox or PlayStation gamepad.
    pad_nav: crate::pad_nav::PadNav,
    /// The menu was just closed with the gamepad: the game waits for its buttons' release.
    pad_closing: bool,
    /// The player's drones (read the first time the menu opens).
    drones: Vec<menu::DroneCard>,
    /// Uncrashed's official drones, and when their missing icons were last looked for.
    official: Vec<menu::PresetCard>,
    icons_tried_s: f64,
    drones_listed: bool,
    /// Thumbnails decoded on a separate thread: (index, image).
    thumbs: Option<std::sync::mpsc::Receiver<(usize, egui::ColorImage)>>,
    osd: OsdFrame,
    clock: Instant,
    /// The mod's flight controls, frame after frame, and whether the bridge holds them.
    pilot: controls::Pilot,
    inputs_on: bool,
    /// GTA's city around the drone, read while flying (phase 3).
    city: Option<crate::game::collision::CityCache>,
    /// The developer's probes (empty without the `dev-probes` feature).
    dev: crate::game::dev::DevProbes,
    /// Flight timings on the game thread (log target `perf`).
    perf: crate::perf::Timings,
    /// When the last flight frame ran.
    last_frame: Option<Instant>,
    /// The game's system pause flag, held (it flickers in flight).
    system_pause: crate::game::pause::SystemPause,
    /// The system flag's value on the last flight frame.
    last_sys: Option<u8>,
    hud_gate: HudGate,
    /// The game's own moves of the character beyond the hold radius, watched.
    move_guard: crate::game::game_move::MoveGuard,
    /// Uncrashed closed after the minutes without FPV mode the player set.
    idle_close: crate::lifecycle::IdleClose,
    /// Uncrashed launched with the game, if the player asked for it.
    launch_with_game: crate::lifecycle::LaunchWithGame,
    /// What the mod's controls sent, logged once a second of flight.
    input_stats: controls::InputStats,
}

impl ModState {
    #[must_use]
    pub fn new(image: TitleImage) -> Self {
        Self {
            image,
            carry: None,
            gate_installed: false,
            window_hooked: false,
            prepared: false,
            settings: Settings::default(),
            bridge: None,
            trigger: Trigger::default(),
            mode: Mode::Ground,
            pause: PauseSync::default(),
            last_drone: None,
            uncrashed_view: menu::UncrashedView::default(),
            notice: None,
            menu: MenuModel::default(),
            f11_was_down: false,
            pad_nav: crate::pad_nav::PadNav::default(),
            pad_closing: false,
            drones: Vec::new(),
            official: Vec::new(),
            icons_tried_s: f64::NEG_INFINITY,
            drones_listed: false,
            thumbs: None,
            osd: OsdFrame::new(),
            clock: Instant::now(),
            pilot: controls::Pilot::default(),
            inputs_on: false,
            city: None,
            dev: crate::game::dev::DevProbes::new(),
            perf: crate::perf::Timings::new(Instant::now()),
            last_frame: None,
            system_pause: crate::game::pause::SystemPause::default(),
            last_sys: None,
            hud_gate: HudGate::default(),
            move_guard: crate::game::game_move::MoveGuard::default(),
            idle_close: crate::lifecycle::IdleClose::default(),
            launch_with_game: crate::lifecycle::LaunchWithGame::default(),
            input_stats: controls::InputStats::default(),
        }
    }

    fn slot(&self) -> *const usize {
        self.image.va(addresses::LOCAL_PLAYER) as *const usize
    }

    /// Settings and bridge client; Uncrashed is only launched on the first request.
    fn prepare(&mut self) {
        self.prepared = true;
        if let Some(path) = config::path() {
            self.settings = config::load(&path);
        }
        // first launch: rates taken from Uncrashed, then the mod's own
        if self.settings.import_defaults(|| {
            crate::uncrashed_files::save_games()
                .and_then(|s| crate::uncrashed_files::current_rates(&s))
        }) {
            tracing::info!("rates imported from Uncrashed: {:?}", self.settings.rates);
            self.save();
        }
        match crate::runner::own_dll()
            .as_deref()
            .and_then(std::path::Path::parent)
        {
            Some(mods) => {
                self.bridge = Some(Bridge::spawn(mods.join("ucb").join("ucb_uncrashed.dll")));
                self.push_rates();
            }
            None => tracing::error!("mod folder not found: bridge not launched"),
        }
        match &self.settings.fpv_toggle {
            Some(b) => tracing::info!("FPV mode: {}", binding::label(b)),
            None => tracing::info!("FPV mode: no binding assigned (F11 to assign one)"),
        }
    }

    /// Uncrashed launched with the game, and closed after the minutes without FPV mode, as
    /// the player set them.
    fn uncrashed_lifecycle(&mut self, in_game: bool) {
        let Some(b) = self.bridge.as_ref() else {
            return;
        };
        if self
            .launch_with_game
            .update(self.settings.launch_with_game, in_game)
        {
            tracing::info!("Uncrashed launched with the game (Settings tab)");
            b.send(Request::Prepare);
        }
        let running = matches!(
            b.state(),
            crate::bridge::Uncrashed::Starting | crate::bridge::Uncrashed::Ready
        );
        let flying = !matches!(self.mode, Mode::Ground);
        let minutes = self.settings.close_after_min;
        if self
            .idle_close
            .update(minutes, running, flying, Instant::now())
        {
            b.send(Request::Shutdown);
            self.say(format!(
                "Uncrashed closed after {} min without FPV mode",
                minutes.unwrap_or_default()
            ));
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("message: {text}");
        self.notice = Some((text, Instant::now()));
    }

    /// One game frame; `frame`: the camera frame it is about to publish.
    pub fn on_frame(&mut self, frame: &mut [u8]) {
        if !self.gate_installed {
            self.gate_installed = true;
            if let Err(e) = input_gate::install() {
                tracing::error!("keyboard filter not installed: {e}");
            }
        }
        if !self.window_hooked {
            self.window_hooked = wndproc::install(crate::overlay::present::game_window());
        }
        if !self.prepared {
            self.prepare();
        }
        // SAFETY: `image` is this process's game image.
        let player = unsafe { player::read_local_player(&self.image) };
        let focused = pause::window_focused();

        // the menu: F11 only (both sticks pressed is the game's own); closed during a load
        let navs = self.gamepad_navigation(focused);
        if self.read_f11(focused) {
            self.menu.toggle();
        }
        if player.is_none() && self.menu.open {
            self.menu.close();
        }
        self.uncrashed_lifecycle(player.is_some());
        let (mut inputs, pointer) = if self.menu.open {
            wndproc::take()
        } else {
            (Vec::new(), [0.5, 0.5])
        };
        if self.menu.open {
            for nav in navs {
                match nav {
                    Nav::Back => {
                        self.menu.close();
                        self.pad_closing = true;
                    }
                    Nav::PrevTab => self.menu.step_tab(-1),
                    Nav::NextTab => self.menu.step_tab(1),
                    _ => inputs.extend(
                        crate::pad_nav::key_events(nav)
                            .into_iter()
                            .map(Input::Event),
                    ),
                }
            }
        }
        if inputs.contains(&Input::Escape) && self.menu.capturing.is_none() {
            self.menu.close();
        }
        self.calibration_step();
        if self.menu.capturing.is_some() {
            self.capture();
        } else if let Some(want) = self.wanted(focused) {
            self.request(want);
        }
        if matches!(self.mode, Mode::Ground)
            && let Some(p) = player
        {
            // SAFETY: the image's local-character global, read on the game thread.
            let ped = unsafe { self.slot().read_volatile() };
            self.dev.on_foot(
                &self.image,
                crate::game::dev::OnFoot {
                    absolute: camera::cell_offset(p.cell)
                        + p.feet
                        + glam::DVec3::Z * player::FEET_BELOW_CENTER_M,
                    cell: p.cell,
                    ped,
                },
            );
        }
        let waiting_notice = match self.mode {
            Mode::Ground => None,
            Mode::Waiting => self.wait(player),
            Mode::Flying(flight) => {
                let started = Instant::now();
                self.fly(flight, frame, player, focused);
                self.perf.add("mod frame", started.elapsed());
                self.perf.bump("reads", crate::perf::take_reads() as f64);
                if let Some(l) = self.perf.report(Instant::now()) {
                    tracing::info!(target: "perf", "game thread: {l}");
                }
                None
            }
        };
        let actions = self.draw(waiting_notice.as_deref(), &inputs, pointer);
        for a in actions {
            self.act(a);
        }
        self.sync_gate();
    }

    /// What the gamepads ask of the menu (game window in the foreground). While a binding is
    /// being assigned, their presses are the binding's, not the menu's.
    fn gamepad_navigation(&mut self, focused: bool) -> Vec<Nav> {
        if !focused {
            return Vec::new();
        }
        let pads = crate::pads::gamepads();
        if self.menu.capturing.is_some() {
            self.pad_nav.hold_all(&pads);
            return Vec::new();
        }
        let now_ms = self.clock.elapsed().as_millis() as u64;
        self.pad_nav.update(&pads, now_ms)
    }

    /// F11 was just pressed (game window in the foreground).
    fn read_f11(&mut self, focused: bool) -> bool {
        const VK_F11: u16 = 0x7A;
        let down = focused && crate::pads::key_down(VK_F11);
        let pressed = down && !self.f11_was_down;
        self.f11_was_down = down;
        pressed
    }

    /// The game's keyboard and mouse, depending on the menu and the flight.
    fn sync_gate(&mut self) {
        let open = self.menu.open;
        if open != input_gate::is_open() {
            input_gate::set(open);
            wndproc::notify(open);
            tracing::info!("F11 menu {}", if open { "opened" } else { "closed" });
        }
        let flying = matches!(self.mode, Mode::Flying(_));
        // the gamepad button that closed the menu, still down, must not reach the game as a press
        if !self.pad_nav.held(Nav::Back) {
            self.pad_closing = false;
        }
        input_block::set(open || flying || self.pad_closing);
        input_gate::set_flying(flying);
    }

    /// One frame of assigning the FPV mode binding.
    fn capture(&mut self) {
        let got = self
            .menu
            .capture_step(&crate::pads::snapshot(), &crate::pads::keys_down());
        if let Some(slot) = self.menu.capture_slot {
            // the flight controls' line, not the FPV binding's
            if let Some(m) = self.menu.message.take() {
                self.menu.controls_message = Some(m);
            }
            if self.menu.capturing.is_none() {
                self.menu.capture_slot = None;
            }
            if let Some(b) = got {
                self.assign_control(slot, &b);
            }
            return;
        }
        let Some(b) = got else {
            return;
        };
        tracing::info!("FPV mode assigned: {}", binding::label(&b));
        self.settings.fpv_toggle = Some(b);
        // the new binding's current position triggers nothing
        self.trigger = Trigger::default();
        self.save();
    }

    /// A stick, button or switch moved for a flight control: assigned, or waited for again.
    fn assign_control(&mut self, slot: controls::Slot, b: &binding::Binding) {
        let Some(device) = self.settings.controls.device.clone() else {
            return;
        };
        let Some(c) = self.settings.controls.devices.get_mut(&device) else {
            return;
        };
        match controls::assign(c, slot, b, &device) {
            Ok(()) => {
                tracing::info!("{} assigned: {}", slot.name(), binding::label(b));
                self.menu.controls_message =
                    Some(format!("{}: {}", slot.name(), binding::label(b)));
                self.save();
            }
            Err(e) => {
                self.menu.controls_message = Some(e);
                self.menu.capture_slot = Some(slot);
                self.menu
                    .start_capture(crate::pads::snapshot(), crate::pads::keys_down());
            }
        }
    }

    /// The mapping of the device flying, to change.
    fn device_controls(&mut self) -> Option<&mut controls::DeviceControls> {
        let d = self.settings.controls.device.clone()?;
        self.settings.controls.devices.get_mut(&d)
    }

    /// The flying device's live axes.
    fn device_axes(&self) -> Option<Vec<f32>> {
        let d = self.settings.controls.device.as_deref()?;
        crate::pads::snapshot()
            .into_iter()
            .find(|p| p.device == d)
            .map(|p| p.axes)
    }

    /// A calibration in progress follows how far each axis goes.
    fn calibration_step(&mut self) {
        if self.menu.calibrating.is_none() {
            return;
        }
        let Some(axes) = self.device_axes() else {
            return;
        };
        let Some(ext) = self.menu.calibrating.as_mut() else {
            return;
        };
        if ext.len() != axes.len() {
            *ext = axes.iter().map(|v| (*v, *v)).collect();
        }
        for (e, v) in ext.iter_mut().zip(&axes) {
            e.0 = e.0.min(*v);
            e.1 = e.1.max(*v);
        }
    }

    /// The mod's rates and drone, to the bridge (applied at each takeoff and right away in
    /// flight).
    fn push_rates(&self) {
        let Some(b) = &self.bridge else { return };
        if let Some(r) = &self.settings.rates {
            b.send(Request::SetRates(r.flight()));
        }
        if let Some(f) = flight_settings(&self.settings) {
            b.send(Request::SetFlightSettings(f));
        }
        b.send(Request::SetDrone(self.settings.drone.clone()));
    }

    fn save(&mut self) {
        self.push_rates();
        let Some(path) = config::path() else { return };
        if let Err(e) = config::save(&path, &self.settings) {
            tracing::error!("settings not saved ({}): {e}", path.display());
            self.menu.message = Some(format!("settings not saved: {e}"));
        }
    }

    fn act(&mut self, a: MenuAction) {
        match a {
            MenuAction::StartFpv => {
                // the flight starts with the menu closed
                self.menu.close();
                self.request(true);
            }
            MenuAction::StopFpv => self.request(false),
            MenuAction::Prepare => {
                if let Some(b) = &self.bridge {
                    b.send(Request::Prepare);
                }
            }
            MenuAction::CloseUncrashed => {
                if let Some(b) = &self.bridge
                    && matches!(self.mode, Mode::Ground)
                {
                    tracing::info!("Uncrashed closed from the menu");
                    b.send(Request::Shutdown);
                    self.menu.message = Some("Uncrashed closed".into());
                }
            }
            MenuAction::Assign => {
                self.menu.capture_slot = None;
                self.menu.calibrating = None;
                self.menu
                    .start_capture(crate::pads::snapshot(), crate::pads::keys_down());
            }
            MenuAction::AssignControl(slot) => {
                self.menu.capture_slot = Some(slot);
                self.menu.calibrating = None;
                self.menu.controls_message = None;
                self.menu
                    .start_capture(crate::pads::snapshot(), crate::pads::keys_down());
            }
            MenuAction::ClearControl(slot) => {
                if let Some(c) = self.device_controls() {
                    controls::clear(c, slot);
                    self.save();
                }
            }
            MenuAction::ToggleInvert(i) => {
                if let Some(m) = self.device_controls().and_then(|c| c.axes.get_mut(i)) {
                    m.invert = !m.invert;
                    self.save();
                }
            }
            MenuAction::SetMode(n) => {
                if let Some(c) = self.device_controls() {
                    controls::set_mode(c, n);
                    self.save();
                }
            }
            MenuAction::ChooseDevice(d) => {
                let rc = crate::uncrashed_files::save_games().map(|s| s.join("RC"));
                let added = self.settings.controls.choose(d.clone(), |name| {
                    rc.as_deref()
                        .and_then(|dir| controls::import_from(dir, name))
                });
                self.menu.capturing = None;
                self.menu.capture_slot = None;
                self.menu.calibrating = None;
                self.menu.controls_message = added.then(|| "mapping set up for this device".into());
                tracing::info!(device = ?d, added, "flight device chosen");
                self.save();
            }
            MenuAction::ReimportControls => {
                let rc = crate::uncrashed_files::save_games().map(|s| s.join("RC"));
                let device = self.settings.controls.device.clone();
                let found = device.as_deref().and_then(|name| {
                    rc.as_deref()
                        .and_then(|dir| controls::import_from(dir, name))
                });
                match (device, found) {
                    (Some(d), Some(c)) => {
                        self.settings.controls.devices.insert(d, c);
                        self.menu.controls_message = Some("mapping taken from Uncrashed".into());
                        self.save();
                    }
                    _ => {
                        self.menu.controls_message =
                            Some("no Uncrashed settings for this device".into());
                    }
                }
            }
            MenuAction::StartCalibration => {
                self.menu.capturing = None;
                self.menu.capture_slot = None;
                self.menu.controls_message = None;
                self.menu.calibrating = Some(Vec::new());
            }
            MenuAction::CancelCalibration => self.menu.calibrating = None,
            MenuAction::FinishCalibration => {
                let extents = self.menu.calibrating.take().unwrap_or_default();
                let rest = self.device_axes().unwrap_or_default();
                if let Some(c) = self.device_controls() {
                    let still = controls::calibrate(c, &extents, &rest);
                    self.menu.controls_message = Some(if still.is_empty() {
                        "calibrated".into()
                    } else {
                        format!("calibrated; not moved: {}", still.join(", "))
                    });
                    self.save();
                }
            }
            MenuAction::SaveSettings => self.save(),
            MenuAction::ChooseDrone(d) => {
                if d != self.settings.drone {
                    self.settings.drone = d;
                    self.save();
                }
            }
            MenuAction::ReimportRates => {
                match crate::uncrashed_files::save_games()
                    .and_then(|s| crate::uncrashed_files::current_rates(&s))
                {
                    Some(r) => {
                        self.settings.rates = Some(r);
                        self.save();
                    }
                    None => self.menu.message = Some("Uncrashed rates not found".into()),
                }
            }
            MenuAction::ClearBinding => {
                self.settings.fpv_toggle = None;
                self.menu.message = Some("binding cleared".into());
                self.save();
            }
        }
    }

    /// The mode wanted by the assigned binding, if it changes.
    fn wanted(&mut self, focused: bool) -> Option<bool> {
        let b = self.settings.fpv_toggle.as_ref()?;
        let active = match b {
            // a key only counts with the game window in the foreground
            binding::Binding::Key { vk } => focused.then(|| crate::pads::key_down(*vk)),
            _ => binding::active(b, &crate::pads::snapshot(), |_| false),
        };
        self.trigger
            .update(b, active, !matches!(self.mode, Mode::Ground))
    }

    /// Start (`true`) or stop FPV mode.
    pub(crate) fn request(&mut self, fly: bool) {
        match (fly, &self.mode) {
            (true, Mode::Ground) => {
                if let Some(b) = &self.bridge {
                    b.send(Request::TakeOff);
                    self.mode = Mode::Waiting;
                } else {
                    self.say("bridge unavailable (see the log)");
                }
            }
            (false, Mode::Waiting) => {
                if let Some(b) = &self.bridge {
                    b.send(Request::Land);
                }
                self.mode = Mode::Ground;
            }
            (false, Mode::Flying(_)) => self.leave(None),
            _ => {}
        }
    }

    /// Waiting for Uncrashed: the message to show, or the takeoff.
    fn wait(&mut self, player: Option<PlayerPose>) -> Option<String> {
        let state = self.bridge.as_ref().map(Bridge::state)?;
        match waiting_next(&state) {
            Waiting::Keep(text) => Some(text),
            Waiting::Abort(text) => {
                self.mode = Mode::Ground;
                self.say(text);
                None
            }
            Waiting::Fly => {
                let Some(p) = player else {
                    return Some("waiting for the character…".into());
                };
                self.enter(&p);
                None
            }
        }
    }

    fn enter(&mut self, p: &PlayerPose) {
        let flight = Flight::start(p);
        carry::forget_checks();
        // SAFETY: game thread; the image's local-character global.
        self.carry = unsafe { Carry::start(self.slot(), *p) };
        if self.carry.is_none() {
            tracing::warn!("character not carried: the map may not load around the drone");
        }
        self.move_guard = crate::game::game_move::MoveGuard::default();
        if let Some(carry) = self.carry.as_mut() {
            // SAFETY: game thread; the character `Carry::start` just read from the global.
            let m = unsafe { crate::game::game_move::GameMove::of(carry.ped(), &self.image) };
            if m.is_some() {
                tracing::warn!(target: "focus", "game move: the character follows the drone through the game's own set position");
            } else {
                tracing::warn!(target: "focus", "game move: the character's table is not the expected one, raw writes kept");
            }
            carry.use_game_move(m);
        }
        input_block::set(true);
        input_gate::set_flying(true);
        // the client itself took Uncrashed out of pause at takeoff
        self.pause.reset(false);
        self.last_drone = None;
        #[cfg(windows)]
        {
            self.city = Some(crate::game::collision::CityCache::start(&self.image));
        }
        self.dev.takeoff(&self.image);
        self.mode = Mode::Flying(flight);
        tracing::info!(origin = ?flight.anchor.origin_m, heading = flight.anchor.heading_deg, cell = ?flight.cell, "takeoff");
    }

    fn fly(&mut self, flight: Flight, frame: &mut [u8], player: Option<PlayerPose>, focused: bool) {
        let Some(bridge) = self.bridge.as_ref() else {
            return;
        };
        if let FrameAction::Leave(why) = after_state(true, &bridge.state()) {
            self.leave(Some(why));
            return;
        }
        // SAFETY: `image` is this process's game image.
        let flags = unsafe { PauseFlags::read(&self.image) };
        let system = self.system_pause.update(flags.sys != 0, Instant::now());
        if self.last_sys.replace(flags.sys) != Some(flags.sys) {
            self.perf.bump("sys flag flips", 1.0);
        }
        if let Some(p) = self.pause.update(pause_wanted(
            player.is_some(),
            focused,
            flags.any_but_system() || system,
            self.menu.open,
        )) {
            // why: the character, the window, the game's own pause flags, the menu
            tracing::info!(
                player = player.is_some(),
                focused,
                user = flags.user,
                menu = flags.menu,
                sys = flags.sys,
                extra = flags.extra,
                mod_menu = self.menu.open,
                "Uncrashed {}",
                if p { "paused" } else { "resumed" }
            );
            bridge.send(Request::SetPaused(p));
        }
        // the mod's controls: the device flying, read each frame
        match self.settings.controls.active() {
            Some((device, c)) => {
                let read = controls::sample(device, c, &crate::pads::snapshot());
                let now_ms = self.clock.elapsed().as_millis() as u64;
                if let Some(line) = self.input_stats.add(read.as_ref(), now_ms) {
                    tracing::info!(target: "inputs", "{line}");
                }
                let s = read.unwrap_or_else(controls::Sample::failsafe);
                let (axes, back) = self.pilot.frame(&s, now_ms);
                bridge.send(Request::Inputs(Some(axes)));
                if back {
                    bridge.send(Request::BackToStart);
                    tracing::info!("reset pressed twice: back to the takeoff point");
                }
                self.inputs_on = true;
            }
            None if self.inputs_on => {
                bridge.send(Request::Inputs(None));
                self.inputs_on = false;
            }
            None => {}
        }
        if let Some(s) = bridge.latest() {
            self.last_drone = Some(s);
            // Uncrashed's view, for the menu; the mod's settings start from it, once
            let fov = Some(s.cam_hfov_deg).filter(|f| *f > 0.0);
            let lens = Some(s.lens_k).filter(|k| *k >= 0.0);
            let u = s.uncrashed;
            let was = self.uncrashed_view;
            self.uncrashed_view = menu::UncrashedView {
                fov_deg: fov.or(was.fov_deg),
                lens: lens.or(was.lens),
                damage: u.damage().or(was.damage),
                infinite_battery: u.infinite_battery().or(was.infinite_battery),
                cam_angle_deg: u.cam_angle_deg().or(was.cam_angle_deg),
                volume: u.volume().or(was.volume),
            };
            let flight_known = flight_settings(&self.settings).is_some();
            let imported = import_once(&mut self.settings.fov_deg, fov)
                | import_once(&mut self.settings.lens_strength, lens)
                | import_once(&mut self.settings.damage, u.damage())
                | import_once(&mut self.settings.infinite_battery, u.infinite_battery())
                | import_once(&mut self.settings.cam_angle_deg, u.cam_angle_deg())
                | import_once(&mut self.settings.drone_volume, u.volume());
            // the first time all are known: they go to Uncrashed
            if !flight_known && let Some(f) = flight_settings(&self.settings) {
                bridge.send(Request::SetFlightSettings(f));
            }
            if imported
                && let Some(path) = config::path()
                && let Err(e) = config::save(&path, &self.settings)
            {
                tracing::error!("settings not saved: {e}");
            }
        }
        let frame_start = Instant::now();
        if let Some(last) = self.last_frame.replace(frame_start) {
            self.perf.add("gta frame", frame_start - last);
        }
        if let Some(cache) = &self.city {
            let anchor = flight.absolute_anchor();
            let focus = self.last_drone.map_or(anchor.origin_m, |s| {
                crate::adapter::unreal_to_game(&anchor, s.pos_cm, s.rot_xyzw).position_m
            });
            cache.set_focus(focus);
            let started = Instant::now();
            let city = cache.snapshot();
            self.perf.add("snapshot", started.elapsed());
            let started = Instant::now();
            let poses = cache.poses();
            self.perf.add("poses", started.elapsed());
            self.perf.set("statics", city.statics.len() as f64);
            self.perf.set("objects", poses.len() as f64);
            self.perf
                .set("from takeoff m", (focus - anchor.origin_m).length());
            bridge.send(Request::City(crate::world::sync::CityFrame {
                anchor,
                city,
                poses,
                focus,
                now: Instant::now(),
            }));
        }
        let Some(s) = self.last_drone else { return };
        let anchor = flight.absolute_anchor();
        let drone = crate::adapter::unreal_to_game(&anchor, s.pos_cm, s.rot_xyzw).position_m;
        self.dev.drone_state(
            glam::DVec3::from_array(s.vel_cm_s.map(f64::from)) / 100.0,
            s.sim_time_s,
            drone,
        );
        let [w, h] = overlay::screen_size();
        let aspect = f64::from(w) / f64::from(h.max(1));
        let view = DroneState {
            cam_hfov_deg: fov_for(self.settings.fov_deg, s.cam_hfov_deg),
            ..s
        };
        camera::write_camera_in_cell(frame, &flight.camera(&view, aspect), flight.cell);
        let game_moves_far = self
            .carry
            .as_ref()
            .is_some_and(Carry::moves_through_the_game)
            && self.move_guard.lifts_the_radius();
        let radius = (!game_moves_far).then_some(crate::flight::HOLD_RADIUS_M);
        let mut hidden = flight.hidden_absolute_within(&s, radius);
        // SAFETY: the image's local-character global, read on the game thread.
        let ped = unsafe { self.slot().read_volatile() };
        if let Some(carry) = self.carry.as_ref() {
            let home = camera::cell_offset(carry.takeoff.cell)
                + carry.takeoff.feet
                + glam::DVec3::Z * player::FEET_BELOW_CENTER_M;
            self.dev.in_flight(crate::game::dev::InFlight {
                drone,
                held: hidden,
                home,
                ped,
                cell: carry.takeoff.cell,
            });
        }
        let slot = self.slot();
        if let Some(carry) = self.carry.as_mut() {
            // where the game put them since the last hold (it streams around them)
            // SAFETY: game thread; the image's local-character global.
            let drift = unsafe { carry.drift(slot) };
            if let Some(d) = drift {
                self.perf.peak("ped moved xy m", d.truncate().length());
                self.perf.peak("ped fell m", -d.z);
            }
            if carry.moves_through_the_game()
                && self.move_guard.frame(drift.map(|d| d.truncate().length()))
            {
                tracing::warn!(target: "focus", "game move: pulled back {} frames in a row, held within the radius again", crate::game::game_move::PULL_BACKS_TO_STOP);
                hidden = flight.hidden_absolute(&s);
            }
            // SAFETY: game thread; the image's local-character global.
            unsafe { carry.hold(slot, hidden) };
        }
    }

    /// End of flight: Uncrashed paused, character given back, inputs handed back to the game.
    fn leave(&mut self, why: Option<&str>) {
        if let Some(b) = &self.bridge {
            b.send(Request::Land);
        }
        self.give_back_player();
        input_block::set(false);
        input_gate::set_flying(false);
        self.mode = Mode::Ground;
        self.last_drone = None;
        self.inputs_on = false;
        // the bridge keeps the bodies; the next flight copies the city again
        self.city = None;
        self.pilot = controls::Pilot::default();
        if let Some(why) = why {
            self.say(why);
        }
        tracing::info!("landing");
    }

    /// The mod's screen: menu, waiting message or transient message; returns
    /// the menu's actions.
    fn draw(
        &mut self,
        waiting: Option<&str>,
        inputs: &[Input],
        pointer: [f32; 2],
    ) -> Vec<MenuAction> {
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > NOTICE_FOR)
        {
            self.notice = None;
        }
        if self.menu.open {
            self.load_drones();
            self.load_official();
        }
        let text = waiting.or(self.notice.as_ref().map(|(t, _)| t.as_str()));
        // Uncrashed's OSD while flying, menu closed
        let flying_view = matches!(self.mode, Mode::Flying(_)) && !self.menu.open;
        let live = crate::overlay::osd_image::is_live();
        let in_flight = matches!(self.mode, Mode::Flying(_));
        let allowed = self
            .hud_gate
            .allows(in_flight, live, std::time::Instant::now());
        let hud = mod_hud(
            flying_view && allowed,
            live,
            self.bridge.as_ref().and_then(Bridge::osd),
        );
        // in flight a frame is always published: the lens and Uncrashed's own OSD image go on it
        if text.is_none() && !self.menu.open && hud.is_none() && !flying_view {
            if overlay::current().is_some() {
                overlay::publish(None, egui::TexturesDelta::default());
            }
            return Vec::new();
        }
        let size = overlay::screen_size();
        let scale = self.settings.ui_scale;
        let ppp = view::scaled_pixels_per_point(size, scale);
        let points = [size[0] as f32 / ppp, size[1] as f32 / ppp];

        let state = self
            .bridge
            .as_ref()
            .map_or(crate::bridge::Uncrashed::Idle, Bridge::state);
        let flying = !matches!(self.mode, Mode::Ground);
        let presets = &self.official;
        let settings = &mut self.settings;
        let drones = &self.drones;
        // the devices, live, while the Controls tab shows
        let pads = if self.menu.open && self.menu.tab == menu::Tab::Controls {
            crate::pads::snapshot()
        } else {
            Vec::new()
        };
        let pads = &pads;
        let menu_model = &mut self.menu;
        let mut actions = Vec::new();
        let draw_menu = menu_model.open;
        let out = self.osd.draw(
            size,
            ScreenContent {
                notice: text,
                menu: draw_menu.then(|| -> view::MenuDraw<'_> {
                    Box::new(|ctx: &egui::Context| {
                        actions = menu::show(
                            ctx,
                            menu_model,
                            menu::MenuData {
                                uncrashed_view: self.uncrashed_view,
                                state: &state,
                                flying,
                                settings,
                                drones,
                                presets,
                                pads,
                            },
                        );
                    })
                }),
                events: if draw_menu {
                    to_egui(inputs, pointer, points)
                } else {
                    Vec::new()
                },
                time_s: self.clock.elapsed().as_secs_f64(),
                scale,
                hud,
            },
        );
        overlay::publish(
            Some(OverlayFrame {
                lens: lens_for(
                    matches!(self.mode, Mode::Flying(_)),
                    self.last_drone.as_ref(),
                    out.screen,
                    self.settings.lens_strength,
                ),
                osd: out.primitives,
                flight: matches!(self.mode, Mode::Flying(_)),
                screen: out.screen,
            }),
            out.textures,
        );
        actions
    }

    /// The player's drones, and their thumbnails decoded on a separate thread
    /// (never on the game thread) then loaded over the following frames.
    fn load_drones(&mut self) {
        if !self.drones_listed {
            self.drones_listed = true;
            let entries =
                crate::uncrashed_files::list_all_drones(&crate::uncrashed_files::drone_dirs());
            let paths: Vec<_> = entries.iter().map(|e| e.thumbnail.clone()).collect();
            self.drones = entries
                .into_iter()
                .map(|entry| menu::DroneCard {
                    entry,
                    texture: None,
                })
                .collect();
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("ucb-thumbnails".into())
                .spawn(move || {
                    for (i, p) in paths.iter().enumerate() {
                        if let Some(img) = p
                            .as_deref()
                            .and_then(|p| crate::thumbs::load(p, crate::menu::PICTURE_PX))
                            && tx.send((i, img)).is_err()
                        {
                            return;
                        }
                    }
                });
            if spawned.is_ok() {
                self.thumbs = Some(rx);
            }
        }
        if let Some(rx) = &self.thumbs {
            while let Ok((i, img)) = rx.try_recv() {
                if let Some(card) = self.drones.get_mut(i) {
                    let name = format!("ucb-drone-{i}");
                    card.texture = Some(self.osd.ctx().load_texture(
                        name,
                        img,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }
    }

    /// The official drones published by the bridge, with the icons the player's Uncrashed drew
    /// into the mod's cache (looked for again every 2 s while some are missing).
    fn load_official(&mut self) {
        let list = self
            .bridge
            .as_ref()
            .map(Bridge::presets)
            .unwrap_or_default();
        let same = list.len() == self.official.len()
            && list.iter().zip(&self.official).all(|(p, c)| *p == c.preset);
        if !list.is_empty() && !same {
            self.official = list
                .into_iter()
                .map(|preset| menu::PresetCard { preset, icon: None })
                .collect();
            self.icons_tried_s = f64::NEG_INFINITY;
        }
        let now = self.clock.elapsed().as_secs_f64();
        if now - self.icons_tried_s < 2.0 || self.official.iter().all(|c| c.icon.is_some()) {
            return;
        }
        self.icons_tried_s = now;
        let Some(data) = ucb_launch::paths::mod_data_dir() else {
            return;
        };
        for c in self.official.iter_mut().filter(|c| c.icon.is_none()) {
            let img = ucb_launch::paths::icon_file(&data, &c.preset.row)
                .and_then(|f| crate::thumbs::load_icon(&f, crate::menu::PICTURE_PX));
            if let Some(img) = img {
                c.icon = Some(self.osd.ctx().load_texture(
                    format!("ucb-official-{}", c.preset.row),
                    img,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }

    /// After a panic: Uncrashed paused and character given back.
    fn emergency(&mut self) {
        if let Some(b) = &self.bridge {
            b.send(Request::Land);
        }
        self.give_back_player();
    }

    /// Gives the character their takeoff place back (as soon as they are
    /// there, then verified by the frame hook, even if the mod is disabled).
    fn give_back_player(&mut self) {
        if let Some(carry) = self.carry.take() {
            // SAFETY: game thread; the image's local-character global.
            unsafe { carry::give_back(carry, self.slot() as usize) };
        }
    }
}

/// The menu's inputs (as a fraction of the window) as egui events (in points).
fn to_egui(inputs: &[Input], pointer: [f32; 2], points: [f32; 2]) -> Vec<egui::Event> {
    let at = |p: [f32; 2]| egui::pos2(p[0] * points[0], p[1] * points[1]);
    let mut events = vec![egui::Event::PointerMoved(at(pointer))];
    for input in inputs {
        events.push(match input {
            Input::Move(p) => egui::Event::PointerMoved(at(*p)),
            Input::Button {
                at: p,
                button,
                pressed,
            } => egui::Event::PointerButton {
                pos: at(*p),
                button: *button,
                pressed: *pressed,
                modifiers: egui::Modifiers::default(),
            },
            Input::Wheel(lines) => egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, *lines),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
            },
            Input::Key { key, pressed } => egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: *pressed,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            },
            Input::Text(text) => egui::Event::Text(text.clone()),
            Input::Escape => continue,
            Input::Event(e) => e.clone(),
        });
    }
    events
}

/// Runs `work` on the state; a panic disables the mod for the session (the
/// state is removed, the game's camera comes back by itself, the inputs are
/// handed back to the game) and leaves a trace in the log.
pub fn guarded(state: &mut Option<ModState>, work: impl FnOnce(&mut ModState)) {
    let Some(current) = state.as_mut() else {
        return;
    };
    if catch_unwind(AssertUnwindSafe(|| work(current))).is_err() {
        // the character first: they must not stay under the ground
        if let Some(current) = state.as_mut()
            && catch_unwind(AssertUnwindSafe(|| current.emergency())).is_err()
        {
            tracing::error!("character not given back after the panic");
        }
        *state = None;
        input_block::set(false);
        input_gate::set(false);
        input_gate::set_flying(false);
        wndproc::notify(false);
        overlay::publish(None, egui::TexturesDelta::default());
        tracing::error!("panic in the mod: mod disabled for this session");
    }
}

/// The lens pass: Uncrashed's lens at the strength the player set, while flying only.
/// The OSD the mod rebuilds from Uncrashed's widgets: in flight, menu closed, and only while
/// Uncrashed's own image is not drawn.
fn mod_hud(
    flying_view: bool,
    image_live: bool,
    table: Option<ucb_proto::OsdTable>,
) -> Option<ucb_proto::OsdTable> {
    table.filter(|_| flying_view && !image_live)
}

/// How long (ms) after the takeoff the mod's OSD waits for Uncrashed's image before standing in.
pub const HUD_GRACE_MS: u64 = 3000;

/// Whether the mod's OSD may stand in for Uncrashed's image: once the image was drawn this
/// flight, or [`HUD_GRACE_MS`] after the takeoff without it.
#[derive(Default)]
struct HudGate {
    takeoff: Option<std::time::Instant>,
    seen: bool,
}

impl HudGate {
    fn allows(&mut self, in_flight: bool, live: bool, now: std::time::Instant) -> bool {
        if !in_flight {
            *self = HudGate::default();
            return false;
        }
        let takeoff = *self.takeoff.get_or_insert(now);
        self.seen |= live;
        self.seen || now.duration_since(takeoff).as_millis() >= u128::from(HUD_GRACE_MS)
    }
}

/// The strength to draw: the mod's setting, else Uncrashed's (1, its look measured on its own
/// image, when it does not set it).
#[must_use]
pub fn lens_strength(published: f32, setting: Option<f32>) -> f32 {
    setting.unwrap_or(if published >= 0.0 { published } else { 1.0 })
}

/// The flight settings to send to Uncrashed, once all are known (before, Uncrashed keeps its own).
#[must_use]
pub fn flight_settings(s: &config::Settings) -> Option<ucb_proto::FlightSettings> {
    Some(ucb_proto::FlightSettings {
        damage: s.damage?,
        infinite_battery: s.infinite_battery?,
        cam_angle_deg: s.cam_angle_deg?,
        volume: s.drone_volume?,
    })
}

/// Sets `setting` from Uncrashed's `value` if it has none yet; returns whether it changed.
pub fn import_once<T>(setting: &mut Option<T>, value: Option<T>) -> bool {
    if setting.is_none() && value.is_some() {
        *setting = value;
        true
    } else {
        false
    }
}

/// The horizontal field of view flown: the mod's setting, else Uncrashed's.
#[must_use]
pub fn fov_for(setting: Option<f32>, uncrashed: f32) -> f32 {
    setting.unwrap_or(uncrashed)
}

fn lens_for(
    flying: bool,
    drone: Option<&DroneState>,
    screen: [f32; 2],
    remembered: Option<f32>,
) -> LensPass {
    let k = drone.map_or(0.0, |s| lens_strength(s.lens_k, remembered));
    match drone {
        Some(_) if flying && k > 0.0 && screen[1] > 0.0 => LensPass {
            k,
            aspect: screen[0] / screen[1],
            warp: true,
        },
        _ => LensPass::NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A setting starts from Uncrashed's value, once; then it is the mod's.
    #[test]
    fn settings_imported_from_uncrashed_once() {
        let mut fov = None;
        assert!(!import_once(&mut fov, None), "nothing known yet");
        assert!(import_once(&mut fov, Some(135.0)));
        assert_eq!(fov, Some(135.0));
        assert!(!import_once(&mut fov, Some(120.0)), "already the mod's");
        assert_eq!(fov, Some(135.0));
    }

    /// Any kind of setting is imported once.
    #[test]
    fn imported_once_generic() {
        let mut battery: Option<bool> = None;
        assert!(import_once(&mut battery, Some(false)));
        assert!(!import_once(&mut battery, Some(true)));
        assert_eq!(battery, Some(false));
    }

    /// Nothing goes to Uncrashed until every flight setting is known: before, Uncrashed keeps
    /// its own.
    #[test]
    fn flight_settings_only_when_all_known() {
        let mut s = config::Settings::default();
        assert_eq!(flight_settings(&s), None);
        s.damage = Some(1);
        s.infinite_battery = Some(true);
        s.cam_angle_deg = Some(30.0);
        assert_eq!(flight_settings(&s), None, "volume still unknown");
        s.drone_volume = Some(0.5);
        assert_eq!(
            flight_settings(&s),
            Some(ucb_proto::FlightSettings {
                damage: 1,
                infinite_battery: true,
                cam_angle_deg: 30.0,
                volume: 0.5,
            })
        );
    }

    #[test]
    fn the_mods_field_of_view_flies() {
        assert_eq!(fov_for(Some(100.0), 135.0), 100.0);
        assert_eq!(fov_for(None, 135.0), 135.0);
    }

    /// While Uncrashed's own image is drawn, the mod's rebuilt OSD is not (no double OSD).
    #[test]
    fn rebuilt_osd_only_without_the_image() {
        let t = ucb_proto::OsdTable::default();
        assert!(mod_hud(true, false, Some(t)).is_some());
        assert!(mod_hud(true, true, Some(t)).is_none());
        assert!(
            mod_hud(false, false, Some(t)).is_none(),
            "menu open or not flying"
        );
    }

    /// At takeoff the mod's OSD waits for Uncrashed's first image (it flashed for a few frames
    /// before it); it stands in only if the image has not come after a while.
    #[test]
    fn rebuilt_osd_waits_for_the_image_at_takeoff() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut g = HudGate::default();
        assert!(!g.allows(true, false, at(0)), "takeoff");
        assert!(!g.allows(true, false, at(HUD_GRACE_MS - 1)));
        assert!(
            g.allows(true, false, at(HUD_GRACE_MS)),
            "no image after a while"
        );
        let mut g = HudGate::default();
        assert!(!g.allows(true, false, at(0)));
        // the image is drawn (`mod_hud` then hides the mod's OSD)
        g.allows(true, true, at(300));
        assert!(
            g.allows(true, false, at(400)),
            "image seen, then gone: stands in"
        );
        assert!(!g.allows(false, false, at(500)), "landed");
        assert!(!g.allows(true, false, at(600)), "next takeoff waits again");
    }

    /// The strength unknown (official drone): the last one read, else Uncrashed's look (1).
    #[test]
    fn unknown_strength_taken_from_memory() {
        // the mod's setting wins; without one, Uncrashed's (1 when it does not set it)
        assert_eq!(lens_strength(0.6, Some(0.9)), 0.9);
        assert_eq!(
            lens_strength(0.6, Some(0.0)),
            0.0,
            "lens turned off in the mod"
        );
        assert_eq!(lens_strength(0.6, None), 0.6);
        assert_eq!(lens_strength(ucb_proto::LENS_UNKNOWN, None), 1.0);
        let s = DroneState {
            lens_k: ucb_proto::LENS_UNKNOWN,
            ..DroneState::default()
        };
        assert_eq!(lens_for(true, Some(&s), [1920.0, 1080.0], Some(0.5)).k, 0.5);
    }

    /// Uncrashed's lens, at the strength the player set, only while flying.
    #[test]
    fn lens_follows_uncrashed_while_flying() {
        let s = DroneState {
            lens_k: 1.0,
            ..DroneState::default()
        };
        let l = lens_for(true, Some(&s), [1920.0, 1080.0], None);
        assert_eq!(l.k, 1.0);
        assert!(l.warp);
        assert!((l.aspect - 16.0 / 9.0).abs() < 1e-6);
        assert_eq!(
            lens_for(false, Some(&s), [1920.0, 1080.0], None),
            LensPass::NONE
        );
        assert_eq!(lens_for(true, None, [1920.0, 1080.0], None), LensPass::NONE);
        let none = DroneState::default();
        assert_eq!(
            lens_for(true, Some(&none), [1920.0, 1080.0], None),
            LensPass::NONE
        );
    }

    #[test]
    fn panic_in_frame_disables_mod() {
        let _t = input_block::TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = Some(ModState::new(TitleImage { base: 0, size: 0 }));
        guarded(&mut state, |_| {
            input_block::set(true);
            panic!("test");
        });
        assert!(state.is_none());
        assert!(!input_block::is_blocked());
        // disabled: nothing runs anymore
        let mut ran = false;
        guarded(&mut state, |_| ran = true);
        assert!(!ran);
    }

    #[test]
    fn menu_inputs_in_points() {
        let inputs = [
            Input::Move([0.5, 0.25]),
            Input::Button {
                at: [1.0, 1.0],
                button: egui::PointerButton::Primary,
                pressed: true,
            },
            Input::Escape,
        ];
        let ev = to_egui(&inputs, [0.0, 0.0], [1280.0, 720.0]);
        assert_eq!(ev.len(), 3, "Escape is not an egui event: {ev:?}");
        assert_eq!(ev[0], egui::Event::PointerMoved(egui::pos2(0.0, 0.0)));
        assert_eq!(ev[1], egui::Event::PointerMoved(egui::pos2(640.0, 180.0)));
        assert!(
            matches!(ev[2], egui::Event::PointerButton { pos, pressed: true, .. } if pos == egui::pos2(1280.0, 720.0))
        );
    }
}
