// SPDX-License-Identifier: GPL-3.0-or-later
//! Captures of Uncrashed's window during the lens measurement (`--capture <dir>`): the bridge
//! announces each phase in its shared message (`lens on`, `lens off`, `lens k0.5`…); the bench
//! saves the window's image for each, as BMP, into the given folder.

/// The file for a phase message; `None` for anything that is not a phase to capture.
#[must_use]
pub fn file_name(message: &str) -> Option<String> {
    let phase = message.strip_prefix("lens ")?;
    let plain = !phase.is_empty()
        && phase
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.');
    (plain && phase != "done").then(|| format!("lens-{phase}.bmp"))
}

/// A 24-bit BMP of `w` × `h` from bottom-up BGR rows (`w * 3` bytes each, unpadded).
#[must_use]
pub fn bmp(w: usize, h: usize, bgr: &[u8]) -> Vec<u8> {
    let row = w * 3;
    let stride = row.div_ceil(4) * 4;
    let size = 54 + stride * h;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(size as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 24]);
    for y in 0..h {
        b.extend_from_slice(&bgr[y * row..(y + 1) * row]);
        b.resize(b.len() + stride - row, 0);
    }
    b
}

/// The image of the largest visible window of process `pid` (client area, as composed by the
/// GPU), as a BMP.
#[cfg(windows)]
pub fn window_bmp(pid: u32) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Search {
        pid: u32,
        best: HWND,
        area: i64,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> i32 {
        // SAFETY: `l` is the `Search` passed to EnumWindows, alive during the call.
        let s = unsafe { &mut *(l as *mut Search) };
        let mut pid = 0;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: plain queries on a window handle given by EnumWindows.
        unsafe {
            GetWindowThreadProcessId(h, &mut pid);
            if pid == s.pid && IsWindowVisible(h) != 0 && GetClientRect(h, &mut r) != 0 {
                let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
                if area > s.area {
                    s.area = area;
                    s.best = h;
                }
            }
        }
        1
    }
    let mut s = Search {
        pid,
        best: std::ptr::null_mut(),
        area: 0,
    };
    // SAFETY: the callback only reads windows and writes into `s`.
    unsafe { EnumWindows(Some(each), &mut s as *mut Search as LPARAM) };
    if s.best.is_null() {
        return Err("no visible Uncrashed window".into());
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: GDI calls on our own memory DC and bitmap, released below.
    unsafe {
        GetClientRect(s.best, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bitmap);
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT: the client area, including GPU-composed content
        let printed = PrintWindow(s.best, dc, 3) != 0;
        SelectObject(dc, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: h,
            biPlanes: 1,
            biBitCount: 24,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let row = (w as usize * 3).div_ceil(4) * 4;
        let mut px = vec![0u8; row * h as usize];
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            px.as_mut_ptr().cast::<c_void>(),
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        if !printed || lines != h {
            return Err("window not captured".into());
        }
        // rows back to unpadded BGR
        let tight: Vec<u8> = px
            .chunks_exact(row)
            .flat_map(|r| r[..w as usize * 3].iter().copied())
            .collect();
        Ok(bmp(w as usize, h as usize, &tight))
    }
}

#[cfg(not(windows))]
pub fn window_bmp(_pid: u32) -> Result<Vec<u8>, String> {
    Err("captures need Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_files() {
        assert_eq!(file_name("lens on").as_deref(), Some("lens-on.bmp"));
        assert_eq!(file_name("lens k0.5").as_deref(), Some("lens-k0.5.bmp"));
        assert_eq!(file_name("lens done"), None);
        assert_eq!(file_name("lens failed: no CameraFPV"), None);
        assert_eq!(file_name(""), None);
        assert_eq!(file_name("loading"), None);
    }

    #[test]
    fn bmp_layout() {
        // 2×1, bottom-up rows of BGR padded to 4 bytes
        let b = bmp(2, 1, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(&b[..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(b[2..6].try_into().unwrap()) as usize,
            b.len()
        );
        assert_eq!(u32::from_le_bytes(b[10..14].try_into().unwrap()), 54);
        assert_eq!(i32::from_le_bytes(b[18..22].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(b[28..30].try_into().unwrap()), 24);
        assert_eq!(&b[54..], &[1, 2, 3, 4, 5, 6, 0, 0]);
    }
}
