// SPDX-License-Identifier: GPL-3.0-or-later
//! Gamepads and radios, read through the joystick interface of larp's SDL
//! (`bin\SDL3.dll`, already loaded by larp): only for the FPV mode toggle.
//! The detours in `game/sdl_pads.rs` only touch the gamepad interface, the
//! one larp reads for the game.

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Mutex;

pub use crate::binding::PadSnapshot;

type GetJoysticks = unsafe extern "C" fn(*mut c_int) -> *mut u32;
type OpenJoystick = unsafe extern "C" fn(u32) -> *mut c_void;
type GetName = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type GetCount = unsafe extern "C" fn(*mut c_void) -> c_int;
type GetAxis = unsafe extern "C" fn(*mut c_void, c_int) -> i16;
type GetButton = unsafe extern "C" fn(*mut c_void, c_int) -> bool;
type Free = unsafe extern "C" fn(*mut c_void);
type Proc = unsafe extern "system" fn() -> isize;

/// SDL3's joystick functions.
#[derive(Clone, Copy)]
pub struct Api {
    get_joysticks: GetJoysticks,
    open: OpenJoystick,
    name: GetName,
    num_axes: GetCount,
    num_buttons: GetCount,
    axis: GetAxis,
    button: GetButton,
    free: Free,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

impl Api {
    /// The functions of the SDL3 module already loaded in the process (larp).
    #[must_use]
    pub fn from_loaded() -> Option<Api> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        // SAFETY: zero-terminated name; module not unloaded by larp.
        let module = unsafe { GetModuleHandleW(wide("SDL3.dll").as_ptr()) };
        (!module.is_null())
            .then(|| Api::from_module(module))
            .flatten()
    }

    /// Loads `dll` (tests) and reads its functions.
    #[must_use]
    pub fn load(dll: &Path) -> Option<Api> {
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let path = wide(&dll.to_string_lossy());
        // SAFETY: zero-terminated path.
        let module = unsafe { LoadLibraryW(path.as_ptr()) };
        (!module.is_null())
            .then(|| Api::from_module(module))
            .flatten()
    }

    fn from_module(module: windows_sys::Win32::Foundation::HMODULE) -> Option<Api> {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        let get = |name: &CStr| {
            // SAFETY: module loaded, zero-terminated name.
            unsafe { GetProcAddress(module, name.as_ptr().cast()) }
        };
        // SAFETY: signatures of SDL3's joystick API.
        unsafe {
            Some(Api {
                get_joysticks: std::mem::transmute::<Proc, GetJoysticks>(get(c"SDL_GetJoysticks")?),
                open: std::mem::transmute::<Proc, OpenJoystick>(get(c"SDL_OpenJoystick")?),
                name: std::mem::transmute::<Proc, GetName>(get(c"SDL_GetJoystickName")?),
                num_axes: std::mem::transmute::<Proc, GetCount>(get(c"SDL_GetNumJoystickAxes")?),
                num_buttons: std::mem::transmute::<Proc, GetCount>(get(
                    c"SDL_GetNumJoystickButtons",
                )?),
                axis: std::mem::transmute::<Proc, GetAxis>(get(c"SDL_GetJoystickAxis")?),
                button: std::mem::transmute::<Proc, GetButton>(get(c"SDL_GetJoystickButton")?),
                free: std::mem::transmute::<Proc, Free>(get(c"SDL_free")?),
            })
        }
    }
}

/// SDL axis (−32768 to 32767) scaled to −1..1.
#[must_use]
pub fn axis_unit(v: i16) -> f32 {
    (f32::from(v) / 32767.0).clamp(-1.0, 1.0)
}

/// Joysticks opened once (SDL counts opens; larp keeps its own).
struct Opened {
    api: Option<Api>,
    tried: bool,
    handles: BTreeMap<u32, usize>,
}

static OPENED: Mutex<Opened> = Mutex::new(Opened {
    api: None,
    tried: false,
    handles: BTreeMap::new(),
});

/// The state of each joystick as seen by larp's SDL; SDL3 absent: none.
#[must_use]
pub fn snapshot() -> Vec<PadSnapshot> {
    let Ok(mut o) = OPENED.lock() else {
        return Vec::new();
    };
    if !o.tried {
        o.tried = true;
        o.api = Api::from_loaded();
        if o.api.is_none() {
            tracing::info!("larp's SDL3 absent: gamepads and radios not read by the mod");
        }
    }
    let Some(api) = o.api else { return Vec::new() };
    let mut out = Vec::new();
    // SAFETY: SDL3 functions; id array freed by SDL_free; handles kept open
    // for the whole session.
    unsafe {
        let mut count: c_int = 0;
        let ids = (api.get_joysticks)(&mut count);
        if ids.is_null() {
            return out;
        }
        let list: Vec<u32> = std::slice::from_raw_parts(ids, count.max(0) as usize).to_vec();
        (api.free)(ids.cast());
        for id in list {
            let handle = match o.handles.get(&id) {
                Some(&h) => h as *mut c_void,
                None => {
                    let h = (api.open)(id);
                    if h.is_null() {
                        continue;
                    }
                    o.handles.insert(id, h as usize);
                    h
                }
            };
            let name = (api.name)(handle);
            let device = if name.is_null() {
                format!("joystick {id}")
            } else {
                CStr::from_ptr(name).to_string_lossy().into_owned()
            };
            let axes = (0..(api.num_axes)(handle).max(0))
                .map(|i| axis_unit((api.axis)(handle, i)))
                .collect();
            let buttons = (0..(api.num_buttons)(handle).max(0))
                .map(|i| (api.button)(handle, i))
                .collect();
            out.push(PadSnapshot {
                device,
                axes,
                buttons,
            });
        }
    }
    out
}

/// SDL3's gamepad functions, for the menu.
#[derive(Clone, Copy)]
struct GamepadApi {
    get_gamepads: GetJoysticks,
    open: OpenJoystick,
    button: GetButton,
    axis: GetAxis,
    free: Free,
}

struct OpenedGamepads {
    api: Option<GamepadApi>,
    /// When SDL3 was last looked for (larp loads it seconds after the game starts).
    tried_at: Option<std::time::Instant>,
    handles: BTreeMap<u32, usize>,
}

static GAMEPADS: Mutex<OpenedGamepads> = Mutex::new(OpenedGamepads {
    api: None,
    tried_at: None,
    handles: BTreeMap::new(),
});

/// How often SDL3 is looked for while larp has not loaded it.
const SDL_RETRY: std::time::Duration = std::time::Duration::from_millis(500);

fn gamepad_api() -> Option<GamepadApi> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    // SAFETY: zero-terminated name; module not unloaded by larp.
    let module = unsafe { GetModuleHandleW(wide("SDL3.dll").as_ptr()) };
    if module.is_null() {
        return None;
    }
    let get = |name: &CStr| {
        // SAFETY: module loaded, zero-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
    };
    // SAFETY: signatures of SDL3's gamepad API (same shapes as the joystick one).
    unsafe {
        Some(GamepadApi {
            get_gamepads: std::mem::transmute::<Proc, GetJoysticks>(get(c"SDL_GetGamepads")?),
            open: std::mem::transmute::<Proc, OpenJoystick>(get(c"SDL_OpenGamepad")?),
            button: std::mem::transmute::<Proc, GetButton>(get(c"SDL_GetGamepadButton")?),
            axis: std::mem::transmute::<Proc, GetAxis>(get(c"SDL_GetGamepadAxis")?),
            free: std::mem::transmute::<Proc, Free>(get(c"SDL_free")?),
        })
    }
}

/// Xbox and PlayStation gamepads (SDL's gamepad layout), read for the mod's menu even while
/// they are cut off from the game. Radios are not gamepads for SDL: not listed.
#[must_use]
pub fn gamepads() -> Vec<crate::pad_nav::Gamepad> {
    use crate::pad_nav::{Gamepad, button};
    let Ok(mut o) = GAMEPADS.lock() else {
        return Vec::new();
    };
    if o.api.is_none() && o.tried_at.is_none_or(|t| t.elapsed() >= SDL_RETRY) {
        o.tried_at = Some(std::time::Instant::now());
        o.api = gamepad_api();
    }
    let Some(api) = o.api else { return Vec::new() };
    // the functions before the mod's detours: the menu reads them while the game does not
    let (read_button, read_axis) =
        crate::game::sdl_pads::originals().unwrap_or((api.button, api.axis));
    let mut out = Vec::new();
    // SAFETY: SDL3 functions; id array freed by SDL_free; handles kept open for the session.
    unsafe {
        let mut count: c_int = 0;
        let ids = (api.get_gamepads)(&mut count);
        if ids.is_null() {
            return out;
        }
        let list: Vec<u32> = std::slice::from_raw_parts(ids, count.max(0) as usize).to_vec();
        (api.free)(ids.cast());
        for id in list {
            let handle = match o.handles.get(&id) {
                Some(&h) => h as *mut c_void,
                None => {
                    let h = (api.open)(id);
                    if h.is_null() {
                        continue;
                    }
                    o.handles.insert(id, h as usize);
                    h
                }
            };
            let mut p = Gamepad::default();
            for (i, b) in p.buttons.iter_mut().enumerate().take(button::COUNT) {
                *b = read_button(handle, i as c_int);
            }
            p.left = [
                axis_unit(read_axis(handle, 0)),
                axis_unit(read_axis(handle, 1)),
            ];
            out.push(p);
        }
    }
    out
}

/// The keyboard keys held down (not mouse buttons), game window in the foreground.
#[must_use]
pub fn keys_down() -> Vec<u16> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    (0x08u16..=0xFE)
        // SAFETY: reads a key's state.
        .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
        // generic Shift, Ctrl, Alt: the left or right key follows
        .filter(|vk| !matches!(vk, 0x10..=0x12))
        .collect()
}

/// Is a key held down?
#[must_use]
pub fn key_down(vk: u16) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: reads a key's state.
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dev machine: larp's SDL provides the 8 functions (nothing to check without larp).
    #[test]
    fn larp_sdl3_resolved() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let dll = std::path::PathBuf::from(local).join(r"CNF-Larp\bin\SDL3.dll");
        if !dll.is_file() {
            eprintln!("larp absent: nothing to check");
            return;
        }
        assert!(
            Api::load(&dll).is_some(),
            "SDL3 joystick functions not found"
        );
    }

    #[test]
    fn axis_scaled_to_unit() {
        assert_eq!(axis_unit(i16::MIN), -1.0);
        assert_eq!(axis_unit(0), 0.0);
        assert!((axis_unit(i16::MAX) - 1.0).abs() < 1e-4);
    }
}
