// SPDX-License-Identifier: GPL-3.0-or-later
//! The game image in memory: the launcher (Darner or larp) loads it as a
//! Windows module (`darner-image-<hash>.dll` or `larp-image-<hash>.dll` from
//! its cache) at a base other than its preferred base, `0x140000000`. All
//! the mod's addresses are VAs at that preferred base; [`TitleImage::va`]
//! translates them.

/// Preferred base of the game executable (`game_scarlett_master.exe`).
pub const PREFERRED_BASE: u64 = 0x1_4000_0000;

/// The PE32+ optional header of a module header, if it has one.
fn optional_header(header: &[u8]) -> Option<&[u8]> {
    if header.get(0..2)? != b"MZ" {
        return None;
    }
    let lfanew = u32::from_le_bytes(header.get(0x3C..0x40)?.try_into().ok()?) as usize;
    if header.get(lfanew..lfanew + 4)? != b"PE\0\0" {
        return None;
    }
    let optional = header.get(lfanew + 4 + 20..)?;
    (optional.get(0..2)? == 0x20Bu16.to_le_bytes()).then_some(optional)
}

/// Preferred base (`ImageBase`) of a PE32+ module whose start is `header`.
pub fn pe_preferred_base(header: &[u8]) -> Option<u64> {
    let optional = optional_header(header)?;
    Some(u64::from_le_bytes(optional.get(24..32)?.try_into().ok()?))
}

/// In-memory size (`SizeOfImage`) of a PE32+ module.
pub fn pe_image_size(header: &[u8]) -> Option<u32> {
    let optional = optional_header(header)?;
    Some(u32::from_le_bytes(optional.get(56..60)?.try_into().ok()?))
}

/// The file name of a game image prepared by Darner or larp.
pub fn is_title_module_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    (name.starts_with("darner-image-") || name.starts_with("larp-image-")) && name.ends_with(".dll")
}

/// The game image as the launcher loaded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleImage {
    /// Actual address of the start of the image.
    pub base: usize,
    /// Size of the image in memory (bytes).
    pub size: usize,
}

impl TitleImage {
    /// Actual address of the VA `preferred_va` (preferred base `0x140000000`).
    ///
    /// # Panics
    /// If the VA falls outside the image: a wrong address in the mod, to be
    /// fixed, never to be read.
    pub fn va(&self, preferred_va: u64) -> usize {
        let offset = preferred_va
            .checked_sub(PREFERRED_BASE)
            .filter(|&o| o < self.size as u64)
            .unwrap_or_else(|| panic!("VA {preferred_va:#x} outside the image"));
        self.base + offset as usize
    }

    /// Whether the image holds `bytes` at `preferred_va`, as mapped now (the code the mod is
    /// about to call or rely on: another game build has other bytes there). `false` outside
    /// the image.
    ///
    /// # Safety
    /// The image is mapped and readable from `base` for `size` bytes.
    #[must_use]
    pub unsafe fn holds(&self, preferred_va: u64, bytes: &[u8]) -> bool {
        let Some(offset) = preferred_va
            .checked_sub(PREFERRED_BASE)
            .and_then(|o| usize::try_from(o).ok())
        else {
            return false;
        };
        if offset
            .checked_add(bytes.len())
            .is_none_or(|end| end > self.size)
        {
            return false;
        }
        // SAFETY: within the mapped image (checked above, caller's contract).
        let here =
            unsafe { std::slice::from_raw_parts((self.base + offset) as *const u8, bytes.len()) };
        here == bytes
    }

    /// The game image among the modules loaded in this process: a
    /// `darner-image-*.dll` or `larp-image-*.dll` whose preferred base is
    /// `0x140000000` (the launcher's other images have `0x180000000`).
    #[cfg(windows)]
    pub fn find() -> Option<TitleImage> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
        use windows_sys::Win32::System::ProcessStatus::EnumProcessModules;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let mut modules = vec![std::ptr::null_mut(); 1024];
        let mut needed = 0u32;
        // SAFETY: consistent buffer and size; process pseudo-handle.
        let ok = unsafe {
            EnumProcessModules(
                GetCurrentProcess(),
                modules.as_mut_ptr(),
                (modules.len() * size_of::<usize>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        modules.truncate((needed as usize / size_of::<usize>()).min(modules.len()));
        modules.into_iter().find_map(|module| {
            let mut name = [0u16; 512];
            // SAFETY: module loaded in this process, 512-element buffer.
            let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
            let path = String::from_utf16_lossy(&name[..len as usize]);
            title_image_of(module as usize, std::path::Path::new(&path))
        })
    }
}

/// The module loaded at `base` from the file `path`, if it is the game
/// image. The header is read **from the file**: Windows rewrites `ImageBase`
/// in memory when it loads a module somewhere other than where it prefers.
pub fn title_image_of(base: usize, path: &std::path::Path) -> Option<TitleImage> {
    let file = path.file_name()?.to_str()?;
    if !is_title_module_name(file) {
        return None;
    }
    let mut header = vec![0u8; 0x1000];
    let read = std::io::Read::read(&mut std::fs::File::open(path).ok()?, &mut header).ok()?;
    header.truncate(read);
    (pe_preferred_base(&header)? == PREFERRED_BASE).then(|| TitleImage {
        base,
        size: pe_image_size(&header).unwrap_or(0) as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code at a VA is compared byte for byte; nothing past the image is read.
    #[test]
    fn holds_the_expected_code() {
        let mut mem = vec![0u8; 0x100];
        mem[0x40..0x44].copy_from_slice(&[0xc7, 0x05, 0xb6, 0x6f]);
        let image = TitleImage {
            base: mem.as_ptr() as usize,
            size: mem.len(),
        };
        let va = PREFERRED_BASE + 0x40;
        assert!(unsafe { image.holds(va, &[0xc7, 0x05, 0xb6, 0x6f]) });
        assert!(!unsafe { image.holds(va, &[0xc7, 0x05, 0xb6, 0x70]) });
        assert!(
            !unsafe { image.holds(PREFERRED_BASE + 0xfe, &[0, 0, 0]) },
            "past the end"
        );
        assert!(
            !unsafe { image.holds(PREFERRED_BASE - 1, &[0]) },
            "before the start"
        );
    }

    /// Minimal MZ/PE32+ header: `e_lfanew` at 0x80, signature, 20-byte COFF
    /// header, PE32+ optional header (magic 0x20B).
    fn synthetic_pe(image_base: u64, size_of_image: u32) -> Vec<u8> {
        let mut h = vec![0u8; 0x200];
        h[0] = b'M';
        h[1] = b'Z';
        h[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        let optional = 0x80 + 4 + 20;
        h[optional..optional + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        h[optional + 24..optional + 32].copy_from_slice(&image_base.to_le_bytes());
        h[optional + 56..optional + 60].copy_from_slice(&size_of_image.to_le_bytes());
        h
    }

    #[test]
    fn preferred_base_from_synthetic_pe() {
        let h = synthetic_pe(0x1_4000_0000, 0x0d00_0000);
        assert_eq!(pe_preferred_base(&h), Some(0x1_4000_0000));
        assert_eq!(pe_image_size(&h), Some(0x0d00_0000));
        assert_eq!(pe_preferred_base(&h[..0x90]), None);
        let mut not_pe = h.clone();
        not_pe[0x80] = b'X';
        assert_eq!(pe_preferred_base(&not_pe), None);
        let mut pe32 = h;
        pe32[0x80 + 24] = 0x0B;
        pe32[0x80 + 25] = 0x01;
        assert_eq!(pe_preferred_base(&pe32), None);
    }

    #[test]
    fn va_maps_from_preferred() {
        let image = TitleImage {
            base: 0x7ffa_7a33_0000,
            size: 0x0d00_0000,
        };
        assert_eq!(image.va(0x1_4322_0c70), 0x7ffa_7d55_0c70);
        assert_eq!(image.va(PREFERRED_BASE), 0x7ffa_7a33_0000);
    }

    #[test]
    #[should_panic(expected = "outside the image")]
    fn va_outside_image_panics() {
        let image = TitleImage {
            base: 0x7ffa_7a33_0000,
            size: 0x1000,
        };
        let _ = image.va(PREFERRED_BASE + 0x1000);
    }

    /// Windows rewrites `ImageBase` in memory when it loads a module
    /// elsewhere: the preferred base is read from the file.
    #[test]
    fn title_image_read_from_file_on_disk() {
        let dir = std::env::temp_dir().join(format!("ucb-gta6-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let title = dir.join("darner-image-0123456789abcdef.dll");
        std::fs::write(&title, synthetic_pe(PREFERRED_BASE, 0x0d00_0000)).unwrap();
        let other = dir.join("darner-image-fedcba9876543210.dll");
        std::fs::write(&other, synthetic_pe(0x1_8000_0000, 0x1000)).unwrap();
        let named = dir.join("ucb_gta6.dll");
        std::fs::write(&named, synthetic_pe(PREFERRED_BASE, 0x1000)).unwrap();

        assert_eq!(
            title_image_of(0x7ffa_5329_0000, &title),
            Some(TitleImage {
                base: 0x7ffa_5329_0000,
                size: 0x0d00_0000
            })
        );
        assert_eq!(title_image_of(0x7ffa_0000_0000, &other), None);
        assert_eq!(title_image_of(0x7ffa_0000_0000, &named), None);
        assert_eq!(
            title_image_of(0x7ffa_0000_0000, &dir.join("darner-image-absent.dll")),
            None
        );
    }

    #[test]
    fn title_module_names() {
        assert!(is_title_module_name("darner-image-b99f876b74d4a77f.dll"));
        assert!(is_title_module_name(
            "DARNER-IMAGE-B99F876B74D4A77F-P2F9EA84C.DLL"
        ));
        assert!(!is_title_module_name("darner.exe"));
        assert!(!is_title_module_name("ucb_gta6.dll"));
    }

    /// larp (CNF-Larp) prepares the same image under another name.
    #[test]
    fn larp_title_module_names() {
        assert!(is_title_module_name("larp-image-b99f876b74d4a77f.dll"));
        assert!(is_title_module_name("LARP-IMAGE-B99F876B74D4A77F.DLL"));
        assert!(!is_title_module_name("larp.exe"));
        assert!(!is_title_module_name("larp-image-b99f876b74d4a77f.pdb"));
    }
}
