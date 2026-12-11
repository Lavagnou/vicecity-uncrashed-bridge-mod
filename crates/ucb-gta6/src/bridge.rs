// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge client on the GTA side, on its own thread (`ucb-client`): it
//! launches Uncrashed through Steam (`ucb_launch`), beats the heartbeat every
//! 20 ms whatever GTA does (loading screen included), drives the flight
//! preparation and publishes the latest drone state. The frame hook only
//! reads copies from it, and never waits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ucb_launch::process::{
    LaunchError, Session, bridge_args, for_uncrashed, with_adapter, with_return_window,
};
use ucb_launch::steam;
use ucb_proto::{
    BridgeStatus, Command, DroneSource, DroneState, FlightRates, Preset, ShapeDesc, ShapeKind,
    TRY_READS,
};

/// One turn of the client thread: the heartbeat never drifts further than this.
pub const TURN: Duration = Duration::from_millis(20);
/// Turn while the mod's controls fly.
pub const FAST_TURN: Duration = Duration::from_millis(2);
/// Half-side of the sea's surface box (cm): 2 km around the takeoff.
pub const SEA_HALF_CM: f32 = 200_000.0;
/// Half-depth of the sea's surface box (cm).
const SEA_HALF_DEPTH_CM: f32 = 5_000.0;
/// Uncrashed shape id of the sea's surface.
const SEA_SHAPE: u32 = 1;

/// The sea's surface box for a flight from `anchor` (absolute): its top at
/// [`crate::flight::SEA_LEVEL_M`], Uncrashed's safety floor under GTA's city.
#[must_use]
pub fn sea_surface(anchor: &crate::adapter::Anchor) -> ShapeDesc {
    let top_cm = ((crate::flight::SEA_LEVEL_M - anchor.origin_m.z) * 100.0) as f32;
    ShapeDesc {
        id: SEA_SHAPE,
        kind: ShapeKind::Box {
            half_cm: [SEA_HALF_CM, SEA_HALF_CM, SEA_HALF_DEPTH_CM],
        },
        pos_cm: [0.0, 0.0, top_cm - SEA_HALF_DEPTH_CM],
        rot_xyzw: [0.0, 0.0, 0.0, 1.0],
        material: 0,
    }
}

/// What the mod knows about Uncrashed, shown by the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Uncrashed {
    /// Not launched yet.
    Idle,
    /// Not found in the Steam libraries.
    NotInstalled,
    /// Launched, bridge being prepared.
    Starting,
    /// Drone loaded, ground placed: ready to take off.
    Ready,
    /// Launch refused (Steam, already open, bridge missing…).
    Refused(String),
    /// An Uncrashed version the bridge does not know: closed.
    Incompatible(String),
    /// Uncrashed stopped or the bridge failed.
    Lost(String),
}

impl Uncrashed {
    /// A settled state (neither being prepared nor ready).
    #[must_use]
    pub fn is_settled(&self) -> bool {
        !matches!(self, Uncrashed::Starting | Uncrashed::Ready)
    }
}

/// What the game asks of the client.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Launch Uncrashed without taking off.
    Prepare,
    /// Take off (launches Uncrashed if needed): drone placed back at the origin.
    TakeOff,
    SetPaused(bool),
    /// End of flight: Uncrashed paused, left open.
    Land,
    /// The drone's rates, sent now if Uncrashed is ready, else as soon as it is.
    SetRates(FlightRates),
    /// The drone's flight settings, sent now if Uncrashed is ready, else as soon as it is.
    SetFlightSettings(ucb_proto::FlightSettings),
    /// The drone to fly: an official one (row of Uncrashed's presets) or, `None`, the player's
    /// current build.
    SetDrone(Option<String>),
    /// Close Uncrashed.
    Shutdown,
    /// The mod's controls (bridge raw axes), or `None`: Uncrashed reads the devices itself.
    Inputs(Option<[f32; 8]>),
    /// While flying: the drone back where it took off.
    BackToStart,
    /// The city around the drone this frame (phase 3); only the latest one is kept.
    City(crate::world::sync::CityFrame),
}

/// The link with a launched Uncrashed (the real `Session`, or a fake in tests).
pub trait Link {
    fn status(&self) -> BridgeStatus;
    fn message(&self) -> String;
    fn alive(&self) -> bool;
    fn push(&self, c: Command) -> bool;
    fn read(&self) -> Option<DroneState>;
    fn beat(&self, now_ms: u64);
    fn shutdown(self);
    /// Uncrashed's official drones, as the bridge published them.
    fn presets(&self) -> Vec<Preset>;
    /// A command of the city: refused quietly when the ring is full (it comes again next frame).
    fn push_quiet(&self, c: Command) -> bool {
        self.push(c)
    }
    /// A mesh blob into the shared pool; `None` while the pool is full.
    fn write_mesh(&self, blob: &[u8]) -> Option<ucb_proto::PoolSpan> {
        let _ = blob;
        None
    }
    /// The moving bodies of this frame.
    fn write_moves(&self, table: &ucb_proto::MovesTable) {
        let _ = table;
    }
    /// The bridge's city epoch: it changes each time the bridge forgot GTA's city.
    fn city_epoch(&self) -> u32 {
        0
    }
}

impl Link for Session {
    fn status(&self) -> BridgeStatus {
        self.shared().header.status()
    }
    fn message(&self) -> String {
        self.shared().header.message()
    }
    fn alive(&self) -> bool {
        Session::alive(self)
    }
    fn push(&self, c: Command) -> bool {
        match self.shared().commands.push(&c) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("command refused ({e:?}): {c:?}");
                false
            }
        }
    }
    fn read(&self) -> Option<DroneState> {
        self.shared().state.try_read(TRY_READS)
    }
    fn beat(&self, now_ms: u64) {
        self.shared()
            .header
            .client_heartbeat_ms
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);
    }
    fn shutdown(self) {
        let report = Session::shutdown(self, Duration::from_secs(10));
        tracing::info!(clean = report.clean, settings = ?report.settings, "Uncrashed closed");
    }
    fn presets(&self) -> Vec<Preset> {
        self.shared()
            .presets
            .try_read(TRY_READS)
            .map(|p| p.list())
            .unwrap_or_default()
    }
    fn push_quiet(&self, c: Command) -> bool {
        // half the ring at most: the drone's commands always find room
        self.shared()
            .commands
            .push_below(&c, ucb_proto::RING_SLOTS / 2)
            .is_ok()
    }
    fn write_mesh(&self, blob: &[u8]) -> Option<ucb_proto::PoolSpan> {
        // SAFETY: this client is the pool's single writer.
        unsafe { self.shared().meshes.write(blob) }
    }
    fn write_moves(&self, table: &ucb_proto::MovesTable) {
        self.shared().moves.write(*table);
    }
    fn city_epoch(&self) -> u32 {
        self.shared()
            .header
            .city_epoch
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

/// A session whose OSD image is handed to the overlay while it lives: the overlay is told to
/// let go (and has let go) before the shared memory goes.
pub struct GameSession(Option<Session>);

impl GameSession {
    fn new(session: Session) -> GameSession {
        // SAFETY: the block lives in the session's shared memory, kept until `detach` in
        // `shutdown` or `drop` has returned.
        unsafe {
            crate::overlay::osd_image::attach(&session.shared().osd_image, session.pid());
        }
        GameSession(Some(session))
    }

    fn session(&self) -> &Session {
        self.0.as_ref().expect("session present until shut down")
    }
}

impl Drop for GameSession {
    fn drop(&mut self) {
        crate::overlay::osd_image::detach();
    }
}

impl Link for GameSession {
    fn status(&self) -> BridgeStatus {
        Link::status(self.session())
    }
    fn message(&self) -> String {
        Link::message(self.session())
    }
    fn alive(&self) -> bool {
        Link::alive(self.session())
    }
    fn push(&self, c: Command) -> bool {
        Link::push(self.session(), c)
    }
    fn read(&self) -> Option<DroneState> {
        Link::read(self.session())
    }
    fn beat(&self, now_ms: u64) {
        Link::beat(self.session(), now_ms);
    }
    fn shutdown(mut self) {
        crate::overlay::osd_image::detach();
        if let Some(s) = self.0.take() {
            Link::shutdown(s);
        }
    }
    fn presets(&self) -> Vec<Preset> {
        Link::presets(self.session())
    }
    fn push_quiet(&self, c: Command) -> bool {
        Link::push_quiet(self.session(), c)
    }
    fn write_mesh(&self, blob: &[u8]) -> Option<ucb_proto::PoolSpan> {
        Link::write_mesh(self.session(), blob)
    }
    fn write_moves(&self, table: &ucb_proto::MovesTable) {
        Link::write_moves(self.session(), table);
    }
    fn city_epoch(&self) -> u32 {
        Link::city_epoch(self.session())
    }
}

/// Steps of preparing a launched Uncrashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Booting,
    Loading,
    Ready,
}

/// The client logic, without thread or Windows.
pub struct Client<L: Link> {
    link: Option<L>,
    phase: Phase,
    state: Uncrashed,
    /// Uncrashed wanted ready (prepare or take off).
    want_ready: bool,
    /// Takeoff requested, done as soon as the drone is ready.
    takeoff: bool,
    latest: Option<DroneState>,
    /// The mod's controls: the latest wanted, the last sent, and whether the bridge holds them.
    inputs: Option<[f32; 8]>,
    inputs_sent: Option<[f32; 8]>,
    inputs_held: bool,
    /// The pause wanted for Uncrashed: paused except in flight.
    paused: bool,
    /// A flight is in progress (takeoff done, no landing since).
    in_flight: bool,
    /// Pause set because the game no longer sends frames.
    stalled: bool,
    /// After a placement: no drone state before this Uncrashed step.
    fresh_from: Option<u64>,
    /// The rates to send, and whether the current link has them.
    rates: Option<FlightRates>,
    rates_sent: bool,
    /// The flight settings to send, and whether the current link has them.
    flight: Option<ucb_proto::FlightSettings>,
    flight_sent: bool,
    /// The drone wanted, and the one the current link flies (`None`: the player's build).
    drone: Option<String>,
    drone_sent: Option<String>,
    presets: Vec<Preset>,
    /// The latest city from the game, and what the current link was sent of it.
    city_frame: Option<crate::world::sync::CityFrame>,
    city: Option<crate::world::sync::CitySync>,
    /// The anchor the bridge's sea surface was placed for.
    sea_for: Option<crate::adapter::Anchor>,
    /// The bridge's city epoch the city was sent for.
    city_epoch: Option<u32>,
    /// A flight ended: the bridge's bodies are to be cleared.
    clear_bodies: bool,
    /// Takeoff in progress since this time (ms): the drone held at its takeoff point until
    /// GTA's ground is under it.
    ground_wait: Option<u64>,
    /// The Uncrashed step of the hold's last placement.
    hold_step: Option<u64>,
    /// Flight timings on the client thread (log target `perf`).
    perf: crate::perf::Timings,
}

/// The arm switch in the mod's controls (`DroneState::raw_axes`: -1 off, +1 on).
const ARM_AXIS: usize = 4;

/// No game frame for this long (ms) in flight: Uncrashed is paused (a shader compile freezes
/// GTA; the drone freezes with its image). GTA's frames take 33 ms, isolated spikes up to
/// about 185 ms (perf log, 2026-12-08).
pub const FRAME_STALL_MS: u64 = 150;
/// Uncrashed steps to wait after a placement before trusting its pose.
const STEPS_AFTER_PLACE: u64 = 2;

impl<L: Link> Default for Client<L> {
    fn default() -> Self {
        Self::new()
    }
}

impl<L: Link> Client<L> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            link: None,
            phase: Phase::Booting,
            state: Uncrashed::Idle,
            want_ready: false,
            takeoff: false,
            latest: None,
            inputs: None,
            inputs_sent: None,
            inputs_held: false,
            paused: true,
            in_flight: false,
            stalled: false,
            fresh_from: None,
            rates: None,
            rates_sent: false,
            flight: None,
            flight_sent: false,
            drone: None,
            drone_sent: None,
            presets: Vec::new(),
            city_frame: None,
            city: None,
            sea_for: None,
            city_epoch: None,
            clear_bodies: false,
            ground_wait: None,
            hold_step: None,
            perf: crate::perf::Timings::new(std::time::Instant::now()),
        }
    }

    pub fn state(&self) -> &Uncrashed {
        &self.state
    }

    /// Uncrashed's official drones (kept once known, even after Uncrashed closes).
    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }

    pub fn latest(&self) -> Option<DroneState> {
        self.latest
    }

    /// The drone not yet let go: takeoff asked for, or held at its takeoff point while GTA's
    /// ground is built under it.
    #[must_use]
    pub fn holding(&self) -> bool {
        self.takeoff || self.ground_wait.is_some()
    }

    /// In flight, the drone not yet ready to fly (Uncrashed's settings, the build asked for),
    /// or no fresh state yet to say it is.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.in_flight && self.latest.is_none_or(|s| s.setting_up != 0)
    }

    /// Turns closer together while the mod's controls fly (their latency).
    #[must_use]
    pub fn wants_fast_turns(&self) -> bool {
        self.in_flight && self.inputs.is_some()
    }

    pub fn handle(&mut self, r: Request) {
        match r {
            Request::Prepare => self.want_ready = true,
            Request::TakeOff => {
                self.want_ready = true;
                self.takeoff = true;
            }
            Request::SetPaused(p) => {
                self.paused = p;
                // frames stopped: the pause holds, the wanted value is restored on resume
                if let Some(l) = self
                    .link
                    .as_ref()
                    .filter(|_| self.phase == Phase::Ready && !self.stalled)
                {
                    l.push(Command::SetPaused(p));
                }
            }
            Request::Land => {
                self.inputs = None;
                self.takeoff = false;
                self.in_flight = false;
                self.stalled = false;
                self.fresh_from = None;
                self.ground_wait = None;
                self.paused = true;
                // what the bridge has belongs to this flight's takeoff point
                self.city_frame = None;
                if let Some(c) = self.city.as_mut() {
                    c.clear_bodies();
                    self.clear_bodies = true;
                }
                if let Some(l) = self.link.as_ref().filter(|_| self.phase == Phase::Ready) {
                    l.push(Command::SetPaused(true));
                }
            }
            Request::SetDrone(d) => self.drone = d,
            Request::City(f) => self.city_frame = Some(f),
            Request::Inputs(a) => self.inputs = a,
            Request::BackToStart => {
                if self.in_flight {
                    self.takeoff = true;
                }
            }
            Request::SetRates(r) => {
                self.rates = Some(r);
                self.rates_sent = false;
            }
            Request::SetFlightSettings(s) => {
                self.flight = Some(s);
                self.flight_sent = false;
            }
            Request::Shutdown => {
                self.end_wishes();
                if let Some(l) = self.link.take() {
                    l.shutdown();
                }
                self.state = Uncrashed::Idle;
            }
        }
    }

    /// Should Uncrashed be launched now?
    pub fn wants_start(&self) -> bool {
        self.want_ready && self.link.is_none()
    }

    /// The launch is done (or failed).
    pub fn started(&mut self, r: Result<L, Uncrashed>) {
        match r {
            Ok(l) => {
                self.link = Some(l);
                self.rates_sent = false;
                self.flight_sent = false;
                // a new Uncrashed starts on the player's build, with no city
                self.drone_sent = None;
                self.city = None;
                self.sea_for = None;
                self.city_epoch = None;
                self.clear_bodies = false;
                self.phase = Phase::Booting;
                self.state = Uncrashed::Starting;
            }
            Err(e) => {
                tracing::warn!("Uncrashed not launched: {e:?}");
                self.state = e;
                self.want_ready = false;
                self.takeoff = false;
            }
        }
    }

    /// One turn: heartbeat, bridge state, next step of the preparation;
    /// `last_frame_ms`: time of the game's last frame.
    pub fn tick(&mut self, now_ms: u64, last_frame_ms: u64) {
        let Some(l) = self.link.as_ref() else {
            self.latest = None;
            return;
        };
        l.beat(now_ms);
        if !l.alive() {
            self.lose("Uncrashed stopped".into());
            return;
        }
        match l.status() {
            BridgeStatus::Incompatible => {
                let m = l.message();
                tracing::error!("Uncrashed incompatible: {m}");
                if let Some(l) = self.link.take() {
                    l.shutdown();
                }
                self.state = Uncrashed::Incompatible(m);
                self.end_wishes();
                return;
            }
            BridgeStatus::Failed => {
                let m = l.message();
                if let Some(l) = self.link.take() {
                    l.shutdown();
                }
                self.lose(if m.is_empty() {
                    "bridge failure".into()
                } else {
                    m
                });
                return;
            }
            BridgeStatus::ReflectionReady if self.phase == Phase::Booting => {
                l.push(Command::LoadDrone(DroneSource::Current));
                self.phase = Phase::Loading;
            }
            BridgeStatus::DroneReady if self.phase == Phase::Loading => {
                // a new level has no shapes: the sea again with the next city frame
                self.sea_for = None;
                self.phase = Phase::Ready;
                self.state = Uncrashed::Ready;
                // the bridge only pauses on request: out of flight, Uncrashed waits
                if !self.takeoff {
                    l.push(Command::SetPaused(self.paused || self.stalled));
                }
            }
            BridgeStatus::WorldReady if self.phase == Phase::Ready => {
                // the bridge lost the drone (level left): load again
                tracing::warn!("drone lost by the bridge: reloading");
                l.push(Command::LoadDrone(DroneSource::Current));
                // the new level flies the build selected in Uncrashed: the chosen one again
                self.drone_sent = None;
                // and its bodies were destroyed with the old one
                if let Some(c) = self.city.as_mut() {
                    c.forget_all();
                }
                self.phase = Phase::Loading;
                self.state = Uncrashed::Starting;
            }
            _ => {}
        }
        if self.phase == Phase::Ready && self.presets.is_empty() {
            self.presets = l.presets();
        }
        if self.phase == Phase::Ready && self.drone != self.drone_sent {
            match &self.drone {
                Some(choice) => {
                    l.push(Command::LoadDrone(crate::config::drone_source(Some(
                        choice,
                    ))));
                }
                None => {
                    // the player's own build: only a new level brings it back
                    l.push(Command::LoadDrone(DroneSource::Current));
                    self.phase = Phase::Loading;
                    self.state = Uncrashed::Starting;
                    self.takeoff |= self.in_flight;
                }
            }
            self.drone_sent.clone_from(&self.drone);
        }
        if self.phase == Phase::Ready
            && !self.rates_sent
            && let Some(r) = self.rates
        {
            self.rates_sent = l.push(Command::SetRates(r));
        }
        if self.phase == Phase::Ready
            && !self.flight_sent
            && let Some(s) = self.flight
        {
            self.flight_sent = l.push(Command::SetFlightSettings(s));
        }
        if self.phase == Phase::Ready && self.takeoff {
            // the pose from before the placement no longer counts
            let step = l.read().or(self.latest).map_or(0, |s| s.step);
            self.fresh_from = Some(step + STEPS_AFTER_PLACE);
            l.push(Command::Place {
                pos_cm: [0.0; 3],
                yaw_deg: 0.0,
            });
            l.push(Command::SetPaused(false));
            self.ground_wait = Some(now_ms);
            self.hold_step = None;
            self.takeoff = false;
            self.paused = false;
            self.in_flight = true;
            self.stalled = false;
        }
        if self.phase == Phase::Ready && self.in_flight {
            let stale = now_ms.saturating_sub(last_frame_ms) > FRAME_STALL_MS;
            if stale && !self.stalled {
                tracing::info!("no more game frames: Uncrashed paused");
                l.push(Command::SetPaused(true));
                self.stalled = true;
            } else if !stale && self.stalled {
                tracing::info!("game frames are back");
                l.push(Command::SetPaused(self.paused));
                self.stalled = false;
            }
        }
        self.latest = match (self.phase, l.read()) {
            (Phase::Ready, Some(s)) => match self.fresh_from {
                Some(from) if s.step < from => None,
                _ => {
                    self.fresh_from = None;
                    Some(s)
                }
            },
            _ => None,
        };
        if let Some(since) = self.ground_wait
            && self.phase == Phase::Ready
        {
            let waited = Duration::from_millis(now_ms.saturating_sub(since));
            let ready = self
                .latest
                .is_some_and(|s| crate::flight::takeoff_ready(&s, waited))
                || waited >= crate::flight::TAKEOFF_WAIT;
            if ready {
                tracing::info!(
                    waited_ms = waited.as_millis() as u64,
                    "takeoff: ground under the drone"
                );
                if waited >= crate::flight::TAKEOFF_WAIT
                    && let Some(s) = self.latest
                {
                    // why the ground was not found: where the drone is, what is under it
                    tracing::warn!(
                        pos_cm = ?s.pos_cm,
                        floor_cm = s.floor_cm,
                        ground_cm = s.ground_cm,
                        armed = s.armed,
                        speed_cm_s = ?s.vel_cm_s,
                        "takeoff: no ground found under the drone, let go all the same"
                    );
                }
                self.ground_wait = None;
            } else if !waited.is_zero() {
                // held where it took off while GTA's city is built under it: once per
                // Uncrashed step (the client turns faster)
                let step = l.read().map(|s| s.step);
                if step != self.hold_step
                    && l.push(Command::Place {
                        pos_cm: crate::flight::hold_point(waited),
                        yaw_deg: 0.0,
                    })
                {
                    self.hold_step = step;
                }
            }
        }
        if self.phase == Phase::Ready {
            // disarmed while held and while loading: the arm switch counts once it can fly
            let disarmed = self.holding() || self.loading();
            let inputs = self.inputs.filter(|_| self.in_flight).map(|mut a| {
                if disarmed {
                    a[ARM_AXIS] = -1.0;
                }
                a
            });
            match inputs {
                Some(a) if self.inputs_sent != Some(a) && l.push(Command::RawAxes(a)) => {
                    self.inputs_sent = Some(a);
                    self.inputs_held = true;
                }
                None if self.inputs_held && l.push(Command::ReleaseAxes) => {
                    self.inputs_held = false;
                    self.inputs_sent = None;
                }
                _ => {}
            }
        }
        // the city last: the drone's commands of this turn are already in the ring
        if self.clear_bodies && l.push(Command::ClearBodies) {
            self.clear_bodies = false;
        }
        // the bridge forgot its city (whatever the reason): everything again
        let epoch = l.city_epoch();
        if self.city_epoch != Some(epoch) {
            if let Some(c) = self.city.as_mut() {
                c.forget_all();
            }
            self.city_epoch = Some(epoch);
        }
        if self.phase == Phase::Ready
            && let Some(f) = &self.city_frame
        {
            if self.sea_for != Some(f.anchor) && l.push(Command::AddShape(sea_surface(&f.anchor))) {
                self.sea_for = Some(f.anchor);
            }
            let started = std::time::Instant::now();
            let city = self
                .city
                .get_or_insert_with(|| crate::world::sync::CitySync::new(f.anchor));
            city.step(f, l);
            self.perf.add("city step", started.elapsed());
            self.perf.set("bodies placed", city.placed() as f64);
            if let Some(line) = self.perf.report(std::time::Instant::now()) {
                tracing::info!(target: "perf", "client thread: {line}");
            }
        }
    }

    fn lose(&mut self, why: String) {
        tracing::warn!("Uncrashed lost: {why}");
        self.link = None;
        self.state = Uncrashed::Lost(why);
        self.end_wishes();
    }

    fn end_wishes(&mut self) {
        self.want_ready = false;
        self.takeoff = false;
        self.latest = None;
        self.inputs = None;
        self.inputs_sent = None;
        self.inputs_held = false;
        self.paused = true;
        self.in_flight = false;
        self.stalled = false;
        self.fresh_from = None;
        self.ground_wait = None;
    }
}

/// Launches Uncrashed through Steam with the bridge `bridge_dll`.
/// `game_window`: the foreground is given back to it while Uncrashed starts.
pub fn start_session(
    bridge_dll: &Path,
    screen: [u32; 2],
    game_window: Option<isize>,
) -> Result<Session, Uncrashed> {
    if !bridge_dll.is_file() {
        return Err(Uncrashed::Refused(format!(
            "bridge not found: {}",
            bridge_dll.display()
        )));
    }
    let steam_exe = steam::steam_exe().map_err(|_| Uncrashed::NotInstalled)?;
    let root = steam_exe.parent().ok_or(Uncrashed::NotInstalled)?;
    let libs = steam::library_folders(root).map_err(|_| Uncrashed::NotInstalled)?;
    let install = steam::find_app(&libs, steam::UNCRASHED_APPID).ok_or(Uncrashed::NotInstalled)?;
    tracing::info!(
        build = install.build_id,
        "launching Uncrashed through Steam"
    );
    // Uncrashed on GTA's adapter, so that its OSD image can be shared with GTA's device
    let adapter =
        crate::overlay::osd_image::gta_luid().and_then(ucb_launch::adapter::adapter_index);
    let args = with_return_window(
        with_adapter(bridge_args(for_uncrashed(screen)), adapter),
        game_window,
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Session::start(&steam_exe, &install, bridge_dll, &args).map_err(|e| match e {
        LaunchError::Timeout => Uncrashed::Refused(
            "Steam did not launch Uncrashed (Steam closed or game not owned?)".into(),
        ),
        other => Uncrashed::Refused(other.to_string()),
    })
}

/// What the client thread shares with the game.
#[derive(Default)]
struct Shared {
    requests: Vec<Request>,
    /// The device flying and its mapping while the mod's controls fly: read by the client
    /// thread on each of its turns, at the device's own pace rather than the game's frames.
    controls: Option<(String, crate::controls::DeviceControls)>,
    state: Option<Uncrashed>,
    latest: Option<DroneState>,
    presets: Vec<Preset>,
    holding: bool,
    loading: bool,
}

/// The bridge client and its `ucb-client` thread.
pub struct Bridge {
    shared: Arc<Mutex<Shared>>,
    /// Last copies read, kept if the lock is taken.
    state: Mutex<Uncrashed>,
    latest: Mutex<Option<DroneState>>,
    presets: Mutex<Vec<Preset>>,
    holding: std::sync::atomic::AtomicBool,
    loading: std::sync::atomic::AtomicBool,
}

impl Bridge {
    /// Starts the thread; Uncrashed is only launched on the first request.
    #[must_use]
    pub fn spawn(bridge_dll: PathBuf) -> Bridge {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let theirs = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("ucb-client".into())
            .spawn(move || run(&bridge_dll, &theirs));
        if let Err(e) = spawned {
            tracing::error!("client thread not started: {e}");
        }
        Bridge {
            shared,
            state: Mutex::new(Uncrashed::Idle),
            latest: Mutex::new(None),
            presets: Mutex::new(Vec::new()),
            holding: std::sync::atomic::AtomicBool::new(false),
            loading: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Adds a request; never blocking (it waits for the next turn if the lock
    /// is taken).
    pub fn send(&self, r: Request) {
        // the lock is only held for the time of a copy: waiting for it is brief
        if let Ok(mut s) = self.shared.lock() {
            let starts = matches!(r, Request::Prepare | Request::TakeOff);
            if matches!(r, Request::City(_)) {
                s.requests.retain(|q| !matches!(q, Request::City(_)));
            }
            s.requests.push(r);
            // a previous failure is no longer the state: the thread picks the
            // request up on the next turn (and publishes nothing before)
            if starts && s.state.as_ref().is_none_or(Uncrashed::is_settled) {
                s.state = Some(Uncrashed::Starting);
                if let Ok(mut mine) = self.state.lock() {
                    *mine = Uncrashed::Starting;
                }
            }
        }
    }

    fn refresh(&self) {
        if let Ok(s) = self.shared.try_lock() {
            if let (Some(st), Ok(mut mine)) = (s.state.clone(), self.state.lock()) {
                *mine = st;
            }
            if let Ok(mut mine) = self.latest.lock() {
                *mine = s.latest;
            }
            self.holding.store(s.holding, Ordering::Relaxed);
            self.loading.store(s.loading, Ordering::Relaxed);
            if let Ok(mut mine) = self.presets.lock()
                && mine.len() != s.presets.len()
            {
                mine.clone_from(&s.presets);
            }
        }
    }

    /// Uncrashed's official drones (empty until Uncrashed has been ready once).
    pub fn presets(&self) -> Vec<Preset> {
        self.refresh();
        self.presets.lock().map(|p| p.clone()).unwrap_or_default()
    }

    pub fn state(&self) -> Uncrashed {
        self.refresh();
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(Uncrashed::Idle)
    }

    pub fn latest(&self) -> Option<DroneState> {
        self.refresh();
        self.latest.lock().ok().and_then(|s| *s)
    }

    /// The mod's controls fly with this device and mapping (`None`: Uncrashed reads the devices
    /// itself), read by the client thread at the device's pace.
    pub fn set_controls(&self, controls: Option<(&str, &crate::controls::DeviceControls)>) {
        if let Ok(mut s) = self.shared.lock() {
            let same = match (&s.controls, controls) {
                (Some((d, c)), Some((d2, c2))) => d == d2 && c == c2,
                (None, None) => true,
                _ => false,
            };
            if !same {
                s.controls = controls.map(|(d, c)| (d.to_owned(), c.clone()));
            }
        }
    }

    /// The drone not yet let go after the takeoff (copied with the state by `state`).
    pub fn holding(&self) -> bool {
        self.holding.load(Ordering::Relaxed)
    }

    /// Let go, the drone not yet ready to fly (copied with the state by `state`).
    pub fn loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }
}

/// Time of the game's last frame (`now_ms`), recorded by the frame hook.
static LAST_FRAME_MS: AtomicU64 = AtomicU64::new(0);

/// The game just published a frame (lock-free, from the frame hook).
pub fn frame_seen() {
    LAST_FRAME_MS.store(now_ms(), Ordering::Relaxed);
}

fn now_ms() -> u64 {
    // SAFETY: no arguments; clock shared with the bridge.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

/// The mod's controls, read on the client thread's turns (every [`FAST_TURN`] in flight): the
/// game draws 30 frames a second, unevenly, and Uncrashed's flight controller (feedforward, RC
/// smoothing) shakes on sticks that move in such steps.
#[derive(Default)]
struct ControlsReader {
    pilot: crate::controls::Pilot,
    stats: crate::controls::InputStats,
    on: bool,
}

impl ControlsReader {
    fn turn(
        &mut self,
        controls: Option<&(String, crate::controls::DeviceControls)>,
        client: &mut Client<GameSession>,
    ) {
        use crate::controls::{Pilot, Sample, sample};
        match controls {
            Some((device, c)) => {
                let read = sample(device, c, &crate::pads::snapshot());
                let now = now_ms();
                if let Some(line) = self.stats.add(read.as_ref(), now) {
                    tracing::info!(target: "inputs", "{line}");
                }
                let s = read.unwrap_or_else(Sample::failsafe);
                let (axes, back) = self.pilot.frame(&s, now);
                client.handle(Request::Inputs(Some(axes)));
                if back {
                    client.handle(Request::BackToStart);
                    tracing::info!("reset pressed twice: back to the takeoff point");
                }
                self.on = true;
            }
            None if self.on => {
                client.handle(Request::Inputs(None));
                self.pilot = Pilot::default();
                self.on = false;
            }
            None => {}
        }
    }
}

fn run(bridge_dll: &Path, shared: &Mutex<Shared>) {
    let mut client: Client<GameSession> = Client::new();
    let mut reader = ControlsReader::default();
    loop {
        let (requests, controls) = shared
            .lock()
            .map(|mut s| (std::mem::take(&mut s.requests), s.controls.clone()))
            .unwrap_or_default();
        for r in requests {
            client.handle(r);
        }
        reader.turn(controls.as_ref(), &mut client);
        if client.wants_start() {
            if let Ok(mut s) = shared.lock() {
                s.state = Some(Uncrashed::Starting);
            }
            client.started(
                start_session(
                    bridge_dll,
                    crate::overlay::frame::screen_size(),
                    crate::game::pause::game_window(),
                )
                .map(GameSession::new),
            );
        }
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.tick(now_ms(), LAST_FRAME_MS.load(Ordering::Relaxed))
        }));
        if caught.is_err() {
            tracing::error!("panic in the bridge client");
        }
        if let Ok(mut s) = shared.lock() {
            // requests that arrived during this turn: the state published by `send` stands
            if s.requests.is_empty() {
                s.state = Some(client.state().clone());
            }
            s.latest = client.latest();
            s.holding = client.holding();
            s.loading = client.loading();
            if s.presets.len() != client.presets().len() {
                s.presets = client.presets().to_vec();
            }
        }
        std::thread::sleep(if client.wants_fast_turns() {
            FAST_TURN
        } else {
            TURN
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// What the fake link saw, shared with the test.
    #[derive(Default)]
    struct Seen {
        statuses: VecDeque<BridgeStatus>,
        status: Option<BridgeStatus>,
        alive: bool,
        commands: Vec<Command>,
        beats: Vec<u64>,
        closed: bool,
        state: DroneState,
        presets: Vec<ucb_proto::Preset>,
        city_epoch: u32,
    }

    #[derive(Clone)]
    struct FakeLink(Rc<RefCell<Seen>>);

    impl FakeLink {
        fn new(statuses: &[BridgeStatus]) -> FakeLink {
            FakeLink(Rc::new(RefCell::new(Seen {
                statuses: statuses.iter().copied().collect(),
                alive: true,
                ..Seen::default()
            })))
        }
    }

    impl Link for FakeLink {
        fn status(&self) -> BridgeStatus {
            let mut v = self.0.borrow_mut();
            if let Some(s) = v.statuses.pop_front() {
                v.status = Some(s);
            }
            v.status.unwrap_or(BridgeStatus::Absent)
        }
        fn message(&self) -> String {
            "missing: DronePawn".into()
        }
        fn alive(&self) -> bool {
            self.0.borrow().alive
        }
        fn push(&self, c: Command) -> bool {
            self.0.borrow_mut().commands.push(c);
            true
        }
        fn read(&self) -> Option<DroneState> {
            Some(self.0.borrow().state)
        }
        fn beat(&self, now_ms: u64) {
            self.0.borrow_mut().beats.push(now_ms);
        }
        fn shutdown(self) {
            self.0.borrow_mut().closed = true;
        }
        fn presets(&self) -> Vec<ucb_proto::Preset> {
            self.0.borrow().presets.clone()
        }
        fn write_mesh(&self, blob: &[u8]) -> Option<ucb_proto::PoolSpan> {
            Some(ucb_proto::PoolSpan {
                start: 0,
                len: blob.len() as u32,
            })
        }
        fn city_epoch(&self) -> u32 {
            self.0.borrow().city_epoch
        }
    }

    fn one_body_city() -> crate::world::sync::CityFrame {
        use crate::world::city::{City, MeshKey, Placed};
        use crate::world::shapes::{Placement, Shape};
        use glam::DVec3;
        let mut city = City::default();
        city.meshes.insert(
            MeshKey(1),
            std::sync::Arc::new(vec![Shape::Triangle([DVec3::ZERO, DVec3::X, DVec3::Y])]),
        );
        city.statics.push(Placed {
            body: 7,
            mesh: MeshKey(1),
            at: Placement::IDENTITY,
        });
        crate::world::sync::CityFrame {
            anchor: crate::adapter::Anchor {
                origin_m: DVec3::ZERO,
                heading_deg: 0.0,
            },
            city: std::sync::Arc::new(city),
            poses: Vec::new(),
            focus: DVec3::ZERO,
            now: std::time::Instant::now(),
        }
    }

    fn city_commands(v: &Seen) -> (usize, usize) {
        let defines = v
            .commands
            .iter()
            .filter(|c| matches!(c, Command::DefineMesh { .. }))
            .count();
        let places = v
            .commands
            .iter()
            .filter(|c| matches!(c, Command::PlaceBody { .. }))
            .count();
        (defines, places)
    }

    fn sea_boxes(v: &Seen) -> Vec<ShapeDesc> {
        v.commands
            .iter()
            .filter_map(|c| match c {
                Command::AddShape(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sea_surface_sent() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        let now = turns(&mut c, &link, 0, 6, &mut n);
        assert!(
            sea_boxes(&link.0.borrow()).is_empty(),
            "the anchor is not known yet"
        );
        let mut f = one_body_city();
        f.anchor.origin_m.z = 30.0;
        c.handle(Request::City(f.clone()));
        let now = turns(&mut c, &link, now, 3, &mut n);
        let boxes = sea_boxes(&link.0.borrow());
        assert_eq!(boxes.len(), 1, "sent once for an anchor");
        let ShapeKind::Box { half_cm } = boxes[0].kind;
        let top = boxes[0].pos_cm[2] + half_cm[2];
        let expected = ((crate::flight::SEA_LEVEL_M - 30.0) * 100.0) as f32;
        assert!((top - expected).abs() < 0.5, "top {top} vs {expected}");
        // another flight from elsewhere: the sea follows the anchor
        f.anchor.origin_m.z = 5.0;
        c.handle(Request::City(f));
        turns(&mut c, &link, now, 3, &mut n);
        assert_eq!(sea_boxes(&link.0.borrow()).len(), 2);
    }

    #[test]
    fn takeoff_held_until_ground() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        assert!(c.holding(), "held from the request on");
        link.0.borrow_mut().state.floor_cm = f32::NAN;
        let mut now = 0;
        for _ in 0..20 {
            // Uncrashed steps on
            link.0.borrow_mut().state.step += 1;
            now = turns(&mut c, &link, now, 1, &mut n);
        }
        let held = placements(&link.0.borrow());
        assert!(held > 5, "placed again while the city is missing ({held})");
        assert!(c.holding());
        {
            let mut v = link.0.borrow_mut();
            v.state.step = 100;
            v.state.floor_cm = -15.0;
        }
        let now = turns(&mut c, &link, now, 3, &mut n);
        let at_ground = placements(&link.0.borrow());
        assert!(!c.holding(), "let go");
        turns(&mut c, &link, now, 20, &mut n);
        assert_eq!(
            placements(&link.0.borrow()),
            at_ground,
            "let go once the ground is there"
        );
    }

    /// Let go, the drone may still be setting up (Uncrashed's settings, the build asked for):
    /// loading until its state says it is done, and while no fresh state says anything.
    #[test]
    fn loading_until_the_drone_is_set_up() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        assert!(!c.loading(), "no flight");
        c.handle(Request::TakeOff);
        {
            let mut v = link.0.borrow_mut();
            v.state.step = 100;
            v.state.floor_cm = -15.0;
            v.state.setting_up = 1;
        }
        let mut now = turns(&mut c, &link, 0, 3, &mut n);
        assert!(c.holding() || c.loading(), "not ready from the request on");
        for step in 101..110 {
            link.0.borrow_mut().state.step = step;
            now = turns(&mut c, &link, now, 1, &mut n);
        }
        assert!(!c.holding());
        assert!(c.loading(), "build computing");
        {
            let mut v = link.0.borrow_mut();
            v.state.step = 111;
            v.state.setting_up = 0;
        }
        turns(&mut c, &link, now, 1, &mut n);
        assert!(!c.loading(), "ready to fly");
    }

    /// The review's placement flood: the client turns every 2 ms, Uncrashed steps every 8-16;
    /// the drone is placed again once per step, not once per turn.
    #[test]
    fn takeoff_hold_places_once_per_step() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        link.0.borrow_mut().state.floor_cm = f32::NAN;
        turns(&mut c, &link, 0, 40, &mut n);
        let placed = placements(&link.0.borrow());
        assert!(placed <= 2, "{placed} placements without a new step");
    }

    /// The review's turn cost: the drone's controls leave before the city's commands.
    #[test]
    fn inputs_go_before_the_city() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        let now = turns(&mut c, &link, 0, 6, &mut n);
        link.0.borrow_mut().commands.clear();
        c.handle(Request::Inputs(Some([
            0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
        ])));
        c.handle(Request::City(one_body_city()));
        turns(&mut c, &link, now, 1, &mut n);
        let v = link.0.borrow();
        let axes = v
            .commands
            .iter()
            .position(|c| matches!(c, Command::RawAxes(_)))
            .expect("inputs sent");
        let city = v
            .commands
            .iter()
            .position(|c| matches!(c, Command::DefineMesh { .. }))
            .expect("city sent");
        assert!(axes < city, "{:?}", v.commands);
    }

    /// Facing a slope, the point 2 m ahead was inside the hill: no ground under the drone, which
    /// took off from under it after the wait. Without ground after a while, the hold moves the
    /// drone back to where the character stood (ground they were on).
    #[test]
    fn takeoff_hold_falls_back_to_the_feet() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        link.0.borrow_mut().state.floor_cm = f32::NAN;
        let mut now = 0;
        // 20 ms turns, one Uncrashed step each: 4 s
        for step in 1..=200 {
            link.0.borrow_mut().state.step = step;
            now = turns(&mut c, &link, now, 1, &mut n);
        }
        let v = link.0.borrow();
        let points: Vec<[f32; 3]> = v
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::Place { pos_cm, .. } => Some(*pos_cm),
                _ => None,
            })
            .collect();
        let feet = [-(crate::flight::SPAWN_AHEAD_M * 100.0) as f32, 0.0, 0.0];
        assert_eq!(points.first(), Some(&[0.0; 3]), "first in front");
        assert_eq!(points.last(), Some(&feet), "then where the character stood");
    }

    #[test]
    fn takeoff_not_held_past_the_wait() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        link.0.borrow_mut().state.floor_cm = f32::NAN;
        // 20 ms turns: 6 s
        let now = turns(&mut c, &link, 0, 300, &mut n);
        let placed = placements(&link.0.borrow());
        turns(&mut c, &link, now, 20, &mut n);
        assert_eq!(placements(&link.0.borrow()), placed);
    }

    /// The review's case: back to the player's own build, the client itself reloads the
    /// level; the bridge forgets its city and says so through the epoch.
    #[test]
    fn city_sent_again_after_own_build_switch() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        c.handle(Request::City(one_body_city()));
        let now = turns(&mut c, &link, 0, 8, &mut n);
        assert_eq!(city_commands(&link.0.borrow()), (1, 1));
        c.handle(Request::SetDrone(Some("air65".into())));
        let now = turns(&mut c, &link, now, 3, &mut n);
        c.handle(Request::SetDrone(None));
        {
            let mut v = link.0.borrow_mut();
            v.city_epoch += 1;
            // the switch's turn still sees the drone; the bridge then reloads its level
            v.statuses.extend([DroneReady, WorldReady, DroneReady]);
        }
        turns(&mut c, &link, now, 8, &mut n);
        assert_eq!(city_commands(&link.0.borrow()), (2, 2));
    }

    /// The review's phantom bodies: what the bridge has belongs to the last flight's takeoff
    /// point; landing clears it, the next flight places its own.
    #[test]
    fn landing_clears_the_city() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        c.handle(Request::City(one_body_city()));
        let now = turns(&mut c, &link, 0, 8, &mut n);
        assert_eq!(city_commands(&link.0.borrow()), (1, 1));
        c.handle(Request::Land);
        let now = turns(&mut c, &link, now, 8, &mut n);
        {
            let v = link.0.borrow();
            let clears = v
                .commands
                .iter()
                .filter(|c| matches!(c, Command::ClearBodies))
                .count();
            assert_eq!(clears, 1);
            assert_eq!(
                city_commands(&v),
                (1, 1),
                "the old flight's city is not sent again"
            );
        }
        let mut next = one_body_city();
        next.anchor.origin_m.x = 50.0;
        c.handle(Request::TakeOff);
        c.handle(Request::City(next));
        turns(&mut c, &link, now, 8, &mut n);
        assert_eq!(
            city_commands(&link.0.borrow()),
            (1, 2),
            "bodies again, meshes kept"
        );
    }

    #[test]
    fn city_sent_once_ready_and_again_after_reload() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        c.handle(Request::City(one_body_city()));
        let now = turns(&mut c, &link, 0, 5, &mut n);
        assert_eq!(
            city_commands(&link.0.borrow()),
            (0, 0),
            "not before the drone"
        );
        link.0.borrow_mut().statuses.push_back(DroneReady);
        let now = turns(&mut c, &link, now, 5, &mut n);
        assert_eq!(city_commands(&link.0.borrow()), (1, 1));
        // the bridge lost its level: everything again once the drone is back
        link.0
            .borrow_mut()
            .statuses
            .extend([WorldReady, WorldReady, DroneReady]);
        turns(&mut c, &link, now, 8, &mut n);
        assert_eq!(city_commands(&link.0.borrow()), (2, 2));
    }

    /// Runs the client like the thread: `n` turns of 20 ms.
    fn turns(c: &mut Client<FakeLink>, link: &FakeLink, t0: u64, n: u64, starts: &mut u32) -> u64 {
        let mut now = t0;
        for _ in 0..n {
            if c.wants_start() {
                *starts += 1;
                c.started(Ok(link.clone()));
            }
            c.tick(now, now);
            now += 20;
        }
        now
    }

    /// Takeoffs: a placement then the resume (the hold's placements are not counted).
    fn place_count(v: &Seen) -> usize {
        v.commands
            .windows(2)
            .filter(|w| {
                matches!(w[0], Command::Place { .. }) && matches!(w[1], Command::SetPaused(false))
            })
            .count()
    }

    /// Every placement, the hold's included.
    fn placements(v: &Seen) -> usize {
        v.commands
            .iter()
            .filter(|c| matches!(c, Command::Place { .. }))
            .count()
    }

    #[test]
    fn preparation_sequence() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 10, &mut n);
        assert_eq!(n, 1, "a single launch");
        assert_eq!(c.state(), &Uncrashed::Ready);
        {
            let v = link.0.borrow();
            assert!(matches!(
                v.commands[0],
                Command::LoadDrone(DroneSource::Current)
            ));
            assert!(
                !v.commands.iter().any(|c| matches!(c, Command::AddShape(_))),
                "no flat ground: the city and the sea"
            );
            assert_eq!(place_count(&v), 0, "preparing does not take off");
        }
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 1000, 1, &mut n);
        let v = link.0.borrow();
        let tail = &v.commands[v.commands.len() - 2..];
        assert!(matches!(
            tail[0],
            Command::Place {
                pos_cm: [0.0, 0.0, 0.0],
                yaw_deg: 0.0
            }
        ));
        assert!(matches!(tail[1], Command::SetPaused(false)));
    }

    fn raw_axes(link: &FakeLink) -> Vec<Command> {
        link.0
            .borrow()
            .commands
            .iter()
            .filter(|c| matches!(c, Command::RawAxes(_) | Command::ReleaseAxes))
            .cloned()
            .collect()
    }

    /// The drone stays disarmed while it is held and while it loads, whatever the arm switch
    /// (armed at the takeoff from the flight before, the ground under it was never found and
    /// it went through it); the switch counts again once it is ready to fly.
    #[test]
    fn disarmed_until_ready_to_fly() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[Injected, ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        let armed = [1.0, 0.0, 0.0, 0.0, 1.0, -1.0, -1.0, -1.0];
        c.handle(Request::Inputs(Some(armed)));
        c.handle(Request::TakeOff);
        link.0.borrow_mut().state.floor_cm = f32::NAN;
        let mut now = 0;
        for step in 1..20 {
            link.0.borrow_mut().state.step = step;
            now = turns(&mut c, &link, now, 1, &mut n);
        }
        assert!(c.holding());
        let arm_sent = |link: &FakeLink| match raw_axes(link).last() {
            Some(Command::RawAxes(a)) => Some(a[4]),
            _ => None,
        };
        assert_eq!(arm_sent(&link), Some(-1.0), "held: disarmed");
        {
            let mut v = link.0.borrow_mut();
            v.state.step = 100;
            v.state.floor_cm = -15.0;
            v.state.setting_up = 1;
        }
        for step in 100..110 {
            link.0.borrow_mut().state.step = step;
            now = turns(&mut c, &link, now, 1, &mut n);
        }
        assert!(!c.holding() && c.loading());
        assert_eq!(arm_sent(&link), Some(-1.0), "loading: disarmed");
        {
            let mut v = link.0.borrow_mut();
            v.state.step = 111;
            v.state.setting_up = 0;
        }
        turns(&mut c, &link, now, 2, &mut n);
        assert_eq!(arm_sent(&link), Some(1.0), "ready: the switch counts");
    }

    /// The mod's controls: the latest inputs sent while flying, once each; given back on landing.
    #[test]
    fn the_mods_controls_reach_the_bridge() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 5, &mut n);
        // Uncrashed steps on: the drone let go and ready to fly
        link.0.borrow_mut().state.step = 100;
        turns(&mut c, &link, 500, 2, &mut n);
        assert!(!c.holding() && !c.loading());
        let a = [0.5, 0.0, 0.0, 0.0, 1.0, -1.0, -1.0, 0.0];
        c.handle(Request::Inputs(Some(a)));
        turns(&mut c, &link, 1000, 3, &mut n);
        assert_eq!(
            raw_axes(&link),
            [Command::RawAxes(a)],
            "sent once while unchanged"
        );
        let b = [0.6, 0.0, 0.0, 0.0, 1.0, -1.0, -1.0, 0.0];
        c.handle(Request::Inputs(Some(b)));
        turns(&mut c, &link, 2000, 1, &mut n);
        assert_eq!(raw_axes(&link).last(), Some(&Command::RawAxes(b)));
        c.handle(Request::Land);
        turns(&mut c, &link, 3000, 1, &mut n);
        assert_eq!(raw_axes(&link).last(), Some(&Command::ReleaseAxes));
        assert!(!c.wants_fast_turns(), "no inputs out of flight");
    }

    /// Reset pressed twice: the drone back where it took off.
    #[test]
    fn back_to_the_start() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::BackToStart);
        turns(&mut c, &link, 0, 5, &mut n);
        assert_eq!(place_count(&link.0.borrow()), 0, "not flying: nothing");
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 100, 2, &mut n);
        assert_eq!(place_count(&link.0.borrow()), 1);
        c.handle(Request::BackToStart);
        turns(&mut c, &link, 200, 1, &mut n);
        assert_eq!(place_count(&link.0.borrow()), 2);
    }

    fn air65() -> ucb_proto::Preset {
        ucb_proto::Preset {
            row: "air65".into(),
            name: "Air 65 II Champion".into(),
        }
    }

    fn loads(link: &FakeLink) -> Vec<DroneSource> {
        link.0
            .borrow()
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::LoadDrone(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn official_drones_listed_once_ready() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        link.0.borrow_mut().presets = vec![air65()];
        let mut c = Client::new();
        let mut n = 0;
        assert!(c.presets().is_empty());
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 1, &mut n);
        assert!(c.presets().is_empty(), "not before the drone is ready");
        turns(&mut c, &link, 100, 3, &mut n);
        assert_eq!(c.presets(), [air65()]);
        // kept when Uncrashed closes: the menu still shows them
        c.handle(Request::Shutdown);
        assert_eq!(c.presets(), [air65()]);
    }

    #[test]
    fn drone_choice_reaches_the_bridge() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::SetDrone(Some("air65".into())));
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 5, &mut n);
        assert_eq!(
            loads(&link),
            [DroneSource::Current, DroneSource::Preset("air65".into())],
            "the player's level first, then the preset, once"
        );
        // back to the player's own build: the level is reloaded
        c.handle(Request::SetDrone(None));
        turns(&mut c, &link, 1000, 1, &mut n);
        assert_eq!(loads(&link).last(), Some(&DroneSource::Current));
        assert_eq!(c.state(), &Uncrashed::Starting);
        link.0.borrow_mut().statuses.push_back(DroneReady);
        turns(&mut c, &link, 2000, 3, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(loads(&link).len(), 3, "nothing more");
    }

    fn rates(kind: u8) -> FlightRates {
        FlightRates {
            kind,
            axes: [[190.0, 630.0, 0.31]; 3],
            throttle_mid: 0.5,
            throttle_expo: 0.0,
            throttle_hover: 0.5,
        }
    }

    fn rates_sent(link: &FakeLink) -> Vec<u8> {
        link.0
            .borrow()
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::SetRates(r) => Some(r.kind),
                _ => None,
            })
            .collect()
    }

    /// Rates asked before Uncrashed is ready go out once it is, changes go out at once,
    /// and a relaunched Uncrashed gets them again.
    #[test]
    fn rates_reach_the_bridge() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::SetRates(rates(1)));
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 1, &mut n);
        assert_eq!(
            rates_sent(&link),
            [] as [u8; 0],
            "not before the drone is ready"
        );
        turns(&mut c, &link, 100, 5, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(rates_sent(&link), [1], "once ready");
        c.handle(Request::SetRates(rates(0)));
        turns(&mut c, &link, 1000, 1, &mut n);
        assert_eq!(rates_sent(&link), [1, 0], "a change is sent");
        turns(&mut c, &link, 2000, 3, &mut n);
        assert_eq!(rates_sent(&link), [1, 0], "only once");
        // Uncrashed relaunched: sent again
        c.handle(Request::Shutdown);
        let again = FakeLink::new(&[ReflectionReady, DroneReady]);
        c.handle(Request::Prepare);
        turns(&mut c, &again, 3000, 5, &mut n);
        assert_eq!(rates_sent(&again), [0]);
    }

    fn flights_sent(link: &FakeLink) -> Vec<u8> {
        link.0
            .borrow()
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::SetFlightSettings(s) => Some(s.damage),
                _ => None,
            })
            .collect()
    }

    fn flight(damage: u8) -> ucb_proto::FlightSettings {
        ucb_proto::FlightSettings {
            damage,
            infinite_battery: false,
            cam_angle_deg: 25.0,
            volume: 0.6,
            video: ucb_proto::VideoSystem::Digital,
        }
    }

    /// A saved build chosen in the menu is asked for by its folder name.
    #[test]
    fn a_saved_build_is_asked_by_name() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::SetDrone(Some(crate::config::user_build_choice(
            "Meteor75",
        ))));
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 6, &mut n);
        assert!(
            link.0
                .borrow()
                .commands
                .contains(&Command::LoadDrone(DroneSource::User("Meteor75".into()))),
            "{:?}",
            link.0.borrow().commands
        );
    }

    /// The level reopened under the drone (drone lost by the bridge): the chosen drone is asked
    /// for again, the reload brings back the one selected in Uncrashed.
    #[test]
    fn the_chosen_drone_survives_a_reload() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[
            ReflectionReady,
            DroneReady,
            DroneReady,
            DroneReady,
            WorldReady,
            DroneReady,
        ]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::SetDrone(Some(crate::config::user_build_choice(
            "Quad",
        ))));
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 10, &mut n);
        let asked = link
            .0
            .borrow()
            .commands
            .iter()
            .filter(|c| **c == Command::LoadDrone(DroneSource::User("Quad".into())))
            .count();
        assert_eq!(asked, 2, "{:?}", link.0.borrow().commands);
    }

    /// Flight settings travel like the rates: once ready, on change, again after a relaunch.
    #[test]
    fn flight_settings_reach_the_bridge() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::SetFlightSettings(flight(2)));
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 1, &mut n);
        assert_eq!(flights_sent(&link), [] as [u8; 0]);
        turns(&mut c, &link, 100, 5, &mut n);
        assert_eq!(flights_sent(&link), [2], "once ready");
        c.handle(Request::SetFlightSettings(flight(0)));
        turns(&mut c, &link, 1000, 3, &mut n);
        assert_eq!(flights_sent(&link), [2, 0], "a change, once");
        c.handle(Request::Shutdown);
        let again = FakeLink::new(&[ReflectionReady, DroneReady]);
        c.handle(Request::Prepare);
        turns(&mut c, &again, 3000, 5, &mut n);
        assert_eq!(flights_sent(&again), [0]);
    }

    #[test]
    fn heartbeat_independent_of_frames() {
        let link = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        // 40 s of turns with no request or state read (GTA loading)
        turns(&mut c, &link, 0, 2000, &mut n);
        let v = link.0.borrow();
        assert_eq!(v.beats.len(), 2000, "one beat per turn");
        assert!(v.beats.windows(2).all(|w| w[1] - w[0] <= 20));
        assert!(!v.commands.iter().any(|c| matches!(c, Command::Shutdown)));
        // only the out-of-flight pause, when the drone is ready: nothing else without frames
        assert_eq!(pauses(&v), vec![true]);
        assert!(!v.closed);
    }

    #[test]
    fn toggle_during_startup() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[
            Injected,
            Injected,
            Injected,
            ReflectionReady,
            WorldReady,
            WorldReady,
            DroneReady,
        ]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 3, &mut n);
        assert_eq!(c.state(), &Uncrashed::Starting);
        assert_eq!(
            place_count(&link.0.borrow()),
            0,
            "no placement before DroneReady"
        );
        // the toggle, pressed again during startup, doubles nothing
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 100, 10, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(place_count(&link.0.borrow()), 1);
        assert_eq!(n, 1);
    }

    #[test]
    fn relaunch_after_death() {
        let link = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 5, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        link.0.borrow_mut().alive = false;
        turns(&mut c, &link, 200, 1, &mut n);
        assert!(matches!(c.state(), Uncrashed::Lost(_)));
        assert!(c.latest().is_none(), "no more state from a dead Uncrashed");
        // the next request relaunches
        let fresh = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        c.handle(Request::TakeOff);
        turns(&mut c, &fresh, 400, 5, &mut n);
        assert_eq!(n, 2);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(place_count(&fresh.0.borrow()), 1);
    }

    #[test]
    fn incompatible_closes_uncrashed() {
        let link = FakeLink::new(&[BridgeStatus::Incompatible]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 3, &mut n);
        assert_eq!(
            c.state(),
            &Uncrashed::Incompatible("missing: DronePawn".into())
        );
        assert!(link.0.borrow().closed);
        assert_eq!(n, 1, "no relaunch without a new request");
    }

    #[test]
    fn launch_failure_keeps_the_message() {
        let mut c: Client<FakeLink> = Client::new();
        c.handle(Request::TakeOff);
        assert!(c.wants_start());
        c.started(Err(Uncrashed::Refused("bridge not found: x".into())));
        assert_eq!(c.state(), &Uncrashed::Refused("bridge not found: x".into()));
        assert!(!c.wants_start(), "no relaunch loop");
        c.handle(Request::Prepare);
        assert!(c.wants_start());
    }

    #[test]
    fn landing_pauses_and_shutdown_closes() {
        let link = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 5, &mut n);
        c.handle(Request::Land);
        assert!(matches!(
            link.0.borrow().commands.last(),
            Some(Command::SetPaused(true))
        ));
        c.handle(Request::Shutdown);
        assert!(link.0.borrow().closed);
        assert_eq!(c.state(), &Uncrashed::Idle);
    }

    #[test]
    fn missing_bridge_refused() {
        let r = start_session(
            std::path::Path::new(r"Z:\nowhere\ucb\ucb_uncrashed.dll"),
            [1920, 1080],
            None,
        );
        assert!(matches!(r, Err(Uncrashed::Refused(m)) if m.contains("bridge not found")));
    }

    /// Right after a takeoff request, the state is no longer the previous
    /// failure: the frame loop does not cancel a flight the thread has not seen yet.
    #[test]
    fn request_clears_the_previous_failure() {
        let b = Bridge::spawn(std::path::PathBuf::from(
            r"Z:\nowhere\ucb\ucb_uncrashed.dll",
        ));
        let wait_for_refusal = || {
            for _ in 0..200 {
                if matches!(b.state(), Uncrashed::Refused(_)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no refusal: {:?}", b.state());
        };
        b.send(Request::TakeOff);
        wait_for_refusal();
        for _ in 0..20 {
            b.send(Request::TakeOff);
            assert_eq!(
                b.state(),
                Uncrashed::Starting,
                "stale state right after the request"
            );
            wait_for_refusal();
        }
    }

    fn pauses(v: &Seen) -> Vec<bool> {
        v.commands
            .iter()
            .filter_map(|c| {
                if let Command::SetPaused(p) = c {
                    Some(*p)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Outside FPV mode, Uncrashed stays paused: prepared, takeoff cancelled.
    #[test]
    fn paused_outside_flight() {
        use BridgeStatus::*;
        let link = FakeLink::new(&[ReflectionReady, WorldReady, DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 5, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(pauses(&link.0.borrow()), vec![true], "prepared: paused");
        // takeoff requested then cancelled during startup
        let link = FakeLink::new(&[Injected, Injected, ReflectionReady, DroneReady]);
        let mut c = Client::new();
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 2, &mut n);
        c.handle(Request::Land);
        turns(&mut c, &link, 100, 5, &mut n);
        assert_eq!(c.state(), &Uncrashed::Ready);
        assert_eq!(place_count(&link.0.borrow()), 0);
        assert_eq!(pauses(&link.0.borrow()), vec![true]);
        // the pause wanted during a reload is applied when the drone comes back
        let link = FakeLink::new(&[ReflectionReady, DroneReady]);
        let mut c = Client::new();
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 3, &mut n);
        link.0
            .borrow_mut()
            .statuses
            .extend([WorldReady, DroneReady]);
        turns(&mut c, &link, 100, 1, &mut n);
        c.handle(Request::SetPaused(true));
        turns(&mut c, &link, 200, 3, &mut n);
        assert_eq!(pauses(&link.0.borrow()).last(), Some(&true));
    }

    /// After the placement, no drone state until Uncrashed has advanced.
    #[test]
    fn no_stale_pose_at_takeoff() {
        let link = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        link.0.borrow_mut().state.step = 50;
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::Prepare);
        turns(&mut c, &link, 0, 3, &mut n);
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 100, 1, &mut n);
        assert!(c.latest().is_none(), "pose from the previous flight");
        link.0.borrow_mut().state.step = 51;
        turns(&mut c, &link, 200, 1, &mut n);
        assert!(c.latest().is_none());
        link.0.borrow_mut().state.step = 52;
        turns(&mut c, &link, 300, 1, &mut n);
        assert_eq!(c.latest().map(|s| s.step), Some(52));
    }

    /// GTA no longer calls the frame hook (loading, minimised window): pause, then resume.
    #[test]
    fn pause_when_frames_stop() {
        let link = FakeLink::new(&[BridgeStatus::ReflectionReady, BridgeStatus::DroneReady]);
        let mut c = Client::new();
        let mut n = 0;
        c.handle(Request::TakeOff);
        turns(&mut c, &link, 0, 3, &mut n);
        assert_eq!(pauses(&link.0.borrow()), vec![false]);
        // last frame at 60 ms, then nothing
        for now in (80..2000).step_by(20) {
            c.tick(now, 60);
        }
        assert_eq!(
            pauses(&link.0.borrow()),
            vec![false, true],
            "a single pause"
        );
        c.tick(2020, 2010);
        assert_eq!(pauses(&link.0.borrow()), vec![false, true, false], "resume");
        // a shader compile of 1.2 s (seen in game): the drone freezes with the image, after
        // 200 ms at most, not half a second of flying blind; one pause, one resume
        for now in (2040..2240).step_by(20) {
            c.tick(now, 2020);
        }
        assert_eq!(pauses(&link.0.borrow()), vec![false, true, false, true]);
        c.tick(3240, 3230);
        assert_eq!(
            pauses(&link.0.borrow()),
            vec![false, true, false, true, false]
        );
        // on foot, nothing
        c.handle(Request::Land);
        for now in (3000..5000).step_by(20) {
            c.tick(now, 2010);
        }
        assert_eq!(
            pauses(&link.0.borrow()),
            vec![false, true, false, true, false, true]
        );
    }
}
