// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's official drones: the rows of `DT_DroneBuild_Presets`, applied to the drone with
//! Uncrashed's own `Load Ranked Race Presets` then `Set And Apply Drone Settings` (RE notes § 14).
//! Only that table is read: the mod offers what the player's own game offers.

use ucb_proto::Preset;

use crate::ue::call::{Call, TArrayRaw};
use crate::ue::{UObjectPtr, Ue, mem};

pub const TABLE: &str =
    "/Game/BASE_FPV_PAWN/DroneParts/DataTables/DT_DroneBuild_Presets.DT_DroneBuild_Presets";
/// `UDataTable::RowMap`: sparse array of 24-byte elements (`FName` key, row pointer, hash).
const ROW_MAP: usize = 0x30;
/// `DroneBuildPreset.Build.Name` (`FText`).
const BUILD_NAME: usize = 0x8;
/// `DroneBuildPreset.Icon` (`Texture2D`).
const ICON: usize = 0x230;
/// `DroneSettings`, as `RankedRaceSettings` and `Set And Apply Drone Settings` take it.
const DRONE_SETTINGS_SIZE: usize = 0x2b8;

/// A row of the table: its `FName` (index and number, what loads it) and what the client shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub fname: u64,
    pub preset: Preset,
}

/// The official drones, in the table's order (empty if the table is not loaded).
#[must_use]
pub fn official(ue: &Ue) -> Vec<Row> {
    let Some(table) = ue.find_path(TABLE) else {
        return Vec::new();
    };
    let data = mem::ptr(table.0 + ROW_MAP).unwrap_or(0);
    let num = mem::read::<i32>(table.0 + ROW_MAP + 8)
        .unwrap_or(0)
        .clamp(0, 256) as usize;
    (0..num)
        .map(|i| data + 24 * i)
        .filter_map(|e| {
            let row_data = mem::ptr(e + 8)?;
            let row = ue.fname_at(e)?;
            // the build's name (unreadable in 26145167), else its icon's, else the row's
            let name = mem::read_ftext(row_data + BUILD_NAME)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    mem::ptr(row_data + ICON)
                        .and_then(|i| ue.name_of(UObjectPtr(i)))
                        .map(|n| icon_title(&n))
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| row.clone());
            Some(Row {
                fname: mem::read::<u64>(e)?,
                preset: Preset { row, name },
            })
        })
        .collect()
}

/// `T_KayouMini` -> `Kayou Mini`: prefix dropped, a space before each capital that starts a
/// word.
#[must_use]
pub fn icon_title(icon: &str) -> String {
    let s: Vec<char> = icon.strip_prefix("T_").unwrap_or(icon).chars().collect();
    let mut out = String::new();
    for (i, &c) in s.iter().enumerate() {
        let after_word = i > 0 && (s[i - 1].is_lowercase() || s[i - 1].is_ascii_digit());
        if c.is_uppercase() && after_word {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// The data of `row` in the table.
fn row_data(ue: &Ue, row: &Row) -> Option<usize> {
    let table = ue.find_path(TABLE)?;
    let data = mem::ptr(table.0 + ROW_MAP)?;
    let num = mem::read::<i32>(table.0 + ROW_MAP + 8)?.clamp(0, 256) as usize;
    (0..num)
        .map(|i| data + 24 * i)
        .find(|&e| mem::read::<u64>(e) == Some(row.fname))
        .and_then(|e| mem::ptr(e + 8))
}

/// The icon (`Texture2D`) of an official drone.
#[must_use]
pub fn icon_of(ue: &Ue, row: &Row) -> Option<UObjectPtr> {
    row_data(ue, row)
        .and_then(|r| mem::ptr(r + ICON))
        .map(UObjectPtr)
}

/// `DroneBuildPreset.Build` (`DroneBuild`).
const BUILD: usize = 0x8;

/// Uncrashed's blueprint library (`Get DT DroneBuild Presets`).
const BPL_FUNCTIONS: &str = "/Game/BP/Library/BPL_Functions.Default__BPL_Functions_C";

/// An official drone's build (`DroneBuild`, `size` bytes), for Uncrashed's drone menu to load:
/// Uncrashed's own copy of the row (`Get DT DroneBuild Presets`), whose arrays and texts the
/// engine allocated for it (kept, never freed): the table's own are never shared.
#[must_use]
pub fn build_of(ue: &Ue, row: &Row, world_context: UObjectPtr, size: usize) -> Option<Vec<u8>> {
    let bpl = ue.find_path(BPL_FUNCTIONS)?;
    let mut get = Call::new(ue, ue.class_of(bpl)?, "Get DT DroneBuild Presets")?;
    get.set("RowName", row.fname);
    get.set("__WorldContext", world_context);
    // SAFETY: game thread (bridge tick); static blueprint function on its default object;
    // `RowName` is an FName copied from Uncrashed's own table.
    if !unsafe { get.invoke(bpl) } || get.get::<bool>("found") != Some(true) {
        return None;
    }
    get.get_bytes("DroneBuild Row")?
        .get(BUILD..BUILD + size)
        .map(<[u8]>::to_vec)
}

#[must_use]
pub fn find<'a>(rows: &'a [Row], row: &str) -> Option<&'a Row> {
    rows.iter().find(|r| r.preset.row == row)
}

/// Turns `pawn` into the official drone `row`: Uncrashed computes the build
/// (`Load Ranked Race Presets`), then applies it (`Set And Apply Drone Settings`).
pub fn apply(ue: &Ue, pawn: UObjectPtr, row: &Row) -> Result<(), &'static str> {
    let c = crate::rates::controller_of(ue, pawn).ok_or("no controller")?;
    let k = ue.class_of(c).ok_or("no controller class")?;
    let field = |name| ue.property(k, name);
    let size = field("RankedRaceSettings")
        .and_then(|p| mem::read::<i32>(p + ue.layout().prop_element_size))
        .ok_or("RankedRaceSettings missing")?;
    if usize::try_from(size) != Ok(DRONE_SETTINGS_SIZE) {
        return Err("DroneSettings changed size");
    }
    let mut load =
        Call::new(ue, k, "Load Ranked Race Presets").ok_or("Load Ranked Race Presets missing")?;
    load.set("RowName", row.fname);
    // Uncrashed keeps its last result when asked again for the row it loaded last (RE notes § 15):
    // forget it, so the preset is always computed.
    if let Some(o) = ue.property_offset(k, "CurrentLoadedRankedRace") {
        // SAFETY: the live controller's FName field, in memory only; `None` is index 0.
        unsafe { ((c.0 + o) as *mut u64).write_unaligned(0) };
    }
    // SAFETY: game thread (bridge tick); `RowName` is an FName copied from Uncrashed's own table.
    if !unsafe { load.invoke(c) } {
        return Err("controller destroyed");
    }
    let at = |name| ue.property_offset(k, name).map(|o| c.0 + o);
    if at("CurrentLoadedRankedRace").and_then(mem::read::<u64>) != Some(row.fname) {
        return Err("preset not loaded by Uncrashed");
    }
    let bsc: Vec<u64> = at("RankedRaceBSC")
        .and_then(|a| {
            let data = mem::ptr(a)?;
            let num = mem::read::<i32>(a + 8)?.clamp(0, 16) as usize;
            (0..num).map(|i| mem::read::<u64>(data + 8 * i)).collect()
        })
        .filter(|b: &Vec<u64>| !b.is_empty())
        .ok_or("no parts for this preset")?;
    let settings = at("RankedRaceSettings")
        .and_then(mem::read::<[u8; DRONE_SETTINGS_SIZE]>)
        .ok_or("RankedRaceSettings unreadable")?;
    let mut set = Call::new(ue, k, "Set And Apply Drone Settings")
        .ok_or("Set And Apply Drone Settings missing")?;
    set.set("BSC_Array", TArrayRaw::of(&bsc));
    set.set("CustomDrone", settings);
    set.set("reset battery state?", true);
    // SAFETY: game thread; arguments are Uncrashed's own values for this preset, `bsc` lives
    // until the end of the call.
    if unsafe { set.invoke(c) } {
        Ok(())
    } else {
        Err("controller destroyed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ue::fake::Fake;
    use crate::ue::layout::{BUILD_26145167, UE427};

    /// An `FText` at `at` whose display string is `s`.
    fn text(f: &mut Fake, at: usize, s: &str) {
        let wide: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
        let chars = f.alloc(2 * wide.len());
        for (i, c) in wide.iter().enumerate() {
            f.put::<u16>(chars + 2 * i, *c);
        }
        let fstring = f.alloc(16);
        f.put::<usize>(fstring, chars);
        f.put::<i32>(fstring + 8, wide.len() as i32);
        let data = f.alloc(16);
        f.put::<usize>(data + 8, fstring);
        f.put::<usize>(at, data);
    }

    #[test]
    fn rows_of_the_table() {
        let mut f = Fake::new();
        let package = f.object(TABLE.split('.').next().unwrap(), 0, 0);
        let table = f.object("DT_DroneBuild_Presets", 0, package);
        let air = f.alloc(0x240);
        text(&mut f, air + BUILD_NAME, "Air 65 II Champion");
        let km = f.alloc(0x240); // no display name: its icon's name stands in
        let icon = f.object("T_KayouMini", 0, 0);
        f.put::<usize>(km + ICON, icon);
        let rows = f.alloc(24 * 3);
        let names = [f.name("air65"), f.name("KM"), f.name("hole")];
        for (i, (n, row)) in names.into_iter().zip([air, km, 0]).enumerate() {
            f.put::<u32>(rows + 24 * i, n);
            f.put::<usize>(rows + 24 * i + 8, row);
        }
        f.put::<usize>(table + ROW_MAP, rows);
        f.put::<i32>(table + ROW_MAP + 8, 3);
        let arr = f.object_array(&[package, table]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        let got = official(&ue);
        let list: Vec<_> = got.iter().map(|r| r.preset.clone()).collect();
        assert_eq!(
            list,
            [
                Preset {
                    row: "air65".into(),
                    name: "Air 65 II Champion".into()
                },
                Preset {
                    row: "KM".into(),
                    name: "Kayou Mini".into()
                },
            ],
            "the row without data is left out"
        );
        assert_eq!(got[1].fname, u64::from(names[1]), "FName kept to load it");
        assert_eq!(find(&got, "KM").map(|r| r.fname), Some(u64::from(names[1])));
        assert!(find(&got, "Military").is_none(), "only listed rows load");
    }

    #[test]
    fn names_from_icons() {
        for (icon, name) in [
            ("T_AIR65Champion", "AIR65 Champion"),
            ("T_AIR75Racing", "AIR75 Racing"),
            ("T_Meteor75", "Meteor75"),
            ("T_KayouMini", "Kayou Mini"),
            ("T_5race", "5race"),
            ("T_MountainSurfer", "Mountain Surfer"),
            ("Plain", "Plain"),
        ] {
            assert_eq!(icon_title(icon), name);
        }
    }

    #[test]
    fn no_table_no_preset() {
        let mut f = Fake::new();
        let arr = f.object_array(&[]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        assert!(official(&ue).is_empty());
    }
}
