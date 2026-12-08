// SPDX-License-Identifier: GPL-3.0-or-later
//! Find Steam, its libraries and the Uncrashed installation.

use crate::vdf::{self, Vdf, VdfError};
use std::path::{Path, PathBuf};

pub const UNCRASHED_APPID: u32 = 1682970;
/// Path of the Uncrashed exe relative to its install folder.
pub const SHIPPING_EXE: &str = r"Uncrashed\Binaries\Win64\Uncrashed-Win64-Shipping.exe";

#[derive(Debug)]
pub enum SteamError {
    /// Steam is not installed for this user (registry key missing).
    NotInstalled,
    Io(PathBuf, std::io::Error),
    Vdf(PathBuf, VdfError),
}

impl std::fmt::Display for SteamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SteamError::NotInstalled => write!(f, "Steam not found"),
            SteamError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            SteamError::Vdf(p, e) => write!(f, "{}: {e}", p.display()),
        }
    }
}

impl std::error::Error for SteamError {}

#[derive(Clone, Debug, PartialEq)]
pub struct AppInstall {
    pub install_dir: PathBuf,
    pub build_id: u64,
    pub shipping_exe: PathBuf,
}

fn read_vdf(path: &Path) -> Result<Vdf, SteamError> {
    let text = std::fs::read_to_string(path).map_err(|e| SteamError::Io(path.to_owned(), e))?;
    vdf::parse(&text).map_err(|e| SteamError::Vdf(path.to_owned(), e))
}

/// `steam.exe`, from `HKCU\Software\Valve\Steam\SteamExe`.
#[cfg(windows)]
pub fn steam_exe() -> Result<PathBuf, SteamError> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, value) = (wide(r"Software\Valve\Steam"), wide("SteamExe"));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: valid buffers, size in bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(SteamError::NotInstalled);
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    // Steam writes this path with "/" separators
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]).replace('/', "\\"));
    if path.is_file() {
        Ok(path)
    } else {
        Err(SteamError::NotInstalled)
    }
}

/// Steam library folders (`steamapps\libraryfolders.vdf` under the Steam root).
pub fn library_folders(steam_root: &Path) -> Result<Vec<PathBuf>, SteamError> {
    let doc = read_vdf(&steam_root.join(r"steamapps\libraryfolders.vdf"))?;
    let Some(folders) = doc.get("libraryfolders") else {
        return Ok(Vec::new());
    };
    Ok(folders
        .entries()
        .iter()
        .filter_map(|(_, lib)| lib.get("path").and_then(Vdf::as_str))
        .map(PathBuf::from)
        .collect())
}

/// The installation of `appid` in the first library that has it, with its exe present.
pub fn find_app(libraries: &[PathBuf], appid: u32) -> Option<AppInstall> {
    libraries.iter().find_map(|lib| {
        let apps = lib.join("steamapps");
        let doc = read_vdf(&apps.join(format!("appmanifest_{appid}.acf"))).ok()?;
        let state = doc.get("AppState")?;
        let install_dir = apps.join("common").join(state.get("installdir")?.as_str()?);
        let build_id = state.get("buildid")?.as_str()?.parse().ok()?;
        let shipping_exe = install_dir.join(SHIPPING_EXE);
        shipping_exe.is_file().then_some(AppInstall {
            install_dir,
            build_id,
            shipping_exe,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

    /// Fake library: `steamapps/appmanifest_1682970.acf` and, if `exe`, the empty exe.
    fn library(root: &Path, exe: bool) {
        let apps = root.join("steamapps");
        fs::create_dir_all(&apps).unwrap();
        fs::copy(
            Path::new(FIXTURES).join("appmanifest_1682970.acf"),
            apps.join("appmanifest_1682970.acf"),
        )
        .unwrap();
        if exe {
            let bin = apps.join("common/Uncrashed FPV Drone Sim/Uncrashed/Binaries/Win64");
            fs::create_dir_all(&bin).unwrap();
            fs::write(bin.join("Uncrashed-Win64-Shipping.exe"), b"").unwrap();
        }
    }

    #[test]
    fn libraries_read() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("steamapps")).unwrap();
        fs::copy(
            Path::new(FIXTURES).join("libraryfolders.vdf"),
            root.path().join("steamapps/libraryfolders.vdf"),
        )
        .unwrap();
        let libs = library_folders(root.path()).unwrap();
        assert_eq!(
            libs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
    }

    #[test]
    fn app_found() {
        let lib = tempfile::tempdir().unwrap();
        library(lib.path(), true);
        let app = find_app(&[lib.path().to_path_buf()], UNCRASHED_APPID).unwrap();
        assert_eq!(app.build_id, 26145167);
        assert!(app.install_dir.ends_with("Uncrashed FPV Drone Sim"));
        assert!(app.shipping_exe.ends_with("Uncrashed-Win64-Shipping.exe"));
        assert!(app.shipping_exe.is_file());
    }

    #[test]
    fn missing_app_gives_none() {
        let empty = tempfile::tempdir().unwrap();
        assert!(find_app(&[empty.path().to_path_buf()], UNCRASHED_APPID).is_none());
        let without_exe = tempfile::tempdir().unwrap();
        library(without_exe.path(), false);
        assert!(find_app(&[without_exe.path().to_path_buf()], UNCRASHED_APPID).is_none());
    }

    #[test]
    fn path_with_spaces_and_accents() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Steam Library é");
        library(&lib, true);
        let empty = tmp.path().join("empty");
        let app = find_app(&[empty, lib.clone()], UNCRASHED_APPID).unwrap();
        assert!(app.install_dir.starts_with(&lib));
    }

    #[test]
    #[ignore = "development machine: Uncrashed installed"]
    fn uncrashed_installed_here() {
        let exe = steam_exe().unwrap();
        let libs = library_folders(exe.parent().unwrap()).unwrap();
        assert!(find_app(&libs, UNCRASHED_APPID).is_some());
    }
}
