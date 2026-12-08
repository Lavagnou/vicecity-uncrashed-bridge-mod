// SPDX-License-Identifier: GPL-3.0-or-later
//! Game addresses (build 1.0.2.1, image `darner-image-b99f876b74d4a77f` or
//! `larp-image-b99f876b74d4a77f`, same bytes at the mod's addresses), as VAs
//! at the preferred base `0x140000000`. Each constant points to its section
//! of `docs/re-notes.md`.

/// Publication of the final camera frame, once per game frame (`rcx`: the
/// frame, see [`frame`]). Modifying it on entry changes what the game
/// renders and what it loads around. Notes § 1 and § 2.
pub const CAM_FRAME_PUBLISH: u64 = 0x1_40f5_1cb0;
/// `push rsi ; push rdi ; sub rsp, 0xf8`. Notes § 1.
pub const CAM_FRAME_PUBLISH_PROLOGUE: &[u8] =
    &[0x56, 0x57, 0x48, 0x81, 0xec, 0xf8, 0x00, 0x00, 0x00];

/// The camera frame passed to [`CAM_FRAME_PUBLISH`]: four rows of
/// `f32 × 4` (right, forward, up, position; the 4th component is ignored),
/// then the optics. World: Z up, right-handed, meters. Notes § 2 and § 3.
pub mod frame {
    /// Right axis of the camera (`f32 × 3`).
    pub const RIGHT: usize = 0x00;
    /// Viewing axis (`f32 × 3`).
    pub const FORWARD: usize = 0x10;
    /// Up axis of the image (`f32 × 3`).
    pub const UP: usize = 0x20;
    /// Position (`f32 × 3`), in meters.
    pub const POSITION: usize = 0x30;
    /// **Vertical** FOV, in degrees (`f32`).
    pub const VFOV_DEG: usize = 0x50;
    /// Near plane, in meters (`f32`, 0.05 observed).
    pub const NEAR: usize = 0x54;
    /// Far plane, in meters (`f32`, 800 observed).
    pub const FAR: usize = 0x58;
}

/// Maximum vertical FOV: the game brings any larger value back to 130°
/// (150.6° horizontal in 16:9). Notes § 4.
pub const VFOV_MAX_DEG: f32 = 130.0;

/// Pointer to the local player's `CPed`; null during a load.
/// Notes § 5 and § 6.
pub const LOCAL_PLAYER: u64 = 0x1_4ab5_6e38;

/// Entity virtual "get absolute position" (`[this + 0xf0]` cache, else computed from the
/// cell and the position within it); slot [`crate::game::game_move::GET_ABSOLUTE_POSITION_SLOT`].
pub const GET_ABSOLUTE_POSITION: u64 = 0x1_450b_6bf0;
/// Entity virtual "set position (absolute point, update world, update physics, warp)": the
/// override most entities use (base call, then notifications), then the base one.
pub const SET_POSITION: [u64; 2] = [0x1_41a5_7430, 0x1_452a_e150];
/// Frame of the `CPed` (same layout as [`frame`]: right, forward, up,
/// position) at this offset in the `CPed`. Notes § 5.
pub const PED_MATRIX: usize = 0x40;

/// Game pauses (Darner, `mousehook.rs`): non-zero bytes when the game is
/// paused. Notes § 6.
pub const USER_PAUSE: u64 = 0x1_4abb_e2e0;
/// See [`USER_PAUSE`].
pub const MENU_PAUSE: u64 = 0x1_4abb_e2e1;
/// See [`USER_PAUSE`].
pub const SYS_PAUSE: u64 = 0x1_4744_6278;
/// Non-zero `u32` when the game is paused. Notes § 6.
pub const EXTRA_PAUSE: u64 = 0x1_4745_3ed0;

/// Environment variable re-read by Darner on every gamepad poll (every
/// 8 ms): `0` makes it ignore generic HID gamepads, including the radio in
/// USB joystick mode. Notes § 7.
pub const DARNER_GENERIC_PADS: &str = "DARNER_GENERIC_PADS";

/// All the mod's VAs, for the test that they belong to the image.
pub const ALL_VAS: &[u64] = &[
    CAM_FRAME_PUBLISH,
    GET_ABSOLUTE_POSITION,
    SET_POSITION[0],
    SET_POSITION[1],
    LOCAL_PLAYER,
    USER_PAUSE,
    MENU_PAUSE,
    SYS_PAUSE,
    EXTRA_PAUSE,
    STATIC_BOUNDS,
    COMPOSITE_VTABLE,
    GEOMETRY_VTABLE,
    BVH_VTABLE,
    PRIMITIVE_VTABLES[0],
    PRIMITIVE_VTABLES[1],
    PRIMITIVE_VTABLES[2],
    PRIMITIVE_VTABLES[3],
    PRIMITIVE_VTABLES[4],
    PRIMITIVE_VTABLES[5],
    PRIMITIVE_VTABLES[6],
    PRIMITIVE_VTABLES[7],
    LEVEL_HOLDER,
    LEVEL_VTABLE,
];

/// `StaticBounds` store: the loaded map collisions, one slot per collision
/// file (phase 3). Notes § 11.
pub const STATIC_BOUNDS: u64 = 0x1_4aad_3d98;

/// Vtable of a composite bound (type 6).
pub const COMPOSITE_VTABLE: u64 = 0x1_4667_b360;
/// Vtable of a geometry bound (type 5).
pub const GEOMETRY_VTABLE: u64 = 0x1_4667_b160;
/// Vtable of a BVH bound (type 4): same layout as a geometry (vehicle
/// bodies).
pub const BVH_VTABLE: u64 = 0x1_4667_b510;
/// Vtables of the primitive bounds seen in object composites (types 0, 1,
/// 2, 3, 8, 9, 13, 14: spheres, capsules, boxes, wheels…): only their local
/// bounding box is read, except for wheels (type 8).
pub const PRIMITIVE_VTABLES: [u64; 8] = [
    0x1_4667_b950,
    0x1_4667_b290,
    0x1_4667_bba0,
    0x1_4667_b090,
    0x1_4667_b440,
    0x1_4667_c1b0,
    0x1_4667_baa0,
    0x1_4667_bc70,
];

/// Global: pointer to the physics manager, whose first field is the
/// physics level (all the loaded solid objects).
pub const LEVEL_HOLDER: u64 = 0x1_4a95_dee0;
/// Vtable of the physics level, to recognise it.
pub const LEVEL_VTABLE: u64 = 0x1_4662_28f0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{PREFERRED_BASE, pe_image_size, pe_preferred_base};

    /// Game images prepared by Darner and by larp (same build): each one
    /// present is checked.
    const CACHED_IMAGES: &[&str] = &[
        r"darner\cache\images\native-2560x1440-upscaler-performance-sdr-s\darner-image-b99f876b74d4a77f.dll",
        r"CNF-Larp\cache\images\larp-image-b99f876b74d4a77f.dll",
    ];

    /// In the image file, an entity table holds "get absolute position" at its slot (39 code
    /// pointers before it, then the table's start) and "set position" 8 slots further.
    /// Skipped if there is no cache.
    #[test]
    fn set_position_slot_in_the_entity_tables() {
        use crate::game::game_move::{GET_ABSOLUTE_POSITION_SLOT, SET_POSITION_SLOT};
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let path = std::path::PathBuf::from(local).join(CACHED_IMAGES[1]);
        let Ok(file) = std::fs::read(&path) else {
            eprintln!("cached image missing: {}", path.display());
            return;
        };
        // the first section is the code
        let lfanew = u32::from_le_bytes(file[0x3c..0x40].try_into().unwrap()) as usize;
        let optional_size =
            u16::from_le_bytes(file[lfanew + 20..lfanew + 22].try_into().unwrap()) as usize;
        let s = &file[lfanew + 24 + optional_size..];
        let u = |o: usize| u64::from(u32::from_le_bytes(s[o..o + 4].try_into().unwrap()));
        let code = PREFERRED_BASE + u(12)..PREFERRED_BASE + u(12) + u(8);
        let q = |o: usize| u64::from_le_bytes(file[o..o + 8].try_into().unwrap());
        let mut tables = 0;
        for o in (8 * 48..file.len() - 8 * 16).step_by(8) {
            if q(o) != GET_ABSOLUTE_POSITION
                || !SET_POSITION
                    .contains(&q(o + 8 * (SET_POSITION_SLOT - GET_ABSOLUTE_POSITION_SLOT)))
            {
                continue;
            }
            let before = (1..=GET_ABSOLUTE_POSITION_SLOT).all(|k| code.contains(&q(o - 8 * k)));
            let start = !code.contains(&q(o - 8 * (GET_ABSOLUTE_POSITION_SLOT + 1)));
            if before && start {
                tables += 1;
            }
        }
        assert!(tables > 0, "no entity table with the expected slots");
    }

    /// Every VA falls within every image of the launchers' cache, and the
    /// expected prologue is in the file. Skipped if there is no cache.
    #[test]
    fn addresses_are_in_image() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let mut checked = 0;
        for image in CACHED_IMAGES {
            let path = std::path::PathBuf::from(&local).join(image);
            let Ok(file) = std::fs::read(&path) else {
                eprintln!("cached image missing: {}", path.display());
                continue;
            };
            check_image(&file);
            checked += 1;
        }
        eprintln!("{checked} image(s) checked");
    }

    fn check_image(file: &[u8]) {
        assert_eq!(pe_preferred_base(file), Some(PREFERRED_BASE));
        let size = pe_image_size(file).unwrap() as u64;
        for &va in ALL_VAS {
            assert!(
                (PREFERRED_BASE..PREFERRED_BASE + size).contains(&va),
                "{va:#x} outside the image"
            );
        }
        // prologue bytes, via the section table (VA -> file offset)
        let lfanew = u32::from_le_bytes(file[0x3c..0x40].try_into().unwrap()) as usize;
        let sections = u16::from_le_bytes(file[lfanew + 6..lfanew + 8].try_into().unwrap());
        let optional_size =
            u16::from_le_bytes(file[lfanew + 20..lfanew + 22].try_into().unwrap()) as usize;
        let table = lfanew + 24 + optional_size;
        let rva = CAM_FRAME_PUBLISH - PREFERRED_BASE;
        let offset = (0..sections as usize)
            .map(|i| &file[table + 40 * i..table + 40 * (i + 1)])
            .find_map(|s| {
                let u = |o: usize| u32::from_le_bytes(s[o..o + 4].try_into().unwrap()) as u64;
                let (va, size, raw) = (u(12), u(8).max(u(16)), u(20));
                (va..va + size)
                    .contains(&rva)
                    .then(|| (rva - va + raw) as usize)
            })
            .expect("VA in a section");
        assert_eq!(
            &file[offset..offset + CAM_FRAME_PUBLISH_PROLOGUE.len()],
            CAM_FRAME_PUBLISH_PROLOGUE
        );
    }
}
