// SPDX-License-Identifier: GPL-3.0-or-later
//! Cutting the radio off from the game under **larp**: larp reads gamepads
//! through the SDL in its own folder (`bin\SDL3.dll`, loaded a few seconds
//! after startup), and only through `SDL_GetGamepadAxis` and
//! `SDL_GetGamepadButton` (larp source, `gameinput/sdl.rs`). A detour on
//! each: during flight, the game reads an idle gamepad (axes at 0, nothing
//! pressed). The radio is read by Uncrashed in its own process; the mod only
//! reads the toggle's buttons and axes (`pads.rs`) through larp's SDL, via
//! the joystick interface, which these detours do not touch.
//!
//! The exported functions of `SDL3.dll` are only `jmp [rip + d]` jumps
//! through SDL's table ("dynapi"), which SDL fills on its first call: the
//! detour is placed in the table's slot, and put back if SDL rewrites it
//! (notes § 13).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::hook::HookError;

/// Gamepads idle for the game.
static BLOCKED: AtomicBool = AtomicBool::new(false);
static ORIGINAL_AXIS: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_BUTTON: AtomicUsize = AtomicUsize::new(0);

/// Cuts off (`true`) or gives back (`false`) the SDL gamepads to the game.
pub fn set_blocked(blocked: bool) {
    BLOCKED.store(blocked, Ordering::Release);
}

/// The SDL gamepads are cut off from the game.
#[must_use]
pub fn is_blocked() -> bool {
    BLOCKED.load(Ordering::Acquire)
}

/// `SDL_GetGamepadButton` and `SDL_GetGamepadAxis` as SDL answers them, before the detours
/// (the mod's own reading, for its menu): `None` while not hooked.
#[must_use]
pub fn originals() -> Option<(Button, Axis)> {
    let (b, a) = (
        ORIGINAL_BUTTON.load(Ordering::Acquire),
        ORIGINAL_AXIS.load(Ordering::Acquire),
    );
    // SAFETY: trampolines with SDL's signatures, stored by `install_at`.
    (b != 0 && a != 0).then(|| unsafe {
        (
            std::mem::transmute::<usize, Button>(b),
            std::mem::transmute::<usize, Axis>(a),
        )
    })
}

/// `SDL_GAMEPAD_AXIS_RIGHTX`.
const SDL_GAMEPAD_AXIS_RIGHTX: i32 = 2;

pub type Axis = unsafe extern "C" fn(*mut c_void, i32) -> i16;
pub type Button = unsafe extern "C" fn(*mut c_void, i32) -> bool;

/// `SDL_GetGamepadAxis(gamepad, axis) -> Sint16`.
extern "C" fn axis_detour(gamepad: *mut c_void, axis: i32) -> i16 {
    // SAFETY: trampoline set by `install_at` before the detour is reachable;
    // same signature as the hooked function.
    let original: Axis = unsafe { std::mem::transmute(ORIGINAL_AXIS.load(Ordering::Acquire)) };
    // SAFETY: the caller's arguments, passed as is.
    let value = unsafe { original(gamepad, axis) };
    if BLOCKED.load(Ordering::Acquire) {
        // the idle gamepad, but for the keep-alive nudge (keepalive.rs)
        if axis == SDL_GAMEPAD_AXIS_RIGHTX {
            crate::game::keepalive::right_x()
        } else {
            0
        }
    } else {
        value
    }
}

/// `SDL_GetGamepadButton(gamepad, button) -> bool`.
extern "C" fn button_detour(gamepad: *mut c_void, button: i32) -> bool {
    // SAFETY: as in `axis_detour`.
    let original: Button = unsafe { std::mem::transmute(ORIGINAL_BUTTON.load(Ordering::Acquire)) };
    // SAFETY: the caller's arguments, passed as is.
    let pressed = unsafe { original(gamepad, button) };
    pressed && !BLOCKED.load(Ordering::Acquire)
}

/// The slot of SDL's jump table ("dynapi") through which the exported entry
/// `entry` jumps: `jmp [rip + d]`, with or without the `48` prefix. All of
/// larp's `SDL3.dll` entries are like this (notes § 13).
fn thunk_slot(entry: &[u8; 7], at: usize) -> Option<usize> {
    let (len, disp) = match entry {
        [0x48, 0xff, 0x25, d @ ..] => (7, *d),
        [0xff, 0x25, d0, d1, d2, d3, _] => (6, [*d0, *d1, *d2, *d3]),
        _ => return None,
    };
    Some(
        at.wrapping_add(len)
            .wrapping_add_signed(i32::from_le_bytes(disp) as isize),
    )
}

/// A hooked slot of SDL's table, and where to store what it pointed to.
struct SlotHook {
    slot: usize,
    detour: usize,
    original: &'static AtomicUsize,
}

/// The hooked slots, rechecked by [`keep_slots`].
static SLOTS: std::sync::Mutex<Vec<SlotHook>> = std::sync::Mutex::new(Vec::new());

/// Makes the slot writable (a data table: already the case).
#[cfg(windows)]
fn make_writable(slot: usize) -> Result<(), HookError> {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualProtect,
        VirtualQuery,
    };
    // SAFETY: querying an address, structure is ours.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
    if unsafe { VirtualQuery(slot as *const c_void, &raw mut info, size) } != size {
        return Err(HookError::Unsupported {
            name: "SDL3!dynapi",
            why: format!("slot {slot:#x} not writable"),
        });
    }
    if info.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0 {
        return Ok(());
    }
    let mut old = 0;
    // SAFETY: an 8-byte slot of a loaded module.
    if unsafe { VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &raw mut old) } == 0 {
        return Err(HookError::Unsupported {
            name: "SDL3!dynapi",
            why: format!("slot {slot:#x} not writable"),
        });
    }
    Ok(())
}

/// Puts the detour back into every slot SDL has rewritten (its
/// initialization fills the table on the first call); returns the number of
/// slots put back.
pub fn keep_slots() -> usize {
    let slots = SLOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut rewritten = 0;
    for hook in slots.iter() {
        // SAFETY: aligned slot of an SDL table, made writable by
        // `install_at`; SDL stays loaded.
        let slot = unsafe { &*(hook.slot as *const AtomicUsize) };
        let target = slot.load(Ordering::Acquire);
        if target != hook.detour {
            // the original first: the detour can be called as soon as it is written
            hook.original.store(target, Ordering::Release);
            slot.store(hook.detour, Ordering::Release);
            rewritten += 1;
        }
    }
    rewritten
}

/// Installs the two detours on these functions (all or nothing): through
/// their slot if they are jumps of SDL's table, in their code otherwise.
pub fn install_at(axis: usize, button: usize) -> Result<(), HookError> {
    let read = |at: usize| {
        // SAFETY: entry of a loaded function, at least 7 bytes of code.
        unsafe { std::ptr::read_unaligned(at as *const [u8; 7]) }
    };
    if let (Some(axis_slot), Some(button_slot)) = (
        thunk_slot(&read(axis), axis),
        thunk_slot(&read(button), button),
    ) {
        #[cfg(windows)]
        {
            make_writable(axis_slot)?;
            make_writable(button_slot)?;
        }
        let mut slots = SLOTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slots.retain(|h| h.slot != axis_slot && h.slot != button_slot);
        slots.push(SlotHook {
            slot: axis_slot,
            detour: axis_detour as *const () as usize,
            original: &ORIGINAL_AXIS,
        });
        slots.push(SlotHook {
            slot: button_slot,
            detour: button_detour as *const () as usize,
            original: &ORIGINAL_BUTTON,
        });
        drop(slots);
        keep_slots();
        return Ok(());
    }
    use crate::hook::{HookSpec, install_all};
    install_all(
        |va| va as usize,
        &[
            HookSpec {
                name: "SDL3!SDL_GetGamepadAxis",
                preferred_va: axis as u64,
                prologue: &[],
                detour: axis_detour as *const () as usize,
                original: &ORIGINAL_AXIS,
            },
            HookSpec {
                name: "SDL3!SDL_GetGamepadButton",
                preferred_va: button as u64,
                prologue: &[],
                detour: button_detour as *const () as usize,
                original: &ORIGINAL_BUTTON,
            },
        ],
    )
}

/// Installs the detours in `SDL3.dll`, if it is loaded: `Ok(false)`
/// otherwise (Darner, or larp before its gamepads).
#[cfg(windows)]
pub fn install() -> Result<bool, HookError> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let name: Vec<u16> = "SDL3.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: zero-terminated string; handle not owned, the DLL stays loaded
    // (larp only frees it on exit).
    let (axis, button) = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return Ok(false);
        }
        let (Some(axis), Some(button)) = (
            GetProcAddress(module, c"SDL_GetGamepadAxis".as_ptr().cast()),
            GetProcAddress(module, c"SDL_GetGamepadButton".as_ptr().cast()),
        ) else {
            return Ok(false);
        };
        (axis as usize, button as usize)
    };
    install_at(axis, button).map(|()| true)
}

/// Interval between two searches for `SDL3.dll`.
const WATCH_POLL: std::time::Duration = std::time::Duration::from_millis(250);
/// larp loads it within a few seconds; beyond that, the launcher has none.
const WATCH_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(120);

/// On its own thread: waits for `SDL3.dll` to be loaded, then installs the
/// detours (once).
#[cfg(windows)]
pub fn watch() {
    let spawned = std::thread::Builder::new()
        .name("ucb-gta6-sdl".into())
        .spawn(|| {
            let start = std::time::Instant::now();
            while start.elapsed() < WATCH_GIVE_UP {
                match install() {
                    Ok(true) => {
                        tracing::info!("SDL gamepads (larp): cut off from the game during flight");
                        // SDL fills its jump table on its first call: the
                        // detour is put back if it was overwritten
                        loop {
                            std::thread::sleep(WATCH_POLL);
                            if keep_slots() > 0 {
                                tracing::info!(
                                    "SDL gamepads (larp): SDL table rewritten, detours put back"
                                );
                            }
                        }
                    }
                    Ok(false) => std::thread::sleep(WATCH_POLL),
                    Err(e) => {
                        tracing::error!("SDL gamepads (larp) not cut off from the game: {e}");
                        return;
                    }
                }
            }
            tracing::info!(
                "SDL3.dll missing: the launcher reads gamepads another way (Darner: XInput)"
            );
        });
    if let Err(e) = spawned {
        tracing::error!("SDL gamepads: search thread not started: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[inline(never)]
    extern "C" fn fake_axis(gamepad: *mut c_void, axis: i32) -> i16 {
        black_box(gamepad);
        black_box(1000i16.wrapping_add(axis as i16))
    }

    #[inline(never)]
    extern "C" fn fake_button(gamepad: *mut c_void, button: i32) -> bool {
        black_box(gamepad);
        black_box(button) >= 0
    }

    /// The two hooked functions return the real values outside flight, an
    /// idle gamepad in flight.
    #[test]
    fn flight_gives_the_game_a_pad_at_rest() {
        let axis: extern "C" fn(*mut c_void, i32) -> i16 = black_box(fake_axis);
        let button: extern "C" fn(*mut c_void, i32) -> bool = black_box(fake_button);
        let _t = crate::game::input_block::TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        install_at(axis as usize, button as usize).expect("detours installed");
        let pad = std::ptr::dangling_mut::<c_void>();

        set_blocked(false);
        assert_eq!(axis(pad, 2), 1002);
        assert!(button(pad, 0));

        set_blocked(true);
        assert_eq!(axis(pad, 2), 0);
        assert!(!button(pad, 0));

        set_blocked(false);
        assert_eq!(axis(pad, 3), 1003);
        assert!(button(pad, 1));
    }

    // those of the hooked-code test are modified by it: kept separate
    #[inline(never)]
    extern "C" fn sdl_axis(gamepad: *mut c_void, axis: i32) -> i16 {
        black_box(gamepad);
        black_box(1000i16.wrapping_add(axis as i16))
    }

    #[inline(never)]
    extern "C" fn sdl_button(gamepad: *mut c_void, button: i32) -> bool {
        black_box(gamepad);
        black_box(button) >= 0
    }

    #[inline(never)]
    extern "C" fn fake_axis_after_init(gamepad: *mut c_void, axis: i32) -> i16 {
        black_box(gamepad);
        black_box(2000i16.wrapping_add(axis as i16))
    }

    /// Two entries like those of `SDL3.dll`: `jmp [rip + d]` (`48 FF 25`)
    /// through a jump table, in an executable page of their own.
    struct Thunks {
        page: *mut u8,
    }

    impl Thunks {
        const SLOTS: usize = 0x100;

        fn new(targets: [usize; 2]) -> Self {
            use windows_sys::Win32::System::Memory::{
                MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
            };
            // SAFETY: brand-new page, written before any call.
            unsafe {
                let page = VirtualAlloc(
                    std::ptr::null(),
                    0x1000,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
                .cast::<u8>();
                assert!(!page.is_null());
                for (i, target) in targets.into_iter().enumerate() {
                    let entry = page.add(0x20 * i);
                    let slot = page.add(Self::SLOTS + 8 * i);
                    let disp = (slot as isize - (entry as isize + 7)) as i32;
                    std::ptr::copy_nonoverlapping([0x48, 0xff, 0x25].as_ptr(), entry, 3);
                    std::ptr::copy_nonoverlapping(disp.to_le_bytes().as_ptr(), entry.add(3), 4);
                    slot.cast::<usize>().write(target);
                }
                Self { page }
            }
        }

        fn entry(&self, i: usize) -> usize {
            self.page as usize + 0x20 * i
        }

        /// What SDL's initialization does: the table rewritten.
        fn rewrite(&self, i: usize, target: usize) {
            // SAFETY: aligned slot of the page.
            unsafe {
                self.page
                    .add(Self::SLOTS + 8 * i)
                    .cast::<AtomicUsize>()
                    .as_ref()
                    .unwrap()
                    .store(target, Ordering::Release)
            };
        }
    }

    /// The two entries of larp's `SDL3.dll` jump through a slot of its image
    /// (nothing to check if larp is not installed).
    #[test]
    fn larp_sdl_entries_jump_through_a_slot() {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let path = std::path::Path::new(&local).join(r"CNF-Larp\bin\SDL3.dll");
        if !path.is_file() {
            return;
        }
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: zero-terminated path; the DLL stays loaded.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        assert!(!module.is_null());
        for name in [c"SDL_GetGamepadAxis", c"SDL_GetGamepadButton"] {
            // SAFETY: zero-terminated name, module loaded.
            let entry =
                unsafe { GetProcAddress(module, name.as_ptr().cast()) }.expect("exported") as usize;
            // SAFETY: at least 7 bytes of code at the entry.
            let bytes = unsafe { std::ptr::read_unaligned(entry as *const [u8; 7]) };
            let slot = thunk_slot(&bytes, entry).expect("jump through the table");
            assert!(
                slot > module as usize && slot < module as usize + 0x100_0000,
                "{name:?}: slot {slot:#x}"
            );
        }
    }

    /// Under larp, the exported functions jump through SDL's table: the slot
    /// is hooked, and hooked again if SDL rewrites it.
    #[test]
    fn dynapi_thunks_are_hooked_through_their_slot() {
        let thunks = Thunks::new([
            sdl_axis as *const () as usize,
            sdl_button as *const () as usize,
        ]);
        // SAFETY: entries written by `Thunks::new`, same signatures.
        let axis: extern "C" fn(*mut c_void, i32) -> i16 =
            unsafe { std::mem::transmute(thunks.entry(0)) };
        let button: extern "C" fn(*mut c_void, i32) -> bool =
            unsafe { std::mem::transmute(thunks.entry(1)) };
        let _t = crate::game::input_block::TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        install_at(thunks.entry(0), thunks.entry(1)).expect("detours installed");
        let pad = std::ptr::dangling_mut::<c_void>();

        set_blocked(false);
        assert_eq!(axis(pad, 2), 1002);
        assert!(button(pad, 0));
        set_blocked(true);
        assert_eq!(axis(pad, 2), 0);
        assert!(!button(pad, 0));

        // SDL initializes: the table points to its real functions
        thunks.rewrite(0, fake_axis_after_init as *const () as usize);
        keep_slots();
        assert_eq!(axis(pad, 2), 0);
        set_blocked(false);
        assert_eq!(axis(pad, 2), 2002);
        assert!(button(pad, 0));
    }
}
