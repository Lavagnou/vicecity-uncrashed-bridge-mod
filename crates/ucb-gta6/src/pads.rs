// SPDX-License-Identifier: GPL-3.0-or-later
//! Gamepads and radios, for the FPV mode toggle, the mod's flight controls and the menu.
//! Through the joystick interface of the launcher's SDL when it has one (CNF builds of larp:
//! `bin\SDL3.dll`, loaded a few seconds after startup); the detours in `game/sdl_pads.rs` only
//! touch the gamepad interface, the one larp reads for the game. Without one (LarpCity reads its
//! gamepads with XInput), the mod reads them itself: DirectInput (`dinput.rs`) and XInput.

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

/// Does the launcher come with an SDL (`SDL3.dll` next to its exe, or in `LARP_SDL_PATH`)?
/// Then it loads it a few seconds after startup, and the devices are read through it.
fn launcher_has_sdl() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        let beside_exe = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("SDL3.dll")));
        let named =
            std::env::var_os("LARP_SDL_PATH").map(|d| std::path::PathBuf::from(d).join("SDL3.dll"));
        let has = [beside_exe, named]
            .into_iter()
            .flatten()
            .any(|p| p.is_file());
        tracing::info!(
            "gamepads and radios read through {}",
            if has {
                "the launcher's SDL"
            } else {
                "DirectInput and XInput (no SDL in the launcher)"
            }
        );
        has
    })
}

/// Joysticks opened once (SDL counts opens; larp keeps its own).
struct Opened {
    api: Option<Api>,
    /// When SDL3 was last looked for (larp loads it seconds after the game starts).
    tried_at: Option<std::time::Instant>,
    handles: BTreeMap<u32, usize>,
}

static OPENED: Mutex<Opened> = Mutex::new(Opened {
    api: None,
    tried_at: None,
    handles: BTreeMap::new(),
});

/// The state of each joystick: as the launcher's SDL sees them (none until it is loaded), or
/// read by the mod itself when the launcher has no SDL.
#[must_use]
pub fn snapshot() -> Vec<PadSnapshot> {
    if !launcher_has_sdl() {
        return crate::dinput::snapshot();
    }
    let Ok(mut o) = OPENED.lock() else {
        return Vec::new();
    };
    if o.api.is_none() && o.tried_at.is_none_or(|t| t.elapsed() >= SDL_RETRY) {
        o.tried_at = Some(std::time::Instant::now());
        o.api = Api::from_loaded();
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
/// they are cut off from the game. Radios are not gamepads for SDL: not listed. Without an SDL
/// in the launcher: the Xbox gamepads, through XInput.
#[must_use]
pub fn gamepads() -> Vec<crate::pad_nav::Gamepad> {
    use crate::pad_nav::{Gamepad, button};
    if !launcher_has_sdl() {
        return xinput_gamepads();
    }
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

/// An XInput gamepad in SDL's gamepad layout (the menu's).
#[must_use]
pub fn from_xinput(
    g: &windows_sys::Win32::UI::Input::XboxController::XINPUT_GAMEPAD,
) -> crate::pad_nav::Gamepad {
    use crate::pad_nav::{Gamepad, button};
    use windows_sys::Win32::UI::Input::XboxController as x;
    let mut p = Gamepad::default();
    for (b, mask) in [
        (button::SOUTH, x::XINPUT_GAMEPAD_A),
        (button::EAST, x::XINPUT_GAMEPAD_B),
        (button::LEFT_SHOULDER, x::XINPUT_GAMEPAD_LEFT_SHOULDER),
        (button::RIGHT_SHOULDER, x::XINPUT_GAMEPAD_RIGHT_SHOULDER),
        (button::DPAD_UP, x::XINPUT_GAMEPAD_DPAD_UP),
        (button::DPAD_DOWN, x::XINPUT_GAMEPAD_DPAD_DOWN),
        (button::DPAD_LEFT, x::XINPUT_GAMEPAD_DPAD_LEFT),
        (button::DPAD_RIGHT, x::XINPUT_GAMEPAD_DPAD_RIGHT),
    ] {
        p.buttons[b] = g.wButtons & mask != 0;
    }
    // SDL's y grows downwards, XInput's upwards
    p.left = [axis_unit(g.sThumbLX), -axis_unit(g.sThumbLY)];
    p
}

/// The Xbox gamepads plugged in, through XInput (the mod's own calls pass the detour of
/// `game/xinput.rs` untouched).
fn xinput_gamepads() -> Vec<crate::pad_nav::Gamepad> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Input::XboxController::XINPUT_STATE;
    type GetState = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;
    static GET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let get = GET.get_or_init(|| {
        // SAFETY: zero-terminated names; the module stays loaded.
        unsafe {
            let m = LoadLibraryW(wide("xinput1_4.dll").as_ptr());
            if m.is_null() {
                return None;
            }
            GetProcAddress(m, c"XInputGetState".as_ptr().cast()).map(|f| f as usize)
        }
    });
    let Some(get) = *get else { return Vec::new() };
    // SAFETY: `XInputGetState`'s signature.
    let get: GetState = unsafe { std::mem::transmute(get) };
    (0..4)
        .filter_map(|slot| {
            // SAFETY: a zeroed state for XInput to fill.
            let mut s: XINPUT_STATE = unsafe { std::mem::zeroed() };
            // SAFETY: valid slot and state.
            (unsafe { get(slot, &mut s) } == 0).then(|| from_xinput(&s.Gamepad))
        })
        .collect()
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
    fn xinput_gamepad_in_the_menu_layout() {
        use crate::pad_nav::button;
        use windows_sys::Win32::UI::Input::XboxController as x;
        let g = x::XINPUT_GAMEPAD {
            wButtons: x::XINPUT_GAMEPAD_A
                | x::XINPUT_GAMEPAD_DPAD_LEFT
                | x::XINPUT_GAMEPAD_RIGHT_SHOULDER,
            bLeftTrigger: 0,
            bRightTrigger: 0,
            sThumbLX: i16::MAX,
            sThumbLY: i16::MAX,
            sThumbRX: 0,
            sThumbRY: 0,
        };
        let p = from_xinput(&g);
        assert!(p.buttons[button::SOUTH] && p.buttons[button::DPAD_LEFT]);
        assert!(p.buttons[button::RIGHT_SHOULDER] && !p.buttons[button::EAST]);
        assert_eq!(p.left[0], 1.0);
        assert_eq!(p.left[1], -1.0, "stick up: SDL's y negative");
    }

    #[test]
    fn axis_scaled_to_unit() {
        assert_eq!(axis_unit(i16::MIN), -1.0);
        assert_eq!(axis_unit(0), 0.0);
        assert!((axis_unit(i16::MAX) - 1.0).abs() < 1e-4);
    }
}
