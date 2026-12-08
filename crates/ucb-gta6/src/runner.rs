// SPDX-License-Identifier: GPL-3.0-or-later
//! The launcher that loaded the mod: Darner (`%LOCALAPPDATA%\darner`) or
//! larp (`%LOCALAPPDATA%\CNF-Larp`). Both keep mods in `<root>\mods\` and
//! their logs in `<root>\logs\`: the root is found from the mod DLL's
//! location.

use std::path::{Path, PathBuf};

/// The launcher root of a DLL stored in `<root>\mods\`; `None` for a DLL
/// stored elsewhere.
pub fn root_of(dll: &Path) -> Option<PathBuf> {
    let folder = dll.parent()?;
    let is_mods = folder.file_name()?.to_str()?.eq_ignore_ascii_case("mods");
    is_mods
        .then(|| folder.parent().map(Path::to_path_buf))
        .flatten()
}

/// The path of the mod's DLL (this module), as Windows loaded it.
#[cfg(windows)]
pub fn own_dll() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    let mut name = [0u16; 1024];
    // SAFETY: an address inside this module; handle not ref-counted; buffer
    // and size consistent.
    let len = unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            own_dll as *const () as *const u16,
            &mut module,
        ) == 0
        {
            return None;
        }
        GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize
    };
    (len > 0 && len < name.len())
        .then(|| PathBuf::from(std::ffi::OsString::from_wide(&name[..len])))
}

/// The root of the launcher that loaded the mod; Darner
/// (`%LOCALAPPDATA%\darner`) if the DLL is not in a `mods` folder.
pub fn root() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(root) = own_dll().as_deref().and_then(root_of) {
        return Some(root);
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("darner"))
}

/// The launcher's log folder: `<root>\logs`.
pub fn logs_dir() -> Option<PathBuf> {
    root().map(|r| r.join("logs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mod_in_a_mods_folder_gives_its_runner() {
        assert_eq!(
            root_of(Path::new(
                r"C:\Users\x\AppData\Local\CNF-Larp\mods\ucb_gta6.dll"
            )),
            Some(PathBuf::from(r"C:\Users\x\AppData\Local\CNF-Larp"))
        );
        assert_eq!(
            root_of(Path::new(
                r"C:\Users\x\AppData\Local\darner\MODS\ucb_gta6.dll"
            )),
            Some(PathBuf::from(r"C:\Users\x\AppData\Local\darner"))
        );
    }

    #[test]
    fn a_dll_elsewhere_has_no_runner() {
        assert_eq!(
            root_of(Path::new(r"C:\dev\target\release\ucb_gta6.dll")),
            None
        );
        assert_eq!(root_of(Path::new("ucb_gta6.dll")), None);
    }
}
