// SPDX-License-Identifier: GPL-3.0-or-later
//! Boot: `DllMain` only starts the `ucb-boot` thread, which prepares everything and then installs
//! the tick hook. Nothing is done on the loader thread.

use crate::required::{REQUIRED, missing, missing_message};
use crate::session::{Escalate, Session, escalation};
use crate::ue::layout::KNOWN_BUILDS;
use crate::ue::{Ue, mem};
use crate::{log, now_ms};
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use ucb_proto::{BridgeStatus, Shared, shm_name};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
};
use windows_sys::Win32::System::Memory::{FILE_MAP_ALL_ACCESS, MapViewOfFile, OpenFileMappingW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SW_MINIMIZE, ShowWindowAsync, WM_CLOSE,
};

/// World loaded when Uncrashed starts (notes § 2).
pub const MAIN_MENU_WORLD: &str = "/Game/MainMenu/MainMenu.MainMenu";
const BOOT_TIMEOUT: Duration = Duration::from_secs(300);

pub static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// The shared memory, for the guard thread and for reporting a panic.
static SHARED: OnceLock<&'static Shared> = OnceLock::new();

/// Panic in the tick: the client learns of it (status `Failed`) and closes Uncrashed.
fn report_panic() {
    if let Some(s) = SHARED.get() {
        s.header.set_message("internal bridge error");
        s.header.set_status(BridgeStatus::Failed);
    }
}

/// Guard thread, independent of the game thread: if the client goes silent and Uncrashed is still
/// open well after the exit request, closes the window, then terminates the process.
fn guard(shared: &'static Shared) {
    let start = now_ms();
    let mut closed = false;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let hb = shared.header.client_heartbeat_ms.load(Ordering::Relaxed);
        let silence = now_ms().saturating_sub(if hb == 0 { start } else { hb });
        match escalation(silence) {
            Escalate::Wait => closed = false,
            Escalate::Close if !closed => {
                log!("guard: Uncrashed still open without a client: closing the window");
                close_main_window();
                closed = true;
            }
            Escalate::Close => {}
            Escalate::Terminate => {
                log!("guard: Uncrashed still open without a client: terminating the process");
                // SAFETY: our own process; nothing is saved to the player's config.
                unsafe { TerminateProcess(GetCurrentProcess(), 3) };
            }
        }
    }
}

/// Restores the player's display settings saved by the client next to
/// this DLL (`dll`). Returns `true` if `ini` changed.
fn restore_display_at_exit(dll: &std::path::Path, ini: &std::path::Path) -> bool {
    let marker = ucb_launch::process::display_backup(dll);
    ucb_launch::config_guard::restore_pending(ini, &marker).unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
    if reason == DLL_PROCESS_ATTACH {
        let _ = std::thread::Builder::new()
            .name("ucb-boot".into())
            .spawn(boot);
    } else if reason == DLL_PROCESS_DETACH {
        // Uncrashed is closing, after writing its settings: the player's display
        // settings are restored here, even if the client left with GTA (its own
        // restore then finds nothing left to do). Plain file calls; a failure is
        // caught up at the next launch.
        if let (Some(dll), Some(ini)) = (dll_path(), ucb_launch::config_guard::game_user_settings())
        {
            let _ = restore_display_at_exit(&dll, &ini);
        }
    }
    1
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Path of this DLL.
pub(crate) fn dll_path() -> Option<std::path::PathBuf> {
    let mut module = std::ptr::null_mut();
    let mut buf = vec![0u16; 32768];
    // SAFETY: address of a function in this module; buffer and size are consistent.
    unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            dll_path as *const () as *const u16,
            &mut module,
        ) == 0
        {
            return None;
        }
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]).into())
    }
}

fn open_log() {
    let Some(dll) = dll_path() else { return };
    // SAFETY: structure filled in by Windows.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    let name = format!(
        "ucb-uncrashed-{:04}{:02}{:02}-{:02}{:02}{:02}.log",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    crate::log::open(&dll.with_file_name(name));
}

fn open_shared() -> Option<&'static Shared> {
    // SAFETY: no arguments.
    let pid = unsafe { GetCurrentProcessId() };
    let name = wide(&shm_name(pid));
    // SAFETY: NUL-terminated name; the view stays open until the process ends.
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr());
        if h.is_null() {
            log!("shared memory missing: the bridge stops");
            return None;
        }
        let view = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, ucb_proto::SHM_SIZE);
        if view.Value.is_null() {
            log!("cannot map the shared memory view");
            return None;
        }
        match Shared::attach(view.Value.cast()) {
            Ok(s) => Some(s),
            Err(e) => {
                log!("shared memory rejected: {e:?}");
                None
            }
        }
    }
}

fn fail(shared: &Shared, status: BridgeStatus, msg: &str) {
    log!("{status:?}: {msg}");
    shared.header.set_message(msg);
    shared.header.set_status(status);
}

/// The bridge mode where Uncrashed's frames are shared with GTA instead of presented.
pub fn osd_image_mode() -> bool {
    command_line_has("-ucbosdimage")
}

/// Hides `h` for good without minimising it (a minimised Unreal window stops drawing): cloaked,
/// out of the taskbar and Alt-Tab, never activated.
fn cloak(h: HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };
    let on: i32 = 1;
    // SAFETY: window of this process; the attribute is a 4-byte BOOL read during the call.
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let ex =
            (ex & !(WS_EX_APPWINDOW as isize)) | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize;
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
        DwmSetWindowAttribute(h, DWMWA_CLOAK as u32, (&raw const on).cast(), 4) == 0
    }
}

pub fn command_line_has(flag: &str) -> bool {
    command_line()
        .split_whitespace()
        .any(|a| a.trim_matches('"').eq_ignore_ascii_case(flag))
}

/// `-ResX=` and `-ResY=` of the command line.
pub fn screen_from_command_line() -> Option<(u32, u32)> {
    let line = command_line();
    let value = |key: &str| {
        line.split_whitespace().find_map(|a| {
            let a = a.trim_matches('"');
            a.get(..key.len())
                .filter(|p| p.eq_ignore_ascii_case(key))
                .and_then(|_| a[key.len()..].parse::<u32>().ok())
        })
    };
    Some((value("-ResX=")?, value("-ResY=")?))
}

fn command_line() -> String {
    // SAFETY: NUL-terminated string, valid for the life of the process.
    unsafe {
        let p = windows_sys::Win32::System::Environment::GetCommandLineW();
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

unsafe extern "system" fn find_main(hwnd: HWND, out: LPARAM) -> i32 {
    let mut pid = 0;
    // SAFETY: window enumerated by Windows; `out` points to an `HWND` in `main_window`.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId()
            && GetWindow(hwnd, GW_OWNER).is_null()
            && IsWindowVisible(hwnd) != 0
        {
            *(out as *mut HWND) = hwnd;
            return 0;
        }
    }
    1
}

/// Uncrashed's main window (visible, no owner).
pub fn main_window() -> Option<HWND> {
    let mut hwnd: HWND = std::ptr::null_mut();
    // SAFETY: `find_main` only writes to `hwnd`.
    unsafe { EnumWindows(Some(find_main), &mut hwnd as *mut HWND as LPARAM) };
    (!hwnd.is_null()).then_some(hwnd)
}

pub fn close_main_window() {
    if let Some(h) = main_window() {
        // SAFETY: window of this process.
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
    }
}

/// Unfocused sound (notes § 5): writes `FApp`'s "unfocused" volume and its initialization flag,
/// without ever calling the `FApp` function that would save it to the player's configuration.
fn unmute_unfocused(ue: &Ue) {
    let b = ue.build();
    let vol = ue.base() + b.rva_unfocused_volume;
    let init = ue.base() + b.rva_unfocused_volume_init;
    if mem::read::<f32>(vol).is_none() || mem::read::<u8>(init).is_none() {
        log!("unfocused volume unreadable: sound muted when unfocused");
        return;
    }
    // SAFETY: globals in `.data`, readable (checked) and writable.
    unsafe {
        (vol as *mut f32).write_volatile(1.0);
        (init as *mut u8).write_volatile(1);
    }
    log!("unfocused volume: 1.0");
}

fn on_tick(delta: f32) {
    if let Ok(mut g) = SESSION.lock()
        && let Some(s) = g.as_mut()
    {
        s.on_tick(now_ms(), delta);
    }
}

/// The player's Uncrashed files (saves, bindings, config) are never written by this
/// Uncrashed, whatever the mod changes in its memory (`save_guard`).
fn protect_player_files(when: &str) {
    crate::save_guard::set_roots(&crate::save_guard::player_roots());
    match crate::save_guard::install() {
        Ok((slots, modules)) => {
            log!(
                "player's files protected ({when}): {slots} file calls redirected in {modules} modules"
            );
        }
        Err(e) => log!("player's files: protection failed ({when}): {e}"),
    }
}

fn boot() {
    open_log();
    log!("bridge {} loaded", env!("CARGO_PKG_VERSION"));
    protect_player_files("at load");
    let Some(shared) = open_shared() else { return };
    let _ = SHARED.set(shared);
    // the guard runs from now on: failed startup, incompatible bridge or stopped tick included
    let _ = std::thread::Builder::new()
        .name("ucb-guard".into())
        .spawn(move || guard(shared));
    crate::tick::set_on_panic(report_panic);
    // from the start: Uncrashed's window takes the foreground long before its menu
    crate::focus::give_back_from(&command_line());
    shared.header.set_status(BridgeStatus::Injected);
    // SAFETY: main module of the process.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    // SAFETY: loaded PE image.
    // the bridge is loaded before the exe (protected by Steam) has built its engine: the build
    // is recognized right away, the reflection validated once it exists
    let ue = match unsafe { Ue::identify(base, KNOWN_BUILDS) } {
        Ok(ue) => ue,
        Err(e) => return fail(shared, BridgeStatus::Incompatible, &e.to_string()),
    };
    log!("build recognized: exe {:#x}", ue.build().timestamp);
    let session = Session::new(ue, shared, now_ms());
    let t0 = std::time::Instant::now();
    loop {
        let ready = session.ue.validate().is_ok()
            && session.ue.gengine().is_some()
            && session
                .world()
                .is_some_and(|w| session.ue.path_name(w) == MAIN_MENU_WORLD);
        if ready {
            break;
        }
        if t0.elapsed() > BOOT_TIMEOUT {
            return fail(shared, BridgeStatus::Failed, "Uncrashed menu never reached");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log!("menu reached in {:.1} s", t0.elapsed().as_secs_f32());
    let absent = missing(&session.ue, &REQUIRED);
    if !absent.is_empty() {
        return fail(
            shared,
            BridgeStatus::Incompatible,
            &missing_message(&absent),
        );
    }
    // the exe is decrypted and its imports bound by now: its file calls must go through the
    // guard, or the mod would drive an Uncrashed free to write the player's files
    protect_player_files("menu reached");
    if !crate::save_guard::guards_main() {
        return fail(
            shared,
            BridgeStatus::Incompatible,
            "the protection of your Uncrashed files could not be set up: the mod does not drive this Uncrashed",
        );
    }
    unmute_unfocused(&session.ue);
    if osd_image_mode() {
        match main_window() {
            Some(h) => log!("window cloaked: {}", cloak(h)),
            None => log!("window not found: not cloaked"),
        }
    } else if command_line_has("-RenderOffScreen") {
        log!("rendering off screen: window left as it is");
    } else if !command_line_has("-ucbvisible")
        && let Some(h) = main_window()
    {
        // SAFETY: window of this process; asynchronous, does not block the game thread.
        unsafe { ShowWindowAsync(h, SW_MINIMIZE) };
        log!("window minimized");
    }
    log!("command line: {}", command_line());
    let fps = crate::tick::fps_from_command_line(&command_line());
    crate::tick::set_fps(fps);
    if let Some(n) = fps {
        log!("frame rate forced: {n} frames per second");
    }
    // SAFETY: engine built (menu world loaded); installed only once.
    let installed = unsafe { crate::tick::install(&session.ue, on_tick) };
    if let Err(e) = installed {
        return fail(
            shared,
            BridgeStatus::Failed,
            &format!("cannot install the tick hook: {e:?}"),
        );
    }
    if let Ok(mut g) = SESSION.lock() {
        *g = Some(session);
    }
    shared.header.set_message("");
    shared.header.set_status(BridgeStatus::ReflectionReady);
    log!("ready");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The backup written by the client next to the bridge DLL is
    /// restored by the bridge on close.
    #[test]
    fn settings_restored_on_close() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("GameUserSettings.ini");
        let dll = d.path().join("ucb").join("ucb_uncrashed.dll");
        std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
        std::fs::write(
            &ini,
            "[/Script/Engine.GameUserSettings]
ResolutionSizeX=1920
",
        )
        .unwrap();
        let guard = ucb_launch::config_guard::DisplayGuard::begin(
            &ini,
            &dll.with_file_name(ucb_launch::process::DISPLAY_BACKUP),
        )
        .unwrap();
        std::fs::write(
            &ini,
            "[/Script/Engine.GameUserSettings]
ResolutionSizeX=320
",
        )
        .unwrap();
        assert!(restore_display_at_exit(&dll, &ini));
        assert!(
            std::fs::read_to_string(&ini)
                .unwrap()
                .contains("ResolutionSizeX=1920")
        );
        drop(guard);
    }
}
