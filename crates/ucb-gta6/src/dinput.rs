// SPDX-License-Identifier: GPL-3.0-or-later
//! Gamepads and radios read by the mod itself, through DirectInput, when the launcher has no SDL
//! the mod can read them through (LarpCity reads its gamepads with XInput, and has no
//! `SDL3.dll`). Read only, in the background (`DISCL_BACKGROUND | DISCL_NONEXCLUSIVE`): the game
//! and Uncrashed read the same devices as before.
//!
//! A thread of its own owns DirectInput: it looks for devices every [`ENUM_EVERY`] (a listing
//! can take tens of milliseconds) and reads them every [`READ_EVERY`]; [`snapshot`] hands out the
//! latest reading.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::binding::PadSnapshot;

/// How often the devices plugged in are listed again.
const ENUM_EVERY: Duration = Duration::from_secs(2);
/// How often the devices are read (the mod's own flight controls read them each frame).
const READ_EVERY: Duration = Duration::from_millis(4);
/// Range the axes are asked in (DirectInput's default is 0..65535).
const AXIS_MIN: i32 = -32768;
const AXIS_MAX: i32 = 32767;
/// A centred hat (`rgdwPOV`): its low word is 0xFFFF.
const POV_CENTRED: u32 = 0xFFFF;

/// The latest reading, and whether the reading thread runs.
struct Shared {
    started: bool,
    pads: Vec<PadSnapshot>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    started: false,
    pads: Vec::new(),
});

/// The devices as last read; starts the reading the first time.
#[must_use]
pub fn snapshot() -> Vec<PadSnapshot> {
    let Ok(mut s) = SHARED.lock() else {
        return Vec::new();
    };
    if !s.started {
        s.started = true;
        #[cfg(windows)]
        {
            let spawned = std::thread::Builder::new()
                .name("ucb-dinput".into())
                .spawn(reader::run);
            match spawned {
                Ok(_) => tracing::info!("gamepads and radios read by the mod (DirectInput)"),
                Err(e) => tracing::warn!("DirectInput reading not started: {e}"),
            }
        }
    }
    s.pads.clone()
}

fn publish(pads: Vec<PadSnapshot>) {
    if let Ok(mut s) = SHARED.lock() {
        s.pads = pads;
    }
}

/// A DirectInput axis (asked in −32768..32767) scaled to −1..1.
#[must_use]
pub fn axis_unit(v: i32) -> f32 {
    (v as f32 / AXIS_MAX as f32).clamp(-1.0, 1.0)
}

/// A hat as four buttons, up, right, down, left (a diagonal presses two).
#[must_use]
pub fn hat_buttons(pov: u32) -> [bool; 4] {
    if pov & 0xFFFF == POV_CENTRED {
        return [false; 4];
    }
    // hundredths of a degree, clockwise from up; each direction covers 135° around its own
    let deg = (pov % 36_000) as f32 / 100.0;
    let near = |centre: f32| {
        let d = (deg - centre).rem_euclid(360.0);
        d.min(360.0 - d) < 67.5
    };
    [near(0.0), near(90.0), near(180.0), near(270.0)]
}

/// Device names made unique: a second device of the same name gets " 2", and so on.
#[must_use]
pub fn unique_names(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        let seen = names[..out.len()].iter().filter(|m| *m == n).count();
        out.push(if seen == 0 {
            n.clone()
        } else {
            format!("{n} {}", seen + 1)
        });
    }
    out
}

/// One device's reading: its present axes (offsets in `DIJOYSTATE`, in order), its buttons,
/// then four buttons per hat.
#[must_use]
pub fn reading(
    device: String,
    state: &[i32; 8],
    axes: &[u32],
    buttons: &[u8],
    povs: &[u32],
) -> PadSnapshot {
    let axes = axes
        .iter()
        .filter_map(|&ofs| state.get(ofs as usize / 4))
        .map(|&v| axis_unit(v))
        .collect();
    let buttons = buttons
        .iter()
        .map(|b| b & 0x80 != 0)
        .chain(povs.iter().flat_map(|&p| hat_buttons(p)))
        .collect();
    PadSnapshot {
        device,
        axes,
        buttons,
    }
}

#[cfg(windows)]
mod reader {
    use std::ffi::c_void;

    use windows::Win32::Devices::HumanInterfaceDevice::{
        DI8DEVCLASS_GAMECTRL, DIDATAFORMAT, DIDEVCAPS, DIDEVICEINSTANCEW, DIDEVICEOBJECTINSTANCEW,
        DIDF_ABSAXIS, DIDFT_ANYINSTANCE, DIDFT_AXIS, DIDFT_BUTTON, DIDFT_POV, DIDOI_ASPECTPOSITION,
        DIEDFL_ATTACHEDONLY, DIJOYSTATE, DIOBJECTDATAFORMAT, DIPH_DEVICE, DIPROPHEADER,
        DIPROPRANGE, DISCL_BACKGROUND, DISCL_NONEXCLUSIVE, GUID_POV, GUID_RxAxis, GUID_RyAxis,
        GUID_RzAxis, GUID_Slider, GUID_XAxis, GUID_YAxis, GUID_ZAxis, IDirectInput8W,
        IDirectInputDevice8W,
    };
    use windows::Win32::Foundation::{HINSTANCE, HWND};
    use windows::core::{BOOL, GUID, Interface};

    use super::{AXIS_MAX, AXIS_MIN, ENUM_EVERY, Instant, PadSnapshot, READ_EVERY};

    /// `DIDFT_OPTIONAL`: an object the device may lack.
    const DIDFT_OPTIONAL: u32 = 0x8000_0000;
    /// `DIRECTINPUT_VERSION`.
    const VERSION: u32 = 0x0800;
    /// `IID_IDirectInput8W`.
    const IID_DIRECTINPUT8W: GUID = GUID::from_u128(0xbf798031_483a_4da2_aa99_5d64ed369700);
    /// `DIPROP_RANGE` is `MAKEDIPROP(4)`: the number 4 passed as the property's "GUID pointer".
    const DIPROP_RANGE: usize = 4;
    /// `DIERR_INPUTLOST` and `DIERR_NOTACQUIRED`: acquire again.
    const DIERR_INPUTLOST: i32 = 0x8007_001E_u32 as i32;
    const DIERR_NOTACQUIRED: i32 = 0x8007_000C_u32 as i32;

    type Create = unsafe extern "system" fn(
        HINSTANCE,
        u32,
        *const GUID,
        *mut *mut c_void,
        *mut c_void,
    ) -> windows::core::HRESULT;

    static AXIS_GUIDS: [GUID; 8] = [
        GUID_XAxis,
        GUID_YAxis,
        GUID_ZAxis,
        GUID_RxAxis,
        GUID_RyAxis,
        GUID_RzAxis,
        GUID_Slider,
        GUID_Slider,
    ];
    static POV_GUID: GUID = GUID_POV;

    /// `c_dfDIJoystick` (not exported by `dinput8.dll`): 8 axes, 4 hats, 32 buttons.
    fn joystick_format() -> Vec<DIOBJECTDATAFORMAT> {
        let any = DIDFT_OPTIONAL | DIDFT_ANYINSTANCE;
        let mut objs: Vec<DIOBJECTDATAFORMAT> = AXIS_GUIDS
            .iter()
            .enumerate()
            .map(|(i, g)| DIOBJECTDATAFORMAT {
                pguid: g,
                dwOfs: (i * 4) as u32,
                dwType: DIDFT_AXIS | any,
                dwFlags: DIDOI_ASPECTPOSITION,
            })
            .collect();
        objs.extend((0..4).map(|i| DIOBJECTDATAFORMAT {
            pguid: &POV_GUID,
            dwOfs: 32 + i * 4,
            dwType: DIDFT_POV | any,
            dwFlags: 0,
        }));
        objs.extend((0..32).map(|i| DIOBJECTDATAFORMAT {
            pguid: std::ptr::null(),
            dwOfs: 48 + i,
            dwType: DIDFT_BUTTON | any,
            dwFlags: 0,
        }));
        objs
    }

    struct Device {
        guid: GUID,
        name: String,
        dev: IDirectInputDevice8W,
        /// Offsets of the axes present, in `DIJOYSTATE`, in order.
        axes: Vec<u32>,
        buttons: usize,
        povs: usize,
        /// Readings missed in a row (unplugged: dropped at the next listing).
        failures: u32,
        /// The last good reading, held through a few missed ones.
        last: Option<DIJOYSTATE>,
        /// When a missed reading was last logged.
        logged_at: Option<Instant>,
    }

    /// Missed readings in a row through which the last good one is held (about 250 ms): a
    /// device missing for one reading would read as sticks released, throttle cut.
    const HOLD: u32 = 64;

    fn wide_str(w: &[u16]) -> String {
        let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..end]).trim().to_owned()
    }

    unsafe extern "system" fn on_device(d: *mut DIDEVICEINSTANCEW, ctx: *mut c_void) -> BOOL {
        // SAFETY: DirectInput passes a filled instance; `ctx` is the Vec given to EnumDevices.
        unsafe {
            let list = &mut *ctx.cast::<Vec<(GUID, String)>>();
            list.push(((*d).guidInstance, wide_str(&(*d).tszProductName)));
        }
        BOOL(1)
    }

    unsafe extern "system" fn on_axis(o: *mut DIDEVICEOBJECTINSTANCEW, ctx: *mut c_void) -> BOOL {
        // SAFETY: as in `on_device`.
        unsafe {
            let list = &mut *ctx.cast::<Vec<GUID>>();
            list.push((*o).guidType);
        }
        BOOL(1)
    }

    /// Where the axes of these types land in `DIJOYSTATE`, in its order: the offsets
    /// `EnumObjects` gives are the device's own, not the data format's. Sliders take the two
    /// slider places in turn; what has no place is left out.
    pub(super) fn format_offsets(types: &[GUID]) -> Vec<u32> {
        let mut sliders = 0u32;
        let mut out: Vec<u32> = types
            .iter()
            .filter_map(|g| {
                if *g == GUID_Slider {
                    sliders += 1;
                    return (sliders <= 2).then(|| 24 + (sliders - 1) * 4);
                }
                AXIS_GUIDS[..6]
                    .iter()
                    .position(|a| a == g)
                    .map(|i| i as u32 * 4)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn create() -> Option<IDirectInput8W> {
        use windows_sys::Win32::System::LibraryLoader::{
            GetModuleHandleW, GetProcAddress, LoadLibraryW,
        };
        let name: Vec<u16> = "dinput8.dll".encode_utf16().chain(Some(0)).collect();
        // SAFETY: zero-terminated names; the module stays loaded for the process.
        unsafe {
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() {
                tracing::warn!("dinput8.dll not loaded: gamepads and radios not read");
                return None;
            }
            let create: Create = std::mem::transmute(GetProcAddress(
                module,
                c"DirectInput8Create".as_ptr().cast(),
            )?);
            let mut out = std::ptr::null_mut();
            let instance = HINSTANCE(GetModuleHandleW(std::ptr::null()));
            let hr = create(
                instance,
                VERSION,
                &IID_DIRECTINPUT8W,
                &mut out,
                std::ptr::null_mut(),
            );
            if hr.is_err() || out.is_null() {
                tracing::warn!("DirectInput8Create failed: {hr:?}");
                return None;
            }
            Some(IDirectInput8W::from_raw(out))
        }
    }

    fn open(
        di: &IDirectInput8W,
        guid: GUID,
        name: String,
        hwnd: HWND,
        format: &mut DIDATAFORMAT,
    ) -> Option<Device> {
        // SAFETY: DirectInput calls on this thread's own objects, with filled structures.
        unsafe {
            let mut dev = None;
            di.CreateDevice(&guid, &mut dev, None).ok()?;
            let dev = dev?;
            dev.SetDataFormat(format).ok()?;
            dev.SetCooperativeLevel(hwnd, DISCL_BACKGROUND | DISCL_NONEXCLUSIVE)
                .ok()?;
            let mut range = DIPROPRANGE {
                diph: DIPROPHEADER {
                    dwSize: size_of::<DIPROPRANGE>() as u32,
                    dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
                    dwObj: 0,
                    dwHow: DIPH_DEVICE,
                },
                lMin: AXIS_MIN,
                lMax: AXIS_MAX,
            };
            // a device without axes refuses it: its buttons still count
            let _ = dev.SetProperty(DIPROP_RANGE as *const GUID, &mut range.diph);
            let mut types: Vec<GUID> = Vec::new();
            let _ = dev.EnumObjects(Some(on_axis), (&raw mut types).cast(), DIDFT_AXIS);
            let axes = format_offsets(&types);
            let mut caps = DIDEVCAPS {
                dwSize: size_of::<DIDEVCAPS>() as u32,
                ..Default::default()
            };
            dev.GetCapabilities(&mut caps).ok()?;
            let _ = dev.Acquire();
            tracing::info!(
                device = %name,
                axes = axes.len(),
                buttons = caps.dwButtons,
                hats = caps.dwPOVs,
                "device read by the mod (DirectInput)"
            );
            Some(Device {
                guid,
                name,
                dev,
                axes,
                buttons: (caps.dwButtons as usize).min(32),
                povs: (caps.dwPOVs as usize).min(4),
                failures: 0,
                last: None,
                logged_at: None,
            })
        }
    }

    fn read(d: &mut Device) -> Option<DIJOYSTATE> {
        let mut s = DIJOYSTATE::default();
        // SAFETY: the device's own data format is `DIJOYSTATE`.
        let got = unsafe {
            let _ = d.dev.Poll();
            d.dev
                .GetDeviceState(size_of::<DIJOYSTATE>() as u32, (&raw mut s).cast())
        };
        match got {
            Ok(()) => {
                d.failures = 0;
                d.last = Some(s);
                Some(s)
            }
            Err(e) => {
                if matches!(e.code().0, DIERR_INPUTLOST | DIERR_NOTACQUIRED) {
                    // SAFETY: the device's own object.
                    let _ = unsafe { d.dev.Acquire() };
                }
                d.failures = d.failures.saturating_add(1);
                if d.logged_at.is_none_or(|t| t.elapsed().as_secs() >= 5) {
                    d.logged_at = Some(Instant::now());
                    tracing::warn!(device = %d.name, code = ?e.code(), missed = d.failures, "device reading missed");
                }
                d.last.filter(|_| d.failures <= HOLD)
            }
        }
    }

    /// A hidden window of this thread: DirectInput wants a top-level window of the process for
    /// its cooperative level (in the background, the game's own window is not needed).
    fn own_window() -> Option<HWND> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP};
        let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        // SAFETY: a system class, never shown; destroyed with the thread.
        let h = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if h.is_null() {
            tracing::warn!("DirectInput: no window, gamepads and radios not read");
            None
        } else {
            Some(HWND(h))
        }
    }

    /// Messages of the hidden window, so it never looks hung.
    fn pump() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        // SAFETY: this thread's own message queue.
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
        }
    }

    /// Raw readings of every device, for 20 s, on this thread:
    /// `cargo test -p ucb-gta6 dinput_raw -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a gamepad or a radio plugged in"]
    fn dinput_raw() {
        let (Some(di), Some(hwnd)) = (create(), own_window()) else {
            panic!("no DirectInput");
        };
        let mut objs = joystick_format();
        let mut format = DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: size_of::<DIJOYSTATE>() as u32,
            dwNumObjs: objs.len() as u32,
            rgodf: objs.as_mut_ptr(),
        };
        let mut found: Vec<(GUID, String)> = Vec::new();
        unsafe {
            di.EnumDevices(
                DI8DEVCLASS_GAMECTRL,
                Some(on_device),
                (&raw mut found).cast(),
                DIEDFL_ATTACHEDONLY,
            )
            .unwrap();
        }
        let mut devs: Vec<Device> = found
            .into_iter()
            .filter_map(|(g, n)| open(&di, g, n, hwnd, &mut format))
            .collect();
        unsafe extern "system" fn show(o: *mut DIDEVICEOBJECTINSTANCEW, _: *mut c_void) -> BOOL {
            unsafe {
                println!(
                    "  object {:?} ofs {} type {:#x} name {}",
                    (*o).guidType,
                    (*o).dwOfs,
                    (*o).dwType,
                    wide_str(&(*o).tszName)
                );
            }
            BOOL(1)
        }
        for d in &devs {
            println!("{}: axes at {:?}", d.name, d.axes);
            unsafe {
                let _ = d
                    .dev
                    .EnumObjects(Some(show), std::ptr::null_mut(), DIDFT_AXIS);
            }
        }
        for _ in 0..2 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            pump();
            for d in &mut devs {
                let mut s = DIJOYSTATE::default();
                let (poll, get) = unsafe {
                    (
                        d.dev.Poll(),
                        d.dev
                            .GetDeviceState(size_of::<DIJOYSTATE>() as u32, (&raw mut s).cast()),
                    )
                };
                println!(
                    "{}: poll {:?} get {:?} x {} y {} z {} rx {} ry {} rz {} s {:?} b0..4 {:?}",
                    d.name,
                    poll.err().map(|e| e.code()),
                    get.err().map(|e| e.code()),
                    s.lX,
                    s.lY,
                    s.lZ,
                    s.lRx,
                    s.lRy,
                    s.lRz,
                    s.rglSlider,
                    &s.rgbButtons[..4]
                );
            }
        }
    }

    pub fn run() {
        let (Some(di), Some(hwnd)) = (create(), own_window()) else {
            return;
        };
        let mut objs = joystick_format();
        let mut format = DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: size_of::<DIJOYSTATE>() as u32,
            dwNumObjs: objs.len() as u32,
            rgodf: objs.as_mut_ptr(),
        };
        let mut devices: Vec<Device> = Vec::new();
        let mut listed_at: Option<Instant> = None;
        loop {
            if listed_at.is_none_or(|t| t.elapsed() >= ENUM_EVERY) {
                pump();
                listed_at = Some(Instant::now());
                let mut found: Vec<(GUID, String)> = Vec::new();
                // SAFETY: the callback fills the Vec passed as its context.
                let _ = unsafe {
                    di.EnumDevices(
                        DI8DEVCLASS_GAMECTRL,
                        Some(on_device),
                        (&raw mut found).cast(),
                        DIEDFL_ATTACHEDONLY,
                    )
                };
                devices.retain(|d| {
                    let still = found.iter().any(|(g, _)| *g == d.guid) && d.failures < 250;
                    if !still {
                        tracing::info!(device = %d.name, "device gone");
                    }
                    still
                });
                for (guid, name) in found {
                    if !devices.iter().any(|d| d.guid == guid)
                        && let Some(d) = open(&di, guid, name, hwnd, &mut format)
                    {
                        devices.push(d);
                    }
                }
            }
            // a gamepad's extra interfaces without anything to read are left out
            let readable = |d: &Device| !d.axes.is_empty() || d.buttons > 0 || d.povs > 0;
            let names: Vec<String> = devices
                .iter()
                .filter(|d| readable(d))
                .map(|d| d.name.clone())
                .collect();
            let names = super::unique_names(&names);
            let pads: Vec<PadSnapshot> = devices
                .iter_mut()
                .filter(|d| readable(d))
                .zip(names)
                .filter_map(|(d, name)| {
                    let s = read(d)?;
                    let state = [
                        s.lX,
                        s.lY,
                        s.lZ,
                        s.lRx,
                        s.lRy,
                        s.lRz,
                        s.rglSlider[0],
                        s.rglSlider[1],
                    ];
                    Some(super::reading(
                        name,
                        &state,
                        &d.axes,
                        &s.rgbButtons[..d.buttons],
                        &s.rgdwPOV[..d.povs],
                    ))
                })
                .collect();
            super::publish(pads);
            std::thread::sleep(READ_EVERY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The devices plugged into this PC, read for 5 s (move a stick, press a button):
    /// `cargo test -p ucb-gta6 dinput_reads_the_devices -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a gamepad or a radio plugged in"]
    fn dinput_reads_the_devices() {
        let _ = snapshot();
        let secs = std::env::var("UCB_DINPUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        let until = Instant::now() + Duration::from_secs(secs);
        let mut last = Vec::new();
        let mut shown = std::collections::HashMap::new();
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            last = snapshot();
            for p in &last {
                let axes: Vec<String> = p.axes.iter().map(|a| format!("{a:+.1}")).collect();
                let pressed: Vec<usize> = (0..p.buttons.len()).filter(|&i| p.buttons[i]).collect();
                let line = format!(
                    "{}: {} buttons, axes [{}] down {pressed:?}",
                    p.device,
                    p.buttons.len(),
                    axes.join(" ")
                );
                if shown.get(&p.device) != Some(&line) {
                    println!("{line}");
                    shown.insert(p.device.clone(), line);
                }
            }
        }
        assert!(!last.is_empty(), "no device read");
    }

    /// A RadioMaster TX15 lists Rz, Z, Y, X (device offsets 0, 4, 8, 12): read as X, Y, Z, Rz.
    #[cfg(windows)]
    #[test]
    fn axes_placed_by_their_type() {
        use windows::Win32::Devices::HumanInterfaceDevice::{
            GUID_RzAxis, GUID_Slider, GUID_XAxis, GUID_YAxis, GUID_ZAxis,
        };
        let radio = [GUID_RzAxis, GUID_ZAxis, GUID_YAxis, GUID_XAxis];
        assert_eq!(reader::format_offsets(&radio), vec![0, 4, 8, 20]);
        let sliders = [GUID_Slider, GUID_XAxis, GUID_Slider, GUID_Slider];
        assert_eq!(reader::format_offsets(&sliders), vec![0, 24, 28]);
    }

    #[test]
    fn axes_scaled_to_unit() {
        assert_eq!(axis_unit(AXIS_MIN), -1.0);
        assert_eq!(axis_unit(0), 0.0);
        assert_eq!(axis_unit(AXIS_MAX), 1.0);
    }

    #[test]
    fn hat_as_four_buttons() {
        assert_eq!(hat_buttons(0xFFFF_FFFF), [false; 4], "centred");
        assert_eq!(hat_buttons(0), [true, false, false, false], "up");
        assert_eq!(hat_buttons(9_000), [false, true, false, false], "right");
        assert_eq!(hat_buttons(18_000), [false, false, true, false], "down");
        assert_eq!(hat_buttons(27_000), [false, false, false, true], "left");
        assert_eq!(hat_buttons(4_500), [true, true, false, false], "up-right");
        assert_eq!(hat_buttons(31_500), [true, false, false, true], "up-left");
    }

    #[test]
    fn same_names_numbered() {
        let n = |s: &[&str]| s.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            unique_names(&n(&["Radio", "Pad", "Radio", "Radio"])),
            n(&["Radio", "Pad", "Radio 2", "Radio 3"])
        );
    }

    #[test]
    fn reading_keeps_present_axes_then_buttons_then_hats() {
        // a radio with X, Y, Rx and a slider; 2 buttons; one hat pushed right
        let state = [32767, -32768, 0, 0, 0, 0, 16384, 0];
        let p = reading(
            "Radio".into(),
            &state,
            &[0, 4, 12, 24],
            &[0x80, 0],
            &[9_000],
        );
        assert_eq!(p.device, "Radio");
        assert_eq!(p.axes.len(), 4);
        assert_eq!(p.axes[0], 1.0);
        assert_eq!(p.axes[1], -1.0);
        assert!((p.axes[3] - 0.5).abs() < 1e-3);
        assert_eq!(p.buttons, vec![true, false, false, true, false, false]);
    }
}
