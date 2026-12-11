// SPDX-License-Identifier: GPL-3.0-or-later
//! Development tool: dumps what Uncrashed declares about drone presets,
//! rates and licences (data tables, enums, classes, live objects), through
//! runtime reflection only. Inert unless a file `ucb-explore.txt` sits next to
//! the bridge DLL; writes `ucb-explore-<when>.txt` there, once at the main menu
//! and once in flight.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::ue::call::{Call, TArrayRaw, fstring};
use crate::ue::{UObjectPtr, Ue, mem};

/// Names worth dumping (case-insensitive substrings).
const TOPICS: &[&str] = &[
    "osd",
    "lens",
    "distort",
    "fisheye",
    "postprocess",
    "fpvcam",
    "cameracomponent",
    "camerasettings",
];

/// Classes and structs dumped whatever their name.
const EXTRA_TYPES: &[&str] = &[
    "DronePawn",
    "BetaflightDronePawn",
    "BP_FPVDrone_Pawn_C",
    "BP_GameInstanceFPV_C",
    "UCRGameInstance",
    "BP_MyGameMode_C",
    "BP_MyController_C",
    "DroneBuildLibrary",
    "DroneBuild",
    "AsyncActionLoadDroneBuild",
    "DroneSettings",
    "UI_DroneFPV_C",
    "CameraComponent",
    "MaterialInstanceDynamic",
    "MaterialInstance",
    "ScalarParameterValue",
    "Texture2D",
    "BatteryComponent",
];

/// Live objects dumped with their values (class names).
const INSTANCE_CLASSES: &[&str] = &[
    "CameraComponent",
    "BP_FPVDrone_Pawn_C",
    "UI_DroneFPV_C",
    "BetaflightComponent",
    "BatteryComponent",
];

/// Words that make a live material instance or widget worth dumping.
const INSTANCE_WORDS: &[&str] = &["osd", "lens", "distort", "fisheye", "fpv", "cam", "post"];

/// `FProperty` is 0x78 bytes in UE 4.27; type-specific fields follow.
const PROP_SIZE: usize = 0x78;
const PROP_FLAGS: usize = 0x40;
const CPF_OUT: u64 = 0x100;
const CPF_RETURN: u64 = 0x400;
/// `UDataTable::RowStruct` and `RowMap` (UE 4.27).
const DT_ROW_STRUCT: usize = 0x28;
const DT_ROW_MAP: usize = 0x30;
/// `UEnum::Names` (`TArray<TPair<FName, int64>>`).
const ENUM_NAMES: usize = 0x40;

pub struct Explorer {
    dir: Option<PathBuf>,
    /// When the drone appeared.
    flying_since: Option<u64>,
    menu_done: bool,
    flight_done: bool,
    icons_done: bool,
    osd_b_done: bool,
    offscreen_done: bool,
    vsync_done: bool,
    /// `offscreen-only` in the trigger file: the window off screen, no dumps (frame rate test).
    offscreen_only: bool,
    /// `inputs` in the trigger file: Uncrashed's input objects only, 5 s into the flight.
    inputs_only: bool,
    /// `capture` in the trigger file: can Uncrashed's OSD be taken as an image (step reached)?
    capture_only: bool,
    /// `search` in the trigger file: properties and functions named after the settings looked
    /// for, with the live settings objects, 5 s into the flight.
    search_only: bool,
    /// `video` in the trigger file: what Uncrashed declares and holds about its video signal
    /// (analog or digital), at the main menu and 5 s into the flight.
    video_only: bool,
    /// `drones` in the trigger file: Uncrashed's flight settings read, a user build loaded and
    /// the settings changed in memory, step by step from 5 s into the flight.
    drones_only: bool,
    drones_step: u8,
    /// `builds` instead of `drones`: user builds loaded through Uncrashed's drone menu.
    builds: bool,
    capture_step: u8,
    /// `collisions` in the trigger file: what Unreal offers for GTA's shapes, measured.
    collisions: Option<crate::explore_collisions::CollisionProbe>,
    capture_log: String,
    /// Presents counted and the time, at the last frame-rate mark.
    capture_mark: (u64, u64),
}

impl Explorer {
    #[must_use]
    pub fn from_trigger_file() -> Explorer {
        let dir = crate::boot::dll_path()
            .and_then(|d| d.parent().map(std::path::Path::to_path_buf))
            .filter(|d| d.join("ucb-explore.txt").is_file());
        if dir.is_some() {
            crate::log!("explore: ucb-explore.txt found, dumps will be written");
        }
        let inputs_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt")).is_ok_and(|s| s.contains("inputs"))
        });
        let capture_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt")).is_ok_and(|s| s.contains("capture"))
        });
        let search_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt")).is_ok_and(|s| s.contains("search"))
        });
        let video_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt")).is_ok_and(|s| s.contains("video"))
        });
        let builds = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt")).is_ok_and(|s| s.contains("builds"))
        });
        let drones_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt"))
                .is_ok_and(|s| s.contains("drones") || s.contains("builds"))
        });
        let offscreen_only = dir.as_ref().is_some_and(|d| {
            std::fs::read_to_string(d.join("ucb-explore.txt"))
                .is_ok_and(|s| s.contains("offscreen-only"))
        });
        let collisions = dir
            .as_ref()
            .filter(|d| {
                std::fs::read_to_string(d.join("ucb-explore.txt"))
                    .is_ok_and(|s| s.contains("collisions"))
            })
            .map(|d| crate::explore_collisions::CollisionProbe::new(d.clone()));
        Explorer {
            dir,
            menu_done: false,
            flying_since: None,
            flight_done: false,
            icons_done: false,
            osd_b_done: false,
            offscreen_done: false,
            vsync_done: false,
            offscreen_only,
            inputs_only,
            capture_only,
            search_only,
            video_only,
            drones_only,
            drones_step: 0,
            builds,
            capture_step: 0,
            collisions,
            capture_log: String::new(),
            capture_mark: (0, 0),
        }
    }

    /// The capture probe's steps, `t` ms into the flight.
    #[cfg(windows)]
    fn capture_tick(&mut self, ue: &Ue, t: u64, dir: &std::path::Path) {
        use crate::capture_probe as probe;
        use std::fmt::Write as _;
        let due = |s: &Self, n: u8, at: u64| s.capture_step == n && t >= at;
        let rendered = crate::boot::command_line_has("-ucbvisible");
        let mode = if rendered { "rendered" } else { "offscreen" };
        // rendered: at Present; off screen (nothing presented): at the clear of the back buffer
        let capture = |name: String| {
            if rendered {
                probe::request(&name, dir.to_path_buf());
            } else {
                probe::request_at_clear(&name, dir.to_path_buf());
            }
        };
        let counts = |s: &mut Self, what: &str| {
            let _ = writeln!(
                s.capture_log,
                "{what}: presents {}, Present1 {}, clears {}",
                probe::presents(),
                probe::presents1(),
                probe::clears()
            );
        };
        if rendered {
            self.capture_rendered(ue, t, dir);
            return;
        }
        if due(self, 0, 3000) {
            self.capture_step = 1;
            let r = probe::install();
            let _ = writeln!(self.capture_log, "install: {r:?}");
            let (w, h) = crate::boot::screen_from_command_line().unwrap_or((1920, 1080));
            probe::set_target(w, h);
            let _ = writeln!(self.capture_log, "viewport {w}x{h}");
            counts(self, "after install");
        } else if due(self, 1, 5000) {
            self.capture_step = 2;
            counts(self, "+2 s");
            probe::clear_stats(true);
        } else if due(self, 2, 6000) {
            self.capture_step = 3;
            probe::clear_stats(false);
            let _ = writeln!(
                self.capture_log,
                "(targets cleared in 1 s, world on: in the report)"
            );
            capture(format!("{mode}-world-on"));
        } else if due(self, 3, 7000) {
            self.capture_step = 4;
            let done = world_rendering(ue, false);
            let _ = writeln!(self.capture_log, "SetEnableWorldRendering(false): {done}");
        } else if due(self, 4, 7500) {
            self.capture_step = 5;
            counts(self, "world off");
            probe::clear_stats(true);
        } else if due(self, 5, 8500) {
            self.capture_step = 6;
            probe::clear_stats(false);
            counts(self, "world off +1 s");
            capture(format!("{mode}-world-off"));
        } else if due(self, 6, 10000) {
            self.capture_step = 7;
            let done = world_rendering(ue, true);
            let _ = writeln!(self.capture_log, "SetEnableWorldRendering(true): {done}");
            for l in probe::take_report() {
                let _ = writeln!(self.capture_log, "{l}");
            }
            let _ = std::fs::write(
                dir.join(format!("ucb-explore-capture-{mode}.txt")),
                &self.capture_log,
            );
            crate::log!("explore: capture probe written");
        }
    }

    /// Rendered (visible window): the OSD captured at `Present`, then frames no longer presented —
    /// does the frame rate stay up once Windows or the driver would have throttled the window?
    #[cfg(windows)]
    fn capture_rendered(&mut self, ue: &Ue, t: u64, dir: &std::path::Path) {
        use crate::capture_probe as probe;
        use std::fmt::Write as _;
        let due = |s: &Self, n: u8, at: u64| s.capture_step == n && t >= at;
        let rate = |s: &mut Self, what: &str| {
            let n = probe::presents();
            let dt = t.saturating_sub(s.capture_mark.1).max(1);
            let fps = (n - s.capture_mark.0) as f64 * 1000.0 / dt as f64;
            let _ = writeln!(s.capture_log, "{what}: {fps:.0} frames/s over {dt} ms");
            s.capture_mark = (n, t);
        };
        if due(self, 0, 3000) {
            self.capture_step = 1;
            let r = probe::install();
            let _ = writeln!(self.capture_log, "install: {r:?}");
            self.capture_mark = (probe::presents(), t);
        } else if due(self, 1, 4000) {
            self.capture_step = 2;
            probe::request("rendered-world-on", dir.to_path_buf());
        } else if due(self, 2, 5000) {
            self.capture_step = 3;
            rate(self, "presented, world on");
            let done = world_rendering(ue, false);
            let _ = writeln!(self.capture_log, "SetEnableWorldRendering(false): {done}");
        } else if due(self, 3, 6000) {
            self.capture_step = 4;
            rate(self, "presented, world off");
            probe::request("rendered-world-off", dir.to_path_buf());
        } else if due(self, 4, 7000) {
            self.capture_step = 5;
            rate(self, "presented, world off (capture)");
            probe::set_skip(true);
            let _ = writeln!(self.capture_log, "presents skipped from now on");
        } else if due(self, 5, 9000) {
            self.capture_step = 6;
            rate(self, "not presented, first 2 s");
        } else if due(self, 6, 16000) {
            self.capture_step = 7;
            rate(self, "not presented, next 7 s");
            probe::request("rendered-skipped", dir.to_path_buf());
        } else if due(self, 7, 17000) {
            self.capture_step = 8;
            probe::set_skip(false);
            let done = world_rendering(ue, true);
            let _ = writeln!(self.capture_log, "presents again; world on: {done}");
            for l in probe::take_report() {
                let _ = writeln!(self.capture_log, "{l}");
            }
            let _ = std::fs::write(
                dir.join("ucb-explore-capture-rendered.txt"),
                &self.capture_log,
            );
            crate::log!("explore: capture probe written");
        }
    }

    /// One tick: dumps when due.
    /// The collisions probe, in flight (`world` and `pawn` known).
    pub fn collisions_tick(
        &mut self,
        ue: &Ue,
        now_ms: u64,
        world: Option<UObjectPtr>,
        pawn: Option<UObjectPtr>,
    ) {
        let (Some(probe), Some(since), Some(w), Some(p)) =
            (self.collisions.as_mut(), self.flying_since, world, pawn)
        else {
            return;
        };
        probe.tick(ue, now_ms.saturating_sub(since), w, p);
    }

    pub fn tick(&mut self, ue: &Ue, now_ms: u64, flying: bool) {
        let Some(dir) = self.dir.clone() else { return };
        if flying && self.flying_since.is_none() {
            self.flying_since = Some(now_ms);
        }
        if self.collisions.is_some() {
            return;
        }
        if self.capture_only {
            #[cfg(windows)]
            if flying && let Some(s) = self.flying_since {
                self.capture_tick(ue, now_ms - s, &dir);
            }
            return;
        }
        if self.drones_only {
            let Some(s) = self.flying_since.filter(|_| flying) else {
                return;
            };
            let t = now_ms - s;
            let due = [5000, 7000, 9000, 11000, 13000, 15000];
            if let Some(&at) = due.get(usize::from(self.drones_step))
                && t >= at
            {
                let file = if self.builds {
                    "ucb-explore-builds.txt"
                } else {
                    "ucb-explore-drones.txt"
                };
                let mut log = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
                let _ = writeln!(log, "\n=== step {} at {t} ms", self.drones_step);
                if self.builds {
                    builds_step(ue, self.drones_step, &mut log);
                } else {
                    drones_step(ue, self.drones_step, &mut log);
                }
                let _ = std::fs::write(dir.join(file), &log);
                crate::log!("explore: drones step {} written", self.drones_step);
                self.drones_step += 1;
            }
            return;
        }
        if self.video_only {
            if !self.menu_done {
                self.menu_done = true;
                let mut log = String::new();
                video_search(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-video-menu.txt"), &log);
                crate::log!("explore: video written (menu)");
            }
            if flying && !self.flight_done && self.flying_since.is_some_and(|s| now_ms >= s + 5000)
            {
                self.flight_done = true;
                let mut log = String::new();
                video_search(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-video.txt"), &log);
                crate::log!("explore: video written (flight)");
            }
            return;
        }
        if self.search_only {
            if !self.menu_done {
                self.menu_done = true;
                let mut log = String::new();
                search(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-search-menu.txt"), &log);
                crate::log!("explore: search written (menu)");
            }
            if flying && !self.flight_done && self.flying_since.is_some_and(|s| now_ms >= s + 5000)
            {
                self.flight_done = true;
                let mut log = String::new();
                search(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-search.txt"), &log);
                crate::log!("explore: search written (flight)");
            }
            return;
        }
        if self.inputs_only {
            if flying && !self.flight_done && self.flying_since.is_some_and(|s| now_ms >= s + 5000)
            {
                self.flight_done = true;
                let mut log = String::new();
                inputs(ue, &mut log);
                bindings(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-inputs.txt"), &log);
                crate::log!("explore: inputs written");
            }
            if flying && !self.osd_b_done && self.flying_since.is_some_and(|s| now_ms >= s + 15000)
            {
                self.osd_b_done = true;
                let mut log = String::new();
                bindings(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-inputs-b.txt"), &log);
            }
            return;
        }
        if self.offscreen_only {
            if flying
                && !self.offscreen_done
                && self.flying_since.is_some_and(|s| now_ms >= s + 2000)
            {
                self.offscreen_done = true;
                offscreen();
                frame_limits(ue, "window off screen");
            }
            // small dumps once the frame rate has been watched for 12 s
            if flying
                && !self.osd_b_done
                && self.flying_since.is_some_and(|s| now_ms >= s + 14000)
                && let Some(dir) = &self.dir
            {
                self.osd_b_done = true;
                frame_limits(ue, "after 12 s off screen");
                let mut log = String::new();
                materials_and_fonts(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-osd-mat.txt"), &log);
                let mut log = String::new();
                osd_live(ue, &mut log);
                let _ = std::fs::write(dir.join("ucb-explore-osd-a.txt"), &log);
            }
            return;
        }
        // first tick: still at the main menu (the flight level is opened afterwards)
        if !self.menu_done {
            self.menu_done = true;
            write(&dir, "menu", ue);
        }
        // the OSD is laid out only in a window that is drawn: off screen instead of minimised
        if flying && !self.offscreen_done && self.flying_since.is_some_and(|s| now_ms >= s + 2000) {
            self.offscreen_done = true;
            offscreen();
            frame_limits(ue, "window off screen");
        }
        // what limits the frame rate once the window is drawn: vertical sync off at 12 s
        if flying && !self.vsync_done && self.flying_since.is_some_and(|s| now_ms >= s + 12000) {
            self.vsync_done = true;
            frame_limits(ue, "before r.VSync 0");
            console(ue, "r.VSync 0");
            frame_limits(ue, "after r.VSync 0");
        }
        if flying && !self.flight_done && self.flying_since.is_some_and(|s| now_ms >= s + 5000) {
            self.flight_done = true;
            write(&dir, "flight", ue);
        }
        if self.flight_done
            && !self.icons_done
            && self.flying_since.is_some_and(|s| now_ms >= s + 8000)
        {
            self.icons_done = true;
            let mut log = String::new();
            lens(ue, &mut log);
            let _ = std::fs::write(dir.join("ucb-explore-lens-icons.txt"), &log);
            let mut log = String::new();
            fonts(ue, &dir, &mut log);
            let _ = std::fs::write(dir.join("ucb-explore-fonts.txt"), &log);
            let mut log = String::new();
            osd(ue, &mut log);
            let _ = std::fs::write(dir.join("ucb-explore-osd.txt"), &log);
            let mut log = String::new();
            osd_live(ue, &mut log);
            let _ = std::fs::write(dir.join("ucb-explore-osd-a.txt"), &log);
        }
        if self.icons_done
            && !self.osd_b_done
            && self.flying_since.is_some_and(|s| now_ms >= s + 11000)
        {
            self.osd_b_done = true;
            let mut log = String::new();
            osd_live(ue, &mut log);
            let _ = std::fs::write(dir.join("ucb-explore-osd-b.txt"), &log);
        }
    }
}

fn write(dir: &std::path::Path, when: &str, ue: &Ue) {
    let t = std::time::Instant::now();
    let text = dump(ue);
    let path = dir.join(format!("ucb-explore-{when}.txt"));
    match std::fs::write(&path, &text) {
        Ok(()) => crate::log!(
            "explore: {} ({} KiB, {} ms)",
            path.display(),
            text.len() / 1024,
            t.elapsed().as_millis()
        ),
        Err(e) => crate::log!("explore: cannot write {}: {e}", path.display()),
    }
}

fn topical(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    TOPICS.iter().any(|t| n.contains(t))
}

/// Everything, as text.
#[must_use]
pub fn dump(ue: &Ue) -> String {
    let mut out = String::new();
    let mut tables = Vec::new();
    let mut enums = Vec::new();
    let mut classes = Vec::new();
    let mut structs = Vec::new();
    let mut instances = Vec::new();
    let mut fonts = Vec::new();
    let mut icons = Vec::new();
    for o in ue.objects() {
        let Some(class) = ue.class_of(o) else {
            continue;
        };
        let Some(cname) = ue.name_of(class) else {
            continue;
        };
        let Some(name) = ue.name_of(o) else { continue };
        match cname.as_str() {
            "DataTable" | "CompositeDataTable" => tables.push(o),
            "Enum" | "UserDefinedEnum" if topical(&name) => enums.push(o),
            "Class" | "BlueprintGeneratedClass" | "WidgetBlueprintGeneratedClass"
                if topical(&name) || EXTRA_TYPES.contains(&name.as_str()) =>
            {
                classes.push(o)
            }
            "ScriptStruct" | "UserDefinedStruct"
                if topical(&name) || EXTRA_TYPES.contains(&name.as_str()) =>
            {
                structs.push(o)
            }
            _ => {
                // live objects only (not the defaults, nor their subobjects)
                let live = !ue.path_name(o).contains("Default__");
                if live && INSTANCE_CLASSES.contains(&cname.as_str()) {
                    instances.insert(0, o);
                } else if live
                    && (cname == "MaterialInstanceDynamic" || cname.starts_with("W_OSD"))
                    && {
                        let path = ue.path_name(o).to_ascii_lowercase();
                        cname.starts_with("W_OSD")
                            || INSTANCE_WORDS.iter().any(|w| path.contains(w))
                    }
                {
                    instances.push(o);
                }
                if matches!(cname.as_str(), "Font" | "FontFace") {
                    fonts.push(o);
                }
                if cname == "Texture2D"
                    && name.starts_with("T_")
                    && ue.path_name(o).contains("ICNPresets")
                {
                    icons.push(o);
                }
            }
        }
    }
    let _ = writeln!(out, "# data tables ({})", tables.len());
    for &t in &tables {
        let row_struct = mem::ptr(t.0 + DT_ROW_STRUCT).map(UObjectPtr);
        let rows = mem::read::<i32>(t.0 + DT_ROW_MAP + 8).unwrap_or(0);
        let _ = writeln!(
            out,
            "{}  struct={} rows={rows}",
            ue.path_name(t),
            row_struct.map_or_else(|| "?".into(), |s| ue.path_name(s))
        );
    }
    for &t in &tables {
        let path = ue.path_name(t);
        if !topical(&path) {
            continue;
        }
        let _ = writeln!(out, "\n## table {path}");
        let Some(row_struct) = mem::ptr(t.0 + DT_ROW_STRUCT).map(UObjectPtr) else {
            continue;
        };
        let data = mem::ptr(t.0 + DT_ROW_MAP).unwrap_or(0);
        let num = mem::read::<i32>(t.0 + DT_ROW_MAP + 8)
            .unwrap_or(0)
            .clamp(0, 400) as usize;
        for i in 0..num {
            let elem = data + i * 24;
            let (Some(key), Some(row)) = (ue.fname_at(elem), mem::ptr(elem + 8)) else {
                continue;
            };
            let _ = writeln!(out, "- row {key}");
            values(ue, &mut out, row_struct, row, 1, 2);
        }
    }
    let _ = writeln!(out, "\n# enums ({})", enums.len());
    for &e in &enums {
        let _ = write!(out, "{} :", ue.path_name(e));
        let data = mem::ptr(e.0 + ENUM_NAMES).unwrap_or(0);
        let num = mem::read::<i32>(e.0 + ENUM_NAMES + 8)
            .unwrap_or(0)
            .clamp(0, 200) as usize;
        for i in 0..num {
            let name = ue.fname_at(data + 16 * i).unwrap_or_else(|| "?".into());
            let value = mem::read::<i64>(data + 16 * i + 8).unwrap_or(-1);
            let _ = write!(out, " {name}={value}");
        }
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "\n# structs ({})", structs.len());
    for &s in &structs {
        let _ = writeln!(out, "## {}", ue.full_name(s));
        layout(ue, &mut out, s);
    }
    let _ = writeln!(out, "\n# classes ({})", classes.len());
    for &c in &classes {
        let sup = ue.super_of(c).map_or_else(String::new, |s| ue.path_name(s));
        let _ = writeln!(out, "## {}  : {sup}", ue.full_name(c));
        layout(ue, &mut out, c);
        functions(ue, &mut out, c);
    }
    // every class (native or Blueprint): functions about builds, presets, settings
    let _ = writeln!(out, "\n# function index");
    for o in ue.objects() {
        let Some(cname) = ue.class_of(o).and_then(|c| ue.name_of(c)) else {
            continue;
        };
        if !matches!(cname.as_str(), "Class" | "BlueprintGeneratedClass") {
            continue;
        }
        let l = ue.layout();
        let mut child = mem::ptr(o.0 + l.struct_children);
        let mut n = 0;
        while let Some(f) = child {
            if let Some(fname) = ue.name_of(UObjectPtr(f)) {
                let lower = fname.to_ascii_lowercase();
                if [
                    "physicsmodel",
                    "dronebuild",
                    "dronesettings",
                    "applydrone",
                    "preset",
                    "bsc",
                ]
                .iter()
                .any(|k| lower.contains(k))
                    && !fname.starts_with("BndEvt")
                {
                    let _ = writeln!(out, "  {}::{fname}", ue.path_name(o));
                }
            }
            n += 1;
            if n > 2048 {
                break;
            }
            child = mem::ptr(f + l.field_next);
        }
    }
    let _ = writeln!(out, "\n# fonts ({})", fonts.len());
    for &f in &fonts {
        let _ = writeln!(out, "  {}", ue.path_name(f));
    }
    // Texture2D's PlatformData is not a UPROPERTY: raw words, and what each pointer leads to
    let _ = writeln!(out, "\n# preset icons ({})", icons.len());
    for &i in icons.iter().take(2) {
        let _ = writeln!(out, "## {}", ue.path_name(i));
        for off in (0..0x200).step_by(8) {
            let Some(v) = mem::read::<u64>(i.0 + off) else {
                break;
            };
            let target = mem::bytes(v as usize, 48)
                .map(|b| {
                    let ints: Vec<String> = b
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| format!("{}", i32::from_le_bytes(*c)))
                        .collect();
                    format!(" -> [{}]", ints.join(" "))
                })
                .unwrap_or_default();
            let _ = writeln!(out, "  +{off:#05x} {v:#018x}{target}");
        }
    }
    let _ = writeln!(out, "\n# instances ({})", instances.len());
    for &o in instances.iter().take(120) {
        let _ = writeln!(out, "## {}", ue.full_name(o));
        if let Some(c) = ue.class_of(o) {
            values(ue, &mut out, c, o.0, 1, 2);
        }
    }
    out
}

/// The `FProperty` chain of `owner` and its parents.
fn props(ue: &Ue, owner: UObjectPtr) -> Vec<usize> {
    let l = ue.layout();
    let mut all = Vec::new();
    let mut c = Some(owner);
    let mut depth = 0;
    while let Some(k) = c {
        let mut f = mem::ptr(k.0 + l.struct_child_props);
        let mut n = 0;
        while let Some(p) = f {
            all.push(p);
            n += 1;
            if n > 2048 {
                break;
            }
            f = mem::ptr(p + l.ffield_next);
        }
        depth += 1;
        if depth > 16 {
            break;
        }
        c = ue.super_of(k);
    }
    all
}

fn prop_name(ue: &Ue, p: usize) -> String {
    ue.fname_at(p + ue.layout().ffield_name)
        .unwrap_or_else(|| "?".into())
}

fn prop_type(ue: &Ue, p: usize) -> String {
    mem::ptr(p + ue.layout().ffield_class)
        .and_then(|c| ue.fname_at(c))
        .unwrap_or_else(|| "?".into())
}

fn prop_offset(ue: &Ue, p: usize) -> usize {
    mem::read::<u32>(p + ue.layout().prop_offset).unwrap_or(0) as usize
}

/// Type with its inner type (struct name, array element, object class, enum).
fn type_desc(ue: &Ue, p: usize) -> String {
    let t = prop_type(ue, p);
    let inner = mem::ptr(p + PROP_SIZE);
    match t.as_str() {
        "StructProperty" | "ObjectProperty" | "ClassProperty" | "SoftObjectProperty"
        | "SoftClassProperty" | "WeakObjectProperty" | "ByteProperty" => {
            match inner.map(UObjectPtr).and_then(|s| ue.name_of(s)) {
                Some(n) => format!("{t}<{n}>"),
                None => t,
            }
        }
        "EnumProperty" => match mem::ptr(p + PROP_SIZE + 8)
            .map(UObjectPtr)
            .and_then(|s| ue.name_of(s))
        {
            Some(n) => format!("{t}<{n}>"),
            None => t,
        },
        "ArrayProperty" | "SetProperty" => match inner {
            Some(i) => format!("{t}<{}>", type_desc(ue, i)),
            None => t,
        },
        "MapProperty" => match (inner, mem::ptr(p + PROP_SIZE + 8)) {
            (Some(k), Some(v)) => format!("{t}<{}, {}>", type_desc(ue, k), type_desc(ue, v)),
            _ => t,
        },
        _ => t,
    }
}

/// `obj`'s values (its class and parents), structs and arrays two levels deep.
pub(crate) fn object_values(ue: &Ue, out: &mut String, obj: UObjectPtr) {
    if let Some(c) = ue.class_of(obj) {
        values(ue, out, c, obj.0, 1, 2);
    }
}

/// `obj`'s class and its parents up to the engine's component classes: properties, functions,
/// then `obj`'s values.
pub(crate) fn describe_object(ue: &Ue, out: &mut String, obj: UObjectPtr) {
    let mut k = ue.class_of(obj);
    while let Some(c) = k {
        let name = ue.name_of(c).unwrap_or_default();
        if matches!(
            name.as_str(),
            "ActorComponent"
                | "SceneComponent"
                | "PrimitiveComponent"
                | "Object"
                | "Actor"
                | "Pawn"
        ) {
            break;
        }
        let _ = writeln!(out, "class {name}");
        layout(ue, out, c);
        functions(ue, out, c);
        let _ = writeln!(out, "values of {name}:");
        values(ue, out, c, obj.0, 2, 1);
        k = ue.super_of(c);
    }
}

fn layout(ue: &Ue, out: &mut String, owner: UObjectPtr) {
    for p in props(ue, owner) {
        let _ = writeln!(
            out,
            "  {:#06x} {} : {}",
            prop_offset(ue, p),
            prop_name(ue, p),
            type_desc(ue, p)
        );
    }
}

/// `name(args) -> ret` of a function object.
fn signature(ue: &Ue, fo: UObjectPtr) -> String {
    let fname = ue.name_of(fo).unwrap_or_else(|| "?".into());
    let mut args = Vec::new();
    let mut ret = String::new();
    for p in props(ue, fo) {
        let flags = mem::read::<u64>(p + PROP_FLAGS).unwrap_or(0);
        let d = format!("{}: {}", prop_name(ue, p), type_desc(ue, p));
        if flags & CPF_RETURN != 0 {
            ret = format!(" -> {d}");
        } else if flags & CPF_OUT != 0 {
            args.push(format!("out {d}"));
        } else if !prop_name(ue, p).starts_with("CallFunc_")
            && !prop_name(ue, p).starts_with("K2Node_")
            && !prop_name(ue, p).starts_with("Temp_")
        {
            args.push(d);
        }
    }
    format!("{fname}({}){ret}", args.join(", "))
}

/// Words of the settings looked for (phase 2b): matched in lower case, without spaces.
const SEARCH_WORDS: &[&str] = &[
    "damage",
    "battery",
    "infinit",
    "unlimit",
    "volume",
    "sound",
    "audio",
    "tilt",
    "camangle",
    "anglecam",
    "anglefpv",
    "dronebuild",
    "loadbuild",
    "loaddrone",
    "applybuild",
    "userbuild",
    "customdrone",
    "currentdrone",
    "selecteddrone",
    "dronename",
    "dronefile",
];

fn searched(name: &str) -> bool {
    let n: String = name
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    SEARCH_WORDS.iter().any(|w| n.contains(w))
}

/// Names about the video signal (analog or digital FPV video).
const VIDEO_WORDS: &[&str] = &[
    "video",
    "signal",
    "analog",
    "digital",
    "noise",
    "static",
    "glitch",
    "grain",
    "scanline",
    "interfer",
    "blendable",
    "postprocess",
    "vtx",
    "goggle",
    "snow",
];

fn video_named(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    VIDEO_WORDS.iter().any(|w| n.contains(w))
}

/// What Uncrashed declares and holds about its video signal: enums, properties and functions
/// named after it, the live objects and materials named after it with their values, the
/// cameras (their post process settings), and the objects that hold settings.
pub fn video_search(ue: &Ue, out: &mut String) {
    let l = ue.layout();
    let (mut enums, mut fields, mut funcs, mut live, mut cams, mut settings) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    for o in ue.objects() {
        let (Some(class), Some(name)) = (ue.class_of(o), ue.name_of(o)) else {
            continue;
        };
        let Some(cname) = ue.name_of(class) else {
            continue;
        };
        let path = ue.path_name(o);
        match cname.as_str() {
            "Enum" | "UserDefinedEnum" if video_named(&name) && uncrashed_path(&path) => {
                enums.push(o);
            }
            "Class"
            | "BlueprintGeneratedClass"
            | "WidgetBlueprintGeneratedClass"
            | "ScriptStruct"
            | "UserDefinedStruct" => {
                if !uncrashed_path(&path) {
                    continue;
                }
                let mut f = mem::ptr(o.0 + l.struct_child_props);
                let mut n = 0;
                while let Some(p) = f {
                    let pname = prop_name(ue, p);
                    if video_named(&pname) {
                        fields.push(format!(
                            "{path} :: {:#06x} {pname} : {}",
                            prop_offset(ue, p),
                            type_desc(ue, p)
                        ));
                    }
                    n += 1;
                    if n > 4096 {
                        break;
                    }
                    f = mem::ptr(p + l.ffield_next);
                }
            }
            "Function" | "DelegateFunction" => {
                if uncrashed_path(&path)
                    && video_named(&name)
                    && !name.starts_with("ExecuteUbergraph")
                {
                    funcs.push(format!(
                        "{path}
      {}",
                        signature(ue, o)
                    ));
                }
            }
            _ => {
                if path.contains("Default__") {
                    continue;
                }
                let c = cname.to_ascii_lowercase();
                if c == "cameracomponent" || c == "scenecapturecomponent2d" {
                    cams.push(o);
                } else if video_named(&cname)
                    || (c.contains("material") || c.contains("widget") || c.starts_with("w_"))
                        && video_named(&path)
                {
                    live.push(o);
                } else if c.contains("savegame")
                    || c.contains("setting")
                    || c.contains("gameinstance")
                {
                    settings.push(o);
                }
            }
        }
    }
    let _ = writeln!(out, "# enums ({})", enums.len());
    for &e in &enums {
        let _ = write!(out, "{} :", ue.path_name(e));
        let data = mem::ptr(e.0 + ENUM_NAMES).unwrap_or(0);
        let num = mem::read::<i32>(e.0 + ENUM_NAMES + 8)
            .unwrap_or(0)
            .clamp(0, 200) as usize;
        for i in 0..num {
            let name = ue.fname_at(data + 16 * i).unwrap_or_else(|| "?".into());
            let value = mem::read::<i64>(data + 16 * i + 8).unwrap_or(-1);
            let _ = write!(out, " {name}={value}");
        }
        let _ = writeln!(out);
    }
    let _ = writeln!(
        out,
        "
# properties ({})",
        fields.len()
    );
    for f in &fields {
        let _ = writeln!(out, "  {f}");
    }
    let _ = writeln!(
        out,
        "
# functions ({})",
        funcs.len()
    );
    for f in &funcs {
        let _ = writeln!(out, "  {f}");
    }
    for (title, list, depth) in [
        ("live objects named after the video", &live, 2),
        ("cameras", &cams, 3),
        ("settings objects", &settings, 1),
    ] {
        let _ = writeln!(
            out,
            "
# {title} ({})",
            list.len()
        );
        for &o in list.iter().take(200) {
            let _ = writeln!(out, "## {}", ue.full_name(o));
            if let Some(class) = ue.class_of(o) {
                values(ue, out, class, o.0, 1, depth);
            }
        }
    }
}

/// Uncrashed's own types (not the engine's).
fn uncrashed_path(path: &str) -> bool {
    path.starts_with("/Game/") || path.starts_with("/Script/Uncrashed.")
}

/// Every property and function of Uncrashed's types named after a setting looked for, then the
/// live objects that hold settings (save games, settings, game instance, sound, battery), with
/// their values.
pub fn search(ue: &Ue, out: &mut String) {
    let l = ue.layout();
    let mut fields = Vec::new();
    let mut funcs = Vec::new();
    let mut live = Vec::new();
    let mut sound = Vec::new();
    for o in ue.objects() {
        let Some(class) = ue.class_of(o) else {
            continue;
        };
        let Some(cname) = ue.name_of(class) else {
            continue;
        };
        match cname.as_str() {
            "Class"
            | "BlueprintGeneratedClass"
            | "WidgetBlueprintGeneratedClass"
            | "ScriptStruct"
            | "UserDefinedStruct" => {
                let path = ue.path_name(o);
                if !uncrashed_path(&path) {
                    continue;
                }
                // own properties only (the parents are listed on their own)
                let mut f = mem::ptr(o.0 + l.struct_child_props);
                let mut n = 0;
                while let Some(p) = f {
                    let name = prop_name(ue, p);
                    if searched(&name) {
                        fields.push(format!(
                            "{path} :: {:#06x} {name} : {}",
                            prop_offset(ue, p),
                            type_desc(ue, p)
                        ));
                    }
                    n += 1;
                    if n > 4096 {
                        break;
                    }
                    f = mem::ptr(p + l.ffield_next);
                }
            }
            "Function" | "DelegateFunction" => {
                let path = ue.path_name(o);
                let name = ue.name_of(o).unwrap_or_default();
                if uncrashed_path(&path) && searched(&name) && !name.starts_with("ExecuteUbergraph")
                {
                    funcs.push(format!("{path}\n      {}", signature(ue, o)));
                }
            }
            "SoundClass" | "SoundMix" | "SoundSubmix" => sound.push(o),
            _ => {
                let path = ue.path_name(o);
                if path.contains("Default__") {
                    continue;
                }
                let c = cname.to_ascii_lowercase();
                if c.contains("savegame")
                    || c.contains("setting")
                    || c.contains("gameinstance")
                    || c.contains("dronesound")
                    || c.contains("battery")
                    || c.contains("audio") && !c.starts_with("audiocomponent")
                {
                    live.push(o);
                }
            }
        }
    }
    let _ = writeln!(out, "# properties ({})", fields.len());
    for f in &fields {
        let _ = writeln!(out, "  {f}");
    }
    let _ = writeln!(out, "\n# functions ({})", funcs.len());
    for f in &funcs {
        let _ = writeln!(out, "  {f}");
    }
    let _ = writeln!(out, "\n# live settings objects ({})", live.len());
    for &o in live.iter().take(200) {
        let _ = writeln!(out, "## {}", ue.full_name(o));
        if let Some(class) = ue.class_of(o) {
            values(ue, out, class, o.0, 1, 2);
        }
    }
    let _ = writeln!(out, "\n# sound classes and mixes ({})", sound.len());
    for &o in sound.iter().take(300) {
        let _ = writeln!(out, "## {}", ue.full_name(o));
        if let Some(class) = ue.class_of(o) {
            values(ue, out, class, o.0, 1, 1);
        }
    }
}

fn functions(ue: &Ue, out: &mut String, class: UObjectPtr) {
    let l = ue.layout();
    let mut child = mem::ptr(class.0 + l.struct_children);
    let mut n = 0;
    while let Some(f) = child {
        let fo = UObjectPtr(f);
        let _ = writeln!(out, "  fn {}", signature(ue, fo));
        n += 1;
        if n > 1024 {
            break;
        }
        child = mem::ptr(f + l.field_next);
    }
}

/// Values of the properties of `owner` stored at `at`.
fn values(ue: &Ue, out: &mut String, owner: UObjectPtr, at: usize, indent: usize, depth: usize) {
    for p in props(ue, owner) {
        let v = value(ue, p, at + prop_offset(ue, p), depth);
        let _ = writeln!(out, "{}{} = {v}", "  ".repeat(indent), prop_name(ue, p));
    }
}

fn value(ue: &Ue, p: usize, addr: usize, depth: usize) -> String {
    let t = prop_type(ue, p);
    let s = match t.as_str() {
        "FloatProperty" => mem::read::<f32>(addr).map(|v| format!("{v}")),
        "DoubleProperty" => mem::read::<f64>(addr).map(|v| format!("{v}")),
        "IntProperty" => mem::read::<i32>(addr).map(|v| format!("{v}")),
        "Int64Property" => mem::read::<i64>(addr).map(|v| format!("{v}")),
        "UInt32Property" => mem::read::<u32>(addr).map(|v| format!("{v}")),
        "ByteProperty" | "EnumProperty" => mem::read::<u8>(addr).map(|v| format!("{v}")),
        "BoolProperty" => {
            let offset = mem::read::<u8>(p + PROP_SIZE + 1).unwrap_or(0) as usize;
            let mask = mem::read::<u8>(p + PROP_SIZE + 3).unwrap_or(0xff);
            mem::read::<u8>(addr + offset).map(|b| format!("{}", b & mask != 0))
        }
        "NameProperty" => ue.fname_at(addr),
        "StrProperty" => mem::read_fstring(addr).map(|s| format!("{s:?}")),
        "TextProperty" => mem::read_ftext(addr).map(|s| format!("text {s:?}")),
        "ObjectProperty" | "ClassProperty" => Some(match mem::ptr(addr) {
            Some(o) => ue.full_name(UObjectPtr(o)),
            None => "null".into(),
        }),
        "SoftObjectProperty" | "SoftClassProperty" => {
            ue.fname_at(addr + 0x10).map(|n| format!("soft {n}"))
        }
        "StructProperty" if depth > 0 => {
            let Some(s) = mem::ptr(p + PROP_SIZE).map(UObjectPtr) else {
                return "?".into();
            };
            let mut inner = String::new();
            for q in props(ue, s).into_iter().take(40) {
                let _ = write!(
                    inner,
                    "{}={}, ",
                    prop_name(ue, q),
                    value(ue, q, addr + prop_offset(ue, q), depth - 1)
                );
            }
            Some(format!("{{ {inner}}}"))
        }
        "ArrayProperty" => {
            let num = mem::read::<i32>(addr + 8).unwrap_or(0);
            let data = mem::ptr(addr).unwrap_or(0);
            match mem::ptr(p + PROP_SIZE) {
                Some(inner) if num > 0 && depth > 0 => {
                    let size = mem::read::<i32>(inner + ue.layout().prop_element_size)
                        .unwrap_or(0)
                        .max(0) as usize;
                    let items: Vec<String> = (0..(num as usize).min(24))
                        .map(|i| value(ue, inner, data + i * size, depth - 1))
                        .collect();
                    Some(format!("[{num}] [{}]", items.join("; ")))
                }
                _ => Some(format!("[{num}]")),
            }
        }
        "MapProperty" | "SetProperty" => {
            mem::read::<i32>(addr + 8).map(|n| format!("{{{n} entries}}"))
        }
        _ => None,
    };
    s.unwrap_or_else(|| format!("<{t}>"))
}

/// `FPostProcessSettings::WeightedBlendables` (`TArray<FWeightedBlendable>`: weight, object).
const PP_BLENDABLES: usize = 0x550;

fn live_of(ue: &Ue, class: &str) -> Option<UObjectPtr> {
    let c = ue.find_class(class)?;
    ue.all_of(c)
        .into_iter()
        .find(|&o| !ue.path_name(o).contains("Default__"))
}

/// The FPV camera's post-process materials, with all their values.
fn lens(ue: &Ue, out: &mut String) {
    let _ = writeln!(out, "# lens");
    let Some(pawn) = live_of(ue, "BP_FPVDrone_Pawn_C") else {
        let _ = writeln!(out, "no drone");
        return;
    };
    let Some(pk) = ue.class_of(pawn) else { return };
    let Some(cam) = ue
        .property_offset(pk, "CameraFPV")
        .and_then(|o| mem::ptr(pawn.0 + o))
        .map(UObjectPtr)
    else {
        let _ = writeln!(out, "no CameraFPV");
        return;
    };
    let Some(ck) = ue.class_of(cam) else { return };
    let Some(pp) = ue.property_offset(ck, "PostProcessSettings") else {
        return;
    };
    let arr = cam.0 + pp + PP_BLENDABLES;
    let data = mem::ptr(arr).unwrap_or(0);
    let num = mem::read::<i32>(arr + 8).unwrap_or(0).clamp(0, 32) as usize;
    let _ = writeln!(out, "CameraFPV blendables: {num}");
    let mut seen = Vec::new();
    for i in 0..num {
        let w = mem::read::<f32>(data + 16 * i).unwrap_or(-1.0);
        let Some(o) = mem::ptr(data + 16 * i + 8).map(UObjectPtr) else {
            continue;
        };
        let _ = writeln!(out, "- weight {w}: {}", ue.full_name(o));
        seen.push(o);
    }
    if let Some(mpc) = ue.find_path("/Game/PPM_mat/LensWarp/MC_LensWarpFov.MC_LensWarpFov") {
        let _ = writeln!(out, "\n## {}", ue.full_name(mpc));
        if let Some(k) = ue.class_of(mpc) {
            values(ue, out, k, mpc.0, 1, 3);
        }
    }
    if let Some(k) = ue.find_class("MaterialParameterCollectionInstance") {
        for i in ue.all_of(k) {
            if ue.path_name(i).contains("Default__") {
                continue;
            }
            let _ = writeln!(out, "\n## {}", ue.full_name(i));
            values(ue, out, k, i.0, 1, 2);
            // the values map (TMap<FName, float>, not a UPROPERTY) at +0x40: data, count;
            // elements of 24 bytes (name, value, hash links)
            let data = mem::ptr(i.0 + 0x40).unwrap_or(0);
            let num = mem::read::<i32>(i.0 + 0x48).unwrap_or(0).clamp(0, 32) as usize;
            for e in (0..num).map(|n| data + 24 * n) {
                let _ = writeln!(
                    out,
                    "  value {:?} = {:?}",
                    ue.fname_at(e),
                    mem::read::<f32>(e + 8)
                );
            }
            for off in (0x28..0x80).step_by(8) {
                let v = mem::read::<u64>(i.0 + off).unwrap_or(0);
                let _ = writeln!(out, "  +{off:#04x} {v:#018x}");
            }
        }
    }
    // the materials, then their parents
    while let Some(o) = seen.pop() {
        let Some(k) = ue.class_of(o) else { continue };
        let _ = writeln!(out, "\n## {}", ue.full_name(o));
        values(ue, out, k, o.0, 1, 3);
        if let Some(parent) = ue
            .property_offset(k, "Parent")
            .and_then(|off| mem::ptr(o.0 + off))
            .map(UObjectPtr)
        {
            seen.push(parent);
        }
    }
}

/// The live OSD: settings, each element (ID, visibility, slot), and its widget tree with the
/// texts, fonts and images it shows; then the fonts loaded.
fn osd(ue: &Ue, out: &mut String) {
    let _ = writeln!(out, "# osd");
    let Some(main) = ue.find_class("W_MainOSD_C").and_then(|c| {
        ue.all_of(c)
            .into_iter()
            .find(|&o| ue.path_name(o).contains("Transient"))
    }) else {
        let _ = writeln!(out, "no live W_MainOSD");
        return;
    };
    let Some(mk) = ue.class_of(main) else { return };
    let _ = writeln!(out, "## {}", ue.full_name(main));
    for name in [
        "Style",
        "Outline",
        "LastCanvasSize",
        "BlinkPeriod",
        "ArmedTime",
        "InReplay",
        "Visibility",
    ] {
        if let Some(p) = ue.property(mk, name) {
            let _ = writeln!(
                out,
                "  {name} = {}",
                value(ue, p, main.0 + prop_offset(ue, p), 2)
            );
        }
    }
    let Some(list) = ue.property_offset(mk, "WidgetList") else {
        return;
    };
    let data = mem::ptr(main.0 + list).unwrap_or(0);
    let num = mem::read::<i32>(main.0 + list + 8)
        .unwrap_or(0)
        .clamp(0, 64) as usize;
    let _ = writeln!(out, "  WidgetList: {num}");
    for i in 0..num {
        let Some(w) = mem::ptr(data + 8 * i).map(UObjectPtr) else {
            continue;
        };
        let Some(wk) = ue.class_of(w) else { continue };
        let _ = writeln!(
            out,
            "\n### {} ({})",
            ue.name_of(w).unwrap_or_default(),
            ue.name_of(wk).unwrap_or_default()
        );
        for name in [
            "ID",
            "Size",
            "Color",
            "Blink",
            "LoadedOSDVisibility",
            "DefaultOSDVisibility",
            "VisibleInUncrashed",
            "Visibility",
            "RenderOpacity",
            "RenderTransform",
        ] {
            if let Some(p) = ue.property(wk, name) {
                let _ = writeln!(
                    out,
                    "  {name} = {}",
                    value(ue, p, w.0 + prop_offset(ue, p), 3)
                );
            }
        }
        if let Some(slot) = ue
            .property_offset(wk, "Slot")
            .and_then(|o| mem::ptr(w.0 + o))
            .map(UObjectPtr)
            && let Some(sk) = ue.class_of(slot)
        {
            let _ = writeln!(out, "  slot {}:", ue.name_of(sk).unwrap_or_default());
            values(ue, out, sk, slot.0, 2, 3);
        }
        if let Some(tree) = ue
            .property_offset(wk, "WidgetTree")
            .and_then(|o| mem::ptr(w.0 + o))
            .map(UObjectPtr)
            && let Some(tk) = ue.class_of(tree)
            && let Some(root) = ue
                .property_offset(tk, "RootWidget")
                .and_then(|o| mem::ptr(tree.0 + o))
        {
            widget(ue, out, UObjectPtr(root), 1);
        }
    }
    let _ = writeln!(out, "\n# fonts");
    for class in ["Font", "FontFace"] {
        if let Some(k) = ue.find_class(class) {
            for f in ue.all_of(k) {
                if ue.path_name(f).contains("Default__") {
                    continue;
                }
                let _ = writeln!(out, "- {}", ue.full_name(f));
            }
        }
    }
}

/// A widget and its children (panel slots), with what a text block or an image shows.
fn widget(ue: &Ue, out: &mut String, w: UObjectPtr, indent: usize) {
    if indent > 8 {
        return;
    }
    let Some(k) = ue.class_of(w) else { return };
    let class = ue.name_of(k).unwrap_or_default();
    let pad = "  ".repeat(indent + 1);
    let field = |name: &str, depth: usize| {
        ue.property(k, name)
            .map(|p| value(ue, p, w.0 + prop_offset(ue, p), depth))
    };
    let _ = writeln!(
        out,
        "{pad}- {} ({class}) visibility {} opacity {} transform {}",
        ue.name_of(w).unwrap_or_default(),
        field("Visibility", 1).unwrap_or_default(),
        field("RenderOpacity", 1).unwrap_or_default(),
        field("RenderTransform", 2).unwrap_or_default(),
    );
    for name in [
        "Text",
        "Font",
        "ColorAndOpacity",
        "Justification",
        "ShadowOffset",
        "ShadowColorAndOpacity",
        "Brush",
        "Percent",
        "FillColorAndOpacity",
        "BarFillType",
    ] {
        if let Some(v) = field(name, 3) {
            let _ = writeln!(out, "{pad}    {name} = {v}");
        }
    }
    if let Some(slot) = ue
        .property_offset(k, "Slot")
        .and_then(|o| mem::ptr(w.0 + o))
        .map(UObjectPtr)
        && let Some(sk) = ue.class_of(slot)
    {
        let sname = ue.name_of(sk).unwrap_or_default();
        if sname != "PanelSlot" {
            let _ = write!(out, "{pad}    slot {sname}:");
            for p in props(ue, sk) {
                let n = prop_name(ue, p);
                if n == "Parent" || n == "Content" {
                    continue;
                }
                let _ = write!(out, " {n}={}", value(ue, p, slot.0 + prop_offset(ue, p), 3));
            }
            let _ = writeln!(out);
        }
    }
    // a user widget inside: its own tree
    if let Some(tree) = ue
        .property_offset(k, "WidgetTree")
        .and_then(|o| mem::ptr(w.0 + o))
        .map(UObjectPtr)
        && let Some(tk) = ue.class_of(tree)
        && let Some(root) = ue
            .property_offset(tk, "RootWidget")
            .and_then(|o| mem::ptr(tree.0 + o))
    {
        widget(ue, out, UObjectPtr(root), indent + 1);
    }
    // a panel (borders and size boxes too): its slots' contents
    if let Some(off) = ue.property_offset(k, "Slots") {
        let data = mem::ptr(w.0 + off).unwrap_or(0);
        let num = mem::read::<i32>(w.0 + off + 8).unwrap_or(0).clamp(0, 64) as usize;
        for i in 0..num {
            let Some(slot) = mem::ptr(data + 8 * i).map(UObjectPtr) else {
                continue;
            };
            let content = ue
                .class_of(slot)
                .and_then(|sk| ue.property_offset(sk, "Content"))
                .and_then(|o| mem::ptr(slot.0 + o));
            if let Some(c) = content {
                widget(ue, out, UObjectPtr(c), indent + 1);
            }
        }
    }
}

/// The flight OSD as Slate laid it out: for each element shown, the text blocks and images it
/// draws, with their text (converted by the engine) and their rectangle in viewport pixels.
fn osd_live(ue: &Ue, out: &mut String) {
    let Some(main) = ue.find_class("W_MainOSD_C").and_then(|c| {
        ue.all_of(c).into_iter().find(|&o| {
            let p = ue.path_name(o);
            p.contains("Transient") && p.contains("UI_DroneFPV")
        })
    }) else {
        let _ = writeln!(out, "no flight W_MainOSD");
        return;
    };
    let Some(ctx) = live_of(ue, "BP_FPVDrone_Pawn_C") else {
        let _ = writeln!(out, "no drone");
        return;
    };
    let _ = writeln!(out, "## {}", ue.full_name(main));
    let layout = ue.find_class("WidgetLayoutLibrary");
    let layout_cdo = ue.find_path("/Script/UMG.Default__WidgetLayoutLibrary");
    if let (Some(k), Some(cdo)) = (layout, layout_cdo) {
        for name in ["GetViewportSize", "GetViewportScale"] {
            if let Some(mut c) = Call::new(ue, k, name) {
                c.set("WorldContextObject", ctx.0);
                // SAFETY: game thread; static function on its default object.
                unsafe { c.invoke(cdo) };
                let v = if name == "GetViewportSize" {
                    format!("{:?}", c.get::<[f32; 2]>("ReturnValue"))
                } else {
                    format!("{:?}", c.get::<f32>("ReturnValue"))
                };
                let _ = writeln!(out, "  {name} = {v}");
            } else {
                let _ = writeln!(out, "  {name}: missing");
            }
        }
    }
    let Some(mk) = ue.class_of(main) else { return };
    let Some(list) = ue.property_offset(mk, "WidgetList") else {
        return;
    };
    let data = mem::ptr(main.0 + list).unwrap_or(0);
    let num = mem::read::<i32>(main.0 + list + 8)
        .unwrap_or(0)
        .clamp(0, 64) as usize;
    for i in 0..num {
        let Some(w) = mem::ptr(data + 8 * i).map(UObjectPtr) else {
            continue;
        };
        let Some(wk) = ue.class_of(w) else { continue };
        let read = |name: &str| {
            ue.property(wk, name)
                .map(|p| value(ue, p, w.0 + prop_offset(ue, p), 2))
                .unwrap_or_default()
        };
        let vis = read("Visibility");
        let _ = writeln!(
            out,
            "\n### {} visibility {vis} loaded {} size {} blink {} color {}",
            read("ID"),
            read("LoadedOSDVisibility"),
            read("Size"),
            read("Blink"),
            read("Color")
        );
        if vis == "1" || vis == "2" {
            continue;
        }
        leaves(ue, out, ctx, w, 0);
    }
}

fn visible(ue: &Ue, k: UObjectPtr, w: UObjectPtr) -> bool {
    let v = ue
        .property_offset(k, "Visibility")
        .and_then(|o| mem::read::<u8>(w.0 + o))
        .unwrap_or(0);
    v != 1 && v != 2
}

/// The visible text blocks and images under `w`, with their rectangles.
fn leaves(ue: &Ue, out: &mut String, ctx: UObjectPtr, w: UObjectPtr, depth: usize) {
    if depth > 10 {
        return;
    }
    let Some(k) = ue.class_of(w) else { return };
    if !visible(ue, k, w) {
        return;
    }
    let class = ue.name_of(k).unwrap_or_default();
    if class == "W_OSDWidget_EditorGizmo_C" {
        return;
    }
    if class == "TextBlock" || class == "Image" {
        let rect = rect_of(ue, ctx, w, k);
        let field = |name: &str| {
            ue.property(k, name)
                .map(|p| value(ue, p, w.0 + prop_offset(ue, p), 3))
                .unwrap_or_default()
        };
        if class == "TextBlock" {
            let _ = writeln!(
                out,
                "  text {:?} {:?} rect {rect:?} font {} color {} justify {} transform {}",
                ue.name_of(w).unwrap_or_default(),
                text_of(ue, w, k),
                field("Font"),
                field("ColorAndOpacity"),
                field("Justification"),
                field("RenderTransform"),
            );
        } else {
            let _ = writeln!(
                out,
                "  image {:?} rect {rect:?} brush {} color {} transform {}",
                ue.name_of(w).unwrap_or_default(),
                field("Brush"),
                field("ColorAndOpacity"),
                field("RenderTransform"),
            );
        }
    }
    if let Some(tree) = ue
        .property_offset(k, "WidgetTree")
        .and_then(|o| mem::ptr(w.0 + o))
        .map(UObjectPtr)
        && let Some(tk) = ue.class_of(tree)
        && let Some(root) = ue
            .property_offset(tk, "RootWidget")
            .and_then(|o| mem::ptr(tree.0 + o))
    {
        leaves(ue, out, ctx, UObjectPtr(root), depth + 1);
    }
    if let Some(off) = ue.property_offset(k, "Slots") {
        let data = mem::ptr(w.0 + off).unwrap_or(0);
        let num = mem::read::<i32>(w.0 + off + 8).unwrap_or(0).clamp(0, 64) as usize;
        for i in 0..num {
            let content = mem::ptr(data + 8 * i).and_then(|slot| {
                ue.class_of(UObjectPtr(slot))
                    .and_then(|sk| ue.property_offset(sk, "Content"))
                    .and_then(|o| mem::ptr(slot + o))
            });
            if let Some(c) = content {
                leaves(ue, out, ctx, UObjectPtr(c), depth + 1);
            }
        }
    }
}

/// The widget's rectangle in viewport pixels (top-left, bottom-right), from Slate's geometry.
fn rect_of(ue: &Ue, ctx: UObjectPtr, w: UObjectPtr, k: UObjectPtr) -> Option<[f32; 4]> {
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
    Some([a[0], a[1], b[0], b[1]])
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

/// The minimised window shown again without activation, but off every screen.
fn offscreen() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindow,
    };
    if crate::boot::command_line_has("-ucbvisible")
        || crate::boot::command_line_has("-RenderOffScreen")
    {
        return;
    }
    let Some(h) = crate::boot::main_window() else {
        return;
    };
    // SAFETY: window of this process.
    unsafe {
        ShowWindow(h, SW_SHOWNOACTIVATE);
        SetWindowPos(
            h,
            std::ptr::null_mut(),
            -6000,
            -6000,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    crate::log!("explore: window shown off screen");
}

/// The TrueType data of the font faces loaded in memory: a shared `FFontFaceData` whose
/// `TArray<uint8>` starts with a font signature. Written next to the bridge (dev only).
fn fonts(ue: &Ue, dir: &std::path::Path, out: &mut String) {
    let _ = writeln!(out, "# font faces");
    let Some(k) = ue.find_class("FontFace") else {
        return;
    };
    for f in ue.all_of(k) {
        let path = ue.path_name(f);
        if path.contains("Default__") {
            continue;
        }
        let name = ue.name_of(f).unwrap_or_default();
        let policy = ue
            .property(k, "LoadingPolicy")
            .map(|p| value(ue, p, f.0 + prop_offset(ue, p), 1))
            .unwrap_or_default();
        let source = ue
            .property(k, "SourceFilename")
            .map(|p| value(ue, p, f.0 + prop_offset(ue, p), 1))
            .unwrap_or_default();
        let mut found = None;
        for off in (0x28..0x200).step_by(8) {
            let Some(q) = mem::ptr(f.0 + off) else {
                continue;
            };
            let (Some(data), Some(num)) = (mem::ptr(q), mem::read::<i32>(q + 8)) else {
                continue;
            };
            if !(1_000..=40_000_000).contains(&num) {
                continue;
            }
            let sig = mem::read::<u32>(data).unwrap_or(0);
            if [0x0000_0100, 0x4F54_544F, 0x6575_7274].contains(&sig) {
                found = Some((off, data, num as usize));
                break;
            }
        }
        let _ = writeln!(
            out,
            "- {path}: policy {policy} source {source} data {:?}",
            found.map(|(o, _, n)| (o, n))
        );
        if let Some((_, data, n)) = found
            && let Some(bytes) = mem::bytes(data, n)
        {
            let _ = std::fs::write(dir.join(format!("ucb-explore-font-{name}.ttf")), bytes);
        }
    }
}

fn kismet_system(ue: &Ue) -> Option<(UObjectPtr, UObjectPtr)> {
    Some((
        ue.find_class("KismetSystemLibrary")?,
        ue.find_path("/Script/Engine.Default__KismetSystemLibrary")?,
    ))
}

/// A console command, for this run only (console variables set so are not saved).
fn console(ue: &Ue, command: &str) {
    let (Some((k, cdo)), Some(ctx)) = (kismet_system(ue), live_of(ue, "BP_FPVDrone_Pawn_C")) else {
        return;
    };
    let _ = (k, cdo);
    if crate::console::run(ue, ctx, command) {
        crate::log!("explore: console {command}");
    }
}

/// The console variables that can cap the frame rate, in the log.
fn frame_limits(ue: &Ue, when: &str) {
    let Some((k, cdo)) = kismet_system(ue) else {
        return;
    };
    let mut line = format!("explore: frame limits ({when}):");
    for (name, float) in [
        ("r.VSync", false),
        ("t.MaxFPS", true),
        ("r.VSyncEditor", false),
    ] {
        let func = if float {
            "GetConsoleVariableFloatValue"
        } else {
            "GetConsoleVariableIntValue"
        };
        if let Some(mut c) = Call::new(ue, k, func) {
            let text = crate::ue::call::fstring(name);
            c.set("VariableName", crate::ue::call::TArrayRaw::of(&text));
            // SAFETY: static function on its default object; FString alive during the call.
            unsafe { c.invoke(cdo) };
            let v = if float {
                format!("{:?}", c.get::<f32>("ReturnValue"))
            } else {
                format!("{:?}", c.get::<i32>("ReturnValue"))
            };
            line.push_str(&format!(" {name}={v}"));
        }
    }
    if let Some(gus) = ue.find_class("GameUserSettings")
        && let Some(o) = ue
            .all_of(gus)
            .into_iter()
            .find(|&o| !ue.path_name(o).contains("Default__"))
        && let Some(gk) = ue.class_of(o)
    {
        for name in ["FrameRateLimit", "bUseVSync"] {
            if let Some(p) = ue.property(gk, name) {
                line.push_str(&format!(
                    " {name}={}",
                    value(ue, p, o.0 + prop_offset(ue, p), 1)
                ));
            }
        }
    }
    crate::log!("{line}");
}

/// The OSD's dynamic materials (their parameters say what they draw) and how a font object
/// leads to its font faces.
fn materials_and_fonts(ue: &Ue, out: &mut String) {
    let fields = |out: &mut String, o: UObjectPtr, names: &[&str], depth: usize| {
        let Some(k) = ue.class_of(o) else { return };
        for name in names {
            if let Some(p) = ue.property(k, name) {
                let v = value(ue, p, o.0 + prop_offset(ue, p), depth);
                let _ = writeln!(out, "  {name} = {v}");
            }
        }
    };
    if let Some(k) = ue.find_class("MaterialInstanceDynamic") {
        for m in ue.all_of(k) {
            let path = ue.path_name(m);
            if !(path.contains("Transient") && path.contains("W_MainOSD")) {
                continue;
            }
            let _ = writeln!(out, "## {path}");
            fields(
                out,
                m,
                &[
                    "Parent",
                    "ScalarParameterValues",
                    "VectorParameterValues",
                    "TextureParameterValues",
                ],
                4,
            );
        }
    }
    for font in [
        "/Engine/EngineFonts/Roboto.Roboto",
        "/Game/BASE_FPV_PAWN/UI/OSD/Font/betaflight_Font.betaflight_Font",
    ] {
        let _ = writeln!(out, "## {font}");
        if let Some(f) = ue.find_path(font) {
            fields(out, f, &["FontCacheType", "CompositeFont"], 7);
        } else {
            let _ = writeln!(out, "  not loaded");
        }
    }
    if let Some(k) = ue.find_class("Font") {
        let _ = writeln!(out, "## fonts loaded");
        for f in ue.all_of(k) {
            let _ = writeln!(out, "- {}", ue.path_name(f));
        }
    }
}

/// Uncrashed's inputs: the classes of the virtual axes and buttons and of the inputs component,
/// then the live objects with their values.
fn inputs(ue: &Ue, out: &mut String) {
    for class in [
        "VirtualAxis",
        "VirtualButton",
        "AC_InputsComponent_C",
        "SimpleControllerBPLibrary",
        "SaveRC_actual_C",
    ] {
        let Some(k) = ue.find_class(class) else {
            let _ = writeln!(out, "## {class}: not found");
            continue;
        };
        let _ = writeln!(out, "## Class {}", ue.path_name(k));
        layout(ue, out, k);
        functions(ue, out, k);
        let mut c = ue.super_of(k);
        while let Some(s) = c {
            let name = ue.name_of(s).unwrap_or_default();
            if name == "Object" || name == "ActorComponent" {
                break;
            }
            let _ = writeln!(out, "  (super {name})");
            layout(ue, out, s);
            functions(ue, out, s);
            c = ue.super_of(s);
        }
    }
    for class in ["AC_InputsComponent_C", "VirtualAxis", "VirtualButton"] {
        let Some(k) = ue.find_class(class) else {
            continue;
        };
        for o in ue.all_of(k) {
            let path = ue.path_name(o);
            if path.contains("Default__") {
                continue;
            }
            let _ = writeln!(out, "\n### {path}");
            if let Some(ok) = ue.class_of(o) {
                values(ue, out, ok, o.0, 1, 2);
            }
        }
    }
}

/// What each virtual axis and button of the live inputs component is bound to, and the
/// controller's calibration.
fn bindings(ue: &Ue, out: &mut String) {
    let _ = writeln!(out, "\n## bindings");
    let Some(k) = ue.find_class("AC_InputsComponent_C") else {
        return;
    };
    let Some(c) = ue
        .all_of(k)
        .into_iter()
        .find(|&o| ue.path_name(o).contains("PersistentLevel"))
    else {
        let _ = writeln!(out, "no live inputs component");
        return;
    };
    let get = |o: UObjectPtr, class: UObjectPtr, f: &str| -> String {
        let Some(mut call) = Call::new(ue, class, f) else {
            return format!("{f}: missing");
        };
        // SAFETY: game thread; live object.
        unsafe { call.invoke(o) };
        let v = match f {
            "GetValue" | "GetValueAsAxis" => format!("{:?}", call.get::<f32>("ReturnValue")),
            "GetInverted" | "IsDown" | "IsBoundToAxis" | "IsBoundToButton" => {
                format!("{:?}", call.get::<u8>("ReturnValue").map(|b| b != 0))
            }
            "GetRange" => format!(
                "{:?}..{:?}",
                call.get::<f32>("OutMin"),
                call.get::<f32>("OutMax")
            ),
            _ => format!("{:?}", call.get::<i32>("ReturnValue")),
        };
        format!("{f}={v}")
    };
    let axis = ue.find_class("VirtualAxis");
    let button = ue.find_class("VirtualButton");
    for name in ["Throttle", "Roll", "Yaw", "Pitch"] {
        if let (Some(ak), Some(o)) = (
            axis,
            ue.property_offset(k, name)
                .and_then(|off| mem::ptr(c.0 + off))
                .map(UObjectPtr),
        ) {
            let parts: Vec<String> = ["GetAxisID", "GetInverted", "GetValue"]
                .iter()
                .map(|f| get(o, ak, f))
                .collect();
            let _ = writeln!(out, "  axis {name}: {}", parts.join(" "));
        }
    }
    for name in [
        "Arm",
        "Reset",
        "TurtleMode",
        "Arm_Charge",
        "Angle",
        "Horizon",
    ] {
        if let (Some(bk), Some(o)) = (
            button,
            ue.property_offset(k, name)
                .and_then(|off| mem::ptr(c.0 + off))
                .map(UObjectPtr),
        ) {
            let parts: Vec<String> = [
                "GetButtonID",
                "GetAxisID",
                "IsBoundToButton",
                "IsBoundToAxis",
                "GetRange",
                "GetInverted",
                "IsDown",
            ]
            .iter()
            .map(|f| get(o, bk, f))
            .collect();
            let _ = writeln!(out, "  button {name}: {}", parts.join(" "));
        }
    }
    if let Some(kc) = ue.class_of(c) {
        for name in [
            "JoystickConnectionIndex",
            "AxisID To VAxis",
            "ButtonID To VButton",
            "AxisID To VButton",
            "Initialized",
        ] {
            if let Some(p) = ue.property(kc, name) {
                let _ = writeln!(
                    out,
                    "  {name} = {}",
                    value(ue, p, c.0 + prop_offset(ue, p), 1)
                );
            }
        }
    }
    if let Some(mk) = ue.find_class("BP_MyController_C")
        && let Some(m) = ue
            .all_of(mk)
            .into_iter()
            .find(|&o| ue.path_name(o).contains("PersistentLevel"))
    {
        let _ = writeln!(out, "## {}", ue.path_name(m));
        for p in props(ue, mk) {
            let n = prop_name(ue, p);
            let l = n.to_ascii_lowercase();
            if [
                "calib",
                "mode",
                "invert",
                "center",
                "device",
                "joystick",
                "controller",
                "rc",
            ]
            .iter()
            .any(|w| l.contains(w))
            {
                let _ = writeln!(out, "  {n} = {}", value(ue, p, m.0 + prop_offset(ue, p), 2));
            }
        }
    }
}

/// `GameplayStatics::SetEnableWorldRendering(drone, enable)`; false if it could not be called.
fn world_rendering(ue: &Ue, enable: bool) -> bool {
    live_of(ue, "BP_FPVDrone_Pawn_C")
        .is_some_and(|ctx| crate::console::world_rendering(ue, ctx, enable))
}

/// The value of `owner`'s property `name`, as text (truncated).
fn field_text(ue: &Ue, owner: UObjectPtr, name: &str) -> String {
    let Some(k) = ue.class_of(owner) else {
        return "?".into();
    };
    let (Some(p), Some(off)) = (ue.property(k, name), ue.property_offset(k, name)) else {
        return format!("{name}: no such property");
    };
    let mut v = value(ue, p, owner.0 + off, 1);
    v.truncate(600);
    format!("{name} = {v}")
}

/// The player's first user build: (folder name, JSON).
fn first_user_build() -> Option<(String, String)> {
    let root = PathBuf::from(std::env::var_os("APPDATA")?).join("Uncrashed");
    for account in std::fs::read_dir(root).ok()?.flatten() {
        let user = account.path().join("Drone").join("User");
        let Ok(dirs) = std::fs::read_dir(&user) else {
            continue;
        };
        for d in dirs.flatten() {
            let name = d.file_name().to_string_lossy().into_owned();
            let file = d.path().join(format!("{name}.drone"));
            if let Ok(json) = std::fs::read_to_string(&file) {
                return Some((name, json));
            }
        }
    }
    None
}

/// The drone the player's controller flies, and that controller.
fn flown(ue: &Ue) -> Option<(UObjectPtr, UObjectPtr)> {
    let k = ue.find_class("BP_MyController_C")?;
    ue.all_of(k)
        .into_iter()
        .filter(|&c| !ue.path_name(c).contains("Default__"))
        .find_map(|c| {
            let off = ue.property_offset(k, "Pawn")?;
            mem::ptr(c.0 + off).map(|p| (UObjectPtr(p), c))
        })
}

fn flown_summary(ue: &Ue, log: &mut String) {
    let Some((pawn, c)) = flown(ue) else {
        let _ = writeln!(log, "no flown drone");
        return;
    };
    let _ = writeln!(log, "flown {}", ue.path_name(pawn));
    let _ = writeln!(log, "  pawn {}", field_text(ue, pawn, "DroneSettings"));
    let _ = writeln!(log, "  pawn {}", field_text(ue, pawn, "AngleCamFPV"));
    let _ = writeln!(log, "  controller {}", field_text(ue, c, "BSC_Array Var"));
    let _ = writeln!(log, "  controller {}", field_text(ue, c, "SimulateBattery"));
    let _ = writeln!(
        log,
        "  controller {}",
        field_text(ue, c, "PropellerSensitivity")
    );
}

/// Sets the volume of Uncrashed's "effects" sound class (the drone), in memory.
fn effects_volume(ue: &Ue, world: UObjectPtr, volume: f32, log: &mut String) {
    let statics = ue.find_path("/Script/Engine.Default__GameplayStatics");
    let mix = ue.find_path("/Game/AntizeMenu/Sounds/ClassesAndMixes/SM_Effects.SM_Effects");
    let class = ue.find_path("/Game/AntizeMenu/Sounds/ClassesAndMixes/SC_Effects.SC_Effects");
    let (Some(s), Some(mix), Some(class)) = (statics, mix, class) else {
        let _ = writeln!(log, "sound objects missing");
        return;
    };
    let Some(k) = ue.class_of(s) else { return };
    if let Some(mut c) = Call::new(ue, k, "SetSoundMixClassOverride") {
        c.set("WorldContextObject", world);
        c.set("InSoundMixModifier", mix);
        c.set("InSoundClass", class);
        c.set("Volume", volume);
        c.set("Pitch", 1.0f32);
        c.set("FadeInTime", 0.2f32);
        c.set("bApplyToChildren", true);
        // SAFETY: game thread; engine objects.
        let ok = unsafe { c.invoke(s) };
        let _ = writeln!(
            log,
            "SetSoundMixClassOverride(effects, {volume}) called={ok}"
        );
    }
    if let Some(mut c) = Call::new(ue, k, "PushSoundMixModifier") {
        c.set("WorldContextObject", world);
        c.set("InSoundMixModifier", mix);
        // SAFETY: game thread; engine objects.
        let ok = unsafe { c.invoke(s) };
        let _ = writeln!(log, "PushSoundMixModifier(effects) called={ok}");
    }
}

/// Loads the player's user build through Uncrashed's own preset computation: the build's parts
/// and advanced settings stand in a preset row for the time of the call (in memory), then the
/// row gets its own back.
fn load_user_build(ue: &Ue, log: &mut String) {
    let Some((pawn, c)) = flown(ue) else { return };
    let Some((folder, json)) = first_user_build() else {
        let _ = writeln!(log, "no user build");
        return;
    };
    let Some(lib) = ue.find_path("/Script/Uncrashed.Default__DroneBuildLibrary") else {
        return;
    };
    let Some(mut from) = ue
        .class_of(lib)
        .and_then(|k| Call::new(ue, k, "DroneBuildFromJson"))
    else {
        return;
    };
    let text = fstring(&json);
    from.set("Json", TArrayRaw::of(&text));
    // SAFETY: game thread; `text` lives until the end of the call.
    let ok = unsafe { from.invoke(lib) };
    let Some(build) = from.get_bytes("OutBuild") else {
        return;
    };
    let _ = writeln!(
        log,
        "{folder}: DroneBuildFromJson called={ok} -> {:?}",
        from.get::<bool>("ReturnValue")
    );
    let Some(k) = ue.class_of(c) else { return };
    let names = |at: usize| -> Vec<String> {
        let data = mem::ptr(at).unwrap_or(0);
        let num = mem::read::<i32>(at + 8).unwrap_or(0).clamp(0, 16) as usize;
        (0..num).filter_map(|i| ue.fname_at(data + 8 * i)).collect()
    };
    let rows = crate::presets::official(ue);
    let Some(row) = rows.iter().find(|r| r.preset.row == "5race") else {
        return;
    };
    let Some(table) = ue.find_path(crate::presets::TABLE) else {
        return;
    };
    let data = mem::ptr(table.0 + 0x30).unwrap_or(0);
    let num = mem::read::<i32>(table.0 + 0x38).unwrap_or(0).clamp(0, 256) as usize;
    let Some(row_data) = (0..num)
        .map(|i| data + 24 * i)
        .find(|&e| mem::read::<u64>(e) == Some(row.fname))
        .and_then(|e| mem::ptr(e + 8))
    else {
        return;
    };
    let at_arrays = row_data + 0x8 + 0x18;
    let at = row_data + 0x8;
    let _ = writeln!(log, "  row 5race BSC before: {:?}", names(at_arrays));
    if build.len() != BUILD_SIZE {
        let _ = writeln!(log, "  DroneBuild of {} bytes", build.len());
        return;
    }
    let mut saved = vec![0u8; BUILD_SIZE];
    // SAFETY: the row's build, BUILD_SIZE bytes of the live table; replaced by the parsed one
    // (whose arrays stay allocated: `build` is forgotten), put back at the next step.
    unsafe {
        std::ptr::copy_nonoverlapping(at as *const u8, saved.as_mut_ptr(), BUILD_SIZE);
        std::ptr::copy_nonoverlapping(build.as_ptr(), at as *mut u8, BUILD_SIZE);
    }
    let _ = writeln!(log, "  row 5race BSC swapped: {:?}", names(at_arrays));
    // what Uncrashed's own lookup sees
    if let Some(bpl) = ue.find_path("/Game/BP/Library/BPL_Functions.Default__BPL_Functions_C")
        && let Some(bk) = ue.class_of(bpl)
        && let Some(mut get) = Call::new(ue, bk, "Get DT DroneBuild Presets")
    {
        get.set("RowName", row.fname);
        get.set("__WorldContext", pawn);
        // SAFETY: game thread.
        let ok = unsafe { get.invoke(bpl) };
        let found = get.get::<bool>("found");
        let bsc = get.get_bytes("DroneBuild Row").map(|b| {
            let h = b.as_ptr() as usize + 0x8 + 0x18;
            names(h)
        });
        let _ = writeln!(
            log,
            "  Get DT DroneBuild Presets called={ok} found={found:?} BSC={bsc:?}"
        );
    } else {
        let _ = writeln!(log, "  BPL_Functions not found");
    }
    let Some(mut load) = Call::new(ue, k, "Load Ranked Race Presets") else {
        return;
    };
    load.set("RowName", row.fname);
    let _ = writeln!(
        log,
        "  before: {}",
        field_text(ue, c, "CurrentLoadedRankedRace")
    );
    let _ = writeln!(log, "  controller {}", field_text(ue, c, "SettingsLoaded"));
    // forget the preset loaded last: Uncrashed reuses its result for the same row
    if let Some(o) = ue.property_offset(k, "CurrentLoadedRankedRace") {
        // SAFETY: the live controller's FName, in memory only (NAME_None).
        unsafe { ((c.0 + o) as *mut u64).write_unaligned(0) };
    }
    // SAFETY: game thread.
    let ok = unsafe { load.invoke(c) };
    let _ = writeln!(
        log,
        "Load Ranked Race Presets(5race swapped with {folder}) called={ok}"
    );
    let _ = writeln!(log, "  right after: {}", field_text(ue, c, "RankedRaceBSC"));
    // the row gets its own arrays back at the next step (the computation may finish later)
    SWAPPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace((at, saved));
}

/// The preset row swapped at step 1: (address of its arrays, their own headers).
static SWAPPED: std::sync::Mutex<Option<(usize, Vec<u8>)>> = std::sync::Mutex::new(None);
/// `sizeof(FDroneBuild)` in 26145167.
const BUILD_SIZE: usize = 0x228;

/// Step 2: what Uncrashed computed meanwhile, the row put back, the result applied.
fn finish_user_build(ue: &Ue, log: &mut String) {
    let Some((_, c)) = flown(ue) else { return };
    let Some(k) = ue.class_of(c) else { return };
    if let Some((at, saved)) = SWAPPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        // SAFETY: the row gets its own build back.
        unsafe { std::ptr::copy_nonoverlapping(saved.as_ptr(), at as *mut u8, BUILD_SIZE) };
        let _ = writeln!(log, "  row 5race restored");
    }
    let _ = writeln!(
        log,
        "  2 s later: {}",
        field_text(ue, c, "CurrentLoadedRankedRace")
    );
    let _ = writeln!(log, "  {}", field_text(ue, c, "RankedRaceBSC"));
    let _ = writeln!(log, "  {}", field_text(ue, c, "RankedRaceSettings"));
    // computed against what Uncrashed built itself for the same build (the flown drone)
    let full = |owner: UObjectPtr, name: &str| -> String {
        let Some(kk) = ue.class_of(owner) else {
            return String::new();
        };
        match (ue.property(kk, name), ue.property_offset(kk, name)) {
            (Some(p), Some(o)) => value(ue, p, owner.0 + o, 3),
            _ => String::new(),
        }
    };
    if let Some((pawn, _)) = flown(ue) {
        let a = full(c, "RankedRaceSettings");
        let b = full(pawn, "DroneSettings");
        let split = |s: &str| -> Vec<String> { s.split(", ").map(str::to_owned).collect() };
        let (a, b) = (split(&a), split(&b));
        let diffs: Vec<String> = a
            .iter()
            .zip(&b)
            .filter(|(x, y)| x != y)
            .map(|(x, y)| format!("computed {x} | Uncrashed's {y}"))
            .collect();
        let _ = writeln!(
            log,
            "  {} vs {} fields, {} differ",
            a.len(),
            b.len(),
            diffs.len()
        );
        for d in diffs.iter().take(60) {
            let _ = writeln!(log, "    {d}");
        }
    }
    let _ = k;
}

/// One step of the `drones` experiment (everything in memory, nothing saved).
fn drones_step(ue: &Ue, step: u8, log: &mut String) {
    match step {
        0 => {
            let k = ue.find_class("BP_FPVDrone_Pawn_C");
            for p in k.map(|k| ue.all_of(k)).unwrap_or_default() {
                let _ = writeln!(log, "pawn instance {}", ue.path_name(p));
            }
            flown_summary(ue, log);
        }
        1 => {
            load_user_build(ue, log);
            flown_summary(ue, log);
        }
        2 => {
            finish_user_build(ue, log);
            flown_summary(ue, log);
        }
        3 => {
            if let Some((pawn, c)) = flown(ue) {
                if let Some(k) = ue.class_of(c)
                    && let Some(o) = ue.property_offset(k, "PropellerSensitivity")
                {
                    // SAFETY: the live controller's enum byte, in memory only.
                    unsafe { ((c.0 + o) as *mut u8).write(0) };
                    let _ = writeln!(log, "PropellerSensitivity set to None");
                }
                effects_volume(ue, pawn, 0.0, log);
            }
            flown_summary(ue, log);
        }
        4 => {
            if let Some((pawn, _)) = flown(ue) {
                effects_volume(ue, pawn, 1.0, log);
            }
            flown_summary(ue, log);
        }
        _ => flown_summary(ue, log),
    }
}

/// Uncrashed's own flight settings for the build it loaded itself (the reference), and the
/// player's current-build file as found at the start (size, modified time): it must not change.
static REFERENCE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn current_file_stamp() -> Option<(u64, std::time::SystemTime)> {
    let root = PathBuf::from(std::env::var_os("APPDATA")?).join("Uncrashed");
    for account in std::fs::read_dir(root).ok()?.flatten() {
        let f = account.path().join(r"Drone\Current\Current\Current.drone");
        if let Ok(m) = std::fs::metadata(&f) {
            return Some((m.len(), m.modified().ok()?));
        }
    }
    None
}

/// The `DroneSettings` text of `owner`'s property `name`.
fn settings_text(ue: &Ue, owner: UObjectPtr, name: &str) -> Option<String> {
    let k = ue.class_of(owner)?;
    Some(value(
        ue,
        ue.property(k, name)?,
        owner.0 + ue.property_offset(k, name)?,
        3,
    ))
}

/// Fields of `text` differing from the reference (display name aside).
fn diff_reference(text: &str, log: &mut String, what: &str) {
    let Some(r) = REFERENCE.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    let a: Vec<&str> = text.split(", ").collect();
    let b: Vec<&str> = r.split(", ").collect();
    let d: Vec<String> = a
        .iter()
        .zip(&b)
        .filter(|(x, y)| x != y && !x.contains("DisplayName"))
        .map(|(x, y)| format!("{x} | reference {y}"))
        .collect();
    let _ = writeln!(
        log,
        "  {what}: {} of {} fields differ from Uncrashed's own",
        d.len(),
        a.len()
    );
    for x in d.iter().take(8) {
        let _ = writeln!(log, "    {x}");
    }
}

/// The live drone menu (the options' `W_DroneSettings`, with its 3D drone).
fn drone_menu(ue: &Ue) -> Option<UObjectPtr> {
    let k = ue.find_class("W_DroneSettings_C")?;
    let o = ue.property_offset(k, "CustomDroneRef")?;
    ue.all_of(k)
        .into_iter()
        .filter(|w| !ue.path_name(*w).contains("Default__"))
        .find(|w| mem::ptr(w.0 + o).is_some())
}

fn parse_user_build(ue: &Ue, log: &mut String) -> Option<(String, Vec<u8>)> {
    let (folder, json) = first_user_build()?;
    let lib = ue.find_path("/Script/Uncrashed.Default__DroneBuildLibrary")?;
    let mut from = Call::new(ue, ue.class_of(lib)?, "DroneBuildFromJson")?;
    let text = fstring(&json);
    from.set("Json", TArrayRaw::of(&text));
    // SAFETY: game thread; `text` lives until the end of the call.
    let ok = unsafe { from.invoke(lib) };
    let _ = writeln!(
        log,
        "{folder}: DroneBuildFromJson called={ok} -> {:?}",
        from.get::<bool>("ReturnValue")
    );
    Some((folder, from.get_bytes("OutBuild")?))
}

/// A copy of the official drone `row`'s build (its arrays stay the table's).
fn preset_build(ue: &Ue, row: &str) -> Option<Vec<u8>> {
    let rows = crate::presets::official(ue);
    let r = rows.iter().find(|r| r.preset.row == row)?;
    let table = ue.find_path(crate::presets::TABLE)?;
    let data = mem::ptr(table.0 + 0x30)?;
    let num = mem::read::<i32>(table.0 + 0x38)?.clamp(0, 256) as usize;
    let row_data = (0..num)
        .map(|i| data + 24 * i)
        .find(|&e| mem::read::<u64>(e) == Some(r.fname))
        .and_then(|e| mem::ptr(e + 8))?;
    let mut b = vec![0u8; BUILD_SIZE];
    // SAFETY: the row's build, BUILD_SIZE bytes of the live table, read only.
    unsafe {
        std::ptr::copy_nonoverlapping((row_data + 0x8) as *const u8, b.as_mut_ptr(), BUILD_SIZE)
    };
    Some(b)
}

/// `LoadDrone1(build, SaveCurrent? = false, folder, force calc)` on the live drone menu.
fn menu_load(ue: &Ue, build: &[u8], folder: &str, log: &mut String) {
    let Some(m) = drone_menu(ue) else {
        let _ = writeln!(log, "no drone menu");
        return;
    };
    let Some(mut load) = ue.class_of(m).and_then(|k| Call::new(ue, k, "LoadDrone1")) else {
        return;
    };
    let folder_text = fstring(folder);
    load.set_bytes("DroneBuild", build);
    // never saved: the player's current build stays as it is
    load.set("SaveCurrent?", false);
    load.set("Folder", TArrayRaw::of(&folder_text));
    load.set("force calc areoDrag", true);
    // SAFETY: game thread; the live widget; `build` and `folder_text` outlive the call.
    let ok = unsafe { load.invoke(m) };
    let _ = writeln!(
        log,
        "LoadDrone1({folder}, SaveCurrent?=false, force calc) called={ok}"
    );
}

fn key_fields(ue: &Ue, pawn: UObjectPtr, log: &mut String) {
    let s = settings_text(ue, pawn, "DroneSettings").unwrap_or_default();
    let keep: Vec<&str> = s
        .split(", ")
        .filter(|f| {
            [
                "MotorsKV",
                "DroneMass",
                "BatteryCapacityMAH",
                "DisplayName",
                "PIDamount",
                "PropwashAmount",
            ]
            .iter()
            .any(|k| f.contains(k))
        })
        .collect();
    let _ = writeln!(log, "  pawn {}", keep.join(", "));
    diff_reference(&s, log, "pawn");
}

fn builds_step(ue: &Ue, step: u8, log: &mut String) {
    let Some((pawn, _)) = flown(ue) else {
        let _ = writeln!(log, "no flown drone");
        return;
    };
    match step {
        0 => {
            let r = settings_text(ue, pawn, "DroneSettings").unwrap_or_default();
            if let Ok(mut g) = REFERENCE.lock() {
                *g = Some(r);
            }
            let _ = writeln!(
                log,
                "reference kept; Current.drone {:?}",
                current_file_stamp()
            );
            match preset_build(ue, "air65") {
                Some(b) => menu_load(ue, &b, "air65", log),
                None => {
                    let _ = writeln!(log, "air65 build not found");
                }
            }
        }
        3 => {
            key_fields(ue, pawn, log);
            if let Some((folder, build)) = parse_user_build(ue, log) {
                menu_load(ue, &build, &folder, log);
                std::mem::forget(build);
            }
        }
        _ => {
            key_fields(ue, pawn, log);
            let _ = writeln!(log, "Current.drone {:?}", current_file_stamp());
        }
    }
}
