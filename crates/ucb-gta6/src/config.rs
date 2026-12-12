// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's settings: `%APPDATA%\ucb-gta6\settings.toml`. Never in
//! Uncrashed's files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::binding::Binding;
use crate::uncrashed_files::Rates;

/// The mod's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The FPV mode binding (none by default).
    #[serde(default, alias = "bascule")]
    pub fpv_toggle: Option<Binding>,
    /// The drone's rates: imported from Uncrashed on first launch, then
    /// the mod's own.
    #[serde(default)]
    pub rates: Option<Rates>,
    /// UI size (menu and messages), 1 = normal.
    #[serde(default = "one")]
    pub ui_scale: f32,
    /// The drone flown: an official one (row of Uncrashed's presets), or `None` for the build
    /// selected in Uncrashed.
    #[serde(default)]
    pub drone: Option<String>,
    /// Which import the rates come from: below `RATES_IMPORT`, they were read from a folder
    /// Uncrashed no longer uses and are imported again.
    #[serde(default)]
    pub rates_import: u32,
    /// The flight controls: the device flying and each device's mapping.
    #[serde(default)]
    pub controls: crate::controls::Controls,
    /// The mod's lens strength (0: no lens), taken from Uncrashed at the first flight.
    #[serde(default)]
    pub lens_strength: Option<f32>,
    /// The mod's horizontal field of view in flight (degrees), taken from Uncrashed at the first
    /// flight.
    #[serde(default)]
    pub fov_deg: Option<f32>,
    /// Propeller damage (Uncrashed's `EDamageSensitivity`: 0 None … 3 High), taken from Uncrashed
    /// at the first flight.
    #[serde(default)]
    pub damage: Option<u8>,
    /// The battery never drains, taken from Uncrashed at the first flight.
    #[serde(default)]
    pub infinite_battery: Option<bool>,
    /// Camera uptilt (degrees), taken from Uncrashed at the first flight.
    #[serde(default)]
    pub cam_angle_deg: Option<f32>,
    /// Drone sound volume (0..1), taken from Uncrashed at the first flight.
    #[serde(default)]
    pub drone_volume: Option<f32>,
    /// The camera's video system: analog (noise, colour bleed, glitches) or digital (the image
    /// as rendered), taken from Uncrashed at the first flight.
    #[serde(default)]
    pub analog_video: Option<bool>,
    /// Minutes without FPV mode after which Uncrashed, left running, is closed (`None`, the
    /// default: never).
    #[serde(default)]
    pub close_after_min: Option<u32>,
    /// Uncrashed launched as soon as the game is loaded, ready for the first flight (off by
    /// default: it then runs beside GTA the whole session).
    #[serde(default)]
    pub launch_with_game: bool,
    /// The newer version whose notice the player set aside ("Later"): no badge for it.
    #[serde(default)]
    pub update_dismissed: Option<String>,
}

/// 2: rates read from Uncrashed's current saves (`%APPDATA%\Uncrashed\<SteamID>`).
pub const RATES_IMPORT: u32 = 2;

/// `Settings::drone` for one of the player's saved builds (an official drone is its row name,
/// which never holds a colon).
const USER_BUILD: &str = "user:";

#[must_use]
pub fn user_build_choice(name: &str) -> String {
    format!("{USER_BUILD}{name}")
}

/// The saved build chosen, if `drone` is one.
#[must_use]
pub fn user_build_of(drone: Option<&str>) -> Option<&str> {
    drone?.strip_prefix(USER_BUILD)
}

/// What the bridge loads for `drone`: the build selected in Uncrashed, an official drone or a
/// saved build.
#[must_use]
pub fn drone_source(drone: Option<&str>) -> ucb_proto::DroneSource {
    use ucb_proto::DroneSource;
    match (drone, user_build_of(drone)) {
        (_, Some(name)) => DroneSource::User(name.to_owned()),
        (Some(row), None) => DroneSource::Preset(row.to_owned()),
        (None, None) => DroneSource::Current,
    }
}

#[cfg(test)]
mod drone_choice_tests {
    use super::*;
    use ucb_proto::DroneSource;

    #[test]
    fn the_drone_chosen_becomes_a_source() {
        assert_eq!(drone_source(None), DroneSource::Current);
        assert_eq!(
            drone_source(Some("air65")),
            DroneSource::Preset("air65".into())
        );
        let mine = user_build_choice("My quad");
        assert_eq!(
            drone_source(Some(&mine)),
            DroneSource::User("My quad".into())
        );
        assert_eq!(user_build_of(Some(&mine)), Some("My quad"));
        assert_eq!(user_build_of(Some("air65")), None);
    }
}

fn one() -> f32 {
    1.0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fpv_toggle: None,
            rates: None,
            drone: None,
            rates_import: RATES_IMPORT,
            ui_scale: 1.0,
            controls: crate::controls::Controls::default(),
            lens_strength: None,
            fov_deg: None,
            damage: None,
            infinite_battery: None,
            cam_angle_deg: None,
            drone_volume: None,
            analog_video: None,
            close_after_min: None,
            launch_with_game: false,
            update_dismissed: None,
        }
    }
}

impl Settings {
    /// First launch: missing values are taken from Uncrashed
    /// (`uncrashed_rates`). Returns `true` if something was imported (to be saved).
    pub fn import_defaults(&mut self, uncrashed_rates: impl FnOnce() -> Option<Rates>) -> bool {
        if self.rates.is_some() && self.rates_import >= RATES_IMPORT {
            return false;
        }
        let Some(r) = uncrashed_rates() else {
            return false;
        };
        self.rates = Some(r);
        self.rates_import = RATES_IMPORT;
        true
    }
}

/// `%APPDATA%\ucb-gta6\settings.toml`.
#[must_use]
pub fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("ucb-gta6").join("settings.toml"))
}

/// The settings file's name in builds before the English rename.
const LEGACY_FILE: &str = "reglages.toml";

/// The saved settings; missing or unreadable: defaults.
#[must_use]
pub fn load(path: &Path) -> Settings {
    let legacy = path.with_file_name(LEGACY_FILE);
    let path = if !path.exists() && legacy.is_file() {
        legacy.as_path()
    } else {
        path
    };
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!(
                "unreadable settings ({}): using default settings: {e}",
                path.display()
            );
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

/// Saves (writes to a neighbouring file, then renames).
pub fn save(path: &Path, r: &Settings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(r).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::Binding;

    /// Settings saved by an older build (French file and key names) are kept.
    #[test]
    fn legacy_settings_file_is_read() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.toml");
        std::fs::write(
            d.path().join("reglages.toml"),
            "[bascule]
type = \"key\"
vk = 117
",
        )
        .unwrap();
        let s = load(&p);
        assert_eq!(s.fpv_toggle, Some(Binding::Key { vk: 117 }));
        // once saved under the new name, that file wins
        save(&p, &Settings::default()).unwrap();
        assert_eq!(load(&p).fpv_toggle, None);
    }

    #[test]
    fn settings_round_trip_and_unreadable_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ucb-gta6").join("settings.toml");
        assert_eq!(load(&p), Settings::default(), "missing: default");
        for b in [
            Binding::Key { vk: 0x47 },
            Binding::Button {
                device: "Gamepad \"é\"".into(),
                index: 2,
            },
            Binding::Axis {
                device: "EdgeTX Radio".into(),
                index: 5,
                positive: false,
            },
        ] {
            let r = Settings {
                fpv_toggle: Some(b),
                ..Settings::default()
            };
            save(&p, &r).unwrap();
            assert_eq!(load(&p), r);
        }
        std::fs::write(&p, "[[[ not toml").unwrap();
        assert_eq!(load(&p), Settings::default(), "unreadable: default");
    }

    #[test]
    fn rates_imported_only_once() {
        use crate::uncrashed_files::{AxisRates, Rates};
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.toml");
        let uncrashed = |rate| Rates {
            roll: AxisRates {
                rate,
                rc_rate: 50.0,
                expo: 1.0,
            },
            ..Rates::default()
        };
        let mut r = Settings::default();
        assert_eq!(r.ui_scale, 1.0);
        assert!(
            r.import_defaults(|| Some(uncrashed(400.0))),
            "first launch: imported"
        );
        assert_eq!(r.rates.as_ref().map(|r| r.roll.rate), Some(400.0));
        // edited in the mod, then Uncrashed changes its own: the mod keeps its own
        r.rates.as_mut().unwrap().roll.rate = 650.0;
        save(&p, &r).unwrap();
        let mut r = load(&p);
        assert!(!r.import_defaults(|| Some(uncrashed(300.0))));
        assert_eq!(r.rates.as_ref().map(|r| r.roll.rate), Some(650.0));
        // Uncrashed without readable rates: nothing
        assert!(!Settings::default().import_defaults(|| None));
    }

    /// Builds up to f1e3525 imported from `Saved\SaveGames`, which Uncrashed no longer uses:
    /// those rates are imported again, once.
    #[test]
    fn rates_from_the_old_folder_imported_again() {
        use crate::uncrashed_files::{AxisRates, Rates};
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.toml");
        let old = Settings {
            rates: Some(Rates::default()),
            ..Settings::default()
        };
        let text = toml::to_string(&old).unwrap().replace(
            "rates_import = 2
",
            "",
        );
        std::fs::write(&p, text).unwrap();
        let mut r = load(&p);
        let now = Rates {
            roll: AxisRates {
                rate: 630.0,
                rc_rate: 190.0,
                expo: 0.31,
            },
            ..Rates::default()
        };
        assert!(r.import_defaults(|| Some(now.clone())));
        assert_eq!(r.rates.as_ref().map(|r| r.roll.rate), Some(630.0));
        save(&p, &r).unwrap();
        let mut r = load(&p);
        assert!(!r.import_defaults(|| Some(Rates::default())), "only once");
        assert_eq!(r.rates.as_ref().map(|r| r.roll.rate), Some(630.0));
    }

    #[test]
    fn chosen_drone_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.toml");
        let s = Settings {
            drone: Some("air65".into()),
            ..Settings::default()
        };
        save(&p, &s).unwrap();
        assert_eq!(load(&p).drone.as_deref(), Some("air65"));
        assert_eq!(
            Settings::default().drone,
            None,
            "the player's build by default"
        );
    }
}
