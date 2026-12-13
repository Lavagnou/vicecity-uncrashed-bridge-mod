// SPDX-License-Identifier: GPL-3.0-or-later
//! What the menu reads from the Uncrashed player's files (never written):
//! the current rates set (`SaveGames\CurrentRatesSlot.sav`, Unreal's save
//! format, "GVAS") and the list of their drones
//! (`SaveGames\Drone\User\<name>\Thumbnail.jpg`, and `Drone\Current`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The rates of one axis, under Uncrashed's names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AxisRates {
    pub rate: f32,
    pub rc_rate: f32,
    pub expo: f32,
}

/// A set of rates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub roll: AxisRates,
    pub pitch: AxisRates,
    pub yaw: AxisRates,
    /// Uncrashed's rates type (`ERatesType`: 0 Betaflight, 1 Actual, 2 Raceflight, 3 Kiss,
    /// 4 Quickrate).
    pub kind: i32,
    /// Preset chosen in Uncrashed, for reference.
    pub preset: String,
    /// Throttle curve (absent from Uncrashed's rates save: the mod's own).
    #[serde(default = "half")]
    pub throttle_mid: f32,
    #[serde(default)]
    pub throttle_expo: f32,
    #[serde(default = "half")]
    pub throttle_hover: f32,
}

fn half() -> f32 {
    0.5
}

impl Default for Rates {
    fn default() -> Self {
        Rates {
            roll: AxisRates::default(),
            pitch: AxisRates::default(),
            yaw: AxisRates::default(),
            kind: 0,
            preset: String::new(),
            throttle_mid: half(),
            throttle_expo: 0.0,
            throttle_hover: half(),
        }
    }
}

impl Rates {
    /// What the bridge applies to the drone; an unknown type becomes Betaflight.
    #[must_use]
    pub fn flight(&self) -> ucb_proto::FlightRates {
        let axis = |a: &AxisRates| [a.rc_rate, a.rate, a.expo];
        ucb_proto::FlightRates {
            kind: u8::try_from(self.kind)
                .ok()
                .filter(|k| *k < ucb_proto::RATES_TYPES)
                .unwrap_or(0),
            axes: [axis(&self.roll), axis(&self.pitch), axis(&self.yaw)],
            throttle_mid: self.throttle_mid,
            throttle_expo: self.throttle_expo,
            throttle_hover: self.throttle_hover,
        }
    }
}

/// Reader of the top-level properties of a GVAS save.
struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(s)
    }
    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn fstring(&mut self) -> Option<String> {
        let n = usize::try_from(self.i32()?).ok()?;
        let s = self.take(n)?;
        Some(String::from_utf8_lossy(s.strip_suffix(&[0]).unwrap_or(s)).into_owned())
    }
}

/// A property value read.
enum Value {
    F(f32),
    I(i32),
    S(String),
    Other,
}

/// A top-level property of a GVAS save.
#[derive(Clone, Debug, PartialEq)]
pub enum GvasValue {
    Str(String),
    Int(i32),
    Float(f32),
    Enum(String),
    /// Array of enum or string values.
    Enums(Vec<String>),
    Other,
}

/// The top-level properties of a GVAS save (after its header and save class name), in order;
/// `None` if the file cannot be read to its end marker.
#[must_use]
pub fn gvas_properties(b: &[u8]) -> Option<Vec<(String, GvasValue)>> {
    if !b.starts_with(b"GVAS") {
        return None;
    }
    // the save class name (`/Game/...` or `/Script/...`), then the properties
    let class = b
        .windows(6)
        .position(|w| w == b"/Game/" || w.starts_with(b"/Scrip"))?
        .checked_sub(4)?;
    let mut r = Reader { b, i: class };
    r.fstring()?;
    let mut out = Vec::new();
    loop {
        let name = r.fstring()?;
        if name == "None" {
            return Some(out);
        }
        let typ = r.fstring()?;
        let size = usize::try_from(r.i64()?).ok()?;
        let v = match typ.as_str() {
            "StrProperty" | "NameProperty" => {
                r.take(1)?;
                GvasValue::Str(r.fstring()?)
            }
            "IntProperty" => {
                r.take(1)?;
                GvasValue::Int(r.i32()?)
            }
            "FloatProperty" => {
                r.take(1)?;
                GvasValue::Float(f32::from_le_bytes(r.take(4)?.try_into().ok()?))
            }
            "BoolProperty" => {
                r.take(2)?;
                GvasValue::Other
            }
            "EnumProperty" | "ByteProperty" => {
                r.fstring()?;
                r.take(1)?;
                if typ == "EnumProperty" {
                    GvasValue::Enum(r.fstring()?)
                } else {
                    r.take(size)?;
                    GvasValue::Other
                }
            }
            "ArrayProperty" => {
                let inner = r.fstring()?;
                r.take(1)?;
                let start = r.i;
                let v = if matches!(
                    inner.as_str(),
                    "EnumProperty" | "StrProperty" | "NameProperty"
                ) {
                    let n = usize::try_from(r.i32()?).ok()?.min(4096);
                    let list = (0..n).map(|_| r.fstring()).collect::<Option<Vec<_>>>()?;
                    GvasValue::Enums(list)
                } else {
                    GvasValue::Other
                };
                r.i = start.checked_add(size)?;
                v
            }
            "StructProperty" => {
                r.fstring()?;
                r.take(17)?;
                r.take(size)?;
                GvasValue::Other
            }
            _ => {
                r.take(1)?;
                r.take(size)?;
                GvasValue::Other
            }
        };
        out.push((name, v));
    }
}

/// The current rates of a `CurrentRatesSlot.sav`; `None` if the file is not a save that reads
/// to its end. Values the save leaves out are Uncrashed's defaults.
#[must_use]
pub fn parse_current_rates(b: &[u8]) -> Option<Rates> {
    if !b.starts_with(b"GVAS") {
        return None;
    }
    // the properties start after the save class's name (before it: the header). Local patch:
    // not at "RollRate", which a save leaves out when it is the default.
    let class = b
        .windows(6)
        .position(|w| w == b"/Game/" || w.starts_with(b"/Scrip"))?
        .checked_sub(4)?;
    let mut r = Reader { b, i: class };
    r.fstring()?;
    let mut f = std::collections::BTreeMap::new();
    let (mut kind, mut preset) = (0, String::new());
    loop {
        let name = r.fstring()?;
        if name == "None" {
            break;
        }
        let typ = r.fstring()?;
        let size = usize::try_from(r.i64()?).ok()?;
        let v = match typ.as_str() {
            "FloatProperty" => {
                r.take(1)?;
                Value::F(f32::from_le_bytes(r.take(4)?.try_into().ok()?))
            }
            "IntProperty" => {
                r.take(1)?;
                Value::I(r.i32()?)
            }
            "StrProperty" => {
                r.take(1)?;
                Value::S(r.fstring()?)
            }
            _ => {
                // other types: skipped (flag, then data)
                r.take(1)?;
                r.take(size)?;
                Value::Other
            }
        };
        match (name.as_str(), v) {
            (_, Value::F(x)) => {
                f.insert(name, x);
            }
            ("RatesTypes", Value::I(x)) => kind = x,
            // "CurrentComboBox" is the name in the save of Uncrashed build 26145167
            ("CurrentComboBoxPreset" | "CurrentComboBox", Value::S(s)) => {
                preset = s.trim().to_owned();
            }
            _ => {}
        }
    }
    // Local patch: Unreal leaves out of a save every value that equals its class's default,
    // so a player on Betaflight rates near the defaults has a file with only some of the nine
    // values (seen: rates 1.00 / 0.75 / 0.15 with yaw 1.00 / 0.70 / 0.15 saved as RollRate,
    // RollRCExpo, PitchRate, PitchRCExpo and YawRCExpo, no type). A value that is not in the
    // file is the default: RC rate 1.0, rate 0.7, type 0 (both read off that save), expo 0.0
    // (Betaflight's own default; not seen left out).
    let axis = |p: &str| AxisRates {
        rate: f.get(&format!("{p}Rate")).copied().unwrap_or(DEFAULT_RATE),
        rc_rate: f
            .get(&format!("{p}RCrate"))
            .copied()
            .unwrap_or(DEFAULT_RC_RATE),
        expo: f
            .get(&format!("{p}RCExpo"))
            .copied()
            .unwrap_or(DEFAULT_EXPO),
    };
    Some(Rates {
        roll: axis("Roll"),
        pitch: axis("Pitch"),
        yaw: axis("Yaw"),
        kind,
        preset,
        ..Rates::default()
    })
}

/// What `SaveCurrentRates_C` holds for a value its save leaves out (see `parse_current_rates`).
const DEFAULT_RATE: f32 = 0.7;
/// See [`DEFAULT_RATE`].
const DEFAULT_RC_RATE: f32 = 1.0;
/// See [`DEFAULT_RATE`].
const DEFAULT_EXPO: f32 = 0.0;

/// The player's current rates, if any.
#[must_use]
pub fn current_rates(save_games: &Path) -> Option<Rates> {
    parse_current_rates(&std::fs::read(save_games.join("CurrentRatesSlot.sav")).ok()?)
}

/// The player's saves: `%APPDATA%\Uncrashed\<SteamID>` (see `config_guard::save_games`).
#[must_use]
pub fn save_games() -> Option<PathBuf> {
    ucb_launch::config_guard::save_games()
}

/// The builds of several `Drone` folders (the one in use first), each name once; only the
/// first folder's current build counts.
#[must_use]
pub fn list_all_drones(drone_dirs: &[PathBuf]) -> Vec<DroneEntry> {
    let mut out: Vec<DroneEntry> = Vec::new();
    for (i, dir) in drone_dirs.iter().enumerate() {
        for mut d in list_drones(dir) {
            if out.iter().any(|o| o.name.eq_ignore_ascii_case(&d.name)) {
                continue;
            }
            d.current &= i == 0;
            out.push(d);
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// The player's `Drone` folders: the one in use, then Uncrashed's old one if it still exists.
#[must_use]
pub fn drone_dirs() -> Vec<PathBuf> {
    ucb_launch::config_guard::drone_dirs()
}

/// A player's drone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroneEntry {
    pub name: String,
    pub thumbnail: Option<PathBuf>,
    /// This is Uncrashed's current build (same thumbnail as `Drone\Current`).
    pub current: bool,
}

/// The drones in `Drone\User` (a folder with a `.drone`), sorted by name.
#[must_use]
pub fn list_drones(drone_dir: &Path) -> Vec<DroneEntry> {
    let current = std::fs::read(
        drone_dir
            .join("Current")
            .join("Current")
            .join("Thumbnail.jpg"),
    )
    .ok();
    let Ok(entries) = std::fs::read_dir(drone_dir.join("User")) else {
        return Vec::new();
    };
    let mut out: Vec<DroneEntry> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let dir = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            dir.join(format!("{name}.drone")).is_file().then(|| {
                let thumb = dir.join("Thumbnail.jpg");
                let is_current = current
                    .as_ref()
                    .is_some_and(|c| std::fs::read(&thumb).is_ok_and(|t| &t == c));
                DroneEntry {
                    name,
                    thumbnail: thumb.is_file().then_some(thumb),
                    current: is_current,
                }
            })
        })
        .collect();
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal GVAS save: arbitrary header, then the properties.
    pub(crate) fn gvas(props: &[(&str, Prop)]) -> Vec<u8> {
        fn fstring(out: &mut Vec<u8>, s: &str) {
            out.extend(((s.len() + 1) as i32).to_le_bytes());
            out.extend(s.as_bytes());
            out.push(0);
        }
        let mut b = b"GVAS\x02\x00\x00\x00 en-tete".to_vec();
        fstring(&mut b, "/Game/Menu/Save.Save_C");
        for (name, p) in props {
            fstring(&mut b, name);
            match p {
                Prop::F(v) => {
                    fstring(&mut b, "FloatProperty");
                    b.extend(4i64.to_le_bytes());
                    b.push(0);
                    b.extend(v.to_le_bytes());
                }
                Prop::I(v) => {
                    fstring(&mut b, "IntProperty");
                    b.extend(4i64.to_le_bytes());
                    b.push(0);
                    b.extend(v.to_le_bytes());
                }
                Prop::S(s) => {
                    fstring(&mut b, "StrProperty");
                    b.extend(((s.len() + 5) as i64).to_le_bytes());
                    b.push(0);
                    fstring(&mut b, s);
                }
                Prop::Enums(list) => {
                    let mut data = (list.len() as i32).to_le_bytes().to_vec();
                    for s in *list {
                        let v = if *s == "C" { "Checked" } else { "Unchecked" };
                        fstring(&mut data, &format!("ECheckBoxState::{v}"));
                    }
                    fstring(&mut b, "ArrayProperty");
                    b.extend((data.len() as i64).to_le_bytes());
                    fstring(&mut b, "EnumProperty");
                    b.push(0);
                    b.extend(data);
                }
            }
        }
        fstring(&mut b, "None");
        b.extend([0u8; 4]);
        b
    }

    pub(crate) enum Prop {
        F(f32),
        I(i32),
        S(&'static str),
        /// Check boxes: "C" checked, anything else unchecked.
        Enums(&'static [&'static str]),
    }

    #[test]
    fn properties_of_any_save() {
        use Prop::*;
        let b = gvas(&[
            ("throttle", S("Axis5")),
            ("ModeRC", I(3)),
            ("DeadZone", F(0.003)),
            ("BTN_invert", Enums(&["U", "C"])),
        ]);
        let p = gvas_properties(&b).unwrap();
        assert_eq!(p.len(), 4);
        assert_eq!(p[0], ("throttle".into(), GvasValue::Str("Axis5".into())));
        assert_eq!(p[1], ("ModeRC".into(), GvasValue::Int(3)));
        assert_eq!(p[2], ("DeadZone".into(), GvasValue::Float(0.003)));
        assert_eq!(
            p[3].1,
            GvasValue::Enums(vec![
                "ECheckBoxState::Unchecked".into(),
                "ECheckBoxState::Checked".into()
            ])
        );
        assert_eq!(gvas_properties(b"GVAS truncated"), None);
    }

    #[test]
    fn rates_left_out_of_the_save_are_the_defaults() {
        use Prop::*;
        // A real save's fields: Betaflight 1.00 / 0.75 / 0.15, yaw 1.00 / 0.70 / 0.15.
        let b = gvas(&[
            ("RollRate", F(0.75)),
            ("RollRCExpo", F(0.15)),
            ("PitchRate", F(0.75)),
            ("PitchRCExpo", F(0.15)),
            ("YawRCExpo", F(0.15)),
            ("CurrentComboBox", S("Freestyle")),
        ]);
        let r = parse_current_rates(&b).unwrap();
        let axis = |rate| AxisRates {
            rate,
            rc_rate: 1.0,
            expo: 0.15,
        };
        assert_eq!((r.roll, r.pitch, r.yaw), (axis(0.75), axis(0.75), axis(0.7)));
        assert_eq!((r.kind, r.preset.as_str()), (0, "Freestyle"));
        // Every value the default: still a set of rates.
        let all = parse_current_rates(&gvas(&[("CurrentComboBox", S("x"))])).unwrap();
        assert_eq!(all.yaw.rc_rate, 1.0);
    }

    #[test]
    fn rates_read_from_the_save() {
        use Prop::*;
        let b = gvas(&[
            ("RollRate", F(400.0)),
            ("RollRCrate", F(50.0)),
            ("RollRCExpo", F(1.0)),
            ("PitchRate", F(410.0)),
            ("PitchRCrate", F(51.0)),
            ("PitchRCExpo", F(0.9)),
            ("YawRate", F(600.0)),
            ("YawRCrate", F(60.0)),
            ("YawRCExpo", F(0.56)),
            ("CurrentComboBoxPreset", S("Neo")),
            ("RatesTypes", I(1)),
        ]);
        let r = parse_current_rates(&b).unwrap();
        assert_eq!(
            r.roll,
            AxisRates {
                rate: 400.0,
                rc_rate: 50.0,
                expo: 1.0
            }
        );
        assert_eq!(
            r.pitch,
            AxisRates {
                rate: 410.0,
                rc_rate: 51.0,
                expo: 0.9
            }
        );
        assert_eq!(
            r.yaw,
            AxisRates {
                rate: 600.0,
                rc_rate: 60.0,
                expo: 0.56
            }
        );
        assert_eq!(r.kind, 1);
        assert_eq!(r.preset, "Neo");
    }

    fn neo() -> Rates {
        let axis = |rate, rc_rate, expo| AxisRates {
            rate,
            rc_rate,
            expo,
        };
        Rates {
            roll: axis(400.0, 50.0, 1.0),
            pitch: axis(410.0, 51.0, 0.9),
            yaw: axis(600.0, 60.0, 0.56),
            kind: 1,
            preset: "Neo".into(),
            throttle_mid: 0.45,
            throttle_expo: 0.2,
            throttle_hover: 0.5,
        }
    }

    /// Per axis: `[rc_rate, rate, expo]`, as `DroneRatesSettings` reads them.
    #[test]
    fn flight_rates_for_the_bridge() {
        let f = neo().flight();
        assert_eq!(f.kind, 1);
        assert_eq!(
            f.axes,
            [[50.0, 400.0, 1.0], [51.0, 410.0, 0.9], [60.0, 600.0, 0.56]]
        );
        assert_eq!((f.throttle_mid, f.throttle_expo), (0.45, 0.2));
        assert_eq!(f.throttle_hover, 0.5, "Uncrashed's default");
        let hover = Rates {
            throttle_hover: 0.4,
            ..neo()
        };
        assert_eq!(hover.flight().throttle_hover, 0.4);
        // an unknown type becomes Betaflight rather than reaching Uncrashed
        assert_eq!(Rates { kind: 7, ..neo() }.flight().kind, 0);
        assert_eq!(Rates { kind: -1, ..neo() }.flight().kind, 0);
    }

    #[test]
    fn throttle_defaults() {
        let r = parse_current_rates(&gvas(&[
            ("RollRate", Prop::F(1.0)),
            ("RollRCrate", Prop::F(1.0)),
            ("RollRCExpo", Prop::F(0.0)),
            ("PitchRate", Prop::F(1.0)),
            ("PitchRCrate", Prop::F(1.0)),
            ("PitchRCExpo", Prop::F(0.0)),
            ("YawRate", Prop::F(1.0)),
            ("YawRCrate", Prop::F(1.0)),
            ("YawRCExpo", Prop::F(0.0)),
        ]))
        .unwrap();
        assert_eq!((r.throttle_mid, r.throttle_expo), (0.5, 0.0));
        // settings written before these fields existed
        let old: Rates = toml::from_str(
            "kind = 1
preset = \"\"
[roll]
rate = 1.0
rc_rate = 1.0
expo = 0.0
             [pitch]
rate = 1.0
rc_rate = 1.0
expo = 0.0
[yaw]
rate = 1.0
rc_rate = 1.0
expo = 0.0
",
        )
        .unwrap();
        assert_eq!((old.throttle_mid, old.throttle_expo), (0.5, 0.0));
    }

    #[test]
    fn incomplete_or_corrupt_save() {
        use Prop::*;
        // Local patch: values not in the file are the defaults, not an error.
        let partial = parse_current_rates(&gvas(&[("RollRate", F(400.0))])).unwrap();
        assert_eq!((partial.roll.rate, partial.pitch.rate), (400.0, 0.7));
        assert_eq!(parse_current_rates(b"not a save"), None);
        let mut b = gvas(&[("RollRate", F(400.0))]);
        b.truncate(b.len() - 12);
        assert_eq!(parse_current_rates(&b), None, "truncated: no panic");
    }

    #[test]
    fn player_drones_and_current_build() {
        let d = tempfile::tempdir().unwrap();
        let drone = d.path().join("Drone");
        for (name, image) in [("Beta", b"bbb".as_slice()), ("Alpha", b"aaaa".as_slice())] {
            let dir = drone.join("User").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.drone")), b"x").unwrap();
            std::fs::write(dir.join("Thumbnail.jpg"), image).unwrap();
        }
        std::fs::create_dir_all(drone.join("User").join("Empty")).unwrap();
        let cur = drone.join("Current").join("Current");
        std::fs::create_dir_all(&cur).unwrap();
        std::fs::write(cur.join("Thumbnail.jpg"), b"bbb").unwrap();
        let list = list_drones(&drone);
        let names: Vec<_> = list.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            ["Alpha", "Beta"],
            "sorted, folder without .drone ignored"
        );
        assert_eq!(
            list.iter().find(|d| d.current).map(|d| d.name.as_str()),
            Some("Beta")
        );
        assert!(
            list[0]
                .thumbnail
                .as_ref()
                .is_some_and(|p| p.ends_with("Thumbnail.jpg"))
        );
        assert!(list_drones(&d.path().join("absent")).is_empty());
    }

    /// Builds left in Uncrashed's old save folder are listed too (once); only the folder in use
    /// says which build is current.
    #[test]
    fn builds_of_the_old_folder_listed_too() {
        let d = tempfile::tempdir().unwrap();
        let build = |root: &Path, name: &str, image: &[u8]| {
            let dir = root.join("User").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.drone")), b"x").unwrap();
            std::fs::write(dir.join("Thumbnail.jpg"), image).unwrap();
        };
        let current = |root: &Path, image: &[u8]| {
            let cur = root.join("Current").join("Current");
            std::fs::create_dir_all(&cur).unwrap();
            std::fs::write(cur.join("Thumbnail.jpg"), image).unwrap();
        };
        let (now, old) = (d.path().join("now"), d.path().join("old"));
        build(&now, "Meteor", b"m");
        current(&now, b"m");
        build(&old, "Neo", b"n");
        build(&old, "Meteor", b"m");
        current(&old, b"n");
        let list = list_all_drones(&[now, old]);
        let names: Vec<_> = list.iter().map(|d| (d.name.as_str(), d.current)).collect();
        assert_eq!(names, [("Meteor", true), ("Neo", false)]);
    }

    /// Dev machine: the player's real files are readable (nothing to check without Uncrashed).
    #[test]
    fn player_files_readable() {
        let Some(sg) = save_games().filter(|p| p.join("CurrentRatesSlot.sav").is_file()) else {
            eprintln!("Uncrashed absent: nothing to check");
            return;
        };
        let r = current_rates(&sg).expect("current rates readable");
        assert!(r.roll.rate > 0.0 && r.yaw.rate > 0.0, "{r:?}");
        let drones = list_drones(&sg.join("Drone"));
        eprintln!(
            "{} drone(s), current: {:?}",
            drones.len(),
            drones.iter().find(|d| d.current).map(|d| &d.name)
        );
    }
}
