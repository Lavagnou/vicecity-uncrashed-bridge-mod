// SPDX-License-Identifier: GPL-3.0-or-later
//! Test bench for the bridge, outside GTA: launches Uncrashed through Steam, loads the bridge into it, places a floor, positions
//! the drone, prints its state, and can record then replay a flight.

mod args;
#[cfg(windows)]
mod audio;
mod capture;
mod city;
mod compare;
#[cfg(windows)]
mod osd_image;

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ucb_launch::config_guard;
use ucb_launch::process::Session;
use ucb_launch::steam;
use ucb_proto::{
    BridgeStatus, Command, DroneSource, DroneState, ShapeDesc, ShapeKind, Shared, TrackRow,
};

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_kind: u32) -> i32 {
    STOP.store(true, Ordering::SeqCst);
    1
}

/// Clock shared by both processes for the heartbeats (ms since Windows started).
fn now_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

fn send(shared: &Shared, c: Command) {
    if let Err(e) = shared.commands.push(&c) {
        eprintln!("command rejected ({e:?}): {c:?}");
    }
}

/// Flight to replay, row by row (simulated time, raw axes).
fn read_replay(path: &Path) -> Result<Vec<TrackRow>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for (n, line) in std::io::BufReader::new(f).lines().enumerate().skip(1) {
        let line = line.map_err(|e| e.to_string())?;
        let cols: Vec<&str> = line.split(',').collect();
        let mut axes = [0f32; 8];
        for (i, a) in axes.iter_mut().enumerate() {
            *a = cols
                .get(2 + i)
                .and_then(|c| c.trim().parse().ok())
                .ok_or_else(|| format!("{} line {}: axis {i} unreadable", path.display(), n + 1))?;
        }
        let t = cols
            .get(1)
            .and_then(|c| c.trim().parse().ok())
            .ok_or_else(|| format!("{} line {}: time unreadable", path.display(), n + 1))?;
        rows.push(TrackRow { t, axes });
    }
    Ok(rows)
}

/// The OSD in one line: texts and gauges, with their place (fractions of the screen).
fn osd_line(t: &ucb_proto::OsdTable) -> String {
    let faces = t.faces();
    let items: Vec<String> = t
        .items()
        .iter()
        .map(|i| {
            let at = format!("@{:.2},{:.2}", i.rect[0], i.rect[1]);
            match i.kind() {
                Some(ucb_proto::OsdKind::Text) => format!(
                    "{:?}{at} {:.3}h {}",
                    i.text(),
                    i.size,
                    faces.get(i.face as usize).map_or("?", String::as_str)
                ),
                Some(k) => format!("{k:?}{at} {:?}", i.values),
                None => "?".into(),
            }
        })
        .collect();
    format!("{} items: {}", items.len(), items.join(" | "))
}

fn csv_line(s: &DroneState) -> String {
    let mut out = format!("{},{}", s.step, s.sim_time_s);
    for v in s.raw_axes.iter().chain(&s.pos_cm).chain(&s.rot_xyzw) {
        out.push_str(&format!(",{v}"));
    }
    out
}

fn wait_status(
    session: &Session,
    wanted: BridgeStatus,
    timeout: Duration,
    last: &mut BridgeStatus,
) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < timeout && !STOP.load(Ordering::SeqCst) && session.alive() {
        let s = session.shared().header.status();
        if s != *last {
            println!("status: {s:?} {}", session.shared().header.message());
            *last = s;
        }
        if s == wanted {
            return true;
        }
        if matches!(s, BridgeStatus::Incompatible | BridgeStatus::Failed) {
            return false;
        }
        session
            .shared()
            .header
            .client_heartbeat_ms
            .store(now_ms(), Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn run(a: &args::Args) -> Result<(), String> {
    let steam_exe = steam::steam_exe().map_err(|e| e.to_string())?;
    let root = steam_exe.parent().ok_or("Steam folder unreadable")?;
    let libs = steam::library_folders(root).map_err(|e| e.to_string())?;
    let install = steam::find_app(&libs, steam::UNCRASHED_APPID)
        .ok_or("Uncrashed is not installed through Steam")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dll = exe.with_file_name("ucb_uncrashed.dll");
    if !dll.is_file() {
        return Err(format!("bridge not found: {}", dll.display()));
    }
    let replay = a.replay.as_deref().map(read_replay).transpose()?;
    let mut record = match &a.record {
        Some(p) => {
            let mut f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
            writeln!(
                f,
                "step,sim_time_s,a0,a1,a2,a3,a4,a5,a6,a7,x,y,z,qx,qy,qz,qw"
            )
            .map_err(|e| e.to_string())?;
            Some(std::io::BufWriter::new(f))
        }
        None => None,
    };

    println!(
        "Uncrashed build {} — launching through Steam…",
        install.build_id
    );
    // the focus handed back to this console (else to the window in front at launch, the
    // player's terminal), as the mod hands it back to GTA's window
    #[cfg(windows)]
    let console = {
        // SAFETY: no arguments; each returns null when there is no such window.
        let h = unsafe {
            let c = windows_sys::Win32::System::Console::GetConsoleWindow();
            if c.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow()
            } else {
                c
            }
        };
        (!h.is_null()).then_some(h as isize)
    };
    #[cfg(not(windows))]
    let console = None;
    let mode = ucb_launch::process::with_return_window(a.uncrashed_args(), console);
    let mode: Vec<&str> = mode.iter().map(String::as_str).collect();
    // Config and old saves, then the saves Uncrashed uses now (%APPDATA%\Uncrashed)
    let snapshot: Vec<_> = [config_guard::saved_dir(), config_guard::roaming_dir()]
        .into_iter()
        .flatten()
        .map(|d| {
            let fp = config_guard::fingerprint(&d);
            (d, fp)
        })
        .collect();
    let session = Session::start(&steam_exe, &install, &dll, &mode).map_err(|e| e.to_string())?;
    println!("PID {} — bridge loaded", session.pid());
    let shared = session.shared();
    let mut last = BridgeStatus::Absent;
    #[cfg(windows)]
    let mut osd_watch = a.osd_image.then(|| osd_image::Watch::new(session.pid()));
    let out_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();

    let result = (|| {
        if !wait_status(
            &session,
            BridgeStatus::ReflectionReady,
            Duration::from_secs(300),
            &mut last,
        ) {
            return Err("the bridge is not ready".to_string());
        }
        // the level comes with the build selected in Uncrashed; a saved build is loaded after
        send(shared, Command::LoadDrone(DroneSource::Current));
        if !wait_status(
            &session,
            BridgeStatus::DroneReady,
            Duration::from_secs(120),
            &mut last,
        ) {
            return Err(format!("drone not loaded: {}", shared.header.message()));
        }
        let presets = shared.presets.read().list();
        println!(
            "official drones: {}",
            presets
                .iter()
                .map(|p| format!("{} ({})", p.row, p.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(data) = ucb_launch::paths::mod_data_dir() {
            let cached = presets
                .iter()
                .filter_map(|p| ucb_launch::paths::icon_file(&data, &p.row))
                .filter(|f| f.is_file())
                .count();
            println!(
                "icons cached: {cached}/{} in {}",
                presets.len(),
                ucb_launch::paths::icon_file(&data, "x")
                    .and_then(|f| f.parent().map(std::path::Path::to_path_buf))
                    .unwrap_or_default()
                    .display()
            );
        }
        if let Some(f) = a.flight {
            println!("flight settings sent: {f:?} (result in the bridge log)");
            send(shared, Command::SetFlightSettings(f));
        }
        if let DroneSource::User(name) = &a.drone {
            println!("saved build asked: {name} (result in the bridge log)");
            send(shared, Command::LoadDrone(a.drone.clone()));
        }
        if let Some(row) = &a.preset {
            println!("official drone asked: {row} (result in the bridge log)");
            send(shared, Command::LoadDrone(DroneSource::Preset(row.clone())));
        }
        // exact replay: the sequence is replayed by the bridge itself, in simulated time
        if let Some(rows) = &replay {
            // SAFETY: sole writer; the bridge only reads the sequence when it receives PlayTrack.
            unsafe { shared.track.write(rows) }.map_err(|e| format!("sequence rejected: {e:?}"))?;
            send(shared, Command::PlayTrack);
        }
        // the floor after the level: the level change would destroy its actors
        send(
            shared,
            Command::AddShape(ShapeDesc {
                id: 1,
                kind: ShapeKind::Box {
                    half_cm: [10000., 10000., 50.],
                },
                pos_cm: [0., 0., -50.],
                rot_xyzw: [0., 0., 0., 1.],
                material: 0,
            }),
        );
        send(
            shared,
            Command::Place {
                pos_cm: [0., 0., 0.],
                yaw_deg: 0.,
            },
        );

        let mut city = if a.city {
            city::CityScenario::start(shared, send)
        } else {
            None
        };
        let t0 = Instant::now();
        let end = a.seconds.map(Duration::from_secs);
        let mut last_print = Instant::now() - Duration::from_secs(1);
        // (last step, when it changed, longest wait since the last print)
        let mut gap = (0u64, Instant::now(), 0.0f32);
        let mut last_osd = Instant::now();
        let mut last_step = u64::MAX;
        let mut replay_done = false;
        // the drone's setting up, as last seen
        let mut setting_up = None;
        let mut hold_done = false;
        let mut pause_started: Option<(Instant, Option<u64>)> = None;
        let mut pause_done = !a.pause_test;
        let mut reload_done = a.reload_after.is_none();
        let mut uncrashed_shown = false;
        // lens measurement: the last message seen, and the phase to capture once settled
        let mut seen_message = String::new();
        let mut pending: Option<(String, Instant)> = None;
        while !STOP.load(Ordering::SeqCst)
            && session.alive()
            && end.is_none_or(|e| t0.elapsed() < e)
        {
            shared
                .header
                .client_heartbeat_ms
                .store(now_ms(), Ordering::Relaxed);
            // bounded read: an Uncrashed killed in the middle of a write must not block the bench
            let Some(s) = shared.state.try_read(ucb_proto::TRY_READS) else {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            if let Some(c) = city.as_mut() {
                c.tick(shared, &s, send);
            }
            if !reload_done
                && a.reload_after
                    .is_some_and(|s| t0.elapsed() >= Duration::from_secs(s))
            {
                reload_done = true;
                println!("reload: the player's drone asked for again");
                send(shared, Command::LoadDrone(DroneSource::Current));
            }
            let status = shared.header.status();
            if status != last {
                println!("status: {status:?} {}", shared.header.message());
                last = status;
            }
            if let Some(dir) = &a.capture {
                let m = shared.header.message();
                if m != seen_message {
                    if let Some(f) = capture::file_name(&m) {
                        pending = Some((f, Instant::now()));
                    }
                    println!("bridge: {m}");
                    seen_message = m;
                }
                if let Some((f, at)) = &pending
                    && at.elapsed() >= Duration::from_millis(1500)
                {
                    let path = dir.join(f);
                    let saved = capture::window_bmp(session.pid()).and_then(|b| {
                        std::fs::create_dir_all(dir)
                            .and_then(|()| std::fs::write(&path, b))
                            .map_err(|e| e.to_string())
                    });
                    match saved {
                        Ok(()) => println!("captured {}", path.display()),
                        Err(e) => println!("capture {f}: {e}"),
                    }
                    pending = None;
                }
            }
            if s.step != last_step {
                last_step = s.step;
                if let Some(h) = a.hold.filter(|_| !hold_done) {
                    if s.sim_time_s < h {
                        send(
                            shared,
                            Command::Place {
                                pos_cm: [0.0; 3],
                                yaw_deg: 0.0,
                            },
                        );
                    } else {
                        println!("hold ended at {:.2} s", s.sim_time_s);
                        hold_done = true;
                    }
                }
                if setting_up != Some(s.setting_up) {
                    setting_up = Some(s.setting_up);
                    println!(
                        "drone {} at {:.2} s (armed {})",
                        if s.setting_up != 0 {
                            "setting up"
                        } else {
                            "ready to fly"
                        },
                        s.sim_time_s,
                        s.armed
                    );
                }
                if let Some(w) = record.as_mut() {
                    let _ = writeln!(w, "{}", csv_line(&s));
                }
                if let Some(rows) = &replay
                    && !replay_done
                    && rows.last().is_some_and(|r| s.sim_time_s > r.t)
                {
                    println!("replay finished ({} rows)", rows.len());
                    replay_done = true;
                    // the controls go back to Uncrashed, as at the end of a flight in GTA
                    send(shared, Command::ReleaseAxes);
                }
            }
            // pause test, 5 s after the start: pause; 0.5 s later (command taken), the step
            // is noted; 3 s after the pause, it must not have moved
            if !pause_done && t0.elapsed() > Duration::from_secs(5) {
                match pause_started {
                    None => {
                        send(shared, Command::SetPaused(true));
                        pause_started = Some((Instant::now(), None));
                    }
                    Some((at, None)) if at.elapsed() >= Duration::from_millis(500) => {
                        pause_started = Some((at, Some(s.step)));
                    }
                    Some((at, Some(step))) if at.elapsed() >= Duration::from_secs(3) => {
                        if s.step == step {
                            println!("pause OK");
                        } else {
                            println!("pause FAILED: the step is advancing ({step} → {})", s.step);
                        }
                        pause_done = true;
                        send(shared, Command::SetPaused(false));
                    }
                    Some(_) => {}
                }
            }
            // longest wait between two bridge frames (a hitch shows here)
            if s.step != gap.0 {
                gap.0 = s.step;
                let ms = gap.1.elapsed().as_secs_f32() * 1000.0;
                gap.2 = gap.2.max(ms);
                gap.1 = Instant::now();
            }
            if last_print.elapsed() >= Duration::from_millis(500) {
                last_print = Instant::now();
                let v = s.vel_cm_s.iter().map(|c| c * c).sum::<f32>().sqrt() / 100.;
                println!(
                    "t={:.1} step={} z={:.2} m floor={:.2} m speed={v:.2} m/s armed={} crash={} lens={:.2} longest frame={:.0} ms",
                    s.sim_time_s,
                    s.step,
                    s.pos_cm[2] / 100.,
                    s.floor_cm / 100.,
                    s.armed,
                    s.crashed,
                    s.lens_k,
                    gap.2
                );
                let u = s.uncrashed;
                if u.damage().is_some() && !uncrashed_shown {
                    uncrashed_shown = true;
                    println!(
                        "  Uncrashed's settings: damage {:?}, infinite battery {:?}, camera {:?}°, volume {:?}",
                        u.damage(),
                        u.infinite_battery(),
                        u.cam_angle_deg(),
                        u.volume()
                    );
                }
                #[cfg(windows)]
                if let Some(p) = audio::peak(session.pid()) {
                    println!("  sound peak {p:.4}");
                }
                gap.2 = 0.0;
            }
            if last_osd.elapsed() >= Duration::from_secs(3)
                && let Some(osd) = shared.osd.try_read(ucb_proto::TRY_READS)
                && !osd.items().is_empty()
            {
                last_osd = Instant::now();
                println!("osd: {}", osd_line(&osd));
            }
            #[cfg(windows)]
            if let Some(w) = osd_watch.as_mut() {
                for l in w.tick(&shared.osd_image, &out_dir) {
                    println!("{l}");
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    })();

    if let Some(w) = record.as_mut() {
        let _ = w.flush();
    }
    #[cfg(windows)]
    if let Some(w) = osd_watch.as_ref() {
        for l in w.finish() {
            println!("{l}");
        }
    }
    let _ = &out_dir;
    println!("closing Uncrashed…");
    let report = session.shutdown(Duration::from_secs(10));
    println!(
        "{}",
        if report.clean {
            "Uncrashed closed cleanly"
        } else {
            "Uncrashed forcibly terminated"
        }
    );
    match &report.settings {
        Ok(true) => println!("player's display settings restored (Unreal had changed them)"),
        Ok(false) => println!("player's display settings: unchanged"),
        Err(e) => println!("WARNING: player's display settings not restored: {e}"),
    }
    // check: the player's files after the session, compared with before
    for (dir, before) in &snapshot {
        let after = config_guard::fingerprint(dir);
        let changed = config_guard::changed(before, &after);
        if changed.is_empty() {
            println!("player's files ({}): unchanged", dir.display());
        } else {
            println!(
                "WARNING: player's files changed during the session in {}: {}",
                dir.display(),
                changed.join(", ")
            );
        }
    }
    result
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("compare") {
        let r = match &argv[1..] {
            [a, b] => compare::run(a, b),
            _ => Err("usage: ucb-bench compare <a.csv> <b.csv>".into()),
        };
        if let Err(e) = r {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    let a = match args::parse(argv.into_iter()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\nusage: {}", args::USAGE);
            std::process::exit(2);
        }
    };
    // SAFETY: callback routine valid for the whole life of the process.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1) };
    if let Err(e) = run(&a) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
