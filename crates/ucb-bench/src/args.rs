// SPDX-License-Identifier: GPL-3.0-or-later
//! Bench arguments.

use std::path::PathBuf;
use ucb_launch::process::{UNCRASHED_ARGS_VISIBLE, bridge_args, for_uncrashed};
pub use ucb_proto::DroneSource;

pub const USAGE: &str = "ucb-bench [--drone <build>|--current] [--preset <row>] [--flight <damage>,<battery>,<angle>,<volume>[,analog|digital]] [--seconds <n>] [--record <flight.csv>] \
[--replay <flight.csv>] [--pause-test] [--rendered] [--fixed-fps <n>] [--capture <dir>] [--uncrashed-arg <arg>]... [--reload-after <s>] [--osd-image] [--city]";

#[derive(Debug, PartialEq)]
pub struct Args {
    pub drone: DroneSource,
    /// Official drone applied once the level is loaded (row of Uncrashed's presets).
    pub preset: Option<String>,
    /// The mod's flight settings, sent once the drone is ready.
    pub flight: Option<ucb_proto::FlightSettings>,
    pub seconds: Option<u64>,
    pub record: Option<PathBuf>,
    pub replay: Option<PathBuf>,
    pub pause_test: bool,
    /// Visible 1280×720 window ("like a player" mode) instead of the bridge mode.
    pub rendered: bool,
    /// Frame rate imposed by the bridge (`-ucbfps=n`), for the identity tests.
    pub fixed_fps: Option<u32>,
    /// Folder for the window captures of the lens measurement (shows the window).
    pub capture: Option<PathBuf>,
    /// Extra Uncrashed launch arguments, for trials (`--uncrashed-arg -RenderOffScreen`).
    pub extra: Vec<String>,
    /// Asks for the player's drone again after this many seconds (level reopened in flight).
    pub reload_after: Option<u64>,
    /// Opens Uncrashed's shared OSD image as GTA does (D3D12) and reports on it.
    pub osd_image: bool,
    /// Phase 3 scenario: a big mesh, a moving platform under the armed drone, the ground.
    pub city: bool,
    /// The drone placed at its start once per Uncrashed step until this simulated time (s), as
    /// GTA's takeoff hold does while the city is built under it.
    pub hold: Option<f64>,
}

impl Args {
    /// Uncrashed launch arguments for this mode.
    pub fn uncrashed_args(&self) -> Vec<String> {
        let mut v: Vec<String> = if self.rendered {
            UNCRASHED_ARGS_VISIBLE
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else {
            // the size of a common screen: the OSD laid out as a player sees it
            bridge_args(for_uncrashed([1920, 1080]))
        };
        if let Some(n) = self.fixed_fps {
            v.push(format!("-ucbfps={n}"));
        }
        v.extend(self.extra.iter().cloned());
        v
    }
}

/// `damage,battery,angle,volume[,analog|digital]`: damage 0 (None) to 3 (High), battery 1 for
/// infinite, the video system digital unless given.
fn flight(v: &str) -> Result<ucb_proto::FlightSettings, String> {
    let bad = || {
        format!(
            "--flight expects damage,battery,angle,volume[,analog|digital] (as 0,1,25,0.6), not \"{v}\""
        )
    };
    let p: Vec<&str> = v.split(',').map(str::trim).collect();
    let (d, b, angle, volume, video) = match p.as_slice() {
        [d, b, a, vol] => (d, b, a, vol, ucb_proto::VideoSystem::Digital),
        [d, b, a, vol, "analog"] => (d, b, a, vol, ucb_proto::VideoSystem::Analog),
        [d, b, a, vol, "digital"] => (d, b, a, vol, ucb_proto::VideoSystem::Digital),
        _ => return Err(bad()),
    };
    let damage: u8 = d
        .parse()
        .ok()
        .filter(|d| *d < ucb_proto::DAMAGE_LEVELS)
        .ok_or_else(bad)?;
    let infinite_battery = match *b {
        "0" => false,
        "1" => true,
        _ => return Err(bad()),
    };
    Ok(ucb_proto::FlightSettings {
        damage,
        infinite_battery,
        cam_angle_deg: angle.parse().map_err(|_| bad())?,
        volume: volume.parse().map_err(|_| bad())?,
        video,
    })
}

pub fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        drone: DroneSource::Current,
        preset: None,
        flight: None,
        seconds: None,
        record: None,
        replay: None,
        pause_test: false,
        rendered: false,
        fixed_fps: None,
        capture: None,
        extra: Vec::new(),
        reload_after: None,
        osd_image: false,
        city: false,
        hold: None,
    };
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} expects a value"));
        match arg.as_str() {
            "--drone" => a.drone = DroneSource::User(value("--drone")?),
            "--current" => a.drone = DroneSource::Current,
            "--preset" => a.preset = Some(value("--preset")?),
            "--flight" => a.flight = Some(flight(&value("--flight")?)?),
            "--seconds" => {
                let v = value("--seconds")?;
                a.seconds = Some(
                    v.parse()
                        .map_err(|_| format!("--seconds expects an integer, not \"{v}\""))?,
                );
            }
            "--record" => a.record = Some(value("--record")?.into()),
            "--replay" => a.replay = Some(value("--replay")?.into()),
            "--pause-test" => a.pause_test = true,
            "--rendered" => a.rendered = true,
            "--osd-image" => a.osd_image = true,
            "--city" => a.city = true,
            "--hold" => {
                let v = value("--hold")?;
                a.hold = Some(
                    v.parse()
                        .map_err(|_| format!("--hold expects seconds, not \"{v}\""))?,
                );
            }
            "--capture" => {
                a.capture = Some(value("--capture")?.into());
                a.rendered = true;
            }
            "--fixed-fps" => {
                let v = value("--fixed-fps")?;
                a.fixed_fps = Some(
                    v.parse()
                        .ok()
                        .filter(|n| (1..=1000).contains(n))
                        .ok_or_else(|| {
                            format!("--fixed-fps expects an integer from 1 to 1000, not \"{v}\"")
                        })?,
                );
            }
            "--reload-after" => {
                let v = value("--reload-after")?;
                a.reload_after = Some(
                    v.parse()
                        .map_err(|_| format!("--reload-after expects seconds, not \"{v}\""))?,
                );
            }
            "--uncrashed-arg" => a.extra.push(value("--uncrashed-arg")?),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(a: &[&str]) -> Result<Args, String> {
        parse(a.iter().map(|s| s.to_string()))
    }

    #[test]
    fn official_drone_after_the_level() {
        let a = read(&["--current", "--preset", "air65"]).unwrap();
        assert_eq!(
            a.drone,
            DroneSource::Current,
            "the level loads the player's build"
        );
        assert_eq!(a.preset.as_deref(), Some("air65"));
        assert_eq!(read(&[]).unwrap().preset, None);
        assert!(read(&["--preset"]).is_err());
    }

    /// `--flight damage,battery,angle,volume[,video]`: the mod's flight settings, sent to the bridge.
    #[test]
    fn flight_settings_from_the_command_line() {
        let a = read(&["--flight", "0,1,40,0.2"]).unwrap();
        assert_eq!(
            a.flight,
            Some(ucb_proto::FlightSettings {
                damage: 0,
                infinite_battery: true,
                cam_angle_deg: 40.0,
                volume: 0.2,
                video: ucb_proto::VideoSystem::Digital,
            })
        );
        let analog = read(&["--flight", "0,1,40,0.2,analog"]).unwrap();
        assert_eq!(
            analog.flight.map(|f| f.video),
            Some(ucb_proto::VideoSystem::Analog)
        );
        assert_eq!(read(&[]).unwrap().flight, None);
        for bad in ["4,0,25,1", "0,2,25,1", "0,0,25", "x,0,25,1", "0,0,25,1,vhs"] {
            assert!(read(&["--flight", bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn extra_uncrashed_arguments_appended() {
        let a = read(&[
            "--uncrashed-arg",
            "-RenderOffScreen",
            "--uncrashed-arg",
            "-x",
        ])
        .unwrap();
        let args = a.uncrashed_args();
        assert_eq!(&args[args.len() - 2..], ["-RenderOffScreen", "-x"]);
        assert!(read(&["--uncrashed-arg"]).is_err());
    }

    #[test]
    fn reload_after_seconds() {
        assert_eq!(
            read(&["--reload-after", "8"]).unwrap().reload_after,
            Some(8)
        );
        assert_eq!(read(&[]).unwrap().reload_after, None);
        assert!(read(&["--reload-after", "x"]).is_err());
    }

    #[test]
    fn arguments_read() {
        let a = read(&["--drone", "Flywoo LR 4", "--seconds", "30"]).unwrap();
        assert_eq!(a.drone, DroneSource::User("Flywoo LR 4".into()));
        assert_eq!(a.seconds, Some(30));
        assert!(!a.pause_test && !a.rendered);
        let b = read(&[
            "--current",
            "--record",
            "flight.csv",
            "--pause-test",
            "--rendered",
        ])
        .unwrap();
        assert_eq!(b.drone, DroneSource::Current);
        assert_eq!(
            b.record.as_deref(),
            Some(std::path::Path::new("flight.csv"))
        );
        assert!(b.pause_test && b.rendered);
        assert_eq!(read(&[]).unwrap().drone, DroneSource::Current);
    }

    #[test]
    fn fixed_frame_rate() {
        assert_eq!(read(&[]).unwrap().fixed_fps, None);
        let a = read(&["--fixed-fps", "60"]).unwrap();
        assert_eq!(a.fixed_fps, Some(60));
        let mut expected = bridge_args(for_uncrashed([1920, 1080]));
        expected.push("-ucbfps=60".to_owned());
        assert_eq!(a.uncrashed_args(), expected);
        let b = read(&["--rendered"]).unwrap();
        assert_eq!(
            b.uncrashed_args().last().map(String::as_str),
            Some("-ucbvisible")
        );
        assert_eq!(
            read(&["--fixed-fps", "0"]).unwrap_err(),
            "--fixed-fps expects an integer from 1 to 1000, not \"0\""
        );
    }

    #[test]
    fn readable_errors() {
        assert_eq!(read(&["--drone"]).unwrap_err(), "--drone expects a value");
        assert_eq!(
            read(&["--seconds", "x"]).unwrap_err(),
            "--seconds expects an integer, not \"x\""
        );
        assert_eq!(read(&["--fast"]).unwrap_err(), "unknown argument: --fast");
    }

    #[test]
    fn capture_shows_the_window() {
        let a = read(&["--capture", "shots"]).unwrap();
        assert_eq!(a.capture, Some(PathBuf::from("shots")));
        assert!(a.rendered, "a capture needs the visible window");
    }

    #[test]
    fn city_scenario_asked() {
        assert!(read(&["--city"]).unwrap().city);
        assert!(!read(&[]).unwrap().city);
    }

    #[test]
    fn osd_image_reader_asked() {
        let a = read(&["--osd-image"]).unwrap();
        assert!(a.osd_image);
        assert!(a.uncrashed_args().contains(&"-ucbosdimage".to_owned()));
        assert!(!read(&[]).unwrap().osd_image);
    }
}
