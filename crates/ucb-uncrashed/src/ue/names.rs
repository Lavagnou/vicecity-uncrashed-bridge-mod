// SPDX-License-Identifier: GPL-3.0-or-later
//! Unreal names (UE 4.27 `FNamePool`).

use super::layout::UE427 as L;
use super::mem;

/// Maximum length of an Unreal name (`NAME_SIZE`).
const MAX_LEN: usize = 1024;

/// Entry header: (wide characters?, length in characters).
pub fn entry_header(h: u16) -> (bool, usize) {
    (h & 1 == 1, (h >> 6) as usize)
}

/// Text of the name with comparison index `index` in pool `pool`.
///
/// # Safety
/// `pool` must be the address of a UE 4.27 `FNamePool`; the reads themselves are checked.
pub unsafe fn resolve(pool: *const u8, index: u32) -> Option<String> {
    let pool = pool as usize;
    let block = (index >> 16) as usize;
    let current = mem::read::<u32>(pool + L.pool_current_block)? as usize;
    if block > current {
        return None;
    }
    let base = mem::ptr(pool + L.pool_blocks + 8 * block)?;
    let entry = base + 2 * (index & 0xFFFF) as usize;
    let (wide, len) = entry_header(mem::read::<u16>(entry)?);
    if len == 0 || len > MAX_LEN {
        return None;
    }
    if wide {
        let raw = mem::bytes(entry + 2, len * 2)?;
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        Some(String::from_utf16_lossy(&units))
    } else {
        // narrow entries: Latin-1
        Some(
            mem::bytes(entry + 2, len)?
                .into_iter()
                .map(char::from)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ue::fake::Fake;

    #[test]
    fn name_header() {
        assert_eq!(entry_header(5 << 6), (false, 5));
        assert_eq!(entry_header((3 << 6) | 1), (true, 3));
    }

    #[test]
    fn name_resolution() {
        let mut f = Fake::new();
        f.name("Engine");
        let i = f.name("DronePawn");
        // SAFETY: valid fake pool.
        unsafe {
            assert_eq!(resolve(f.pool() as *const u8, 0).as_deref(), Some("None"));
            assert_eq!(
                resolve(f.pool() as *const u8, i).as_deref(),
                Some("DronePawn")
            );
        }
    }

    #[test]
    fn name_out_of_bounds() {
        let f = Fake::new();
        // block 3: beyond CurrentBlock (0)
        // SAFETY: valid fake pool; the function must not read anything outside the pool.
        assert_eq!(unsafe { resolve(f.pool() as *const u8, 3 << 16) }, None);
    }
}
