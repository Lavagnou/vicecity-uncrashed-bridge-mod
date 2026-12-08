// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe memory reads: they reject null and any unreadable area.
//!
//! Every read goes through `ReadProcessMemory` on our own process: an area freed by another
//! Unreal thread (loading, rendering) between the check and the read makes the read fail instead
//! of crashing Uncrashed.

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Copies `len` bytes from `addr` into `out`, or `false` if any part is unreadable.
fn copy(addr: usize, out: *mut u8, len: usize) -> bool {
    if addr < 0x10000 || addr.checked_add(len).is_none() {
        return false;
    }
    let mut got = 0usize;
    // SAFETY: `out` is `len` writable bytes; Windows rejects an unreadable source without
    // faulting (ERROR_PARTIAL_COPY / ERROR_NOACCESS).
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            out.cast(),
            len,
            &mut got,
        )
    };
    ok != 0 && got == len
}

/// Reads a `T` at `addr`, or `None` if the area is not readable.
pub fn read<T: Copy>(addr: usize) -> Option<T> {
    let mut v = std::mem::MaybeUninit::<T>::uninit();
    // SAFETY: `T: Copy` read byte for byte; returned only if the copy is complete.
    copy(addr, v.as_mut_ptr().cast(), size_of::<T>()).then(|| unsafe { v.assume_init() })
}

/// Reads a non-null pointer.
pub fn ptr(addr: usize) -> Option<usize> {
    read::<usize>(addr).filter(|&p| p != 0)
}

pub fn bytes(addr: usize, len: usize) -> Option<Vec<u8>> {
    let mut v = vec![0u8; len];
    copy(addr, v.as_mut_ptr(), len).then_some(v)
}

/// `FString` at `addr` (UTF-16, NUL-terminated; empty if implausible).
pub fn read_fstring(addr: usize) -> Option<String> {
    let data = ptr(addr)?;
    let num = read::<i32>(addr + 8)?;
    if !(1..=4096).contains(&num) {
        return Some(String::new());
    }
    let bytes = bytes(data, 2 * (num as usize - 1))?;
    let wide: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(String::from_utf16_lossy(&wide))
}

/// `FText`: its text data holds a shared pointer to the display string (UE 4.27 `FTextData`).
pub fn read_ftext(addr: usize) -> Option<String> {
    let data = ptr(addr)?;
    let display = ptr(data + 8)?;
    read_fstring(display)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_nonexistent_area_rejected() {
        assert_eq!(read::<u64>(0), None);
        assert_eq!(read::<u64>(8), None);
        assert_eq!(read::<u64>(usize::MAX - 3), None);
        let v = 0x1122_3344_u32;
        assert_eq!(read::<u32>(&v as *const u32 as usize), Some(0x1122_3344));
    }

    #[test]
    fn area_freed_after_read_is_rejected() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        // SAFETY: area allocated then freed here; no reference outlives it.
        unsafe {
            let p = VirtualAlloc(
                std::ptr::null(),
                1 << 20,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as usize;
            assert_ne!(p, 0);
            (p as *mut u64).write(7);
            assert_eq!(read::<u64>(p), Some(7));
            VirtualFree(p as *mut _, 0, MEM_RELEASE);
            // another thread (Unreal loading) may have freed the area between two reads
            assert_eq!(read::<u64>(p + 64), None);
            assert_eq!(bytes(p + 128, 16), None);
        }
    }
}
