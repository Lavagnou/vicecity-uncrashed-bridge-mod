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

/// `void SetFocusPosAndVel(const float4* pos, const float4* vel)` (both 16-aligned, absolute
/// world): the world (map, collisions, population) streams around this point instead of the
/// player, until cleared (focus mode 2). Notes § 17.
pub const FOCUS_SET: u64 = 0x1_4275_ff60;
/// `mov dword [rip+X], 2 ; vmovaps xmm0, [rcx] ; vmovaps [rip+Y], xmm0`: X is [`FOCUS_STATE`].
pub const FOCUS_SET_CODE: &[u8] = &[
    0xc7, 0x05, 0xb6, 0x6f, 0x3f, 0x08, 0x02, 0x00, 0x00, 0x00, 0xc5, 0xf8, 0x28, 0x01, 0xc5, 0xf8,
    0x29, 0x05, 0xba, 0x6f, 0x3f, 0x08,
];
/// `void ClearFocus()`: the world streams around the player again (focus mode 0).
pub const FOCUS_CLEAR: u64 = 0x1_4588_5500;
/// `mov dword [rip+X], 0 ; ret`: X is [`FOCUS_STATE`].
pub const FOCUS_CLEAR_CODE: &[u8] = &[0xc7, 0x05, 0x16, 0x1a, 0x2d, 0x05, 0, 0, 0, 0, 0xc3];
/// The streaming focus: `u32` mode (0 player, 1 entity, 2 position), `u32` entity handle, the
/// position (`f32 × 4`) at +0x10 and the velocity at +0x20. Notes § 17.
pub const FOCUS_STATE: u64 = 0x1_4ab5_6f20;

/// The UI draw list: `{u32 capacity, u32 count, Component** items}`; each frame the game
/// draws the movie components it holds, in order. Notes § 18.
pub const UI_DRAW_LIST: u64 = 0x1_474f_76a8;
/// The draw list's recursive lock (taken by [`UI_DRAW_REGISTER`] and [`UI_DRAW_UNREGISTER`]).
pub const UI_DRAW_LIST_LOCK: u64 = 0x1_474f_7688;
/// `void Register(component, u8 flag)`: puts a movie component on the draw list.
pub const UI_DRAW_REGISTER: u64 = 0x1_4102_d7c0;
/// `push r14 ; push rsi ; push rdi ; push rbx ; sub rsp, 0x38 ; mov rsi, rcx ;
/// lea rcx, [rip+lock]`.
pub const UI_DRAW_REGISTER_CODE: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 0xb5,
    0x9e, 0x4c, 0x06,
];
/// `void Unregister(component)`: takes a movie component off the draw list.
pub const UI_DRAW_UNREGISTER: u64 = 0x1_4102_d8e0;
/// `push rsi ; push rdi ; sub rsp, 0x28 ; mov rsi, rcx ; lea rcx, [rip+lock] ; call Enter ;
/// mov edi, [rip+count]`.
pub const UI_DRAW_UNREGISTER_CODE: &[u8] = &[
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 0x98, 0x9d, 0x4c, 0x06,
    0xe8, 0x4b, 0x72, 0xfd, 0xfe, 0x8b, 0x3d, 0xb1, 0x9d, 0x4c, 0x06,
];
/// `void Enter(lock)` of the game's recursive locks.
pub const LOCK_ENTER: u64 = 0x1_4000_4b40;
/// Its first instructions (pushes, `sub rsp, 0x28`, the owner and thread reads).
pub const LOCK_ENTER_CODE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c, 0x48,
    0x8b, 0x19,
];
/// `void Leave(lock)`.
pub const LOCK_LEAVE: u64 = 0x1_44d9_dab0;
/// `mov rax, [rcx] ; dec dword [rcx+0x10] ; jnz`.
pub const LOCK_LEAVE_CODE: &[u8] = &[0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a];
/// The class (virtual table) of a movie component, the thing the draw list holds.
pub const UI_MOVIE_COMPONENT_VTABLE: u64 = 0x1_461b_4fa0;
/// In a movie component: `char*` name in the game's UI data ("hud", "minimap"...).
pub const UI_COMPONENT_NAME: usize = 184;
/// In a movie component: the `u8` flag it is registered with.
pub const UI_COMPONENT_REGISTER_FLAG: usize = 205;

/// `u8`: non-zero, the game refuses its autosaves (the autosave command checks it before
/// queueing one). Notes § 19.
pub const SAVING_OFF: u64 = 0x1_49df_77c0;
/// The autosave request the autosave command calls: `call busy ; test al, al ; jne refuse ;
/// ...` then `cmp byte [rip+X], 0` with X [`SAVING_OFF`] (checked at +0x27).
pub const AUTOSAVE_REQUEST: u64 = 0x1_4448_17f0;
/// `cmp byte [rip+X], 0 ; je` at [`AUTOSAVE_REQUEST`] + 0x27: X is [`SAVING_OFF`].
pub const AUTOSAVE_REQUEST_CHECK: (usize, &[u8]) =
    (0x27, &[0x80, 0x3d, 0xa2, 0x5f, 0x97, 0x05, 0x00, 0x74]);

/// Code checked before the mod calls or relies on it: (VA, bytes there).
pub const CHECKED_CODE: &[(u64, &[u8])] = &[
    (CAM_FRAME_PUBLISH, CAM_FRAME_PUBLISH_PROLOGUE),
    (FOCUS_SET, FOCUS_SET_CODE),
    (FOCUS_CLEAR, FOCUS_CLEAR_CODE),
    (UI_DRAW_REGISTER, UI_DRAW_REGISTER_CODE),
    (UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE),
    (LOCK_ENTER, LOCK_ENTER_CODE),
    (LOCK_LEAVE, LOCK_LEAVE_CODE),
    (
        AUTOSAVE_REQUEST + AUTOSAVE_REQUEST_CHECK.0 as u64,
        AUTOSAVE_REQUEST_CHECK.1,
    ),
];

/// All the mod's VAs, for the test that they belong to the image.
pub const ALL_VAS: &[u64] = &[
    FOCUS_SET,
    FOCUS_CLEAR,
    FOCUS_STATE,
    UI_DRAW_LIST,
    UI_DRAW_LIST_LOCK,
    UI_DRAW_REGISTER,
    UI_DRAW_UNREGISTER,
    LOCK_ENTER,
    LOCK_LEAVE,
    UI_MOVIE_COMPONENT_VTABLE,
    SAVING_OFF,
    AUTOSAVE_REQUEST,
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
        r"CNF-Larp-Community\cache\images\larp-image-b99f876b74d4a77f.dll",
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
        let Some(file) = CACHED_IMAGES[1..]
            .iter()
            .find_map(|image| std::fs::read(std::path::PathBuf::from(&local).join(image)).ok())
        else {
            eprintln!("no cached larp image");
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
        // code bytes, via the section table (VA -> file offset)
        let lfanew = u32::from_le_bytes(file[0x3c..0x40].try_into().unwrap()) as usize;
        let sections = u16::from_le_bytes(file[lfanew + 6..lfanew + 8].try_into().unwrap());
        let optional_size =
            u16::from_le_bytes(file[lfanew + 20..lfanew + 22].try_into().unwrap()) as usize;
        let table = lfanew + 24 + optional_size;
        for &(va, bytes) in CHECKED_CODE {
            let rva = va - PREFERRED_BASE;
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
                &file[offset..offset + bytes.len()],
                bytes,
                "code at {va:#x}"
            );
        }
    }

    /// The target of a `rip`-relative operand: `disp` at `at` (bytes into the code at `va`),
    /// the instruction ending `end` bytes into it.
    fn rip_target(va: u64, code: &[u8], at: usize, end: usize) -> u64 {
        let disp = i32::from_le_bytes(code[at..at + 4].try_into().unwrap());
        (va + end as u64).wrapping_add_signed(i64::from(disp))
    }

    /// The globals the mod reads are the ones the checked code uses.
    #[test]
    fn checked_code_points_at_the_globals() {
        // mov dword [rip+X], imm32: disp at 2, the instruction is 10 bytes
        assert_eq!(rip_target(FOCUS_SET, FOCUS_SET_CODE, 2, 10), FOCUS_STATE);
        assert_eq!(
            rip_target(FOCUS_CLEAR, FOCUS_CLEAR_CODE, 2, 10),
            FOCUS_STATE
        );
        // lea rcx, [rip+X]: 7 bytes, after 12 and 9 bytes of prologue
        assert_eq!(
            rip_target(UI_DRAW_REGISTER, UI_DRAW_REGISTER_CODE, 15, 19),
            UI_DRAW_LIST_LOCK
        );
        assert_eq!(
            rip_target(UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE, 12, 16),
            UI_DRAW_LIST_LOCK
        );
        // call Enter (e8 rel32, ends at 21), then mov edi, [rip+count] (ends at 27)
        assert_eq!(
            rip_target(UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE, 17, 21),
            LOCK_ENTER
        );
        assert_eq!(
            rip_target(UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE, 23, 27),
            UI_DRAW_LIST + 4
        );
        // cmp byte [rip+X], 0: disp at 2, 7 bytes
        let (off, code) = AUTOSAVE_REQUEST_CHECK;
        assert_eq!(
            rip_target(AUTOSAVE_REQUEST + off as u64, code, 2, 7),
            SAVING_OFF
        );
    }

    /// The code of every image of the cache, read from the file, as the mod checks it in
    /// memory. Skipped if there is no cache.
    #[test]
    fn checked_code_in_the_cached_images() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let found = CACHED_IMAGES
            .iter()
            .filter_map(|image| std::fs::read(std::path::PathBuf::from(&local).join(image)).ok())
            .inspect(|file| check_image(file))
            .count();
        eprintln!("{found} image(s) checked");
    }
}
