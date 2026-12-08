// SPDX-License-Identifier: GPL-3.0-or-later
//! `--osd-image`: Uncrashed's shared OSD image opened from the bench's own process in D3D12, the
//! way GTA's overlay opens it (spec `2026-12-07-osd-image-design.md`). Reports the frame rate of
//! the ring, whether Uncrashed leaves alone the slots claimed, writes one capture
//! (`ucb-osd-image.bmp`, over a checkerboard), and watches that Uncrashed's window is never shown
//! and never takes the foreground.

use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use ucb_proto::{OsdImage, OsdObject, osd_object_name};
use windows::Win32::Foundation::{GENERIC_ALL, LUID};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{HSTRING, Interface};

/// Between two slot claims (a GTA frame, roughly).
const CLAIM_EVERY: Duration = Duration::from_millis(10);
/// The capture is taken this long after the ring opened.
const CAPTURE_AFTER: Duration = Duration::from_secs(10);

struct Opened {
    generation: u32,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    textures: Vec<ID3D12Resource>,
    written: ID3D12Fence,
    read: ID3D12Fence,
    since: Instant,
}

pub struct Watch {
    pid: u32,
    open: Option<Opened>,
    failed: Option<String>,
    read_value: u64,
    claimed: Option<(usize, u64)>,
    last_claim: Instant,
    /// Claims found intact / rewritten under GTA's feet.
    honoured: (u64, u64),
    last_line: Instant,
    frames_at_line: u64,
    captured: bool,
    last_window: Instant,
    shown: u32,
    foreground: u32,
}

impl Watch {
    #[must_use]
    pub fn new(pid: u32) -> Watch {
        let now = Instant::now();
        Watch {
            pid,
            open: None,
            failed: None,
            read_value: 0,
            claimed: None,
            last_claim: now,
            honoured: (0, 0),
            last_line: now,
            frames_at_line: 0,
            captured: false,
            last_window: now,
            shown: 0,
            foreground: 0,
        }
    }

    /// One pass of the bench's loop; returns the lines to print.
    pub fn tick(&mut self, image: &OsdImage, dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        if self.last_window.elapsed() >= Duration::from_millis(100) {
            self.last_window = Instant::now();
            let (shown, foreground) = window_state(self.pid);
            self.shown += u32::from(shown);
            self.foreground += u32::from(foreground);
        }
        let generation = image.generation.load(SeqCst);
        if generation == 0 || self.failed.is_some() {
            return out;
        }
        if self
            .open
            .as_ref()
            .is_none_or(|o| o.generation != generation)
        {
            self.claimed = None;
            self.read_value = 0;
            match open(self.pid, image, generation) {
                Ok(o) => {
                    out.push(format!(
                        "osd image: ring {generation} opened in D3D12, {}x{} format {}",
                        o.width, o.height, o.format.0
                    ));
                    self.open = Some(o);
                    self.last_line = Instant::now();
                    self.frames_at_line = 0;
                }
                Err(e) => {
                    out.push(format!("osd image: open FAILED: {e}"));
                    self.failed = Some(e);
                    return out;
                }
            }
        }
        let Some(o) = self.open.as_ref() else {
            return out;
        };
        if self.last_claim.elapsed() >= CLAIM_EVERY {
            self.last_claim = Instant::now();
            // the slot claimed last time must still hold its frame: GTA would have sampled it
            if let Some((s, f)) = self.claimed {
                if image.slot_frame[s].load(SeqCst) == f {
                    self.honoured.0 += 1;
                } else {
                    self.honoured.1 += 1;
                }
                // SAFETY: fence opened from the ring, signalled from our own queue.
                let _ = unsafe { o.queue.Signal(&o.read, self.read_value) };
            }
            self.read_value += 1;
            // SAFETY: fence opened from the ring.
            let written = unsafe { o.written.GetCompletedValue() };
            self.claimed = image.reader_claim(written, self.read_value);
            if !self.captured
                && o.since.elapsed() >= CAPTURE_AFTER
                && let Some((s, _)) = self.claimed
            {
                self.captured = true;
                let path = dir.join("ucb-osd-image.bmp");
                match capture(o, s, &path) {
                    Ok(alphas) => out.push(format!(
                        "osd image: capture written ({}), {alphas} distinct alpha values",
                        path.display()
                    )),
                    Err(e) => out.push(format!("osd image: capture FAILED: {e}")),
                }
            }
        }
        if self.last_line.elapsed() >= Duration::from_secs(1) {
            let newest = image.newest(u64::MAX).map_or(0, |(_, f)| f);
            let secs = self.last_line.elapsed().as_secs_f64();
            out.push(format!(
                "osd image: frames/s {:.0}, newest frame {newest}, claims honoured {} broken {}",
                (newest.saturating_sub(self.frames_at_line)) as f64 / secs,
                self.honoured.0,
                self.honoured.1
            ));
            self.frames_at_line = newest;
            self.last_line = Instant::now();
        }
        out
    }

    /// The summary at the end of the run.
    #[must_use]
    pub fn finish(&self) -> Vec<String> {
        vec![
            format!(
                "osd image: {}",
                match (&self.open, &self.failed) {
                    (_, Some(e)) => format!("FAILED ({e})"),
                    (Some(_), None) => "opened".to_owned(),
                    (None, None) => "never published".to_owned(),
                }
            ),
            format!(
                "osd image: claims honoured {}, broken {}",
                self.honoured.0, self.honoured.1
            ),
            format!(
                "window shown: {} (checks seen shown: {})",
                if self.shown == 0 { "no" } else { "YES" },
                self.shown
            ),
            format!(
                "foreground taken: {} (checks seen in front: {})",
                if self.foreground == 0 { "no" } else { "YES" },
                self.foreground
            ),
        ]
    }
}

/// Opens the ring's objects by name on a D3D12 device of the ring's adapter.
fn open(pid: u32, image: &OsdImage, generation: u32) -> Result<Opened, String> {
    let luid = image.luid.load(SeqCst);
    let e = |what: &'static str| move |err: windows::core::Error| format!("{what}: {err}");
    // SAFETY: plain D3D12/DXGI creations and openings; every object released on drop.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().map_err(e("factory"))?;
        let adapter: IDXGIAdapter1 = factory
            .EnumAdapterByLuid(LUID {
                LowPart: luid as u32,
                HighPart: (luid >> 32) as i32,
            })
            .map_err(e("adapter of the ring"))?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).map_err(e("device"))?;
        let device = device.ok_or("no device")?;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .map_err(e("queue"))?;
        let handle = |object| {
            let name = HSTRING::from(osd_object_name(pid, generation, object));
            device
                .OpenSharedHandleByName(&name, GENERIC_ALL.0)
                .map_err(|err| format!("{name}: {err}"))
        };
        let mut textures = Vec::new();
        for i in 0..ucb_proto::OSD_SLOTS {
            let mut t: Option<ID3D12Resource> = None;
            device
                .OpenSharedHandle(handle(OsdObject::Texture(i))?, &mut t)
                .map_err(e("texture"))?;
            textures.push(t.ok_or("no texture")?);
        }
        let mut written: Option<ID3D12Fence> = None;
        device
            .OpenSharedHandle(handle(OsdObject::Written)?, &mut written)
            .map_err(e("written fence"))?;
        let mut read: Option<ID3D12Fence> = None;
        device
            .OpenSharedHandle(handle(OsdObject::Read)?, &mut read)
            .map_err(e("read fence"))?;
        image.reader_generation.store(generation, SeqCst);
        Ok(Opened {
            generation,
            width: image.width.load(SeqCst),
            height: image.height.load(SeqCst),
            format: DXGI_FORMAT(image.format.load(SeqCst) as i32),
            device,
            queue,
            textures,
            written: written.ok_or("no written fence")?,
            read: read.ok_or("no read fence")?,
            since: Instant::now(),
        })
    }
}

/// One texel as straight `[r, g, b, a]` in 0..=1 (the formats Unreal's back buffer comes in).
fn texel(format: DXGI_FORMAT, p: &[u8]) -> [f32; 4] {
    let b = |i: usize| f32::from(p[i]) / 255.0;
    match format {
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            let c = |s: u32| ((v >> s) & 0x3FF) as f32 / 1023.0;
            [c(0), c(10), c(20), (v >> 30) as f32 / 3.0]
        }
        DXGI_FORMAT_B8G8R8A8_UNORM => [b(2), b(1), b(0), b(3)],
        _ => [b(0), b(1), b(2), b(3)],
    }
}

/// Reads slot `slot` back, writes it premultiplied over a checkerboard; returns the number of
/// distinct alpha values (4 means 2-bit alpha).
fn capture(o: &Opened, slot: usize, path: &Path) -> Result<usize, String> {
    let (w, h) = (o.width, o.height);
    let pitch = (w * 4).div_ceil(256) * 256;
    let e = |what: &'static str| move |err: windows::core::Error| format!("{what}: {err}");
    // SAFETY: D3D12 copy of an opened shared texture into our own read-back buffer.
    let bytes = unsafe {
        let alloc: ID3D12CommandAllocator = o
            .device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(e("allocator"))?;
        let list: ID3D12GraphicsCommandList = o
            .device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .map_err(e("list"))?;
        let mut buffer: Option<ID3D12Resource> = None;
        o.device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(pitch * h),
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
            .map_err(e("read-back buffer"))?;
        let buffer = buffer.ok_or("no buffer")?;
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: o.format,
                        Width: w,
                        Height: h,
                        Depth: 1,
                        RowPitch: pitch,
                    },
                },
            },
        };
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&o.textures[slot]),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        list.Close().map_err(e("close"))?;
        o.queue
            .ExecuteCommandLists(&[Some(list.cast().map_err(e("list"))?)]);
        let done: ID3D12Fence = o
            .device
            .CreateFence(0, D3D12_FENCE_FLAG_NONE)
            .map_err(e("fence"))?;
        o.queue.Signal(&done, 1).map_err(e("signal"))?;
        let t0 = Instant::now();
        while done.GetCompletedValue() < 1 {
            if t0.elapsed() > Duration::from_secs(2) {
                return Err("read-back timed out".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut p = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut p)).map_err(e("map"))?;
        let bytes = std::slice::from_raw_parts(p.cast::<u8>(), (pitch * h) as usize).to_vec();
        buffer.Unmap(0, None);
        bytes
    };
    let (w, h, pitch) = (w as usize, h as usize, pitch as usize);
    let mut alphas = std::collections::BTreeSet::new();
    let mut bgr = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let at = y * pitch + x * 4;
            let [r, g, b, a] = texel(o.format, &bytes[at..at + 4]);
            alphas.insert((a * 255.0).round() as u8);
            let checker = if (x / 16 + y / 16) % 2 == 0 {
                [0.35, 0.55, 0.8]
            } else {
                [0.6, 0.75, 0.45]
            };
            // premultiplied, as GTA's overlay blends it
            let out = [
                r + checker[0] * (1.0 - a),
                g + checker[1] * (1.0 - a),
                b + checker[2] * (1.0 - a),
            ];
            let row = h - 1 - y; // BMP rows go bottom-up
            let i = (row * w + x) * 3;
            bgr[i] = (out[2].clamp(0.0, 1.0) * 255.0) as u8;
            bgr[i + 1] = (out[1].clamp(0.0, 1.0) * 255.0) as u8;
            bgr[i + 2] = (out[0].clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    std::fs::write(path, crate::capture::bmp(w, h, &bgr)).map_err(|e| e.to_string())?;
    Ok(alphas.len())
}

/// (A window of `pid` is visible on screen, `pid` holds the foreground.)
fn window_state(pid: u32) -> (bool, bool) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    struct Seek {
        pid: u32,
        shown: bool,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> i32 {
        // SAFETY: `l` is the `Seek` passed below, alive during `EnumWindows`.
        let seek = unsafe { &mut *(l as *mut Seek) };
        let mut owner = 0u32;
        let mut cloaked = 0u32;
        // SAFETY: live window handed by `EnumWindows`; outputs are ours.
        unsafe {
            GetWindowThreadProcessId(h, &mut owner);
            if owner == seek.pid && IsWindowVisible(h) != 0 && IsIconic(h) == 0 {
                DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
                if cloaked == 0 {
                    seek.shown = true;
                }
            }
        }
        1
    }
    let mut seek = Seek { pid, shown: false };
    let mut owner = 0u32;
    // SAFETY: the callback only writes to `seek`; the foreground window may be null.
    unsafe {
        EnumWindows(Some(each), &raw mut seek as LPARAM);
        GetWindowThreadProcessId(GetForegroundWindow(), &mut owner);
    }
    (seek.shown, owner == pid)
}
