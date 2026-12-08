// SPDX-License-Identifier: GPL-3.0-or-later
//! The graphics adapter GTA renders on, as an index for Uncrashed's `-graphicsadapter=`: Unreal
//! counts adapters in DXGI enumeration order.

/// The index, in `IDXGIFactory1::EnumAdapters1` order, of the adapter whose LUID is `luid`
/// (low part | high part << 32).
#[cfg(windows)]
#[must_use]
pub fn adapter_index(luid: u64) -> Option<u32> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    // SAFETY: plain DXGI enumeration, every interface released on drop.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok().map(|a| (i, a)))
            .find(|(_, a)| a.GetDesc1().is_ok_and(|d| luid_of(d.AdapterLuid) == luid))
            .map(|(i, _)| i)
    }
}

/// A LUID as one number (low part | high part << 32).
#[cfg(windows)]
#[must_use]
pub fn luid_of(l: windows::Win32::Foundation::LUID) -> u64 {
    u64::from(l.LowPart) | (u64::from(l.HighPart as u32) << 32)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "enumerates the machine's adapters"]
    fn the_first_adapter_found_by_its_luid() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let luid = unsafe {
            let f: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            luid_of(f.EnumAdapters1(0).unwrap().GetDesc1().unwrap().AdapterLuid)
        };
        assert_eq!(adapter_index(luid), Some(0));
        assert_eq!(adapter_index(u64::MAX), None);
    }
}
