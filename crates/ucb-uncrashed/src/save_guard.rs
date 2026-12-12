// SPDX-License-Identifier: GPL-3.0-or-later
//! The Uncrashed the mod launches never writes the player's files: its saves (device bindings,
//! rates, presets…) and its config stay as the player left them, whatever the mod changes in
//! that Uncrashed's memory. Uncrashed saves on its own initiative (a device seen again saves its
//! bindings as they stand in memory): file calls of every module of the process are redirected
//! (import tables), and those that would write, create, move, copy over or delete something
//! under the player's folders are refused with "access denied". Reading stays as it was.

use std::ffi::c_void;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// The protected folders, normalized (see [`normalize`]).
static ROOTS: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// Calls refused so far.
static REFUSED: AtomicU32 = AtomicU32::new(0);

/// A path as compared: no `\\?\`-style prefix, backslashes, no trailing one, lowercase.
#[must_use]
pub fn normalize(path: &str) -> String {
    let p = path.replace('/', "\\");
    let p = [r"\\?\", r"\??\", r"\\.\"]
        .iter()
        .find_map(|pre| p.strip_prefix(pre))
        .unwrap_or(&p);
    p.trim_end_matches('\\').to_lowercase()
}

/// Is `full` (an absolute path) one of `roots` or inside one?
#[must_use]
pub fn under(roots: &[String], full: &str) -> bool {
    let p = normalize(full);
    roots.iter().any(|r| {
        p.strip_prefix(r.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
    })
}

/// Does opening a file with these `CreateFileW` arguments change anything on disk?
/// `exists` is asked only for `OPEN_ALWAYS` (which creates a missing file).
pub fn writes(access: u32, disposition: u32, flags: u32, exists: impl FnOnce() -> bool) -> bool {
    // GENERIC_WRITE, GENERIC_ALL, MAXIMUM_ALLOWED, FILE_WRITE_DATA, FILE_APPEND_DATA,
    // FILE_WRITE_EA, FILE_WRITE_ATTRIBUTES, DELETE, WRITE_DAC, WRITE_OWNER
    const WRITE: u32 = 0x4000_0000
        | 0x1000_0000
        | 0x0200_0000
        | 0x2
        | 0x4
        | 0x10
        | 0x100
        | 0x1_0000
        | 0x4_0000
        | 0x8_0000;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const CREATE_NEW: u32 = 1;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_ALWAYS: u32 = 4;
    const TRUNCATE_EXISTING: u32 = 5;
    access & WRITE != 0
        || flags & DELETE_ON_CLOSE != 0
        || matches!(disposition, CREATE_NEW | CREATE_ALWAYS | TRUNCATE_EXISTING)
        || (disposition == OPEN_ALWAYS && !exists())
}

/// The player's Uncrashed folders: saves (new and old place) and config.
#[must_use]
pub fn player_roots() -> Vec<String> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut roots = Vec::new();
    if let Some(a) = env("APPDATA") {
        roots.push(format!(r"{a}\Uncrashed"));
    }
    if let Some(l) = env("LOCALAPPDATA") {
        roots.push(format!(r"{l}\Uncrashed\Saved\SaveGames"));
        roots.push(format!(r"{l}\Uncrashed\Saved\Config"));
    }
    roots.iter().map(|r| normalize(r)).collect()
}

/// Sets the protected folders.
pub fn set_roots(roots: &[String]) {
    if let Ok(mut r) = ROOTS.write() {
        *r = roots.iter().map(|p| normalize(p)).collect();
    }
}

/// Calls refused since the start.
#[must_use]
pub fn refused() -> u32 {
    REFUSED.load(Ordering::Relaxed)
}

#[cfg(windows)]
pub use imp::{guards_main, install};

#[cfg(windows)]
mod imp {
    use super::{AtomicUsize, Ordering, REFUSED, ROOTS, c_void, under, writes};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, SetLastError};
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, GetFullPathNameW};
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleHandleExW, GetModuleHandleW, GetProcAddress,
    };
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    type Handle = *mut c_void;
    type Wide = *const u16;
    const INVALID: Handle = -1isize as Handle;
    const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;

    /// The functions redirected, in the order of [`ORIG`].
    const NAMES: [&str; 14] = [
        "CreateFileW",
        "CreateFile2",
        "DeleteFileW",
        "MoveFileW",
        "MoveFileExW",
        "MoveFileWithProgressW",
        "ReplaceFileW",
        "CopyFileW",
        "CopyFileExW",
        "CopyFile2",
        "SetFileAttributesW",
        "CreateDirectoryW",
        "RemoveDirectoryW",
        "SetFileInformationByHandle",
    ];
    /// The real functions (`kernel32` exports), by index of [`NAMES`].
    static ORIG: [AtomicUsize; 14] = [const { AtomicUsize::new(0) }; 14];

    fn hooks() -> [usize; 14] {
        [
            create_file_w as *const () as usize,
            create_file_2 as *const () as usize,
            delete_file_w as *const () as usize,
            move_file_w as *const () as usize,
            move_file_ex_w as *const () as usize,
            move_file_with_progress_w as *const () as usize,
            replace_file_w as *const () as usize,
            copy_file_w as *const () as usize,
            copy_file_ex_w as *const () as usize,
            copy_file_2 as *const () as usize,
            set_file_attributes_w as *const () as usize,
            create_directory_w as *const () as usize,
            remove_directory_w as *const () as usize,
            set_file_information_by_handle as *const () as usize,
        ]
    }

    /// The real function `i`, as type `F` (a function pointer of its signature).
    unsafe fn orig<F: Copy>(i: usize) -> F {
        let a = ORIG[i].load(Ordering::Acquire);
        assert!(a != 0, "{} not resolved", NAMES[i]);
        // SAFETY: `a` is the address of the export `NAMES[i]`, whose signature `F` is.
        unsafe { std::mem::transmute_copy::<usize, F>(&a) }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The absolute form of a path given to a file call.
    fn full_path(p: Wide) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        for _ in 0..2 {
            // SAFETY: `p` is the caller's NUL-terminated path; `buf` holds `len` units.
            let n = unsafe {
                GetFullPathNameW(p, buf.len() as u32, buf.as_mut_ptr(), std::ptr::null_mut())
            } as usize;
            if n == 0 {
                return None;
            }
            if n < buf.len() {
                return Some(String::from_utf16_lossy(&buf[..n]));
            }
            buf.resize(n + 1, 0);
        }
        None
    }

    /// The path, if it lies in the player's folders.
    fn protected(p: Wide) -> Option<String> {
        let full = full_path(p)?;
        let roots = ROOTS.read().ok()?;
        under(&roots, &full).then_some(full)
    }

    fn exists(p: Wide) -> bool {
        // SAFETY: the caller's NUL-terminated path.
        unsafe { GetFileAttributesW(p) != u32::MAX }
    }

    /// Records a refusal and sets the error the caller will read.
    fn refuse(what: &str, path: &str) {
        let n = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 30 || n.is_multiple_of(100) {
            crate::log!("player's files: {what} refused ({n}): {path}");
        }
        // SAFETY: thread-local error code.
        unsafe { SetLastError(ERROR_ACCESS_DENIED) };
    }

    /// The first of `paths` in the player's folders.
    fn any_protected(paths: &[Wide]) -> Option<String> {
        paths.iter().find_map(|&p| protected(p))
    }

    unsafe extern "system" fn create_file_w(
        name: Wide,
        access: u32,
        share: u32,
        sa: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle {
        if let Some(p) = protected(name)
            && writes(access, disposition, flags, || exists(name))
        {
            refuse("writing", &p);
            return INVALID;
        }
        type F =
            unsafe extern "system" fn(Wide, u32, u32, *const c_void, u32, u32, Handle) -> Handle;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(0)(name, access, share, sa, disposition, flags, template) }
    }

    unsafe extern "system" fn create_file_2(
        name: Wide,
        access: u32,
        share: u32,
        disposition: u32,
        params: *const c_void,
    ) -> Handle {
        // CREATEFILE2_EXTENDED_PARAMETERS: dwSize, dwFileAttributes, dwFileFlags…
        let flags = if params.is_null() {
            0
        } else {
            // SAFETY: the caller's structure, at least its first three fields.
            unsafe { params.cast::<u32>().add(2).read_unaligned() }
        };
        if let Some(p) = protected(name)
            && writes(access, disposition, flags, || exists(name))
        {
            refuse("writing", &p);
            return INVALID;
        }
        type F = unsafe extern "system" fn(Wide, u32, u32, u32, *const c_void) -> Handle;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(1)(name, access, share, disposition, params) }
    }

    unsafe extern "system" fn delete_file_w(name: Wide) -> i32 {
        if let Some(p) = protected(name) {
            refuse("deleting", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide) -> i32>(2)(name) }
    }

    unsafe extern "system" fn move_file_w(from: Wide, to: Wide) -> i32 {
        if let Some(p) = any_protected(&[from, to]) {
            refuse("moving", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide, Wide) -> i32>(3)(from, to) }
    }

    unsafe extern "system" fn move_file_ex_w(from: Wide, to: Wide, flags: u32) -> i32 {
        if let Some(p) = any_protected(&[from, to]) {
            refuse("moving", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide, Wide, u32) -> i32>(4)(from, to, flags) }
    }

    unsafe extern "system" fn move_file_with_progress_w(
        from: Wide,
        to: Wide,
        progress: *const c_void,
        data: *const c_void,
        flags: u32,
    ) -> i32 {
        if let Some(p) = any_protected(&[from, to]) {
            refuse("moving", &p);
            return 0;
        }
        type F = unsafe extern "system" fn(Wide, Wide, *const c_void, *const c_void, u32) -> i32;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(5)(from, to, progress, data, flags) }
    }

    unsafe extern "system" fn replace_file_w(
        replaced: Wide,
        replacement: Wide,
        backup: Wide,
        flags: u32,
        exclude: *const c_void,
        reserved: *const c_void,
    ) -> i32 {
        if let Some(p) = any_protected(&[replaced, replacement, backup]) {
            refuse("replacing", &p);
            return 0;
        }
        type F =
            unsafe extern "system" fn(Wide, Wide, Wide, u32, *const c_void, *const c_void) -> i32;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(6)(replaced, replacement, backup, flags, exclude, reserved) }
    }

    unsafe extern "system" fn copy_file_w(from: Wide, to: Wide, fail_if_exists: i32) -> i32 {
        if let Some(p) = protected(to) {
            refuse("copying over", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe {
            orig::<unsafe extern "system" fn(Wide, Wide, i32) -> i32>(7)(from, to, fail_if_exists)
        }
    }

    unsafe extern "system" fn copy_file_ex_w(
        from: Wide,
        to: Wide,
        progress: *const c_void,
        data: *const c_void,
        cancel: *const i32,
        flags: u32,
    ) -> i32 {
        if let Some(p) = protected(to) {
            refuse("copying over", &p);
            return 0;
        }
        type F = unsafe extern "system" fn(
            Wide,
            Wide,
            *const c_void,
            *const c_void,
            *const i32,
            u32,
        ) -> i32;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(8)(from, to, progress, data, cancel, flags) }
    }

    unsafe extern "system" fn copy_file_2(from: Wide, to: Wide, params: *const c_void) -> i32 {
        if let Some(p) = protected(to) {
            refuse("copying over", &p);
            return E_ACCESSDENIED;
        }
        type F = unsafe extern "system" fn(Wide, Wide, *const c_void) -> i32;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(9)(from, to, params) }
    }

    unsafe extern "system" fn set_file_attributes_w(name: Wide, attrs: u32) -> i32 {
        if let Some(p) = protected(name) {
            refuse("changing attributes of", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide, u32) -> i32>(10)(name, attrs) }
    }

    unsafe extern "system" fn create_directory_w(name: Wide, sa: *const c_void) -> i32 {
        // one already there: nothing changes ("already exists", as without the guard)
        if let Some(p) = protected(name).filter(|_| !exists(name)) {
            refuse("creating", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide, *const c_void) -> i32>(11)(name, sa) }
    }

    unsafe extern "system" fn remove_directory_w(name: Wide) -> i32 {
        if let Some(p) = protected(name) {
            refuse("removing", &p);
            return 0;
        }
        // SAFETY: same arguments to the real function.
        unsafe { orig::<unsafe extern "system" fn(Wide) -> i32>(12)(name) }
    }

    unsafe extern "system" fn set_file_information_by_handle(
        file: Handle,
        class: i32,
        info: *const c_void,
        size: u32,
    ) -> i32 {
        // FileRenameInfo, FileRenameInfoEx: a file renamed into the player's folders (one
        // already there cannot be opened for deleting, so not moved out either)
        const RENAME: [i32; 2] = [3, 22];
        if RENAME.contains(&class) && !info.is_null() && size >= 20 {
            // FILE_RENAME_INFO: flags (8 bytes with padding), RootDirectory, FileNameLength, FileName
            // SAFETY: the caller's structure of `size` bytes.
            let target = unsafe {
                let len = (info.cast::<u8>().add(16).cast::<u32>().read_unaligned() / 2) as usize;
                let len = len.min((size as usize - 20) / 2);
                let name = std::slice::from_raw_parts(info.cast::<u8>().add(20).cast::<u16>(), len);
                name.iter().copied().chain(Some(0)).collect::<Vec<u16>>()
            };
            if let Some(p) = protected(target.as_ptr()) {
                refuse("renaming into", &p);
                return 0;
            }
        }
        type F = unsafe extern "system" fn(Handle, i32, *const c_void, u32) -> i32;
        // SAFETY: same arguments to the real function.
        unsafe { orig::<F>(13)(file, class, info, size) }
    }

    /// Resolves the real functions (once is enough; again is harmless).
    fn resolve() -> bool {
        // SAFETY: kernel32 is loaded in every process.
        let k32 = unsafe { GetModuleHandleW(wide("kernel32.dll").as_ptr()) };
        if k32.is_null() {
            return false;
        }
        for (i, name) in NAMES.iter().enumerate() {
            let c: Vec<u8> = name.bytes().chain(Some(0)).collect();
            // SAFETY: loaded module, NUL-terminated name.
            if let Some(f) = unsafe { GetProcAddress(k32, c.as_ptr()) } {
                ORIG[i].store(f as usize, Ordering::Release);
            }
        }
        ORIG.iter().all(|o| o.load(Ordering::Acquire) != 0)
    }

    fn read<T: Copy>(addr: usize) -> Option<T> {
        crate::ue::mem::read::<T>(addr)
    }

    fn c_str(addr: usize) -> Option<String> {
        let mut s = Vec::new();
        for i in 0..80 {
            match read::<u8>(addr + i)? {
                0 => return String::from_utf8(s).ok(),
                b => s.push(b),
            }
        }
        None
    }

    /// Is `dll` (an imported module's name) one through which the file calls come?
    fn file_api(dll: &str) -> bool {
        let d = dll.to_ascii_lowercase();
        [
            "kernel32",
            "kernelbase",
            "api-ms-win-core-file",
            "api-ms-win-core-kernel32",
        ]
        .iter()
        .any(|p| d.starts_with(p))
    }

    /// Writes `value` into the import slot at `at`.
    fn patch(at: usize, value: usize) -> bool {
        let mut old = 0u32;
        // SAFETY: a slot of a loaded module's import table, made writable for one write.
        unsafe {
            if VirtualProtect(at as *const c_void, 8, PAGE_READWRITE, &mut old) == 0 {
                return false;
            }
            (*(at as *const AtomicUsize)).store(value, Ordering::Release);
            let mut ignored = 0u32;
            VirtualProtect(at as *const c_void, 8, old, &mut ignored);
        }
        true
    }

    /// The import slots of the file functions the module at `base` takes from the system:
    /// (index in [`NAMES`], slot address).
    fn file_slots(base: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let Some(nt) = read::<u32>(base + 0x3c).map(|o| base + o as usize) else {
            return out;
        };
        // PE32+ only; import directory = data directory 1
        if read::<u32>(nt) != Some(0x4550) || read::<u16>(nt + 24) != Some(0x20b) {
            return out;
        }
        let Some(imports) = read::<u32>(nt + 24 + 112 + 8).filter(|&r| r != 0) else {
            return out;
        };
        let mut desc = base + imports as usize;
        while let (Some(names), Some(name), Some(slots)) = (
            read::<u32>(desc),
            read::<u32>(desc + 12),
            read::<u32>(desc + 16),
        ) {
            if name == 0 {
                break;
            }
            if names != 0 && c_str(base + name as usize).is_some_and(|d| file_api(&d)) {
                for i in 0.. {
                    let Some(entry) = read::<u64>(base + names as usize + 8 * i) else {
                        break;
                    };
                    if entry == 0 {
                        break;
                    }
                    if entry >> 63 != 0 {
                        continue; // by ordinal
                    }
                    let Some(f) = c_str(base + (entry & 0x7fff_ffff) as usize + 2) else {
                        continue;
                    };
                    if let Some(k) = NAMES.iter().position(|n| *n == f) {
                        out.push((k, base + slots as usize + 8 * i));
                    }
                }
            }
            desc += 20;
        }
        out
    }

    /// Redirects the file calls imported by the module at `base`; returns how many slots.
    pub(super) fn patch_module(base: usize) -> usize {
        let hooks = hooks();
        file_slots(base)
            .into_iter()
            .filter(|&(k, at)| {
                read::<usize>(at).is_some_and(|v| v != hooks[k]) && patch(at, hooks[k])
            })
            .count()
    }

    /// The module at `base` opens its files through the guard: it imports `CreateFileW` and
    /// every such slot is redirected.
    pub(super) fn guards_module(base: usize) -> bool {
        let hooks = hooks();
        let create: Vec<usize> = file_slots(base)
            .into_iter()
            .filter(|&(k, _)| NAMES[k] == "CreateFileW")
            .map(|(_, at)| at)
            .collect();
        !create.is_empty() && create.iter().all(|&at| read::<usize>(at) == Some(hooks[0]))
    }

    /// Uncrashed's own executable (the process's main module) opens its files through the guard:
    /// without it the bridge does not drive Uncrashed (its saves could be written).
    pub fn guards_main() -> bool {
        // SAFETY: main module of the process; no reference taken.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        base != 0 && guards_module(base)
    }

    #[cfg(test)]
    pub(super) fn resolve_for_tests() {
        assert!(resolve());
    }

    /// Redirects the file calls of every module loaded, but the bridge's own and the system's
    /// file modules. Again later: modules loaded since are covered, the others left as they are.
    pub fn install() -> Result<(usize, usize), String> {
        if !resolve() {
            return Err("file functions not found in kernel32".into());
        }
        let module_of = |name: &str| {
            // SAFETY: NUL-terminated name; no reference taken.
            unsafe { GetModuleHandleW(wide(name).as_ptr()) as usize }
        };
        let mut own: windows_sys::Win32::Foundation::HMODULE = std::ptr::null_mut();
        // SAFETY: an address inside this module; no reference taken.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                install as *const () as *const u16,
                &mut own,
            );
        }
        let skip = [
            own as usize,
            module_of("kernel32.dll"),
            module_of("kernelbase.dll"),
            module_of("ntdll.dll"),
        ];
        let mut modules = vec![std::ptr::null_mut(); 1024];
        let mut needed = 0u32;
        // SAFETY: our own process; the buffer holds `len` handles.
        let ok = unsafe {
            K32EnumProcessModules(
                GetCurrentProcess(),
                modules.as_mut_ptr(),
                (modules.len() * size_of::<usize>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err("modules not listed".into());
        }
        modules.truncate((needed as usize / size_of::<usize>()).min(modules.len()));
        let (mut slots, mut touched) = (0, 0);
        for m in modules.iter().map(|&m| m as usize) {
            if m == 0 || skip.contains(&m) {
                continue;
            }
            let n = patch_module(m);
            slots += n;
            touched += usize::from(n > 0);
        }
        Ok((slots, touched))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_compared_whatever_their_spelling() {
        assert_eq!(
            normalize(r"\\?\C:/Users/P/AppData/Roaming/Uncrashed/"),
            r"c:\users\p\appdata\roaming\uncrashed"
        );
        let roots = vec![normalize(r"C:\Users\P\AppData\Roaming\Uncrashed")];
        assert!(under(
            &roots,
            r"C:\Users\P\AppData\Roaming\Uncrashed\7656\RC\RC_x.json"
        ));
        assert!(under(&roots, r"c:/users/p/appdata/roaming/UNCRASHED"));
        assert!(!under(
            &roots,
            r"C:\Users\P\AppData\Roaming\UncrashedOther\a.json"
        ));
        assert!(!under(
            &roots,
            r"C:\Users\P\AppData\Local\Uncrashed\Saved\Logs\u.log"
        ));
    }

    #[test]
    fn only_opening_to_read_goes_through() {
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const OPEN_EXISTING: u32 = 3;
        let never = || -> bool { panic!("not asked") };
        assert!(!writes(GENERIC_READ, OPEN_EXISTING, 0x80, never));
        assert!(writes(GENERIC_WRITE, OPEN_EXISTING, 0, never));
        assert!(writes(0x1_0000, OPEN_EXISTING, 0, never), "DELETE");
        assert!(writes(GENERIC_READ, 2, 0, never), "CREATE_ALWAYS");
        assert!(
            writes(GENERIC_READ, OPEN_EXISTING, 0x0400_0000, never),
            "delete on close"
        );
        assert!(
            writes(GENERIC_READ, 4, 0, || false),
            "OPEN_ALWAYS creates a missing file"
        );
        assert!(!writes(GENERIC_READ, 4, 0, || true));
    }

    #[test]
    fn player_roots_cover_saves_and_config() {
        let r = player_roots();
        assert!(r.iter().any(|p| p.ends_with(r"roaming\uncrashed")));
        assert!(r.iter().any(|p| p.ends_with(r"uncrashed\saved\savegames")));
        assert!(r.iter().any(|p| p.ends_with(r"uncrashed\saved\config")));
    }

    /// End to end on this test program's own import table: once redirected, writing, deleting
    /// and renaming into the protected folder fail; reading still works; elsewhere is untouched.
    #[cfg(windows)]
    #[test]
    fn writes_into_the_players_folders_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Uncrashed");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("RC_radio.json");
        std::fs::write(&file, b"bindings").unwrap();
        let outside = dir.path().join("elsewhere.txt");

        set_roots(&[root.to_string_lossy().into_owned()]);
        imp_test::resolve_and_patch_self();
        assert!(
            guards_main(),
            "this program's own file calls go through the guard"
        );
        assert!(
            !imp_test::guards_ntdll(),
            "a module without the system's file imports is not guarded"
        );

        let before = refused();
        let err = std::fs::write(&file, b"cleared").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::fs::remove_file(&file).is_err());
        std::fs::write(&outside, b"x").unwrap();
        assert!(std::fs::rename(&outside, root.join("new.json")).is_err());
        assert!(std::fs::create_dir(root.join("sub")).is_err());
        assert_eq!(
            std::fs::create_dir(&root).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists,
            "an existing folder answers as without the guard"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"bindings");
        assert!(!root.join("new.json").exists());
        assert!(refused() >= before + 4);

        // what lies outside stays writable, and the folder writable again once unprotected
        std::fs::write(&outside, b"y").unwrap();
        set_roots(&[]);
        std::fs::write(&file, b"after").unwrap();
    }

    #[cfg(windows)]
    mod imp_test {
        /// Redirects this test program's own imports (its module is the process's main one).
        pub fn resolve_and_patch_self() -> usize {
            // SAFETY: main module of the process.
            let base = unsafe {
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())
            } as usize;
            super::super::imp::resolve_for_tests();
            super::super::imp::patch_module(base)
        }

        pub fn guards_ntdll() -> bool {
            let name: Vec<u16> = "ntdll.dll".encode_utf16().chain(Some(0)).collect();
            // SAFETY: NUL-terminated name; no reference taken.
            let base = unsafe {
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(name.as_ptr())
            } as usize;
            super::super::imp::guards_module(base)
        }
    }
}
