// SPDX-License-Identifier: GPL-3.0-or-later
//! Flying any build the player may fly (RE notes § 15): Uncrashed's own drone menu loads it
//! (`W_DroneSettings::LoadDrone1`, never saving it), which computes the flight exactly as
//! Uncrashed does for the build it selects itself (aerodynamics from its 3D drone, PIDs). Used
//! for the player's saved builds and for the official drones.

use std::path::PathBuf;

use crate::ue::call::{Call, TArrayRaw, fstring};
use crate::ue::{UObjectPtr, Ue, mem};

/// `sizeof(FDroneBuild)` in 26145167.
pub const BUILD_SIZE: usize = 0x228;
/// Time Uncrashed's drone menu takes to compute and apply a build (measured: under 2 s).
pub const SETTLE_MS: u64 = 2500;

/// The file of the saved build `name`, in the first of `drone_dirs` that holds it.
#[must_use]
pub fn find_user_build(drone_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    drone_dirs
        .iter()
        .filter_map(|d| ucb_launch::paths::user_build_file(d, name))
        .find(|f| f.is_file())
}

/// When a build loaded through the menu has been applied.
#[derive(Debug, Default)]
pub struct Settle {
    due: Option<u64>,
}

impl Settle {
    pub fn start(&mut self, now_ms: u64) {
        self.due = Some(now_ms + SETTLE_MS);
    }

    /// The load has settled: once.
    pub fn due(&mut self, now_ms: u64) -> bool {
        let done = self.due.is_some_and(|d| now_ms >= d);
        if done {
            self.due = None;
        }
        done
    }
}

/// The drone not yet ready to fly: Uncrashed's settings not loaded (`loaded`), the drone asked
/// for (`wanted`) not yet loaded (`applied`), or its build still being computed.
#[must_use]
pub fn setting_up(loaded: bool, wanted: bool, applied: bool, settle: &Settle) -> bool {
    !loaded || (wanted && !applied) || settle.due.is_some()
}

/// Is this build file's text a build as Uncrashed 26145167 saves them (its parts, its advanced
/// settings and its PIDs)? See [`user_build`].
#[must_use]
pub fn is_current_build(json: &str) -> bool {
    ["\"BSC_Name\"", "\"ADV_Settings\"", "\"CustomPID\""]
        .iter()
        .all(|key| json.contains(key))
}

/// The player's saved build `name`, read from its file (never written) by Uncrashed's own
/// parser (`DroneBuildLibrary::DroneBuildFromJson`).
pub fn user_build(ue: &Ue, name: &str) -> Result<Vec<u8>, &'static str> {
    let file = find_user_build(&ucb_launch::config_guard::drone_dirs(), name)
        .ok_or("saved build not found")?;
    let json = std::fs::read_to_string(file).map_err(|_| "saved build unreadable")?;
    // Uncrashed's parser accepts files that are not a build of this version (the
    // old `SaveGames\Drone\User` folder holds some: 118 bytes with a name and no part, or a
    // build without its PIDs) and hands back an empty build. Loaded, that drone armed itself
    // and turned at 3000 deg/s with every stick at zero. Such a file is refused: the level's
    // own drone flies.
    if !is_current_build(&json) {
        return Err("saved build from an older Uncrashed (no PIDs in it): not loaded");
    }
    let lib = ue
        .find_path("/Script/Uncrashed.Default__DroneBuildLibrary")
        .ok_or("DroneBuildLibrary missing")?;
    let mut parse = ue
        .class_of(lib)
        .and_then(|k| Call::new(ue, k, "DroneBuildFromJson"))
        .ok_or("DroneBuildFromJson missing")?;
    let text = fstring(&json);
    parse.set("Json", TArrayRaw::of(&text));
    // SAFETY: game thread (bridge tick); static function on its default object; `text` lives
    // until the end of the call.
    if !unsafe { parse.invoke(lib) } || parse.get::<bool>("ReturnValue") != Some(true) {
        return Err("Uncrashed could not read the saved build");
    }
    parse
        .get_bytes("OutBuild")
        .filter(|b| b.len() == BUILD_SIZE)
        .ok_or("DroneBuild changed size")
}

/// Uncrashed's live drone menu: the options' `W_DroneSettings`, the one with its 3D drone.
#[must_use]
pub fn drone_menu(ue: &Ue) -> Option<UObjectPtr> {
    let k = ue.find_class("W_DroneSettings_C")?;
    let o = ue.property_offset(k, "CustomDroneRef")?;
    ue.all_of(k)
        .into_iter()
        .filter(|w| !ue.path_name(*w).contains("Default__"))
        .find(|w| mem::ptr(w.0 + o).is_some())
}

/// Has Uncrashed's drone menu load `build` (`folder`: the saved build's name, or the official
/// drone's row): the flight is computed as Uncrashed does it, over the next frames. The build is
/// never saved (`SaveCurrent?` off).
pub fn load(ue: &Ue, build: &[u8], folder: &str) -> Result<(), &'static str> {
    let menu = drone_menu(ue).ok_or("Uncrashed's drone menu not found")?;
    let mut call = ue
        .class_of(menu)
        .and_then(|k| Call::new(ue, k, "LoadDrone1"))
        .ok_or("LoadDrone1 missing")?;
    if ue.property_size(call.function(), "DroneBuild") != Some(BUILD_SIZE) {
        return Err("DroneBuild changed size");
    }
    let folder_text = fstring(folder);
    call.set_bytes("DroneBuild", build);
    call.set("SaveCurrent?", false);
    call.set("Folder", TArrayRaw::of(&folder_text));
    call.set("force calc areoDrag", true);
    // SAFETY: game thread (bridge tick); Uncrashed's live widget; `build` and `folder_text`
    // outlive the call.
    if unsafe { call.invoke(menu) } {
        Ok(())
    } else {
        Err("drone menu destroyed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_build_found_in_the_first_folder_holding_it() {
        let root = std::env::temp_dir().join(format!("ucb-builds-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        let file = b.join(r"User\Quad\Quad.drone");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(find_user_build(&[a.clone(), b.clone()], "Quad"), Some(file));
        assert_eq!(find_user_build(&[a, b], "Other"), None);
        assert_eq!(find_user_build(std::slice::from_ref(&root), ".."), None);
        let _ = std::fs::remove_dir_all(root);
    }

    /// After a menu load, Uncrashed computes the flight over a few frames: the mod's rates and
    /// settings go on again once, afterwards.
    #[test]
    fn only_a_build_of_this_version_is_loaded() {
        // what the old folder held on the PC where the spin was found
        assert!(!is_current_build(
            r#"{"BaseMapRow": "None","Name": "Rooster 4S","CreationTimeUnix": 0,"Track": false}"#
        ));
        assert!(!is_current_build(
            r#"{"Name": "4s_5_Rooster_v2","BSC_Name": ["UCR_Free5"],"ADV_Settings": [ 2300, 4]}"#
        ));
        assert!(is_current_build(
            r#"{"Name": "Mark5","BSC_Name": ["UCR_Free5"],"ADV_Settings": [2400],"CustomPID": {"DynNotchCount": 2}}"#
        ));
    }

    #[test]
    fn settled_once_after_a_load() {
        let mut s = Settle::default();
        assert!(!s.due(0), "nothing loaded");
        s.start(1000);
        assert!(!s.due(2000));
        assert!(s.due(1000 + SETTLE_MS));
        assert!(!s.due(9000), "once");
    }

    /// The drone is ready to fly once Uncrashed loaded its settings, the drone asked for is
    /// loaded and its build has settled (the mod's rates and settings on again).
    #[test]
    fn setting_up_until_the_build_settled() {
        let mut s = Settle::default();
        let up = |s: &Settle, loaded, wanted, applied| setting_up(loaded, wanted, applied, s);
        assert!(
            up(&s, false, false, false),
            "Uncrashed's settings not loaded"
        );
        assert!(!up(&s, true, false, false), "Uncrashed's own drone");
        assert!(
            up(&s, true, true, false),
            "the drone asked for not loaded yet"
        );
        s.start(1000);
        assert!(up(&s, true, true, true), "its build computing");
        assert!(s.due(1000 + SETTLE_MS));
        assert!(!up(&s, true, true, true), "settled");
    }
}
