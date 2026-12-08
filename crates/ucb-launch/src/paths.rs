// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's own data folder, shared by the bridge and the GTA side. Never the player's
//! Uncrashed files.

use std::path::{Path, PathBuf};

/// `%APPDATA%\ucb-gta6`: settings, and the cache of the official drones' icons.
#[must_use]
pub fn mod_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("ucb-gta6"))
}

/// `<data>\icons512\<row>.png`, drawn by the player's own Uncrashed at 512 px (the folder
/// names the size: icons drawn smaller before are drawn again); `None` for a row name that is
/// not a plain file name.
#[must_use]
pub fn icon_file(data: &Path, row: &str) -> Option<PathBuf> {
    plain(row).then(|| data.join("icons512").join(format!("{row}.png")))
}

/// `<data>\fonts\<face>.ttf`, a font face read from the player's Uncrashed (the OSD's); `None`
/// for a name that is not a plain file name.
#[must_use]
pub fn font_file(data: &Path, face: &str) -> Option<PathBuf> {
    plain(face).then(|| data.join("fonts").join(format!("{face}.ttf")))
}

/// `<drone_dir>\User\<name>\<name>.drone`, one of the player's saved builds (read only);
/// `None` for a name that would leave that folder.
#[must_use]
pub fn user_build_file(drone_dir: &Path, name: &str) -> Option<PathBuf> {
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control());
    safe.then(|| {
        drone_dir
            .join("User")
            .join(name)
            .join(format!("{name}.drone"))
    })
}

fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn font_files() {
        let d = Path::new(r"C:\data\ucb-gta6");
        assert_eq!(
            font_file(d, "RobotoBold"),
            Some(d.join("fonts").join("RobotoBold.ttf"))
        );
        assert_eq!(
            font_file(d, "ShareTechMono-Regular"),
            Some(d.join("fonts").join("ShareTechMono-Regular.ttf"))
        );
        assert_eq!(font_file(d, r"..\x"), None);
        assert_eq!(font_file(d, ""), None);
    }

    /// A saved build is read from `Drone\User\<name>\<name>.drone`; a name never leaves
    /// that folder.
    #[test]
    fn user_build_files() {
        let d = Path::new(r"C:\saves\Drone");
        assert_eq!(
            user_build_file(d, "Flywoo LR 4 - Lipo 1300mAh é"),
            Some(
                d.join("User")
                    .join("Flywoo LR 4 - Lipo 1300mAh é")
                    .join("Flywoo LR 4 - Lipo 1300mAh é.drone")
            )
        );
        for bad in ["", ".", "..", "a/b", r"a\b", "c:x", "a\u{0}"] {
            assert_eq!(user_build_file(d, bad), None, "{bad:?}");
        }
    }

    #[test]
    fn icon_files() {
        let d = Path::new(r"C:\data\ucb-gta6");
        assert_eq!(
            icon_file(d, "7Msurfer"),
            Some(d.join("icons512").join("7Msurfer.png"))
        );
        assert_eq!(
            icon_file(d, "air_65-b"),
            Some(d.join("icons512").join("air_65-b.png"))
        );
        // a row name never leaves the icons folder
        for bad in ["", "..", "a/b", r"a\b", "a.b", "é"] {
            assert_eq!(icon_file(d, bad), None, "{bad:?}");
        }
    }
}
