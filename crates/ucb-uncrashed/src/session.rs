// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge state on the game thread: commands, state publishing, watchdog.

use crate::drone::Drone;
use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};
use crate::world::{self, Shapes};
use ucb_proto::{BridgeStatus, Command, DroneSource, Shared};

/// Flight level load time beyond which the bridge gives up.
const LOAD_TIMEOUT_MS: u64 = 120_000;
/// Longer frame: Uncrashed's simulation is no longer complete (notes § 3).
const SLOW_FRAME_S: f32 = 0.032;

/// Lowest and highest of each value read back over a second (diagnostics).
#[derive(Debug, Default)]
pub struct InputRanges {
    low: Vec<f32>,
    high: Vec<f32>,
    since_ms: Option<u64>,
}

/// Names of the values of `Drone::input_probe`, in order.
pub const PROBED: [&str; 16] = [
    "throttle",
    "roll",
    "pitch",
    "yaw",
    "arm",
    "turtle",
    "reset",
    "respawn",
    "raw throttle",
    "raw roll",
    "raw pitch",
    "raw yaw",
    "arm down",
    "turtle down",
    "reset down",
    "respawn down",
];

impl InputRanges {
    /// One reading; returns the line to log once a second has passed.
    pub fn add(&mut self, v: &[f32; PROBED.len()], now_ms: u64) -> Option<String> {
        let since = *self.since_ms.get_or_insert(now_ms);
        if self.low.is_empty() {
            self.low = vec![f32::INFINITY; PROBED.len()];
            self.high = vec![f32::NEG_INFINITY; PROBED.len()];
        }
        for (i, x) in v.iter().enumerate().filter(|(_, x)| !x.is_nan()) {
            self.low[i] = self.low[i].min(*x);
            self.high[i] = self.high[i].max(*x);
        }
        if now_ms < since + 1000 {
            return None;
        }
        let line = PROBED
            .iter()
            .enumerate()
            .map(|(i, n)| {
                if self.low[i] <= self.high[i] {
                    format!("{n} {:+.2}..{:+.2}", self.low[i], self.high[i])
                } else {
                    format!("{n} -")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        *self = InputRanges::default();
        Some(line)
    }
}

/// How the drone actually moved over a second (diagnostics): its highest turn rate on each axis,
/// how often each rate reversed sharply (a shaking drone reverses tens of times a second), how
/// many ticks it was armed, and on how many ticks the sticks' values changed (the pace at which
/// the flight model sees new commands).
#[derive(Debug, Default)]
pub struct MotionStats {
    last_q: Option<[f32; 4]>,
    max: [f32; 3],
    sign: [i8; 3],
    reversals: [u32; 3],
    ticks: u32,
    armed: u32,
    changed: u32,
    last_axes: Option<[f32; 4]>,
    since_ms: Option<u64>,
}

/// A turn rate counts in a reversal only beyond this (degrees per second).
const REVERSAL_DEG_S: f32 = 20.0;

/// Body turn rates (roll, pitch, yaw, degrees per second) between two orientations `dt_s`
/// apart (quaternions x, y, z, w).
fn body_rates(prev: [f32; 4], cur: [f32; 4], dt_s: f32) -> [f32; 3] {
    let [ax, ay, az, aw] = [-prev[0], -prev[1], -prev[2], prev[3]];
    let [bx, by, bz, bw] = cur;
    let mut q = [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ];
    if q[3] < 0.0 {
        q = q.map(|c| -c);
    }
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    if n < 1e-9 || dt_s <= 0.0 {
        return [0.0; 3];
    }
    let per_axis = 2.0 * n.atan2(q[3]) / n / dt_s;
    [q[0], q[1], q[2]].map(|c| (c * per_axis).to_degrees())
}

impl MotionStats {
    /// One tick: the drone's orientation, the tick's length, whether it is armed and the four
    /// sticks' values. Returns the line to log once a second has passed.
    pub fn add(
        &mut self,
        q: [f32; 4],
        dt_s: f32,
        armed: bool,
        axes: [f32; 4],
        now_ms: u64,
    ) -> Option<String> {
        let since = *self.since_ms.get_or_insert(now_ms);
        self.ticks += 1;
        self.armed += u32::from(armed);
        if self.last_axes.is_some_and(|a| a != axes) {
            self.changed += 1;
        }
        self.last_axes = Some(axes);
        if let Some(prev) = self.last_q {
            for (i, r) in body_rates(prev, q, dt_s).into_iter().enumerate() {
                self.max[i] = self.max[i].max(r.abs());
                if r.abs() > REVERSAL_DEG_S {
                    let s = if r > 0.0 { 1 } else { -1 };
                    if self.sign[i] == -s {
                        self.reversals[i] += 1;
                    }
                    self.sign[i] = s;
                }
            }
        }
        self.last_q = Some(q);
        if now_ms < since + 1000 {
            return None;
        }
        let line = format!(
            "turn rates up to roll {:.0} deg/s, pitch {:.0} deg/s, yaw {:.0} deg/s;              reversals roll {}, pitch {}, yaw {}; armed {}/{} ticks; sticks changed on {}/{} ticks",
            self.max[0],
            self.max[1],
            self.max[2],
            self.reversals[0],
            self.reversals[1],
            self.reversals[2],
            self.armed,
            self.ticks,
            self.changed,
            self.ticks
        );
        *self = MotionStats {
            last_q: self.last_q,
            last_axes: self.last_axes,
            sign: self.sign,
            ..MotionStats::default()
        };
        Some(line)
    }
}

/// Whether the axes the mod writes stay as written until the next tick.
#[derive(Debug, Default)]
pub struct InjectWatch {
    written: Option<[f32; 4]>,
    ticks: u32,
    changed: u32,
    last: Option<(usize, f32, f32)>,
    since_ms: Option<u64>,
}

impl InjectWatch {
    /// One tick: `found`, the axes' values before this tick's write; `axes`, what is written
    /// now. Returns the line to log once a second has passed.
    pub fn tick(
        &mut self,
        found: &[Option<f32>; 4],
        axes: &[f32; 8],
        now_ms: u64,
    ) -> Option<String> {
        let since = *self.since_ms.get_or_insert(now_ms);
        self.ticks += 1;
        if let Some(w) = self.written {
            let moved = (0..4).find(|&i| found[i].is_some_and(|f| (f - w[i]).abs() > 0.02));
            if let Some(i) = moved {
                self.changed += 1;
                self.last = Some((i, w[i], found[i].unwrap_or_default()));
            }
        }
        self.written = Some([axes[0], axes[1], axes[2], axes[3]]);
        if now_ms < since + 1000 {
            return None;
        }
        let line = format!(
            "{} ticks, {} with an axis changed by Uncrashed since written{}",
            self.ticks,
            self.changed,
            self.last
                .map(|(i, w, f)| format!(" (axis {i}: written {w:+.2}, found {f:+.2})"))
                .unwrap_or_default()
        );
        let written = self.written;
        *self = InjectWatch {
            written,
            ..InjectWatch::default()
        };
        Some(line)
    }
}

/// Client silence beyond which Uncrashed is paused, then closed.
pub const PAUSE_AFTER_MS: u64 = 5_000;
pub const EXIT_AFTER_MS: u64 = 30_000;
/// Uncrashed still open this long after the exit request: close the window.
pub const CLOSE_AFTER_EXIT_MS: u64 = 10_000;
/// … then this long: terminate the process (never left open without a client).
pub const KILL_AFTER_EXIT_MS: u64 = 20_000;

/// What the guard thread does, independent of the game thread.
#[derive(Debug, PartialEq, Eq)]
pub enum Escalate {
    Wait,
    Close,
    Terminate,
}

/// Escalation according to the client's silence: the exit requested at 30 s by the game thread did
/// not succeed (tick disabled, game stuck, `QuitGame` without effect, bridge stopped at startup).
pub fn escalation(silence_ms: u64) -> Escalate {
    match silence_ms.saturating_sub(EXIT_AFTER_MS) {
        d if d > KILL_AFTER_EXIT_MS => Escalate::Terminate,
        d if d > CLOSE_AFTER_EXIT_MS => Escalate::Close,
        _ => Escalate::Wait,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Watch {
    Ok,
    Pause,
    Exit,
}

pub fn watchdog(now_ms: u64, last_client_ms: u64) -> Watch {
    match now_ms.saturating_sub(last_client_ms) {
        d if d > EXIT_AFTER_MS => Watch::Exit,
        d if d > PAUSE_AFTER_MS => Watch::Pause,
        _ => Watch::Ok,
    }
}

/// Has the load started at `since` exceeded `LOAD_TIMEOUT_MS`? (`since` may be slightly after
/// `now_ms`: it is recorded during the frame.)
/// A world told apart from another at the same address (its index in the object array).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldId {
    pub ptr: usize,
    pub index: i32,
}

impl WorldId {
    fn of(ue: &Ue, w: UObjectPtr) -> WorldId {
        WorldId {
            ptr: w.0,
            index: crate::ue::mem::read::<i32>(w.0 + ue.layout().obj_index).unwrap_or(-1),
        }
    }
}

/// Whether `candidate` is the world being loaded, not the one being left.
#[must_use]
pub fn is_new_world(candidate: WorldId, left: Option<WorldId>) -> bool {
    left != Some(candidate)
}

pub fn load_expired(now_ms: u64, since: u64) -> bool {
    now_ms.saturating_sub(since) > LOAD_TIMEOUT_MS
}

pub struct Session {
    pub ue: Ue,
    pub shared: &'static Shared,
    /// Watchdog reference while the client has never sent a heartbeat.
    started_ms: u64,
    paused_by_client: bool,
    paused_by_watchdog: bool,
    /// The drone sound silenced for a pause (logged when it changes).
    sound_silenced: bool,
    quitting: bool,
    /// Start of the flight level load in progress.
    loading_since: Option<u64>,
    /// The world the level was reopened from, until Unreal replaces it.
    left_world: Option<WorldId>,
    drone: Option<Drone>,
    /// Flight world where the drone was found: everything that lived there is forgotten if it changes.
    flight_world: Option<UObjectPtr>,
    shapes: Shapes,
    /// GTA's city (phase 3).
    city: crate::city::City,
    /// Uncrashed's resets to the level start, undone.
    respawn: crate::respawn::Respawn,
    /// The last moves table read (kept if GTA died in the middle of a write).
    moves: Box<ucb_proto::MovesTable>,
    injected: Option<[f32; 8]>,
    /// The mod's axes as last written, and what Uncrashed did with them since (logged once a
    /// second): ticks, ticks where an axis no longer held what was written, the last such axis.
    inject_watch: InjectWatch,
    /// What reaches the flight model, logged once a second of flight, whoever reads the devices.
    input_ranges: InputRanges,
    motion: MotionStats,
    /// The input classes' members were logged (once a session).
    inputs_described: bool,
    /// Uncrashed's own device reading, taken over while axes are injected: its controller and
    /// its calibration, to give back; and the next check that it did not bind a device again.
    inputs_taken: Option<(Option<UObjectPtr>, crate::drone::SetAside)>,
    inputs_check_ms: u64,
    /// The next check that the map edge is lifted (Uncrashed may build its level again).
    map_check_ms: u64,
    /// Sequence replayed by the bridge: simulated times and axes.
    track: Option<(Vec<f64>, Vec<[f32; 8]>)>,
    step: u64,
    sim_time_s: f64,
    /// Unpaused time with a drone, never reset (the settling of a build loaded by the menu).
    run_ms: u64,
    slow_frames: u32,
    slow_logged_ms: u64,
    /// The developer's tools (empty without the `dev-probes` feature).
    dev: crate::dev::DevTools,
    lens: crate::lens::LensReader,
    /// Uncrashed's OSD, read only when it is laid out (drawn off screen or in a visible window).
    osd: Option<crate::osd::OsdReader>,
    osd_reads: u32,
    rates: crate::rates::Wanted,
    flight: crate::rates::Wanted<ucb_proto::FlightSettings>,
    /// Uncrashed's own flight settings, read before the mod's are applied.
    uncrashed: crate::flight_settings::Capture,
    /// Uncrashed's official drones, as published to the client.
    official: Vec<crate::presets::Row>,
    /// The official drone asked by the client, and the drone it was last applied to.
    build: Option<DroneSource>,
    build_applied_to: Option<crate::ue::UObjectPtr>,
    /// Uncrashed has loaded its settings onto the drone's controller.
    settings_loaded: bool,
    /// A build loaded through Uncrashed's drone menu, still being computed.
    settle: crate::builds::Settle,
}

impl Session {
    pub fn new(ue: Ue, shared: &'static Shared, now_ms: u64) -> Session {
        Session {
            ue,
            shared,
            started_ms: now_ms,
            paused_by_client: false,
            paused_by_watchdog: false,
            sound_silenced: false,
            quitting: false,
            loading_since: None,
            left_world: None,
            drone: None,
            flight_world: None,
            shapes: Shapes::default(),
            city: crate::city::City::default(),
            respawn: crate::respawn::Respawn::default(),
            moves: Box::default(),
            injected: None,
            inject_watch: InjectWatch::default(),
            input_ranges: InputRanges::default(),
            motion: MotionStats::default(),
            inputs_described: false,
            inputs_taken: None,
            inputs_check_ms: 0,
            map_check_ms: 0,
            track: None,
            step: 0,
            sim_time_s: 0.0,
            run_ms: 0,
            slow_frames: 0,
            slow_logged_ms: 0,
            dev: crate::dev::DevTools::new(),
            lens: crate::lens::LensReader::default(),
            osd: (crate::boot::command_line_has("-RenderOffScreen")
                || crate::boot::command_line_has("-ucbvisible")
                || crate::boot::osd_image_mode())
            .then(crate::osd::OsdReader::default),
            osd_reads: 0,
            rates: crate::rates::Wanted::default(),
            flight: crate::rates::Wanted::default(),
            uncrashed: crate::flight_settings::Capture::default(),
            official: Vec::new(),
            build: None,
            build_applied_to: None,
            settings_loaded: false,
            settle: crate::builds::Settle::default(),
        }
    }

    /// One game tick (game thread).
    pub fn on_tick(&mut self, now_ms: u64, delta_s: f32) {
        self.shared
            .header
            .bridge_heartbeat_ms
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);
        while let Some(c) = self.shared.commands.pop() {
            match c {
                Ok(c) => self.apply(c),
                Err(e) => crate::log!("unreadable command: {e:?}"),
            }
        }
        let client = self
            .shared
            .header
            .client_heartbeat_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        match watchdog(now_ms, if client == 0 { self.started_ms } else { client }) {
            Watch::Ok if self.paused_by_watchdog => {
                crate::log!("client back: resuming");
                self.paused_by_watchdog = false;
                self.set_paused(self.paused_by_client);
            }
            Watch::Pause if !self.paused_by_watchdog => {
                crate::log!("client silent for {PAUSE_AFTER_MS} ms: pausing");
                self.paused_by_watchdog = true;
                self.set_paused(true);
            }
            Watch::Exit if !self.quitting => {
                crate::log!("client silent for {EXIT_AFTER_MS} ms: closing Uncrashed");
                self.quit();
            }
            _ => {}
        }
        if self.quitting {
            return;
        }
        if let Some(since) = self.loading_since {
            self.poll_loading(now_ms, since);
        }
        // what the mod applies waits for Uncrashed's own settings load, which would overwrite it
        self.settings_loaded = self
            .drone
            .as_ref()
            .is_some_and(|d| crate::flight_settings::settings_loaded(&self.ue, d.pawn));
        if self.settings_loaded {
            // Uncrashed's own values first, before anything the mod loads or applies
            self.capture_uncrashed(now_ms);
            self.apply_build();
            self.apply_rates();
            self.apply_flight_settings();
        }
        let pawn = self.drone.as_ref().map(|d| d.pawn);
        if let Some(p) = pawn.filter(|_| now_ms >= self.map_check_ms) {
            self.map_check_ms = now_ms + 1000;
            if let Some(was) = crate::map_limit::lift(&self.ue, p) {
                crate::log!(
                    "map edge lifted: MaxDistance {was} cm, now {} cm (no signal loss far away)",
                    crate::map_limit::NO_LIMIT_CM
                );
            }
        }
        let world = if crate::dev::BUILT {
            self.world()
        } else {
            None
        };
        if let Some(m) = self.dev.tick(&self.ue, now_ms, world, pawn, !self.paused()) {
            self.shared.header.set_message(&m);
        }
        self.fly(now_ms, delta_s);
    }

    /// Reads the official drones once and publishes them (the table may only load with the
    /// flight level: a miss scans every object, so this is only tried at given moments).
    fn publish_presets(&mut self) {
        if !self.official.is_empty() {
            return;
        }
        self.official = crate::presets::official(&self.ue);
        if self.official.is_empty() {
            return;
        }
        let list: Vec<_> = self.official.iter().map(|r| r.preset.clone()).collect();
        crate::log!(
            "official drones: {}",
            list.iter()
                .map(|p| p.row.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        self.shared
            .presets
            .write(ucb_proto::PresetTable::from_list(&list));
        self.export_icons();
    }

    /// The icons of the official drones missing from the mod's cache.
    fn export_icons(&self) {
        let (Some(data), Some(world)) = (
            ucb_launch::paths::mod_data_dir(),
            self.drone.as_ref().map(|d| d.pawn),
        ) else {
            return;
        };
        for (row, file) in crate::icons::missing(&self.official, &data) {
            let result = crate::presets::icon_of(&self.ue, row)
                .ok_or("no icon")
                .and_then(|icon| crate::icons::export(&self.ue, world, icon, &file));
            match result {
                Ok(()) => crate::log!("icon exported: {}", row.preset.row),
                Err(e) => crate::log!("icon {} not exported: {e}", row.preset.row),
            }
        }
    }

    /// The official drone asked by the client, on each drone Uncrashed creates.
    /// The drone asked by the client (an official drone or a saved build), loaded once per
    /// drone by Uncrashed's own drone menu; the mod's rates and settings go on again once it
    /// has settled.
    fn apply_build(&mut self) {
        // counted in unpaused time: a paused Uncrashed does not compute the build
        if self.settle.due(self.run_ms) {
            crate::log!("drone settled: rates and flight settings applied again");
            self.rates.reapply();
            self.flight.reapply();
        }
        let Some(pawn) = self.drone.as_ref().map(|d| d.pawn) else {
            return;
        };
        let Some(wanted) = self.build.clone() else {
            return;
        };
        if self.build_applied_to == Some(pawn) {
            return;
        }
        // once per drone either way: a failure would repeat every tick
        self.build_applied_to = Some(pawn);
        match self.load_build(pawn, &wanted) {
            Ok(name) => {
                crate::log!("drone loaded by Uncrashed: {name}");
                self.settle.start(self.run_ms);
            }
            Err(e) => {
                crate::log!("drone {wanted:?} not loaded: {e}");
                self.shared
                    .header
                    .set_message(&format!("drone not loaded: {e}"));
            }
        }
    }

    fn load_build(
        &self,
        pawn: crate::ue::UObjectPtr,
        wanted: &DroneSource,
    ) -> Result<String, String> {
        use crate::builds;
        match wanted {
            DroneSource::User(name) => {
                let b = builds::user_build(&self.ue, name)?;
                builds::load(&self.ue, &b, name)?;
                Ok(name.clone())
            }
            DroneSource::Preset(row) => {
                let r = crate::presets::find(&self.official, row)
                    .ok_or_else(|| format!("official drone {row} not in Uncrashed's list"))?;
                let through_menu = crate::presets::build_of(&self.ue, r, pawn, builds::BUILD_SIZE)
                    .ok_or("official build unreadable")
                    .and_then(|b| builds::load(&self.ue, &b, row));
                match through_menu {
                    Ok(()) => Ok(r.preset.name.clone()),
                    Err(e) => {
                        // without the drone menu: Uncrashed's preset computation
                        crate::log!(
                            "official drone through the menu failed ({e}): preset computation"
                        );
                        crate::presets::apply(&self.ue, pawn, r)?;
                        Ok(format!("{} (preset computation)", r.preset.name))
                    }
                }
            }
            DroneSource::Current => Err("the current build comes with the level".into()),
        }
    }

    /// Uncrashed's own flight settings read once per controller, then the client's applied on
    /// each drone Uncrashed creates.
    /// A new drone (perhaps at the old one's address): everything the mod applies goes on it.
    fn forget_applied(&mut self) {
        self.rates.reapply();
        self.flight.reapply();
        self.build_applied_to = None;
    }

    /// Uncrashed's own flight settings, read once per controller (the camera angle and volume
    /// again while unknown).
    fn capture_uncrashed(&mut self, now_ms: u64) {
        let Some(drone) = self.drone.as_ref() else {
            return;
        };
        let (pawn, controller) = (drone.pawn, drone.controller());
        let ue = &self.ue;
        let mut read = false;
        self.uncrashed.update(controller, || {
            read = true;
            crate::flight_settings::read_uncrashed(ue, pawn)
        });
        self.uncrashed
            .fill_missing(now_ms, || crate::flight_settings::read_view(ue, pawn));
        if read {
            crate::log!(
                "Uncrashed's own flight settings: {:?}",
                self.uncrashed.values()
            );
        }
    }

    fn apply_flight_settings(&mut self) {
        let Some(drone) = self.drone.as_ref() else {
            return;
        };
        let (pawn, controller) = (drone.pawn, drone.controller());
        if !self.uncrashed.ready_for(controller) {
            return;
        }
        let Some(s) = self.flight.due(Some(pawn)) else {
            return;
        };
        let missing = crate::flight_settings::apply(&self.ue, pawn, &s, self.paused());
        if missing.is_empty() {
            crate::log!("flight settings applied: {s:?}");
        } else {
            crate::log!(
                "flight settings applied without {}: {s:?}",
                missing.join(", ")
            );
        }
        self.flight.applied(pawn);
    }

    /// The client's rates, on each drone Uncrashed creates.
    fn apply_rates(&mut self) {
        let pawn = self.drone.as_ref().map(|d| d.pawn);
        let (Some(r), Some(p)) = (self.rates.due(pawn), pawn) else {
            return;
        };
        if crate::rates::apply(&self.ue, p, &r) {
            crate::log!("rates applied: type {} {:?}", r.kind, r.axes);
        } else {
            crate::log!("rates not applied: Set Betaflight Rates unavailable");
        }
        // once per drone either way: a failure would repeat every tick
        self.rates.applied(p);
    }

    fn paused(&self) -> bool {
        self.paused_by_client || self.paused_by_watchdog
    }

    /// Is the flight level loaded, with the player's drone?
    fn poll_loading(&mut self, now_ms: u64, since: u64) {
        let world = self.world().filter(|&w| {
            self.ue.path_name(w) == world::LEVEL_WORLD
                && is_new_world(WorldId::of(&self.ue, w), self.left_world)
        });
        if let Some(w) = world
            && let Some(drone) = Drone::find(&self.ue, w)
        {
            let n = world::disable_collisions(&self.ue, w, &[drone.pawn]);
            crate::log!(
                "level ready in {} ms; collisions removed from {n} scenery components",
                now_ms.saturating_sub(since)
            );
            if crate::boot::osd_image_mode() {
                // only the OSD is shared with GTA: the world is not drawn at all
                let ok = crate::console::world_rendering(&self.ue, drone.pawn, false);
                crate::log!("world rendering turned off: {ok}");
                #[cfg(windows)]
                if let Err(e) =
                    crate::osd_image::install(&self.shared.osd_image, std::process::id())
                {
                    crate::log!("osd image: not installed ({e})");
                }
            } else if crate::boot::command_line_has("-RenderOffScreen") {
                let ok =
                    crate::console::run(&self.ue, drone.pawn, crate::console::OFF_SCREEN_RENDER);
                crate::log!(
                    "3D rendering reduced ({}): {ok}",
                    crate::console::OFF_SCREEN_RENDER
                );
            }
            let start = drone.read_state(&self.ue).pos_cm;
            crate::log!("level start {start:?}");
            self.respawn.level_start(start);
            self.drone = Some(drone);
            self.forget_applied();
            self.flight_world = Some(w);
            self.left_world = None;
            self.loading_since = None;
            self.step = 0;
            self.sim_time_s = 0.0;
            self.shared.header.set_message("");
            self.publish_presets();
            self.shared.header.set_status(BridgeStatus::DroneReady);
            if self.paused() {
                // a pause requested during loading applies to the new world
                self.set_paused(true);
            }
        } else if load_expired(now_ms, since) {
            self.loading_since = None;
            self.shared.header.set_message("flight level never loaded");
            self.shared.header.set_status(BridgeStatus::Failed);
            crate::log!("flight level never loaded");
        }
    }

    /// Injected inputs, published state, slow frames logged.
    fn fly(&mut self, now_ms: u64, delta_s: f32) {
        if self.drone.is_none() {
            return;
        }
        // world changed (back to the menu, another level): its actors are destroyed by Unreal
        let world = self.world();
        if world != self.flight_world {
            crate::log!("flight level left: drone and shapes forgotten");
            self.drone = None;
            #[cfg(windows)]
            crate::osd_image::set_flying(false);
            self.flight_world = None;
            self.shapes.forget();
            self.city.forget();
            self.shared
                .header
                .city_epoch
                .fetch_add(1, std::sync::atomic::Ordering::Release);
            self.respawn.forget();
            self.track = None;
            self.inputs_taken = None;
            self.shared.header.set_message("flight level left");
            self.shared.header.set_status(BridgeStatus::WorldReady);
            return;
        }
        if self.drone.as_ref().is_some_and(|d| !d.alive(&self.ue)) {
            // Uncrashed may have recreated the drone (respawn): pick up the new one
            match world.and_then(|w| Drone::find(&self.ue, w)) {
                Some(d) => {
                    crate::log!("drone recreated by Uncrashed: picked up");
                    self.drone = Some(d);
                    self.forget_applied();
                }
                None => {
                    crate::log!("drone gone");
                    self.drone = None;
                    #[cfg(windows)]
                    crate::osd_image::set_flying(false);
                    self.shared.header.set_message("drone gone");
                    self.shared.header.set_status(BridgeStatus::WorldReady);
                    return;
                }
            }
        }
        let Some(drone) = &self.drone else { return };
        if self.injected.is_some() || self.track.is_some() {
            // a new level has a new controller: its calibration is Uncrashed's again
            if self
                .inputs_taken
                .as_ref()
                .is_some_and(|(c, _)| *c != drone.controller())
            {
                self.inputs_taken = None;
            }
            if self.inputs_taken.is_none() {
                if !self.inputs_described {
                    self.inputs_described = true;
                    for line in drone.describe_input_classes(&self.ue) {
                        crate::log!("inputs: {line}");
                    }
                }
                crate::log!(
                    "inputs: Uncrashed's bindings before: {}",
                    drone.bindings(&self.ue)
                );
                let saved = drone.take_inputs(&self.ue);
                crate::log!("inputs: set aside: {saved:?}");
                crate::log!(
                    "inputs: the mod's controls fly (Uncrashed's device reading set aside)"
                );
                self.inputs_taken = Some((drone.controller(), saved));
                self.inputs_check_ms = now_ms + 1000;
            } else if now_ms >= self.inputs_check_ms {
                self.inputs_check_ms = now_ms + 1000;
                if drone.device_bound(&self.ue) {
                    let again = drone.take_inputs(&self.ue);
                    if let Some((_, saved)) = &mut self.inputs_taken {
                        // the device's bindings are the ones to give back at the end
                        saved.bindings.update(&again.bindings);
                    }
                    crate::log!(
                        "inputs: Uncrashed bound a device again, set aside; to give back: {}",
                        self.inputs_taken
                            .as_ref()
                            .map(|(_, s)| format!("{:?}", s.bindings))
                            .unwrap_or_default()
                    );
                }
            }
        }
        if let Some(axes) = &self.injected {
            let found = drone.axis_values(&self.ue);
            if let Some(line) = self.inject_watch.tick(&found, axes, now_ms) {
                crate::log!("inputs: {line}");
            }
            drone.set_raw_axes(&self.ue, axes);
        }
        if !self.paused() {
            let who = if self.injected.is_some() {
                "mod"
            } else {
                "Uncrashed"
            };
            if let Some(line) = self.input_ranges.add(&drone.input_probe(&self.ue), now_ms) {
                crate::log!("inputs seen ({who}): {line}");
            }
        }
        if let Some(w) = world {
            // never a blocking read: GTA's process may die in the middle of a write
            self.shared
                .moves
                .refresh(&mut self.moves, ucb_proto::TRY_READS);
            self.city.tick(
                &self.ue,
                w,
                &self.moves,
                std::time::Instant::now(),
                self.paused(),
            );
        }
        // no copies while paused (on landing, the drone stays but GTA no longer shows it)
        #[cfg(windows)]
        crate::osd_image::set_flying(!self.paused());
        if self.paused() {
            return;
        }
        self.step += 1;
        self.sim_time_s += f64::from(delta_s);
        self.run_ms += (f64::from(delta_s) * 1000.0) as u64;
        let mut state = drone.read_state(&self.ue);
        if let Some((pos, yaw)) = self.respawn.check(state.pos_cm) {
            // under GTA's ground, maybe: back where the client placed it, snapped to the ground
            let ok = drone.place(&self.ue, pos, yaw);
            crate::log!(
                "drone put back at the level start by Uncrashed: placed again at {pos:?} ({ok})"
            );
            self.respawn.placed(pos, yaw);
            state = drone.read_state(&self.ue);
        }
        let axes = [
            state.raw_axes[0],
            state.raw_axes[1],
            state.raw_axes[2],
            state.raw_axes[3],
        ];
        if let Some(line) = self
            .motion
            .add(state.rot_xyzw, delta_s, state.armed != 0, axes, now_ms)
        {
            let who = if self.injected.is_some() {
                "mod"
            } else {
                "Uncrashed"
            };
            crate::log!("motion ({who}): {line}");
        }
        state.lens_k = self.lens.tick(&self.ue, now_ms, drone.pawn);
        state.step = self.step;
        state.sim_time_s = self.sim_time_s;
        state.uncrashed = self.uncrashed.values();
        state.setting_up = u8::from(crate::builds::setting_up(
            self.settings_loaded,
            self.build.is_some(),
            self.build_applied_to == Some(drone.pawn),
            &self.settle,
        ));
        // how long the drone has been ready, for `arm = hold` (see `drone.rs`)
        {
            use std::sync::atomic::Ordering;
            let ticks = &crate::drone::READY_TICKS;
            if state.setting_up != 0 {
                ticks.store(0, Ordering::Relaxed);
            } else {
                ticks.store(ticks.load(Ordering::Relaxed).saturating_add(1), Ordering::Relaxed);
            }
        }
        // GTA's city only: not the drone, not the sea box
        let mut ignore = self.shapes.actors();
        ignore.push(drone.pawn);
        let grounds = world.and_then(|w| {
            self.city.grounds(
                &self.ue,
                w,
                &ignore,
                state.pos_cm,
                std::time::Instant::now(),
            )
        });
        (state.floor_cm, state.ground_cm) = grounds.unwrap_or((f32::NAN, f32::NAN));
        self.shared.state.write(state);
        if let Some(reader) = self.osd.as_mut() {
            #[cfg(windows)]
            reader.set_period_ms(if crate::osd_image::live() {
                crate::osd::IMAGE_PERIOD_MS
            } else {
                crate::osd::PERIOD_MS
            });
            let t0 = std::time::Instant::now();
            if let Some(table) = reader.tick(&self.ue, now_ms, drone.pawn) {
                self.shared.osd.write(table);
                self.osd_reads += 1;
                // the first read (lookups) and a usual one
                if self.osd_reads == 1 || self.osd_reads == 200 {
                    crate::log!(
                        "OSD: {} items, faces {:?}, read in {:.2} ms",
                        table.items().len(),
                        table.faces(),
                        t0.elapsed().as_secs_f64() * 1000.0
                    );
                }
            }
        }
        // the sequence gives the next frame's inputs, at the simulated time reached
        if let Some((times, axes)) = &self.track {
            match ucb_proto::row_at(times, self.sim_time_s) {
                Some(i) => drone.set_raw_axes(&self.ue, &axes[i]),
                None if self.sim_time_s >= times[0] => {
                    crate::log!("sequence finished at t={:.3}", self.sim_time_s);
                    self.track = None;
                }
                None => {}
            }
        }
        if delta_s > SLOW_FRAME_S {
            self.slow_frames += 1;
        }
        if self.slow_frames > 0 && now_ms.saturating_sub(self.slow_logged_ms) > 1_000 {
            crate::log!(
                "{} frame(s) longer than 32 ms (last: {:.1} ms)",
                self.slow_frames,
                delta_s * 1000.
            );
            self.slow_frames = 0;
            self.slow_logged_ms = now_ms;
        }
    }

    fn apply(&mut self, c: Command) {
        match c {
            Command::SetPaused(p) => {
                self.paused_by_client = p;
                self.set_paused(p || self.paused_by_watchdog);
            }
            Command::SetRates(r) => self.rates.set(r),
            Command::SetFlightSettings(s) => self.flight.set(s),
            Command::Shutdown => {
                crate::log!("shutdown requested by the client");
                self.quit();
            }
            Command::LoadDrone(DroneSource::Preset(row)) => {
                self.publish_presets();
                self.build = Some(DroneSource::Preset(row));
                self.build_applied_to = None;
            }
            Command::LoadDrone(DroneSource::Current) => {
                self.build = None;
                let Some(w) = self.world() else {
                    crate::log!("LoadDrone: no world");
                    return;
                };
                if world::open_level(&self.ue, w, world::LEVEL) {
                    crate::log!("opening level {}", world::LEVEL);
                    self.left_world = Some(WorldId::of(&self.ue, w));
                    self.drone = None;
                    #[cfg(windows)]
                    crate::osd_image::set_flying(false);
                    self.shapes.forget();
                    self.city.forget();
                    self.shared
                        .header
                        .city_epoch
                        .fetch_add(1, std::sync::atomic::Ordering::Release);
                    self.respawn.forget();
                    self.loading_since = Some(crate::now_ms());
                    self.shared.header.set_status(BridgeStatus::WorldReady);
                } else {
                    self.shared.header.set_message("cannot open the level");
                    crate::log!("OpenLevel failed");
                }
            }
            Command::LoadDrone(DroneSource::User(name)) => {
                self.build = Some(DroneSource::User(name));
                self.build_applied_to = None;
            }
            Command::Place { pos_cm, yaw_deg } => match &self.drone {
                Some(d) => {
                    let ok = d.place(&self.ue, pos_cm, yaw_deg);
                    // the takeoff hold places the drone again and again at the same point
                    let again = self.respawn.placement() == Some((pos_cm, yaw_deg));
                    if ok {
                        self.respawn.placed(pos_cm, yaw_deg);
                    }
                    if !ok || !again {
                        crate::log!(
                            "placement {pos_cm:?} yaw {yaw_deg}: {}",
                            if ok { "done" } else { "refused" }
                        );
                    }
                    if self.shared.header.status() == BridgeStatus::DroneReady {
                        self.shared.header.set_status(if self.paused() {
                            BridgeStatus::Paused
                        } else {
                            BridgeStatus::Flying
                        });
                    }
                }
                None => crate::log!("Place without a drone"),
            },
            Command::AddShape(s) => match self.world() {
                Some(w) if self.drone.is_some() => {
                    self.shapes.add(&self.ue, w, &s);
                }
                _ => crate::log!("shape {} ignored: no flight world", s.id),
            },
            Command::RemoveShape { id } => self.shapes.remove(&self.ue, id),
            Command::DefineMesh { mesh, span } => {
                // SAFETY: the bridge is the pool's single reader.
                let blob = unsafe { self.shared.meshes.read(span) };
                self.shared.meshes.release(span.end());
                match blob.as_deref().map(ucb_proto::MeshData::decode) {
                    Some(Ok(data)) => self.city.define(mesh, &data),
                    Some(Err(e)) => crate::log!("mesh {mesh:#x} refused: {e:?}"),
                    None => crate::log!("mesh {mesh:#x}: span {span:?} not in the pool"),
                }
            }
            Command::ForgetMesh { mesh } => self.city.forget_mesh(mesh),
            Command::PlaceBody {
                body,
                mesh,
                pos_cm,
                rot_xyzw,
            } => self.city.place(&self.ue, body, mesh, pos_cm, rot_xyzw),
            Command::RemoveBody { body } => self.city.remove(&self.ue, body),
            Command::ClearBodies => {
                crate::log!("city: {} bodies cleared (end of flight)", self.city.len());
                self.city.clear_bodies(&self.ue);
            }
            Command::RawAxes(a) => self.injected = Some(a),
            Command::PlayTrack => {
                let rows = self.shared.track.read();
                crate::log!("sequence of {} rows replayed", rows.len());
                self.injected = None;
                self.inject_watch = InjectWatch::default();
                self.track = (!rows.is_empty()).then(|| {
                    (
                        rows.iter().map(|r| r.t).collect(),
                        rows.iter().map(|r| r.axes).collect(),
                    )
                });
            }
            Command::ReleaseAxes => {
                self.injected = None;
                self.inject_watch = InjectWatch::default();
                self.give_back_inputs();
            }
        }
    }

    /// Uncrashed reads the devices again with its own settings.
    fn give_back_inputs(&mut self) {
        if let (Some((controller, saved)), Some(drone)) = (self.inputs_taken.take(), &self.drone)
            && drone.controller() == controller
        {
            drone.give_back_inputs(&self.ue, &saved);
            crate::log!(
                "inputs: Uncrashed reads the devices again: {}",
                drone.bindings(&self.ue)
            );
        }
    }

    /// The displayed world (`GEngine.GameViewport.World`).
    pub fn world(&self) -> Option<UObjectPtr> {
        let ue = &self.ue;
        let engine = ue.gengine()?;
        let viewport =
            mem::ptr(engine.0 + ue.property_offset(ue.class_of(engine)?, "GameViewport")?)?;
        let vp = UObjectPtr(viewport);
        mem::ptr(viewport + ue.property_offset(ue.class_of(vp)?, "World")?).map(UObjectPtr)
    }

    /// Default object of a native `/Script/Engine` class (target of static functions).
    pub fn engine_cdo(&self, class: &str) -> Option<UObjectPtr> {
        self.ue
            .find_path(&format!("/Script/Engine.Default__{class}"))
    }

    /// `UGameplayStatics::SetGamePaused(World, p)`.
    pub fn set_paused(&mut self, p: bool) {
        let ok = (|| {
            let world = self.world()?;
            let cdo = self.engine_cdo("GameplayStatics")?;
            let mut call = Call::new(
                &self.ue,
                self.ue.find_class("GameplayStatics")?,
                "SetGamePaused",
            )?;
            call.set("WorldContextObject", world.0).set("bPaused", p);
            // SAFETY: game thread, parameters written by name.
            unsafe { call.invoke(cdo) }.then_some(())
        })();
        if ok.is_none() {
            crate::log!("SetGamePaused({p}) failed");
            return;
        }
        // the game pause leaves the drone's motors humming: silent until the flight goes on
        if let Some(world) = self.world() {
            let volume = self.flight.value().map(|s| s.volume);
            if !crate::flight_settings::sync_drone_sound(&self.ue, world, p, volume) {
                crate::log!(
                    "drone sound not {}",
                    if p { "silenced" } else { "restored" }
                );
            } else if self.sound_silenced != p {
                crate::log!("drone sound {}", if p { "silenced" } else { "restored" });
            }
            self.sound_silenced = p;
        }
        let s = self.shared.header.status();
        if p && s == BridgeStatus::Flying {
            self.shared.header.set_status(BridgeStatus::Paused);
        } else if !p && s == BridgeStatus::Paused {
            self.shared.header.set_status(BridgeStatus::Flying);
        }
    }

    /// Clean shutdown: `UKismetSystemLibrary::QuitGame`, otherwise `WM_CLOSE` to the main window.
    pub fn quit(&mut self) {
        self.quitting = true;
        crate::tick::disable();
        let ok = (|| {
            let world = self.world()?;
            let class = self.ue.find_class("KismetSystemLibrary")?;
            let cdo = self.engine_cdo("KismetSystemLibrary")?;
            let mut call = Call::new(&self.ue, class, "QuitGame")?;
            // QuitPreference 0 = Quit
            call.set("WorldContextObject", world.0)
                .set("SpecificPlayer", 0usize)
                .set("QuitPreference", 0u8);
            // SAFETY: game thread.
            unsafe { call.invoke(cdo) }.then_some(())
        })();
        if ok.is_none() {
            crate::log!("QuitGame failed: WM_CLOSE");
            crate::boot::close_main_window();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reopening the level the drone is in: the old world stays until Unreal switches, and must
    /// not pass for the new one (it would be left right after, and loaded again, forever).
    #[test]
    fn the_world_being_left_is_not_the_loaded_one() {
        let old = WorldId {
            ptr: 0x1000,
            index: 7,
        };
        assert!(!is_new_world(old, Some(old)));
        assert!(is_new_world(
            WorldId {
                ptr: 0x2000,
                index: 9
            },
            Some(old)
        ));
        // the new world at the old one's address: told apart by its index
        assert!(is_new_world(
            WorldId {
                ptr: 0x1000,
                index: 9
            },
            Some(old)
        ));
        assert!(
            is_new_world(old, None),
            "first load: any world of the level"
        );
    }

    #[test]
    fn escalates_if_uncrashed_does_not_close() {
        // the game thread requests exit at 30 s; if it does not succeed (tick disabled, game
        // stuck, QuitGame without effect), the guard thread closes the window, then terminates
        assert_eq!(escalation(EXIT_AFTER_MS), Escalate::Wait);
        assert_eq!(
            escalation(EXIT_AFTER_MS + CLOSE_AFTER_EXIT_MS),
            Escalate::Wait
        );
        assert_eq!(
            escalation(EXIT_AFTER_MS + CLOSE_AFTER_EXIT_MS + 1),
            Escalate::Close
        );
        assert_eq!(
            escalation(EXIT_AFTER_MS + KILL_AFTER_EXIT_MS + 1),
            Escalate::Terminate
        );
        assert_eq!(escalation(0), Escalate::Wait);
    }

    #[test]
    fn motion_measures_turn_rates_reversals_and_stick_updates() {
        let mut m = MotionStats::default();
        let yaw_q = |deg: f32| {
            let h = deg.to_radians() / 2.0;
            [0.0, 0.0, h.sin(), h.cos()]
        };
        let roll_q = |deg: f32| {
            let h = deg.to_radians() / 2.0;
            [h.sin(), 0.0, 0.0, h.cos()]
        };
        // 90 deg/s of steady yaw, 10 ms ticks, armed, sticks still
        for i in 0..100u64 {
            let line = m.add(yaw_q(0.9 * i as f32), 0.01, true, [0.0; 4], i * 10);
            assert_eq!(line, None, "tick {i}");
        }
        let line = m.add(yaw_q(90.0), 0.01, true, [0.0; 4], 1000).unwrap();
        assert!(line.contains("yaw 90 deg/s"), "{line}");
        assert!(line.contains("roll 0 deg/s"), "{line}");
        assert!(line.contains("reversals roll 0, pitch 0, yaw 0"), "{line}");
        assert!(line.contains("armed 101/101"), "{line}");
        assert!(line.contains("sticks changed on 0/101"), "{line}");
        // roll shaking back and forth every tick: 2 degrees each way at 10 ms, sticks moving
        let mut m = MotionStats::default();
        for i in 0..=100u64 {
            let deg = if i % 2 == 0 { 0.0 } else { 2.0 };
            let axes = [0.0, i as f32 / 100.0, 0.0, 0.0];
            if let Some(line) = m.add(roll_q(deg), 0.01, false, axes, i * 10) {
                assert!(line.contains("roll 200 deg/s"), "{line}");
                assert!(line.contains("reversals roll 99,"), "{line}");
                assert!(line.contains("armed 0/101"), "{line}");
                assert!(line.contains("sticks changed on 100/101"), "{line}");
                return;
            }
        }
        panic!("no line after a second");
    }

    #[test]
    fn input_ranges_once_a_second() {
        let mut r = InputRanges::default();
        let mut v = [f32::NAN; PROBED.len()];
        v[3] = 0.5;
        assert_eq!(r.add(&v, 0), None);
        v[3] = -0.25;
        v[11] = 1.0;
        v[13] = 1.0;
        let line = r.add(&v, 1000).unwrap();
        assert!(
            line.starts_with("throttle -, roll -, pitch -, yaw -0.25..+0.50, arm -"),
            "{line}"
        );
        assert!(line.contains("raw yaw +1.00..+1.00"), "{line}");
        // Uncrashed's own reading of the buttons (`IsDown`: 1 down, 0 up)
        assert!(
            line.ends_with("arm down -, turtle down +1.00..+1.00, reset down -, respawn down -"),
            "{line}"
        );
        assert_eq!(r.add(&v, 1100), None, "a new second starts");
    }

    #[test]
    fn inject_watch_counts_axes_changed_between_ticks() {
        let mut w = InjectWatch::default();
        let axes = [0.5, 0.0, 0.0, 0.0, -1.0, -1.0, -1.0, -1.0];
        assert_eq!(w.tick(&[None; 4], &axes, 0), None);
        // held as written
        assert_eq!(
            w.tick(&[Some(0.5), Some(0.0), Some(0.0), Some(0.0)], &axes, 400),
            None
        );
        // yaw changed by someone else
        let line = w
            .tick(&[Some(0.5), Some(0.0), Some(0.0), Some(0.9)], &axes, 1000)
            .unwrap();
        assert_eq!(
            line,
            "3 ticks, 1 with an axis changed by Uncrashed since written (axis 3: written +0.00, found +0.90)"
        );
    }

    #[test]
    fn watchdog_pause_then_exit() {
        assert_eq!(watchdog(10_000, 9_000), Watch::Ok);
        assert_eq!(watchdog(10_000, 4_000), Watch::Pause);
        assert_eq!(watchdog(40_000, 9_000), Watch::Exit);
        // client clock ahead (read during a write): no overflow
        assert_eq!(watchdog(10_000, 10_500), Watch::Ok);
    }

    #[test]
    fn load_expires_without_overflow() {
        // start recorded after the frame clock: no immediate expiry
        assert!(!load_expired(10_000, 10_005));
        assert!(!load_expired(10_000 + LOAD_TIMEOUT_MS, 10_000));
        assert!(load_expired(10_001 + LOAD_TIMEOUT_MS, 10_000));
    }
}
