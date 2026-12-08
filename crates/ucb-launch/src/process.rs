// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch Uncrashed through Steam, find its process, load the bridge into it, then stop it.
//!
//! Uncrashed is **never** launched directly: Steam launches it, and checks the player's
//! licence. An Uncrashed that is already open (launched by the player) is never touched.

use crate::config_guard::DisplayGuard;
use crate::shm::SharedMapping;
use crate::steam::{AppInstall, UNCRASHED_APPID};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use ucb_proto::{Command, Shared};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_NAME_WIN32,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, QueryFullProcessImageNameW,
    SYNCHRONIZATION_SYNCHRONIZE, TerminateProcess, WaitForSingleObject,
};

/// The bridge mode where Uncrashed's frames are shared with GTA instead of presented: its window
/// is cloaked and never presented (presenting a background window throttles it to about 55 frames
/// per second), and its world is not drawn in flight, only its OSD (RE notes § 10).
pub const OSD_IMAGE_ARG: &str = "-ucbosdimage";

/// Arguments of the bridge mode (RE notes § 10): the OSD image mode, at the size of the player's
/// screen so that Uncrashed lays its OSD out as the player sees it.
#[must_use]
pub fn bridge_args(screen: [u32; 2]) -> Vec<String> {
    let [w, h] = if (320..=16_384).contains(&screen[0]) && (180..=16_384).contains(&screen[1]) {
        screen
    } else {
        [1920, 1080]
    };
    vec![
        "-windowed".into(),
        format!("-ResX={w}"),
        format!("-ResY={h}"),
        "-unattended".into(),
        "-nosplash".into(),
        OSD_IMAGE_ARG.into(),
    ]
}

/// `screen` (real pixels) as a DPI-unaware program sees it, given the screen width seen without
/// (`unaware_w`) and with (`aware_w`) DPI awareness; unknown widths leave it unchanged.
#[must_use]
pub fn unaware_size(screen: [u32; 2], unaware_w: u32, aware_w: u32) -> [u32; 2] {
    if unaware_w == 0 || aware_w == 0 {
        return screen;
    }
    let scale = |v: u32| {
        ((u64::from(v) * u64::from(unaware_w) + u64::from(aware_w) / 2) / u64::from(aware_w)) as u32
    };
    [scale(screen[0]), scale(screen[1])]
}

/// The window size to ask Uncrashed for, for a screen of `screen` real pixels. Uncrashed is not
/// DPI-aware: with Windows scaling (125 %…) it sees a smaller desktop, refuses a window larger
/// than it and falls back to 1280×720. The size it sees is also what the player sees in
/// Uncrashed (rendered at that size, stretched by Windows).
#[must_use]
pub fn for_uncrashed(screen: [u32; 2]) -> [u32; 2] {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
            SetThreadDpiAwarenessContext,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};
        // SAFETY: the thread's awareness is changed for two reads, then put back.
        let (unaware, aware) = unsafe {
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
            let unaware = GetSystemMetrics(SM_CXSCREEN);
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let aware = GetSystemMetrics(SM_CXSCREEN);
            if !before.is_null() {
                SetThreadDpiAwarenessContext(before);
            }
            (unaware, aware)
        };
        unaware_size(
            screen,
            u32::try_from(unaware).unwrap_or(0),
            u32::try_from(aware).unwrap_or(0),
        )
    }
    #[cfg(not(windows))]
    screen
}

/// `args` with Uncrashed told to render on the adapter of index `index` (DXGI enumeration order),
/// so that its frames can be shared with GTA's device.
#[must_use]
pub fn with_adapter(mut args: Vec<String>, index: Option<u32>) -> Vec<String> {
    if let Some(i) = index {
        args.push(format!("-graphicsadapter={i}"));
    }
    args
}
/// The bridge gives the foreground back to this window (the game the mod runs in) when Uncrashed
/// takes it while starting.
pub const RETURN_ARG: &str = "-ucbreturn=";

/// `args` with the window to give the foreground back to, if any.
#[must_use]
pub fn with_return_window(mut args: Vec<String>, window: Option<isize>) -> Vec<String> {
    if let Some(w) = window.filter(|w| *w != 0) {
        args.push(format!("{RETURN_ARG}{w}"));
    }
    args
}

/// The window named by [`RETURN_ARG`] in a command line.
#[must_use]
pub fn return_window(command_line: &str) -> Option<isize> {
    command_line
        .split_whitespace()
        .find_map(|a| a.trim_matches('"').strip_prefix(RETURN_ARG))
        .and_then(|n| n.parse::<isize>().ok())
        .filter(|w| *w != 0)
}

/// "Like a player" mode (identity tests): visible window, which the bridge does not shrink.
pub const UNCRASHED_ARGS_VISIBLE: &[&str] = &[
    "-windowed",
    "-ResX=1280",
    "-ResY=720",
    "-unattended",
    "-nosplash",
    "-ucbvisible",
];
/// Normal delay between the request to Steam and the process appearing.
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub enum LaunchError {
    /// Uncrashed is already running (PID): the player launched it themselves, so we leave it alone.
    AlreadyRunning(Vec<u32>),
    /// Steam did not launch Uncrashed in time (Steam closed, game not owned, refusal).
    Timeout,
    Steam(std::io::Error),
    /// Step and Windows error code.
    Win32(&'static str, u32),
    /// `LoadLibraryW` failed inside Uncrashed.
    Inject,
    /// The player's settings could not be protected: nothing is launched.
    Settings(std::io::Error),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::AlreadyRunning(p) => {
                write!(f, "Uncrashed is already open (PID {p:?}): close it first")
            }
            LaunchError::Timeout => write!(
                f,
                "Steam did not launch Uncrashed (Steam closed, game not owned or refused?)"
            ),
            LaunchError::Steam(e) => write!(f, "could not reach Steam: {e}"),
            LaunchError::Win32(what, code) => write!(f, "{what}: Windows error {code}"),
            LaunchError::Inject => write!(f, "the bridge could not be loaded into Uncrashed"),
            LaunchError::Settings(e) => {
                write!(f, "could not protect Uncrashed's settings: {e}")
            }
        }
    }
}

impl std::error::Error for LaunchError {}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

/// Handle closed on `Drop`.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle opened by us.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: minimal rights; buffer and size consistent.
    unsafe {
        let h = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
        if h.0.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

/// PIDs of the processes whose image is `exe` (paths compared case-insensitively).
pub fn running_uncrashed(exe: &Path) -> Vec<u32> {
    let wanted = exe.to_string_lossy().to_lowercase();
    let name = exe.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let mut out = Vec::new();
    // SAFETY: process snapshot walked with a correctly sized structure.
    unsafe {
        let snap = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
        if snap.0.is_null() || snap.0 as isize == -1 {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap.0, &mut e);
        while ok != 0 {
            let len = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
            if name.as_deref() == Some(exe_name.as_str())
                && image_path(e.th32ProcessID)
                    .is_some_and(|p| p.to_string_lossy().to_lowercase() == wanted)
            {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap.0, &mut e);
        }
    }
    out
}

/// Is `dll` (full path, case-insensitive) loaded in process `pid`?
pub fn module_loaded(pid: u32, dll: &Path) -> bool {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };
    let wanted = dll.to_string_lossy().to_lowercase();
    // SAFETY: module snapshot walked with a correctly sized structure.
    unsafe {
        let snap = Handle(CreateToolhelp32Snapshot(
            TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32,
            pid,
        ));
        if snap.0.is_null() || snap.0 as isize == -1 {
            return false;
        }
        let mut e: MODULEENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<MODULEENTRY32W>() as u32;
        let mut ok = Module32FirstW(snap.0, &mut e);
        while ok != 0 {
            let len = e
                .szExePath
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExePath.len());
            if String::from_utf16_lossy(&e.szExePath[..len]).to_lowercase() == wanted {
                return true;
            }
            ok = Module32NextW(snap.0, &mut e);
        }
    }
    false
}

/// Asks Steam to launch Uncrashed (`steam.exe -applaunch 1682970 <args>`).
pub fn launch_via_steam(steam_exe: &Path, args: &[&str]) -> Result<(), LaunchError> {
    std::process::Command::new(steam_exe)
        .arg("-applaunch")
        .arg(UNCRASHED_APPID.to_string())
        .args(args)
        .spawn()
        .map(drop)
        .map_err(LaunchError::Steam)
}

/// Waits for a process of `exe` that is not in `before`.
pub fn wait_new(exe: &Path, before: &[u32], timeout: Duration) -> Result<u32, LaunchError> {
    let t0 = Instant::now();
    loop {
        if let Some(pid) = running_uncrashed(exe)
            .into_iter()
            .find(|p| !before.contains(p))
        {
            return Ok(pid);
        }
        if t0.elapsed() >= timeout {
            return Err(LaunchError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(100).min(timeout.saturating_sub(t0.elapsed())));
    }
}

/// Loads `dll` into process `pid` (`LoadLibraryW` on a remote thread) and waits for the load to
/// finish.
pub fn inject(pid: u32, dll: &Path) -> Result<(), LaunchError> {
    let path = wide_path(dll);
    let bytes = path.len() * 2;
    // SAFETY: every handle and allocated region is checked then released; `LoadLibraryW` has the
    // signature of a thread routine (one pointer, a register-sized return).
    unsafe {
        let access = PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ;
        let h = Handle(OpenProcess(access, 0, pid));
        if h.0.is_null() {
            return Err(LaunchError::Win32("opening the process", last_error()));
        }
        let remote = VirtualAllocEx(
            h.0,
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote.is_null() {
            return Err(LaunchError::Win32("remote allocation", last_error()));
        }
        let free = || VirtualFreeEx(h.0, remote, 0, MEM_RELEASE);
        if WriteProcessMemory(
            h.0,
            remote,
            path.as_ptr().cast(),
            bytes,
            std::ptr::null_mut(),
        ) == 0
        {
            let e = last_error();
            free();
            return Err(LaunchError::Win32("writing the path", e));
        }
        let k32 = GetModuleHandleW(wide("kernel32.dll").as_ptr());
        let Some(load) = GetProcAddress(k32, c"LoadLibraryW".as_ptr().cast()) else {
            free();
            return Err(LaunchError::Win32("LoadLibraryW not found", last_error()));
        };
        let thread = Handle(CreateRemoteThread(
            h.0,
            std::ptr::null(),
            0,
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
            >(load)),
            remote,
            0,
            std::ptr::null_mut(),
        ));
        if thread.0.is_null() {
            let e = last_error();
            free();
            return Err(LaunchError::Win32("remote thread", e));
        }
        let waited = WaitForSingleObject(thread.0, 30_000);
        if waited != WAIT_OBJECT_0 {
            // the remote thread may still read the path: the region is not freed (a few
            // hundred bytes leaked rather than a read of freed memory inside Uncrashed)
            return Err(LaunchError::Win32("waiting for the load", waited));
        }
        let mut code = 0u32;
        GetExitCodeThread(thread.0, &mut code);
        free();
        // code = low 32 bits of the HMODULE: zero if LoadLibraryW failed... or if those 32 bits are zero;
        // the module list settles it
        if code != 0 || module_loaded(pid, dll) {
            Ok(())
        } else {
            Err(LaunchError::Inject)
        }
    }
}

/// What a session needs from the system (replaceable in tests).
pub trait Platform {
    fn running(&self, exe: &Path) -> Vec<u32>;
    fn launch(&self, args: &[&str]) -> Result<(), LaunchError>;
    fn wait_new(&self, exe: &Path, before: &[u32], timeout: Duration) -> Result<u32, LaunchError>;
    fn inject(&self, pid: u32, dll: &Path) -> Result<(), LaunchError>;
    /// Terminates an Uncrashed launched by us (failure after launch).
    fn kill(&self, pid: u32);
    /// The player's `GameUserSettings.ini`, protected during the session.
    fn settings_ini(&self) -> Option<PathBuf>;
}

/// The real system, with the player's `steam.exe`.
pub struct Windows {
    pub steam_exe: PathBuf,
}

impl Platform for Windows {
    fn running(&self, exe: &Path) -> Vec<u32> {
        running_uncrashed(exe)
    }
    fn launch(&self, args: &[&str]) -> Result<(), LaunchError> {
        launch_via_steam(&self.steam_exe, args)
    }
    fn wait_new(&self, exe: &Path, before: &[u32], timeout: Duration) -> Result<u32, LaunchError> {
        wait_new(exe, before, timeout)
    }
    fn inject(&self, pid: u32, dll: &Path) -> Result<(), LaunchError> {
        inject(pid, dll)
    }
    fn kill(&self, pid: u32) {
        // SAFETY: rights limited to termination and waiting; handle closed by `Handle`.
        unsafe {
            let h = Handle(OpenProcess(
                SYNCHRONIZATION_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                pid,
            ));
            if !h.0.is_null() {
                TerminateProcess(h.0, 1);
                WaitForSingleObject(h.0, 5_000);
            }
        }
    }
    fn settings_ini(&self) -> Option<PathBuf> {
        crate::config_guard::game_user_settings()
    }
}

/// Backup of the player's display settings, next to the bridge DLL.
pub const DISPLAY_BACKUP: &str = "ucb-display-backup.txt";
/// Its name in builds before the English rename.
pub const LEGACY_DISPLAY_BACKUP: &str = "ucb-reglages-affichage.txt";

/// The display backup next to `dll`; a backup still under its legacy name is
/// moved to the current one first, so that it is restored all the same.
#[must_use]
pub fn display_backup(dll: &Path) -> PathBuf {
    let path = dll.with_file_name(DISPLAY_BACKUP);
    let legacy = dll.with_file_name(LEGACY_DISPLAY_BACKUP);
    if legacy.is_file() && !path.exists() {
        // on failure the legacy backup stays; nothing else to do here
        let _ = std::fs::rename(&legacy, &path);
    }
    path
}

/// An Uncrashed launched by us, with the bridge loaded and the shared memory.
pub struct Session {
    pid: u32,
    process: Handle,
    mapping: SharedMapping,
    /// The player's display settings, to restore after Uncrashed closes.
    guard: Option<DisplayGuard>,
}

/// End of a session.
#[derive(Debug)]
pub struct ShutdownReport {
    /// Uncrashed closed by itself (otherwise: terminated).
    pub clean: bool,
    /// The player's display settings restored (`Ok(true)`: Unreal had changed them).
    pub settings: std::io::Result<bool>,
}

impl Session {
    /// Launches Uncrashed through Steam with `args`, then loads `dll` into it.
    pub fn start(
        steam_exe: &Path,
        install: &AppInstall,
        dll: &Path,
        args: &[&str],
    ) -> Result<Session, LaunchError> {
        Self::start_with(
            &Windows {
                steam_exe: steam_exe.to_owned(),
            },
            install,
            dll,
            args,
        )
    }

    pub fn start_with(
        p: &dyn Platform,
        install: &AppInstall,
        dll: &Path,
        args: &[&str],
    ) -> Result<Session, LaunchError> {
        let before = p.running(&install.shipping_exe);
        if !before.is_empty() {
            return Err(LaunchError::AlreadyRunning(before));
        }
        // player's settings recorded before launch (and restored from an interrupted session)
        let guard = match p.settings_ini() {
            Some(ini) => Some(
                DisplayGuard::begin(&ini, &display_backup(dll)).map_err(LaunchError::Settings)?,
            ),
            None => None,
        };
        let restore = |g: &Option<DisplayGuard>| {
            if let Some(g) = g {
                let _ = g.restore();
            }
        };
        if let Err(e) = p.launch(args) {
            restore(&guard);
            return Err(e);
        }
        let pid = match p.wait_new(&install.shipping_exe, &before, LAUNCH_TIMEOUT) {
            Ok(pid) => pid,
            Err(e) => {
                restore(&guard);
                return Err(e);
            }
        };
        // any failure from now on: close the Uncrashed we launched (absent from `before`)
        let attach = || -> Result<(Handle, SharedMapping), LaunchError> {
            // SAFETY: rights limited to waiting and termination.
            let process = Handle(unsafe {
                OpenProcess(SYNCHRONIZATION_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid)
            });
            if process.0.is_null() {
                return Err(LaunchError::Win32("opening the process", last_error()));
            }
            // the region exists before the bridge: it opens it as soon as it loads
            let mapping = SharedMapping::create(pid)?;
            p.inject(pid, dll)?;
            Ok((process, mapping))
        };
        match attach() {
            Ok((process, mapping)) => Ok(Session {
                pid,
                process,
                mapping,
                guard,
            }),
            Err(e) => {
                p.kill(pid);
                restore(&guard);
                Err(e)
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn shared(&self) -> &Shared {
        self.mapping.shared()
    }

    /// Is Uncrashed still running?
    pub fn alive(&self) -> bool {
        // SAFETY: valid handle.
        unsafe { WaitForSingleObject(self.process.0, 0) != WAIT_OBJECT_0 }
    }

    /// Asks the bridge to close Uncrashed cleanly; past `timeout`, terminates it. Then restores
    /// the player's display settings.
    pub fn shutdown(mut self, timeout: Duration) -> ShutdownReport {
        let _ = self.shared().commands.push(&Command::Shutdown);
        // SAFETY: valid handle, opened with SYNCHRONIZE and TERMINATE.
        let clean = unsafe {
            if WaitForSingleObject(
                self.process.0,
                timeout.as_millis().min(u32::MAX as u128) as u32,
            ) == WAIT_OBJECT_0
            {
                true
            } else {
                TerminateProcess(self.process.0, 1);
                WaitForSingleObject(self.process.0, 5_000);
                false
            }
        };
        let settings = match self.guard.take() {
            Some(g) => g.restore(),
            None => Ok(false),
        };
        ShutdownReport { clean, settings }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // client dropping the session without `shutdown`: settings restored if Uncrashed is already closed,
        // otherwise at the next launch (backup on disk)
        if let Some(g) = self.guard.take()
            && !self.alive()
        {
            let _ = g.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_game_window_handed_to_the_bridge() {
        let args = with_return_window(bridge_args([1920, 1080]), Some(0xd2_0eee));
        assert_eq!(args.last().unwrap(), "-ucbreturn=13766382");
        let line = format!("Uncrashed.exe Uncrashed {}", args.join(" "));
        assert_eq!(return_window(&line), Some(0xd2_0eee));
        assert_eq!(return_window("Uncrashed -windowed"), None);
        assert_eq!(return_window("x -ucbreturn=abc"), None);
        assert_eq!(return_window("x -ucbreturn=0"), None, "no window");
        assert_eq!(with_return_window(vec![], None), Vec::<String>::new());
    }

    #[test]
    fn bridge_mode_is_the_osd_image_one() {
        let a = bridge_args([2560, 1440]);
        assert!(a.contains(&"-ucbosdimage".to_owned()));
        assert!(!a.iter().any(|x| x == "-RenderOffScreen"));
        assert!(a.contains(&"-ResX=2560".to_owned()));
    }

    /// Windows scaling: Uncrashed (not DPI-aware) sees the desktop smaller and refuses a bigger
    /// window; asked for the size it sees, it renders what the player sees in Uncrashed.
    #[test]
    fn size_as_uncrashed_sees_the_screen() {
        assert_eq!(unaware_size([1920, 1080], 1536, 1920), [1536, 864]);
        assert_eq!(unaware_size([2560, 1440], 2560, 2560), [2560, 1440]);
        assert_eq!(
            unaware_size([1920, 1080], 0, 0),
            [1920, 1080],
            "unknown: unchanged"
        );
    }

    #[test]
    fn adapter_appended() {
        assert_eq!(with_adapter(vec![], Some(1)), ["-graphicsadapter=1"]);
        assert!(with_adapter(vec![], None).is_empty());
    }

    #[test]
    fn bridge_mode_at_the_players_size() {
        assert_eq!(
            bridge_args([2560, 1080]),
            [
                "-windowed",
                "-ResX=2560",
                "-ResY=1080",
                "-unattended",
                "-nosplash",
                OSD_IMAGE_ARG
            ]
        );
        // a size not known yet, or absurd: Full HD
        assert_eq!(bridge_args([0, 0])[1..3], ["-ResX=1920", "-ResY=1080"]);
        assert_eq!(
            bridge_args([100_000, 50])[1..3],
            ["-ResX=1920", "-ResY=1080"]
        );
    }
    use std::time::Instant;

    #[derive(Default)]
    struct Fake {
        already: Vec<u32>,
        launched: Cell<bool>,
        /// PID returned by `wait_new` (None: timed out).
        new_pid: Option<u32>,
        killed: std::cell::RefCell<Vec<u32>>,
        ini: Option<PathBuf>,
    }

    impl Platform for Fake {
        fn running(&self, _exe: &Path) -> Vec<u32> {
            self.already.clone()
        }
        fn launch(&self, _args: &[&str]) -> Result<(), LaunchError> {
            self.launched.set(true);
            // Uncrashed launched by the bridge writes its launch resolution
            if let Some(ini) = &self.ini {
                let t = std::fs::read_to_string(ini)
                    .unwrap()
                    .replace("ResolutionSizeX=1920", "ResolutionSizeX=320");
                std::fs::write(ini, t).unwrap();
            }
            Ok(())
        }
        fn wait_new(&self, _exe: &Path, _before: &[u32], _t: Duration) -> Result<u32, LaunchError> {
            self.new_pid.ok_or(LaunchError::Timeout)
        }
        fn inject(&self, _pid: u32, _dll: &Path) -> Result<(), LaunchError> {
            Ok(())
        }
        fn kill(&self, pid: u32) {
            self.killed.borrow_mut().push(pid);
        }
        fn settings_ini(&self) -> Option<PathBuf> {
            self.ini.clone()
        }
    }

    fn installation() -> AppInstall {
        AppInstall {
            install_dir: PathBuf::from(r"D:\x"),
            build_id: 1,
            shipping_exe: PathBuf::from(r"D:\x\u.exe"),
        }
    }

    /// A backup left by an older build under its French name is still restored.
    #[test]
    fn legacy_display_backup_is_moved() {
        let d = tempfile::tempdir().unwrap();
        let dll = d.path().join("ucb_uncrashed.dll");
        std::fs::write(d.path().join(LEGACY_DISPLAY_BACKUP), "saved").unwrap();
        let p = display_backup(&dll);
        assert_eq!(p, d.path().join(DISPLAY_BACKUP));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "saved");
        assert!(!d.path().join(LEGACY_DISPLAY_BACKUP).exists());
        // nothing to move: just the path
        assert_eq!(display_backup(&dll), p);
    }

    #[test]
    fn refuses_if_uncrashed_already_running() {
        let f = Fake {
            already: vec![1234],
            ..Fake::default()
        };
        let r = Session::start_with(&f, &installation(), Path::new("bridge.dll"), &["-windowed"]);
        assert!(matches!(r, Err(LaunchError::AlreadyRunning(ref p)) if p == &[1234]));
        assert!(!f.launched.get(), "Steam must not be contacted");
    }

    #[test]
    fn failure_after_launch_closes_and_restores() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("GameUserSettings.ini");
        std::fs::write(
            &ini,
            "[/Script/Engine.GameUserSettings]
ResolutionSizeX=1920
",
        )
        .unwrap();
        // nonexistent PID: opening the process fails after launch
        let f = Fake {
            new_pid: Some(0xFFFF_FFF0),
            ini: Some(ini.clone()),
            ..Fake::default()
        };
        let dll = d.path().join("bridge.dll");
        let r = Session::start_with(&f, &installation(), &dll, &["-windowed"]);
        assert!(r.is_err());
        assert_eq!(
            *f.killed.borrow(),
            vec![0xFFFF_FFF0],
            "the Uncrashed we launched is closed"
        );
        assert!(
            std::fs::read_to_string(&ini).unwrap().contains(
                "ResolutionSizeX=1920
"
            ),
            "settings restored"
        );
        assert!(!dll.with_file_name(DISPLAY_BACKUP).exists());
    }

    #[test]
    fn timeout_restores_too() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("GameUserSettings.ini");
        std::fs::write(
            &ini,
            "[/Script/Engine.GameUserSettings]
ResolutionSizeX=1920
",
        )
        .unwrap();
        let f = Fake {
            ini: Some(ini.clone()),
            ..Fake::default()
        };
        let r = Session::start_with(
            &f,
            &installation(),
            &d.path().join("bridge.dll"),
            &["-windowed"],
        );
        assert!(matches!(r, Err(LaunchError::Timeout)));
        assert!(std::fs::read_to_string(&ini).unwrap().contains(
            "ResolutionSizeX=1920
"
        ));
    }

    #[test]
    fn launch_times_out_without_process() {
        let t = Instant::now();
        let r = wait_new(
            Path::new(r"Z:\nowhere\absent.exe"),
            &[],
            Duration::from_millis(300),
        );
        assert!(matches!(r, Err(LaunchError::Timeout)));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn current_process_found_by_its_exe() {
        let me = std::env::current_exe().unwrap();
        let pids = running_uncrashed(&me);
        assert!(pids.contains(&std::process::id()));
        let uppercase = PathBuf::from(me.to_string_lossy().to_uppercase());
        assert!(running_uncrashed(&uppercase).contains(&std::process::id()));
    }

    #[test]
    fn injection_into_a_test_process() {
        let examples = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples");
        let mut target = std::process::Command::new(examples.join("cible.exe"))
            .spawn()
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("probe é x");
        std::fs::create_dir_all(&dir).unwrap();
        let dll = dir.join("sonde.dll");
        std::fs::copy(examples.join("sonde.dll"), &dll).unwrap();
        let r = inject(target.id(), &dll);
        let loaded = module_loaded(target.id(), &dll);
        let exists = event_exists(&format!("Local\\ucb-sonde-{}", target.id()));
        let _ = target.kill();
        let _ = target.wait();
        r.unwrap();
        assert!(exists, "the injected DLL did not create its event");
        assert!(loaded, "the injected DLL is listed in the target's modules");
        assert!(
            !module_loaded(std::process::id(), &dll),
            "not loaded in our own process"
        );
    }

    fn event_exists(name: &str) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
        let w = wide(name);
        // SAFETY: zero-terminated name.
        let h = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, w.as_ptr()) };
        if h.is_null() {
            return false;
        }
        // SAFETY: valid handle.
        unsafe { CloseHandle(h) };
        true
    }
}
