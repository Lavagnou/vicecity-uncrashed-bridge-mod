// SPDX-License-Identifier: GPL-3.0-or-later
//! Development probe (explore mode `capture`): can the mod take Uncrashed's own OSD as an image?
//! `IDXGISwapChain::Present` is hooked (its table found through a dummy D3D11 chain on a hidden
//! window); on request, the presented image is copied to a CPU-readable texture and saved as two
//! half-size BMPs next to the bridge, colour and alpha, with a few statistics in the log. The
//! images are Uncrashed renders: they stay on this machine, never in the repository.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{HRESULT, Interface};

const SLOT_PRESENT: usize = 8;
const SLOT_PRESENT1: usize = 22;
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL1: AtomicUsize = AtomicUsize::new(0);
static PRESENTS1: AtomicU64 = AtomicU64::new(0);
/// Frames are captured but not shown: `Present` returns without presenting.
static SKIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ORIGINAL_CLEAR: AtomicUsize = AtomicUsize::new(0);
static CLEARS: AtomicU64 = AtomicU64::new(0);
/// Statistics of the cleared render targets are being gathered.
static CLEAR_STATS_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Texture → (clears, description).
static CLEAR_STATS: Mutex<Vec<(usize, u64, String)>> = Mutex::new(Vec::new());
/// The viewport's size (width << 32 | height): the texture captured at its clear.
static TARGET: AtomicU64 = AtomicU64::new(0);
/// A capture asked for at the next clear of a viewport-sized target.
static WANTED_CLEAR: Mutex<Option<(String, PathBuf)>> = Mutex::new(None);
static PRESENTS: AtomicU64 = AtomicU64::new(0);
/// The next capture: its file name stem and folder.
static WANTED: Mutex<Option<(String, PathBuf)>> = Mutex::new(None);
/// The capture asked for is saved at full size, colour only.
static FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Lines for the explore log, written on the render thread.
static REPORT: Mutex<Vec<String>> = Mutex::new(Vec::new());

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;
type ClearFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32);

/// Render-target clears since the hook was installed.
pub fn clears() -> u64 {
    CLEARS.load(Ordering::Relaxed)
}

/// The viewport's size, to recognise its back buffer among the cleared targets.
pub fn set_target(w: u32, h: u32) {
    TARGET.store(u64::from(w) << 32 | u64::from(h), Ordering::Relaxed);
}

/// Starts or stops gathering the cleared targets; stopping reports them.
pub fn clear_stats(on: bool) {
    CLEAR_STATS_ON.store(on, Ordering::Relaxed);
    if !on && let Ok(mut s) = CLEAR_STATS.lock() {
        s.sort_by_key(|e| std::cmp::Reverse(e.1));
        for (tex, n, d) in s.iter().take(12) {
            report(format!("cleared {tex:#x}: {n} times, {d}"));
        }
        s.clear();
    }
}

/// Captures the viewport-sized target at its next clear (its previous frame, complete).
pub fn request_at_clear(name: &str, dir: PathBuf) {
    if let Ok(mut w) = WANTED_CLEAR.lock() {
        *w = Some((name.to_owned(), dir));
    }
}

unsafe extern "system" fn clear(ctx: *mut c_void, rtv: *mut c_void, color: *const f32) {
    CLEARS.fetch_add(1, Ordering::Relaxed);
    let stats = CLEAR_STATS_ON.load(Ordering::Relaxed);
    let wanted = WANTED_CLEAR.lock().map(|w| w.is_some()).unwrap_or(false);
    if (stats || wanted) && !rtv.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: a live view passed to the clear being made, on the context's thread.
            unsafe { inspect(rtv, color, stats) }
        }));
    }
    // SAFETY: the original `ClearRenderTargetView` of this table.
    unsafe {
        std::mem::transmute::<usize, ClearFn>(ORIGINAL_CLEAR.load(Ordering::Acquire))(
            ctx, rtv, color,
        );
    }
}

/// # Safety
/// `rtv` is a live render-target view; called on its context's thread.
unsafe fn inspect(rtv: *mut c_void, color: *const f32, stats: bool) {
    // SAFETY: caller's contract.
    unsafe {
        let Some(view) = ID3D11RenderTargetView::from_raw_borrowed(&rtv) else {
            return;
        };
        let Ok(res) = view.GetResource() else { return };
        let Ok(tex) = res.cast::<ID3D11Texture2D>() else {
            return;
        };
        let mut d = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut d);
        if stats {
            let c = if color.is_null() {
                [0.0; 4]
            } else {
                *(color as *const [f32; 4])
            };
            let key = tex.as_raw() as usize;
            if let Ok(mut s) = CLEAR_STATS.lock() {
                match s.iter_mut().find(|e| e.0 == key) {
                    Some(e) => e.1 += 1,
                    None => s.push((
                        key,
                        1,
                        format!(
                            "{}x{} {:?} bind {:#x} misc {:#x} usage {:?} clear {c:?}",
                            d.Width, d.Height, d.Format, d.BindFlags, d.MiscFlags, d.Usage
                        ),
                    )),
                }
            }
        }
        let target = TARGET.load(Ordering::Relaxed);
        if u64::from(d.Width) << 32 | u64::from(d.Height) == target {
            let wanted = WANTED_CLEAR.lock().ok().and_then(|mut w| w.take());
            if let Some((name, dir)) = wanted {
                report(format!(
                    "capture {name}: at the clear of {:#x}",
                    tex.as_raw() as usize
                ));
                if let Err(e) = capture_texture(&tex, &name, &dir, false) {
                    report(format!("capture {name}: {e}"));
                }
            }
        }
    }
}

/// Frames presented through `Present1`.
pub fn presents1() -> u64 {
    PRESENTS1.load(Ordering::Relaxed)
}

unsafe extern "system" fn present1(
    this: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    PRESENTS1.fetch_add(1, Ordering::Relaxed);
    take_wanted(this);
    take_sequence(this);
    if SKIP.load(Ordering::Relaxed) {
        return HRESULT(0);
    }
    // SAFETY: the original `Present1` of this table.
    unsafe {
        std::mem::transmute::<usize, Present1Fn>(ORIGINAL1.load(Ordering::Acquire))(
            this, sync, flags, params,
        )
    }
}

/// The capture asked for, taken from the chain `this` being presented.
fn take_wanted(this: *mut c_void) {
    let wanted = WANTED.lock().ok().and_then(|mut w| w.take());
    if let Some((name, dir)) = wanted {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `this` is the chain being presented, on its presenting thread.
            unsafe { capture(this, &name, &dir) }
        }));
        match r {
            Ok(Ok(())) => {}
            Ok(Err(e)) => report(format!("capture {name}: {e}")),
            Err(_) => report(format!("capture {name}: panic")),
        }
    }
}

/// Presents skipped (`true`) or made again.
pub fn set_skip(skip: bool) {
    SKIP.store(skip, Ordering::Relaxed);
}

/// Frames presented since the hook was installed.
pub fn presents() -> u64 {
    PRESENTS.load(Ordering::Relaxed)
}

/// The lines gathered since the last call.
pub fn take_report() -> Vec<String> {
    REPORT
        .lock()
        .map(|mut r| std::mem::take(&mut *r))
        .unwrap_or_default()
}

/// Captures the next presented frame (two half-size BMPs, colour and alpha).
pub fn request(name: &str, dir: PathBuf) {
    if let Ok(mut w) = WANTED.lock() {
        FULL.store(false, Ordering::Relaxed);
        *w = Some((name.to_owned(), dir));
    }
}

/// Captures the next presented frame at full size, colour only (`ucb-capture-<name>.bmp`).
pub fn request_full(name: &str, dir: PathBuf) {
    if let Ok(mut w) = WANTED.lock() {
        FULL.store(true, Ordering::Relaxed);
        *w = Some((name.to_owned(), dir));
    }
}

/// Is a capture asked for and not yet taken?
pub fn pending() -> bool {
    WANTED.lock().is_ok_and(|w| w.is_some())
}

/// A frame as presented, its rows as mapped.
struct Frame {
    index: u32,
    ms: u64,
    w: usize,
    h: usize,
    pitch: usize,
    format: DXGI_FORMAT,
    data: Vec<u8>,
}

/// The sequence being recorded: every presented frame, written by a thread of its own.
struct Sequence {
    next: u32,
    tx: std::sync::mpsc::SyncSender<Frame>,
}

static SEQUENCE: Mutex<Option<Sequence>> = Mutex::new(None);

thread_local! {
    /// The CPU-readable copy of the presented image, kept between frames of a sequence.
    static STAGING: std::cell::RefCell<Option<(ID3D11Texture2D, D3D11_TEXTURE2D_DESC)>> =
        const { std::cell::RefCell::new(None) };
}

/// Records every presented frame from now on, full size, as `ucb-seq-<name>-NNNN.bmp` with
/// their times in `ucb-seq-<name>.csv` (frame, ms). The game waits for the disk if needed:
/// no frame is skipped.
pub fn start_sequence(name: &str, dir: PathBuf) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(24);
    let name = name.to_owned();
    let spawned = std::thread::Builder::new()
        .name("ucb-sequence".into())
        .spawn(move || {
            let mut times = String::from("frame,ms\n");
            let mut written = 0u32;
            for f in rx {
                let bgr = bgr_bottom_up(&f.data, f.w, f.h, f.pitch, f.format);
                let path = dir.join(format!("ucb-seq-{name}-{:04}.bmp", f.index));
                match write_bmp(&path, f.w, f.h, &bgr) {
                    Ok(()) => written += 1,
                    Err(e) => report(format!("sequence {name}: {e}")),
                }
                times.push_str(&format!("{},{}\n", f.index, f.ms));
            }
            let _ = std::fs::write(dir.join(format!("ucb-seq-{name}.csv")), times);
            report(format!("sequence {name}: {written} frames written"));
        });
    match spawned {
        Ok(_) => {
            if let Ok(mut s) = SEQUENCE.lock() {
                *s = Some(Sequence { next: 0, tx });
            }
        }
        Err(e) => report(format!("sequence: no writer thread ({e})")),
    }
}

/// Stops the sequence; returns the frames taken (the writer finishes on its own).
pub fn stop_sequence() -> u32 {
    SEQUENCE
        .lock()
        .ok()
        .and_then(|mut s| s.take())
        .map_or(0, |s| s.next)
}

/// The next frame of the sequence, if one is recorded, from the chain `this`.
fn take_sequence(this: *mut c_void) {
    let Some((index, tx)) = SEQUENCE.lock().ok().and_then(|mut s| {
        let s = s.as_mut()?;
        s.next += 1;
        Some((s.next - 1, s.tx.clone()))
    }) else {
        return;
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `this` is the chain being presented, on its presenting thread.
        unsafe { read_frame(this, index) }
    }));
    match r {
        Ok(Ok(f)) => {
            let _ = tx.send(f);
        }
        Ok(Err(e)) => report(format!("sequence frame {index}: {e}")),
        Err(_) => report(format!("sequence frame {index}: panic")),
    }
}

/// # Safety
/// `this` is a live swap chain, called from its presenting thread.
unsafe fn read_frame(this: *mut c_void, index: u32) -> Result<Frame, String> {
    // SAFETY: caller's contract; D3D11 calls on the chain's own device and immediate context.
    unsafe {
        let chain = IDXGISwapChain::from_raw_borrowed(&this).ok_or("no chain")?;
        let tex: ID3D11Texture2D = chain.GetBuffer(0).map_err(|e| format!("GetBuffer: {e}"))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        let device = tex.GetDevice().map_err(|e| format!("GetDevice: {e}"))?;
        let ctx = device
            .GetImmediateContext()
            .map_err(|e| format!("context: {e}"))?;
        let staging = STAGING.with(|cell| -> Result<ID3D11Texture2D, String> {
            let mut cell = cell.borrow_mut();
            if let Some((t, d)) = cell.as_ref()
                && d.Width == desc.Width
                && d.Height == desc.Height
                && d.Format == desc.Format
            {
                return Ok(t.clone());
            }
            let sd = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                MipLevels: 1,
                ArraySize: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..desc
            };
            let mut t = None;
            device
                .CreateTexture2D(&sd, None, Some(&mut t))
                .map_err(|e| format!("staging: {e}"))?;
            let t = t.ok_or("no staging texture")?;
            *cell = Some((t.clone(), desc));
            Ok(t)
        })?;
        ctx.CopyResource(&staging, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map: {e}"))?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let pitch = mapped.RowPitch as usize;
        let data = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * h).to_vec();
        ctx.Unmap(&staging, 0);
        Ok(Frame {
            index,
            ms: crate::now_ms(),
            w,
            h,
            pitch,
            format: desc.Format,
            data,
        })
    }
}

/// A mapped frame (`pitch` bytes per row) as bottom-up BGR rows, unpadded, for a BMP.
fn bgr_bottom_up(data: &[u8], w: usize, h: usize, pitch: usize, format: DXGI_FORMAT) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 3);
    for y in (0..h).rev() {
        for x in 0..w {
            let o = y * pitch + x * 4;
            let Some(v) = data.get(o..o + 4) else {
                out.extend([0, 0, 0]);
                continue;
            };
            let bgr = match format {
                DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => [v[0], v[1], v[2]],
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => [v[2], v[1], v[0]],
                DXGI_FORMAT_R10G10B10A2_UNORM => {
                    let p = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
                    let c = |s: u32| ((p >> s & 0x3ff) >> 2) as u8;
                    [c(20), c(10), c(0)]
                }
                _ => [0, 0, 0],
            };
            out.extend(bgr);
        }
    }
    out
}

fn report(s: String) {
    if let Ok(mut r) = REPORT.lock() {
        r.push(s);
    }
}

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
    take_wanted(this);
    take_sequence(this);
    if SKIP.load(Ordering::Relaxed) {
        return HRESULT(0);
    }
    // SAFETY: the original `Present` of this table.
    unsafe {
        std::mem::transmute::<usize, PresentFn>(ORIGINAL.load(Ordering::Acquire))(this, sync, flags)
    }
}

/// # Safety
/// `this` is a live swap chain, called from its presenting thread.
unsafe fn capture(this: *mut c_void, name: &str, dir: &std::path::Path) -> Result<(), String> {
    // SAFETY: caller's contract; D3D11 calls on the chain's own device and immediate context.
    unsafe {
        let chain = IDXGISwapChain::from_raw_borrowed(&this).ok_or("no chain")?;
        let cdesc = chain.GetDesc().map_err(|e| format!("GetDesc: {e}"))?;
        let tex: ID3D11Texture2D = chain.GetBuffer(0).map_err(|e| format!("GetBuffer: {e}"))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        report(format!(
            "capture {name}: {}x{} format {:?} samples {} chain buffers {} swap effect {:?} windowed {:?}",
            desc.Width,
            desc.Height,
            desc.Format,
            desc.SampleDesc.Count,
            cdesc.BufferCount,
            cdesc.SwapEffect,
            cdesc.Windowed
        ));
        capture_texture(&tex, name, dir, FULL.load(Ordering::Relaxed))
    }
}

/// Saves `tex` (copied through its own device's immediate context) as colour and alpha BMPs.
///
/// # Safety
/// Called on the thread that owns the texture's immediate context.
unsafe fn capture_texture(
    tex: &ID3D11Texture2D,
    name: &str,
    dir: &std::path::Path,
    full: bool,
) -> Result<(), String> {
    // SAFETY: caller's contract.
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        let device = tex.GetDevice().map_err(|e| format!("GetDevice: {e}"))?;
        let ctx = device
            .GetImmediateContext()
            .map_err(|e| format!("context: {e}"))?;
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..desc
        };
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| format!("staging: {e}"))?;
        let staging = staging.ok_or("no staging texture")?;
        ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map: {e}"))?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let pitch = mapped.RowPitch as usize;
        let data = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * h);
        let bgra = matches!(
            desc.Format,
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        );
        let rgba8 = matches!(
            desc.Format,
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        );
        let ten = desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM;
        // pixel → (r, g, b, a) in 0..=255
        let px = |x: usize, y: usize| -> [u8; 4] {
            let o = y * pitch + x * 4;
            let v = &data[o..o + 4];
            if bgra {
                [v[2], v[1], v[0], v[3]]
            } else if rgba8 {
                [v[0], v[1], v[2], v[3]]
            } else if ten {
                let p = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
                let c = |s: u32| ((p >> s & 0x3ff) >> 2) as u8;
                [c(0), c(10), c(20), ((p >> 30) * 85) as u8]
            } else {
                [0, 0, 0, 0]
            }
        };
        if full {
            let mut rgb = Vec::with_capacity(w * h * 3);
            for y in (0..h).rev() {
                for x in 0..w {
                    let [r, g, b, _] = px(x, y);
                    rgb.extend([b, g, r]);
                }
            }
            ctx.Unmap(&staging, 0);
            write_bmp(&dir.join(format!("ucb-capture-{name}.bmp")), w, h, &rgb)?;
            report(format!("capture {name}: {w}x{h} written"));
            return Ok(());
        }
        let mut hist = [0u64; 3];
        let mut lit = 0u64;
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let [r, g, b, a] = px(x, y);
                hist[match a {
                    0 => 0,
                    255 => 2,
                    _ => 1,
                }] += 1;
                if r > 8 || g > 8 || b > 8 {
                    lit += 1;
                }
            }
        }
        report(format!(
            "capture {name}: alpha 0: {}, between: {}, 255: {}; non-black pixels {} (half-size samples)",
            hist[0], hist[1], hist[2], lit
        ));
        let (hw, hh) = (w / 2, h / 2);
        let mut rgb = Vec::with_capacity(hw * hh * 3);
        let mut alpha = Vec::with_capacity(hw * hh * 3);
        for y in (0..hh).rev() {
            for x in 0..hw {
                let [r, g, b, a] = px(x * 2, y * 2);
                rgb.extend([b, g, r]);
                alpha.extend([a, a, a]);
            }
        }
        ctx.Unmap(&staging, 0);
        write_bmp(
            &dir.join(format!("ucb-capture-{name}-rgb.bmp")),
            hw,
            hh,
            &rgb,
        )?;
        write_bmp(
            &dir.join(format!("ucb-capture-{name}-alpha.bmp")),
            hw,
            hh,
            &alpha,
        )?;
        report(format!("capture {name}: written"));
        Ok(())
    }
}

/// A 24-bit bottom-up BMP (`bgr` rows already bottom-up, unpadded).
fn write_bmp(path: &std::path::Path, w: usize, h: usize, bgr: &[u8]) -> Result<(), String> {
    let row = w * 3;
    let pad = (4 - row % 4) % 4;
    let size = 54 + (row + pad) * h;
    let mut b = Vec::with_capacity(size);
    b.extend(b"BM");
    b.extend((size as u32).to_le_bytes());
    b.extend([0u8; 4]);
    b.extend(54u32.to_le_bytes());
    b.extend(40u32.to_le_bytes());
    b.extend((w as i32).to_le_bytes());
    b.extend((h as i32).to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(24u16.to_le_bytes());
    b.extend([0u8; 24]);
    for r in bgr.chunks(row) {
        b.extend(r);
        b.extend(std::iter::repeat_n(0u8, pad));
    }
    std::fs::write(path, b).map_err(|e| format!("{}: {e}", path.display()))
}

/// Hooks `Present` of the DXGI swap chains (once). Returns what was loaded and done, for the log.
pub fn install() -> Result<String, String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let loaded = |m: &str| {
        let w: Vec<u16> = m.encode_utf16().chain(Some(0)).collect();
        // SAFETY: zero-terminated name; no reference kept.
        !unsafe { GetModuleHandleW(w.as_ptr()) }.is_null()
    };
    let modules = format!(
        "d3d11 {}, d3d12 {}, dxgi {}",
        loaded("d3d11.dll"),
        loaded("d3d12.dll"),
        loaded("dxgi.dll")
    );
    if ORIGINAL.load(Ordering::Acquire) != 0 {
        return Ok(format!("{modules}; hook already installed"));
    }
    let window = hidden_window()?;
    // SAFETY: a dummy device and chain on our hidden window, released at the end; the patched
    // slot is in DXGI's chain table, shared by every chain of the process.
    unsafe {
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: 8,
                Height: 8,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ..Default::default()
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            OutputWindow: HWND(window),
            Windowed: true.into(),
            ..Default::default()
        };
        let mut chain = None;
        let mut context = None;
        D3D11CreateDeviceAndSwapChain(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut chain),
            None,
            None,
            Some(&mut context),
        )
        .map_err(|e| format!("dummy chain: {e}"))?;
        let context = context.ok_or("no dummy context")?;
        let cv = *(context.as_raw() as *const *mut usize);
        let slot = std::mem::offset_of!(ID3D11DeviceContext_Vtbl, ClearRenderTargetView)
            / size_of::<usize>();
        ORIGINAL_CLEAR.store(
            patch(cv, slot, clear as *const () as usize)?,
            Ordering::Release,
        );
        drop(context);
        let chain = chain.ok_or("no dummy chain")?;
        let vtable = *(chain.as_raw() as *const *mut usize);
        ORIGINAL.store(
            patch(vtable, SLOT_PRESENT, present as *const () as usize)?,
            Ordering::Release,
        );
        ORIGINAL1.store(
            patch(vtable, SLOT_PRESENT1, present1 as *const () as usize)?,
            Ordering::Release,
        );
        drop(chain);
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(window);
    }
    Ok(format!(
        "{modules}; Present, Present1 and ClearRenderTargetView hooked"
    ))
}

use crate::osd_image::{hidden_window, patch};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_turned_into_bottom_up_bgr_rows() {
        // 2x2, rows padded to 12 bytes; R10G10B10A2: red 1023, green 512, blue 0 on the top left
        let px = |r: u32, g: u32, b: u32| (r | g << 10 | b << 20 | 3 << 30).to_le_bytes();
        let mut data = Vec::new();
        data.extend(px(1023, 512, 0));
        data.extend(px(0, 0, 1023));
        data.extend([0u8; 4]);
        data.extend(px(0, 1023, 0));
        data.extend(px(4, 8, 12));
        data.extend([0u8; 4]);
        let bgr = bgr_bottom_up(&data, 2, 2, 12, DXGI_FORMAT_R10G10B10A2_UNORM);
        // bottom row first, each pixel blue, green, red
        assert_eq!(bgr, vec![0, 255, 0, 3, 2, 1, 0, 128, 255, 255, 0, 0]);
        // B8G8R8A8: already in BMP order
        let data = [1, 2, 3, 255, 4, 5, 6, 255];
        assert_eq!(
            bgr_bottom_up(&data, 2, 1, 8, DXGI_FORMAT_B8G8R8A8_UNORM),
            vec![1, 2, 3, 4, 5, 6]
        );
    }

    /// The immediate context's table depends on how the device was created.
    #[test]
    #[ignore = "creates D3D11 devices"]
    fn context_tables_by_flags() {
        for flags in [
            0,
            D3D11_CREATE_DEVICE_SINGLETHREADED.0,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT.0,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 | D3D11_CREATE_DEVICE_SINGLETHREADED.0,
        ] {
            // SAFETY: plain device creation.
            unsafe {
                let mut ctx = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG(flags),
                    None,
                    D3D11_SDK_VERSION,
                    None,
                    None,
                    Some(&mut ctx),
                )
                .unwrap();
                let ctx = ctx.unwrap();
                println!(
                    "flags {flags:#x}: context vtable {:?}",
                    *(ctx.as_raw() as *const *const usize)
                );
            }
        }
    }

    /// The tables behind a dummy chain's interfaces (no hook installed).
    #[test]
    #[ignore = "creates a D3D11 device"]
    fn chain_tables() {
        let window = hidden_window().unwrap();
        // SAFETY: as in `install`, without patching.
        unsafe {
            let desc = DXGI_SWAP_CHAIN_DESC {
                BufferDesc: DXGI_MODE_DESC {
                    Width: 8,
                    Height: 8,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ..Default::default()
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 1,
                OutputWindow: HWND(window),
                Windowed: true.into(),
                ..Default::default()
            };
            let mut chain = None;
            D3D11CreateDeviceAndSwapChain(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&desc),
                Some(&mut chain),
                None,
                None,
                None,
            )
            .unwrap();
            let chain = chain.unwrap();
            let one: IDXGISwapChain1 = chain.cast().unwrap();
            let v0 = *(chain.as_raw() as *const *const usize);
            let v1 = *(one.as_raw() as *const *const usize);
            println!(
                "chain {:?} vtable {:?}; chain1 {:?} vtable {:?}",
                chain.as_raw(),
                v0,
                one.as_raw(),
                v1
            );
            for i in [8usize, 18, 22, 23, 24] {
                println!("slot {i}: chain {:#x} chain1 {:#x}", *v0.add(i), *v1.add(i));
            }
            let f: IDXGIFactory2 = CreateDXGIFactory1().unwrap();
            let f1: IDXGIFactory1 = f.cast().unwrap();
            println!(
                "factory2 vtable {:?} factory1 vtable {:?}",
                *(f.as_raw() as *const *const usize),
                *(f1.as_raw() as *const *const usize)
            );
        }
    }
}
