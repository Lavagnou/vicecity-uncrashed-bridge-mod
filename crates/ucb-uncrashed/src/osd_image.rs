// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's frames shared with GTA instead of presented (bridge mode `-ucbosdimage`, spec
//! `2026-12-07-osd-image-design.md`). The world is not drawn in flight, so a frame holds only
//! the OSD over transparent black. At each `Present`, the back buffer is copied into a ring of
//! shared textures ([`ucb_proto::OsdImage`]) and the frame is not presented: the window is
//! cloaked, and presenting a background window would throttle Uncrashed to about 55 frames per
//! second. Nothing here ever waits on GTA.
//!
//! `Present` (slot 8) and `Present1` (slot 22) are patched in DXGI's swap-chain table, found
//! through a dummy chain: every chain of the process shares it (RE notes § 10). Installed only
//! once the engine runs: hooking the factory at start-up recursed inside the Steam overlay.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use ucb_proto::{OSD_SLOTS, OsdImage, OsdObject, osd_object_name};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{HRESULT, HSTRING, Interface, PCWSTR};

const SLOT_PRESENT: usize = 8;
const SLOT_PRESENT1: usize = 22;
/// Beyond this without a copy, the image is no longer live.
pub const STALE_MS: u64 = 500;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL1: AtomicUsize = AtomicUsize::new(0);
static IMAGE: AtomicPtr<OsdImage> = AtomicPtr::new(std::ptr::null_mut());
static PID: AtomicU32 = AtomicU32::new(0);
static FLYING: AtomicBool = AtomicBool::new(false);
/// Milliseconds since the hook was installed, at the last copy (0: none).
static LAST_COPY_MS: AtomicU64 = AtomicU64::new(0);
/// GTA reads the image (its read fence moved recently).
static READ_BY_GTA: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<HookState> = Mutex::new(HookState::new());
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;

fn now_ms() -> u64 {
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

/// What the hook does with a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentAction {
    /// `S_OK` without presenting.
    Skip,
    /// The original `Present`.
    Present,
}

/// The shared ring, on Uncrashed's device.
pub(crate) struct Ring {
    generation: u32,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    textures: Vec<ID3D11Texture2D>,
    written: ID3D11Fence,
    read: ID3D11Fence,
    context: ID3D11DeviceContext4,
    /// Kept open: a named object lives as long as a handle to it.
    handles: Vec<HANDLE>,
    next_frame: u64,
}

impl Drop for Ring {
    fn drop(&mut self) {
        for h in self.handles.drain(..) {
            // SAFETY: handles created by this ring, closed once.
            let _ = unsafe { CloseHandle(h) };
        }
    }
}

// SAFETY: only used under `STATE`'s lock, from the presenting thread (D3D11 objects are
// free-threaded; the immediate context is only touched by that thread).
unsafe impl Send for Ring {}

/// Whether GTA still reads the image: its read fence moved within [`STALE_MS`].
#[derive(Default)]
pub(crate) struct ReaderWatch {
    value: u64,
    since_ms: u64,
}

impl ReaderWatch {
    /// `read_completed`: the read fence's value at `now_ms`; returns whether GTA reads.
    pub(crate) fn update(&mut self, read_completed: u64, now_ms: u64) -> bool {
        if read_completed != self.value {
            self.value = read_completed;
            self.since_ms = now_ms;
        }
        read_completed != 0 && now_ms.saturating_sub(self.since_ms) <= STALE_MS
    }
}

pub(crate) struct HookState {
    ring: Option<Ring>,
    reader: ReaderWatch,
    /// The ring could not be made: Uncrashed presents normally from then on.
    failed: bool,
}

impl HookState {
    pub(crate) const fn new() -> HookState {
        HookState {
            ring: None,
            reader: ReaderWatch {
                value: 0,
                since_ms: 0,
            },
            failed: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn failed() -> HookState {
        let mut s = HookState::new();
        s.failed = true;
        s
    }

    /// In the mode (`mode`) a frame is never presented, flying or not, unless the ring failed.
    pub(crate) fn decide(&self, mode: bool, flying: bool) -> PresentAction {
        let _ = flying;
        if mode && !self.failed {
            PresentAction::Skip
        } else {
            PresentAction::Present
        }
    }

    /// Copies `back` into a free slot and publishes it; `Ok(None)`: no free slot, frame skipped.
    pub(crate) fn copy(
        &mut self,
        back: &ID3D11Texture2D,
        image: &OsdImage,
        pid: u32,
    ) -> Result<Option<usize>, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: live texture (the back buffer being presented).
        unsafe { back.GetDesc(&mut desc) };
        let stale = self.ring.as_ref().is_none_or(|r| {
            (r.width, r.height, r.format) != (desc.Width, desc.Height, desc.Format)
        });
        if stale {
            self.ring = None;
            let generation = image
                .generation
                .load(Ordering::SeqCst)
                .wrapping_add(1)
                .max(1);
            let ring = Ring::create(back, &desc, image, pid, generation)?;
            crate::log!(
                "osd image: ring {generation} created, {}x{} format {}",
                desc.Width,
                desc.Height,
                desc.Format.0
            );
            self.ring = Some(ring);
            self.reader = ReaderWatch::default();
        }
        let ring = self.ring.as_mut().ok_or("no ring")?;
        // SAFETY: fences and textures of this ring; immediate context used on its thread.
        unsafe {
            let read = ring.read.GetCompletedValue();
            READ_BY_GTA.store(self.reader.update(read, now_ms()), Ordering::Relaxed);
            let Some(slot) = image.writer_pick(read) else {
                return Ok(None);
            };
            ring.context.CopyResource(&ring.textures[slot], back);
            ring.next_frame += 1;
            ring.context
                .Signal(&ring.written, ring.next_frame)
                .map_err(|e| format!("Signal: {e}"))?;
            // nothing else submits the work: no Present follows
            ring.context.Flush();
            image.publish(slot, ring.next_frame);
            if ring.next_frame == 1 {
                crate::log!(
                    "osd image: first frame published (ring {})",
                    ring.generation
                );
            }
            Ok(Some(slot))
        }
    }
}

impl Ring {
    /// Textures like `desc` and both fences, on `back`'s device, exported by name; then the
    /// block filled, `generation` written last.
    fn create(
        back: &ID3D11Texture2D,
        desc: &D3D11_TEXTURE2D_DESC,
        image: &OsdImage,
        pid: u32,
        generation: u32,
    ) -> Result<Ring, String> {
        let e = |what: &str| {
            let what = what.to_owned();
            move |err: windows::core::Error| format!("{what}: {err}")
        };
        // SAFETY: D3D11 creations on the back buffer's own device; names zero-terminated (HSTRING).
        unsafe {
            let device = back.GetDevice().map_err(e("GetDevice"))?;
            let device5: ID3D11Device5 = device.cast().map_err(e("ID3D11Device5"))?;
            let context: ID3D11DeviceContext4 = device
                .GetImmediateContext()
                .map_err(e("GetImmediateContext"))?
                .cast()
                .map_err(e("ID3D11DeviceContext4"))?;
            let mut handles = Vec::new();
            let mut textures = Vec::new();
            let shared_desc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                    as u32,
            };
            let ring_result = (|| -> Result<(ID3D11Fence, ID3D11Fence), String> {
                for i in 0..OSD_SLOTS {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&shared_desc, None, Some(&mut tex))
                        .map_err(e("shared texture"))?;
                    let tex = tex.ok_or("no shared texture")?;
                    let name =
                        HSTRING::from(osd_object_name(pid, generation, OsdObject::Texture(i)));
                    let h = tex
                        .cast::<IDXGIResource1>()
                        .map_err(e("IDXGIResource1"))?
                        .CreateSharedHandle(
                            None,
                            DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                            PCWSTR(name.as_ptr()),
                        )
                        .map_err(e("texture handle"))?;
                    handles.push(h);
                    textures.push(tex);
                }
                let mut fences = Vec::new();
                for object in [OsdObject::Written, OsdObject::Read] {
                    let mut fence: Option<ID3D11Fence> = None;
                    device5
                        .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)
                        .map_err(e("shared fence"))?;
                    let fence = fence.ok_or("no shared fence")?;
                    let name = HSTRING::from(osd_object_name(pid, generation, object));
                    let h = fence
                        .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR(name.as_ptr()))
                        .map_err(e("fence handle"))?;
                    handles.push(h);
                    fences.push(fence);
                }
                let read = fences.pop().ok_or("no read fence")?;
                let written = fences.pop().ok_or("no written fence")?;
                Ok((written, read))
            })();
            let (written, read) = match ring_result {
                Ok(f) => f,
                Err(err) => {
                    for h in handles {
                        let _ = CloseHandle(h);
                    }
                    return Err(err);
                }
            };
            let luid = device
                .cast::<IDXGIDevice>()
                .and_then(|d| d.GetAdapter())
                .and_then(|a| a.GetDesc())
                .map(|d| {
                    u64::from(d.AdapterLuid.LowPart)
                        | (u64::from(d.AdapterLuid.HighPart as u32) << 32)
                })
                .unwrap_or(0);
            image.width.store(desc.Width, Ordering::SeqCst);
            image.height.store(desc.Height, Ordering::SeqCst);
            image.format.store(desc.Format.0 as u32, Ordering::SeqCst);
            image.luid.store(luid, Ordering::SeqCst);
            for s in 0..OSD_SLOTS {
                image.slot_frame[s].store(0, Ordering::SeqCst);
                image.release[s].store(0, Ordering::SeqCst);
            }
            image.generation.store(generation, Ordering::SeqCst);
            Ok(Ring {
                generation,
                width: desc.Width,
                height: desc.Height,
                format: desc.Format,
                textures,
                written,
                read,
                context,
                handles,
                next_frame: 0,
            })
        }
    }
}

/// The hook's work for one frame of the chain `this`.
///
/// # Safety
/// `this` is the swap chain being presented, on its presenting thread.
unsafe fn on_present(this: *mut c_void) -> PresentAction {
    let image = IMAGE.load(Ordering::Acquire);
    let mode = !image.is_null();
    let flying = FLYING.load(Ordering::Relaxed);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut state = STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if mode && flying && !state.failed {
            // SAFETY: caller's contract; the block lives as long as the shared memory (always).
            let copied = unsafe {
                IDXGISwapChain::from_raw_borrowed(&this)
                    .ok_or_else(|| "no chain".to_owned())
                    .and_then(|c| c.GetBuffer::<ID3D11Texture2D>(0).map_err(|e| e.to_string()))
                    .and_then(|back| state.copy(&back, &*image, PID.load(Ordering::Relaxed)))
            };
            match copied {
                Ok(Some(_)) => LAST_COPY_MS.store(now_ms(), Ordering::Relaxed),
                Ok(None) => {}
                Err(e) => {
                    crate::log!("osd image: off, Uncrashed presents again ({e})");
                    state.failed = true;
                    state.ring = None;
                }
            }
        }
        state.decide(mode, flying)
    }));
    r.unwrap_or(PresentAction::Present)
}

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    // SAFETY: called by DXGI for the chain `this`, on its presenting thread.
    if unsafe { on_present(this) } == PresentAction::Skip {
        return HRESULT(0);
    }
    // SAFETY: the original `Present` of this table.
    unsafe {
        std::mem::transmute::<usize, PresentFn>(ORIGINAL.load(Ordering::Acquire))(this, sync, flags)
    }
}

unsafe extern "system" fn present1(
    this: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    // SAFETY: as `present`.
    if unsafe { on_present(this) } == PresentAction::Skip {
        return HRESULT(0);
    }
    // SAFETY: the original `Present1` of this table.
    unsafe {
        std::mem::transmute::<usize, Present1Fn>(ORIGINAL1.load(Ordering::Acquire))(
            this, sync, flags, params,
        )
    }
}

/// The swap-chain table of DXGI, through a dummy chain on a hidden window.
fn chain_vtable() -> Result<*mut usize, String> {
    let window = hidden_window()?;
    // SAFETY: a dummy device and chain on our hidden window, released at the end; the table
    // they point to belongs to DXGI and stays.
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
        let made = D3D11CreateDeviceAndSwapChain(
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
        );
        let vtable = made
            .map_err(|e| format!("dummy chain: {e}"))
            .and_then(|()| chain.ok_or_else(|| "no dummy chain".to_owned()))
            .map(|c| *(c.as_raw() as *const *mut usize));
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(window);
        vtable
    }
}

/// Installs the hooks (once); `image` is the shared block the ring is published in.
pub fn install(image: &'static OsdImage, pid: u32) -> Result<(), String> {
    if ORIGINAL.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    PID.store(pid, Ordering::Relaxed);
    IMAGE.store(std::ptr::from_ref(image).cast_mut(), Ordering::Release);
    let _ = now_ms();
    let vtable = chain_vtable()?;
    // SAFETY: DXGI's swap-chain table, which has both slots (checked by the probe's tests). The
    // originals are stored before the slots change: a frame may be presented meanwhile.
    unsafe {
        ORIGINAL1.store(
            std::ptr::read_volatile(vtable.add(SLOT_PRESENT1)),
            Ordering::Release,
        );
        ORIGINAL.store(
            std::ptr::read_volatile(vtable.add(SLOT_PRESENT)),
            Ordering::Release,
        );
        patch(vtable, SLOT_PRESENT1, present1 as *const () as usize)?;
        patch(vtable, SLOT_PRESENT, present as *const () as usize)?;
    }
    crate::log!("osd image: Present hooked");
    Ok(())
}

/// Frames are copied only while a flight is live.
pub fn set_flying(on: bool) {
    FLYING.store(on, Ordering::Relaxed);
}

/// The ring exists and the last copy is recent.
/// The image carries the OSD in GTA: copied recently, and GTA reads it. Otherwise GTA draws the
/// mod's own OSD, which needs the widgets read at the full rate.
pub fn live() -> bool {
    let last = LAST_COPY_MS.load(Ordering::Relaxed);
    last != 0 && now_ms().saturating_sub(last) <= STALE_MS && READ_BY_GTA.load(Ordering::Relaxed)
}

/// Writes `value` into `vtable[slot]`, returns the old value.
///
/// # Safety
/// `vtable` is a live table that has this slot.
pub(crate) unsafe fn patch(vtable: *mut usize, slot: usize, value: usize) -> Result<usize, String> {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    // SAFETY: caller's contract; page made writable for one aligned write.
    unsafe {
        let at = vtable.add(slot);
        let mut old = 0;
        if VirtualProtect(at.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
            return Err("VirtualProtect".into());
        }
        let previous = std::ptr::read_volatile(at);
        std::ptr::write_volatile(at, value);
        let mut ignored = 0;
        VirtualProtect(at.cast(), size_of::<usize>(), old, &mut ignored);
        Ok(previous)
    }
}

/// A hidden window for a dummy swap chain.
pub(crate) fn hidden_window() -> Result<windows_sys::Win32::Foundation::HWND, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_OVERLAPPED};
    let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "ucb-chain".encode_utf16().chain(Some(0)).collect();
    // SAFETY: system class, zero-terminated strings.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            8,
            8,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        Err("hidden window".into())
    } else {
        Ok(hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The image counts as live only while GTA reads it (its read fence moves): otherwise GTA
    /// draws the mod's OSD, which needs the widgets read at full rate.
    #[test]
    fn image_live_only_while_gta_reads_it() {
        let mut r = ReaderWatch::default();
        assert!(!r.update(0, 100), "GTA never read");
        assert!(r.update(3, 200));
        assert!(r.update(3, 650));
        assert!(!r.update(3, 701), "500 ms without a read");
        assert!(r.update(4, 800));
    }

    #[test]
    fn hook_presents_when_ring_absent() {
        assert_eq!(
            HookState::failed().decide(true, true),
            PresentAction::Present
        );
    }

    #[test]
    fn hook_presents_outside_the_mode() {
        assert_eq!(HookState::new().decide(false, true), PresentAction::Present);
    }

    #[test]
    fn no_copy_while_not_flying_but_no_present_either() {
        assert_eq!(HookState::new().decide(true, false), PresentAction::Skip);
        assert_eq!(HookState::new().decide(true, true), PresentAction::Skip);
    }

    /// The ring made by the bridge opens in a D3D12 device, as GTA's overlay opens it, and holds
    /// the frame copied.
    #[test]
    #[ignore = "creates D3D11 and D3D12 devices"]
    fn ring_opens_in_d3d12() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        const W: u32 = 64;
        const H: u32 = 32;
        const COLOUR: [u8; 4] = [200, 100, 50, 128];
        // SAFETY: plain device and resource creation, every object released on drop.
        unsafe {
            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .unwrap();
            let device: ID3D11Device = device.unwrap();
            let pixels: Vec<u8> = (0..W * H).flat_map(|_| COLOUR).collect();
            let mut back = None;
            device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: W,
                        Height: H,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        ..Default::default()
                    },
                    Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: pixels.as_ptr().cast(),
                        SysMemPitch: W * 4,
                        SysMemSlicePitch: 0,
                    }),
                    Some(&mut back),
                )
                .unwrap();
            let back = back.unwrap();
            let image: &'static OsdImage = Box::leak(Box::default());
            let pid = std::process::id();
            let mut state = HookState::new();
            let slot = state.copy(&back, image, pid).unwrap().expect("a free slot");
            let generation = image.generation.load(Ordering::SeqCst);
            assert!(generation > 0);
            assert_eq!(image.width.load(Ordering::SeqCst), W);

            // GTA's side: a D3D12 device on the same adapter, objects opened by name
            let adapter = device.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap();
            let mut d12: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut d12).unwrap();
            let d12 = d12.unwrap();
            let open = |object| {
                let name = HSTRING::from(osd_object_name(pid, generation, object));
                d12.OpenSharedHandleByName(&name, GENERIC_ALL.0).unwrap()
            };
            let mut written: Option<ID3D12Fence> = None;
            d12.OpenSharedHandle(open(OsdObject::Written), &mut written)
                .unwrap();
            let written = written.unwrap();
            let mut read: Option<ID3D12Fence> = None;
            d12.OpenSharedHandle(open(OsdObject::Read), &mut read)
                .unwrap();
            let mut tex: Option<ID3D12Resource> = None;
            d12.OpenSharedHandle(open(OsdObject::Texture(slot)), &mut tex)
                .unwrap();
            let tex = tex.unwrap();
            for _ in 0..200 {
                if written.GetCompletedValue() >= 1 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(image.newest(written.GetCompletedValue()), Some((slot, 1)));

            // read the slot back through D3D12
            let queue: ID3D12CommandQueue = d12
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let alloc: ID3D12CommandAllocator = d12
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = d12
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();
            let pitch = 256u32; // W * 4 rounded up to D3D12_TEXTURE_DATA_PITCH_ALIGNMENT
            let mut buffer: Option<ID3D12Resource> = None;
            d12.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(pitch * H),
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
            .unwrap();
            let buffer = buffer.unwrap();
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: W,
                            Height: H,
                            Depth: 1,
                            RowPitch: pitch,
                        },
                    },
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let done: ID3D12Fence = d12.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&done, 1).unwrap();
            while done.GetCompletedValue() < 1 {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let mut p = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut p)).unwrap();
            let row = std::slice::from_raw_parts(p.cast::<u8>(), 4);
            assert_eq!(row, COLOUR);
            buffer.Unmap(0, None);
        }
    }
}
