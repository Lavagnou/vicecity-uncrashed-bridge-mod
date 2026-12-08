// SPDX-License-Identifier: GPL-3.0-or-later
//! Mod loader for larp (CNF-Larp), which loads none itself.
//!
//! Dropped into the program folder as `bin\winmm.dll`: larp links
//! `winmm.dll`, and Windows looks for it next to the executable first. Each
//! of its functions jumps to the Windows one (relays from `build.rs`), and, on
//! load, a thread loads every DLL of `<root>\mods\` (the root
//! is the parent folder of `bin\`), as Darner used to load its own.
//! What it did is written to `<root>\logs\ucb-loader.log`.

use std::path::{Path, PathBuf};

/// The relays to Windows' winmm, written by `build.rs`.
#[cfg(windows)]
#[allow(non_snake_case, clippy::missing_safety_doc)]
mod relays {
    include!(concat!(env!("OUT_DIR"), "/relays.rs"));
}

/// Returned by a relayed function not found in Windows' winmm:
/// "error" for the winmm functions (`MMSYSERR_ERROR`).
#[cfg(windows)]
extern "system" fn missing() -> u32 {
    1
}

/// Loads Windows' winmm (by its path: this one has the same name)
/// and fills in the address of each relay. Under the loader lock, before
/// anyone calls a winmm function.
#[cfg(windows)]
fn bind_relays() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let root =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let path = root.join("System32").join("winmm.dll");
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: zero-terminated path; the DLL stays loaded.
    let winmm = unsafe { LoadLibraryW(wide.as_ptr()) };
    for (name, slot) in relays::NAMES.iter().zip(&relays::RELAYS) {
        // SAFETY: zero-terminated name; module loaded (or null: nothing found).
        let found = (!winmm.is_null())
            .then(|| unsafe { GetProcAddress(winmm, name.as_ptr().cast()) })
            .flatten();
        slot.store(
            found.map_or(missing as *const () as usize, |f| f as usize),
            Ordering::Release,
        );
    }
    !winmm.is_null()
}

/// The mods folder for a loader placed at `own`: `<root>\mods`,
/// `own` being `<root>\bin\winmm.dll`.
pub fn mods_dir_of(own: &Path) -> Option<PathBuf> {
    Some(own.parent()?.parent()?.join("mods"))
}

/// The DLLs to load in `dir`, in name order.
pub fn mod_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))
        .collect();
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    files
}

/// Loads each mod in `dir`; returns one log line per mod.
#[cfg(windows)]
pub fn load_mods(dir: &Path) -> Vec<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    mod_files(dir)
        .into_iter()
        .map(|path| {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: zero-terminated path; the mod stays loaded for
            // the life of the process.
            let (module, code) = unsafe {
                let module = LoadLibraryW(wide.as_ptr());
                (module, if module.is_null() { GetLastError() } else { 0 })
            };
            if module.is_null() {
                format!("not loaded (Windows error {code}): {}", path.display())
            } else {
                format!("loaded: {}", path.display())
            }
        })
        .collect()
}

/// The path of this DLL.
#[cfg(windows)]
fn own_path(module: windows_sys::Win32::Foundation::HMODULE) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut name = [0u16; 1024];
    // SAFETY: our own module; buffer and size consistent.
    let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) } as usize;
    (len > 0 && len < name.len())
        .then(|| PathBuf::from(std::ffi::OsString::from_wide(&name[..len])))
}

/// Body of the loading thread: outside the Windows loader lock.
#[cfg(windows)]
fn run(own: PathBuf) {
    let Some(dir) = mods_dir_of(&own) else {
        return;
    };
    // no mods folder (or a test copy): nothing to do, nothing written
    if !dir.is_dir() {
        return;
    }
    let mut lines = vec![format!(
        "ucb-loader {}: {}",
        env!("CARGO_PKG_VERSION"),
        own.display()
    )];
    let loaded = load_mods(&dir);
    if loaded.is_empty() {
        lines.push(format!("no mod in {}", dir.display()));
    }
    lines.extend(loaded);
    if let Some(logs) = dir.parent().map(|r| r.join("logs")) {
        let _ = std::fs::create_dir_all(&logs);
        let _ = std::fs::write(logs.join("ucb-loader.log"), lines.join("\r\n") + "\r\n");
    }
}

/// Entry point: on load, only starts the thread that loads the
/// mods; it only runs once the process has finished starting up.
#[cfg(windows)]
#[unsafe(no_mangle)]
// `module` comes from Windows, which calls this entry point: it is valid
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn DllMain(
    module: windows_sys::Win32::Foundation::HMODULE,
    reason: u32,
    _reserved: *mut std::ffi::c_void,
) -> i32 {
    use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
    use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: our own module.
        unsafe { DisableThreadLibraryCalls(module) };
        // without Windows' winmm, larp cannot run: refuse the
        // load rather than leave empty relays
        if !bind_relays() {
            return 0;
        }
        if let Some(own) = own_path(module) {
            let _ = std::thread::Builder::new()
                .name("ucb-loader".into())
                .spawn(move || run(own));
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_sit_beside_the_bin_folder() {
        assert_eq!(
            mods_dir_of(Path::new(
                r"C:\Users\x\AppData\Local\CNF-Larp\bin\winmm.dll"
            )),
            Some(PathBuf::from(r"C:\Users\x\AppData\Local\CNF-Larp\mods"))
        );
        assert_eq!(mods_dir_of(Path::new("winmm.dll")), None);
    }

    #[test]
    fn only_dlls_are_loaded_in_name_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b_mod.dll", "A_mod.DLL", "notes.txt", "c_mod.dll.bak"] {
            std::fs::write(dir.path().join(name), b"").unwrap();
        }
        std::fs::create_dir(dir.path().join("sub.dll")).unwrap();
        let names: Vec<String> = mod_files(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["A_mod.DLL", "b_mod.dll"]);
    }

    #[test]
    fn a_missing_mods_folder_loads_nothing() {
        assert!(mod_files(Path::new(r"C:\nowhere\mods")).is_empty());
    }
}
