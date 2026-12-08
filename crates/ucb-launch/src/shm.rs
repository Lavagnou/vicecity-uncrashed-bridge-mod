// SPDX-License-Identifier: GPL-3.0-or-later
//! The shared memory region, created by the client before the bridge is injected.

use crate::process::{LaunchError, wide};
use ucb_proto::{SHM_SIZE, Shared, shm_name};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};

pub struct SharedMapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    shared: &'static Shared,
}

// SAFETY: the view stays valid as long as the mapping lives; `Shared` is `Sync`.
unsafe impl Send for SharedMapping {}

impl SharedMapping {
    /// Creates and initialises the `shm_name(pid)` region.
    pub fn create(pid: u32) -> Result<SharedMapping, LaunchError> {
        let name = wide(&shm_name(pid));
        // SAFETY: mapping backed by the paging file, `SHM_SIZE` bytes, full view; the view
        // is page-aligned, hence 8-aligned.
        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                SHM_SIZE as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return Err(LaunchError::Win32(
                    "creating the shared memory",
                    last_error(),
                ));
            }
            let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SHM_SIZE);
            if view.Value.is_null() {
                let e = last_error();
                CloseHandle(handle);
                return Err(LaunchError::Win32("mapping a view of the shared memory", e));
            }
            let shared = Shared::init(view.Value.cast());
            Ok(SharedMapping {
                handle,
                view,
                shared,
            })
        }
    }

    pub fn shared(&self) -> &Shared {
        self.shared
    }
}

impl Drop for SharedMapping {
    fn drop(&mut self) {
        // SAFETY: view and handle created by `create`.
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.handle);
        }
    }
}

fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucb_proto::BridgeStatus;
    use windows_sys::Win32::System::Memory::{
        FILE_MAP_ALL_ACCESS, MapViewOfFile, OpenFileMappingW,
    };

    #[test]
    fn shared_memory_visible() {
        let m = SharedMapping::create(4242).unwrap();
        assert_eq!(m.shared().header.status(), BridgeStatus::Absent);
        let name = crate::process::wide(&ucb_proto::shm_name(4242));
        // SAFETY: zero-terminated name; view of the whole region.
        let view = unsafe {
            let h = OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr());
            assert!(!h.is_null());
            MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, ucb_proto::SHM_SIZE)
        };
        assert!(!view.Value.is_null());
        let other = unsafe { ucb_proto::Shared::attach(view.Value.cast()) }.unwrap();
        m.shared().header.set_status(BridgeStatus::Flying);
        assert_eq!(other.header.status(), BridgeStatus::Flying);
    }
}
