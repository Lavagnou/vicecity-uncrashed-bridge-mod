// SPDX-License-Identifier: GPL-3.0-or-later
//! The hook point: `Present` and `Present1` of the DXGI swap chains. Their
//! function table is shared by all DXGI chains: it is found through a small
//! dummy chain (hidden window, 8 × 8), then two of its slots are replaced.
//! Darner presents through Streamline's proxy, which then calls the real
//! chain for every frame, real or DLSS-generated: that is where the mod
//! draws.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{GUID, HRESULT, Interface};

use super::frame;
use super::renderer::Renderer;
use super::shaders::system_fn;

/// Slots of the `IDXGISwapChain1` table (IUnknown 3, IDXGIObject 4,
/// IDXGIDeviceSubObject 1, IDXGISwapChain 10, IDXGISwapChain1: GetDesc1,
/// GetFullscreenDesc, GetHwnd, GetCoreWindow, Present1).
const SLOT_PRESENT: usize = 8;
const SLOT_PRESENT1: usize = 22;
/// `DXGI_PRESENT_TEST`: nothing is presented.
const PRESENT_TEST: u32 = 1;

/// Slots of the `IDXGIFactory2` table: `CreateSwapChain` (IDXGIFactory)
/// and `CreateSwapChainForHwnd` (IDXGIFactory2).
const SLOT_CREATE_SWAP_CHAIN: usize = 10;
const SLOT_CREATE_FOR_HWND: usize = 15;

static ORIGINAL_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_CREATE_FOR_HWND: AtomicUsize = AtomicUsize::new(0);
/// Every swap chain created (address) and its command queue: DXGI does not
/// give it back afterwards (`GetDevice` refuses `ID3D12CommandQueue`).
static QUEUES: Mutex<Vec<(usize, ID3D12CommandQueue)>> = Mutex::new(Vec::new());
static ORIGINAL_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);
/// An error disabled the display for this session.
static BROKEN: AtomicBool = AtomicBool::new(false);
static ERRORS: AtomicU32 = AtomicU32::new(0);

type CreateFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT;
type CreateForHwndFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *const c_void,
    *const c_void,
    *mut c_void,
    *mut *mut c_void,
) -> HRESULT;

/// The window of the last D3D12 swap chain created: the game's.
static WINDOW: AtomicUsize = AtomicUsize::new(0);

/// The game window (0 before its swap chain is created).
#[must_use]
pub fn game_window() -> usize {
    WINDOW.load(Ordering::Acquire)
}

/// Remembers the queue of the chain `chain` created on `device` (if it is a D3D12 queue).
fn remember(device: *mut c_void, chain: *mut c_void, window: usize) {
    if chain.is_null() {
        return;
    }
    // SAFETY: `device` is the object the caller passed to DXGI, alive during the call.
    let Some(unknown) = (unsafe { windows::core::IUnknown::from_raw_borrowed(&device) }) else {
        return;
    };
    let Ok(queue) = unknown.cast::<ID3D12CommandQueue>() else {
        return;
    };
    let mut queues = QUEUES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    queues.retain(|(c, _)| *c != chain as usize);
    queues.truncate(7);
    queues.insert(0, (chain as usize, queue));
    if window != 0 {
        WINDOW.store(window, Ordering::Release);
    }
    tracing::info!("swap chain created: {chain:p}, its queue remembered");
}

unsafe extern "system" fn create_swap_chain(
    this: *mut c_void,
    device: *mut c_void,
    desc: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the original, same arguments.
    let hr = unsafe {
        std::mem::transmute::<usize, CreateFn>(ORIGINAL_CREATE.load(Ordering::Acquire))(
            this, device, desc, out,
        )
    };
    if hr.is_ok() && !out.is_null() {
        // SAFETY: output filled by DXGI; `desc` is the description the
        // caller passed, read during the call.
        let window = unsafe {
            desc.cast::<windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_DESC>()
                .as_ref()
        }
        .map_or(0, |d| d.OutputWindow.0 as usize);
        remember(device, unsafe { *out }, window);
    }
    hr
}

unsafe extern "system" fn create_for_hwnd(
    this: *mut c_void,
    device: *mut c_void,
    hwnd: *mut c_void,
    desc: *const c_void,
    fullscreen: *const c_void,
    output: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the original, same arguments.
    let hr = unsafe {
        std::mem::transmute::<usize, CreateForHwndFn>(
            ORIGINAL_CREATE_FOR_HWND.load(Ordering::Acquire),
        )(this, device, hwnd, desc, fullscreen, output, out)
    };
    if hr.is_ok() && !out.is_null() {
        // SAFETY: output filled by DXGI.
        remember(device, unsafe { *out }, hwnd as usize);
    }
    hr
}

fn queue_of(chain: *mut c_void) -> Option<ID3D12CommandQueue> {
    let queues = QUEUES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    queues
        .iter()
        .find(|(c, _)| *c == chain as usize)
        .map(|(_, q)| q.clone())
}

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    before_present(this, flags);
    // SAFETY: the original, stored before the slot is replaced.
    unsafe {
        std::mem::transmute::<usize, PresentFn>(ORIGINAL_PRESENT.load(Ordering::Acquire))(
            this, sync, flags,
        )
    }
}

unsafe extern "system" fn present1(
    this: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    before_present(this, flags);
    // SAFETY: as above.
    unsafe {
        std::mem::transmute::<usize, Present1Fn>(ORIGINAL_PRESENT1.load(Ordering::Acquire))(
            this, sync, flags, params,
        )
    }
}

fn before_present(this: *mut c_void, flags: u32) {
    if flags & PRESENT_TEST != 0 || BROKEN.load(Ordering::Relaxed) {
        return;
    }
    let Some(overlay) = frame::current() else {
        return;
    };
    if catch_unwind(AssertUnwindSafe(|| draw_on(this, &overlay))).is_err() {
        BROKEN.store(true, Ordering::Relaxed);
        tracing::error!("panic in the display: lens and OSD turned off for this session");
    }
}

fn draw_on(this: *mut c_void, overlay: &frame::OverlayFrame) {
    // SAFETY: `this` is the swap chain whose `Present` is being called.
    let Some(chain) = (unsafe { IDXGISwapChain3::from_raw_borrowed(&this) }) else {
        return;
    };
    let Ok(mut guard) = RENDERER.try_lock() else {
        return;
    };
    // SAFETY: DXGI calls on a live chain.
    let result = unsafe {
        (|| -> Result<(), String> {
            let Some(queue) = queue_of(this) else {
                return Err("swap chain created before the mod: unknown queue".to_owned());
            };
            if guard.as_ref().is_some_and(|r| r.queue() != &queue) {
                // a chain other than the game's
                return Ok(());
            }
            if guard.is_none() {
                *guard = Some(Renderer::new(queue)?);
                tracing::info!("display ready (lens and OSD)");
            }
            let renderer = guard.as_mut().ok_or("renderer")?;
            let buffer: ID3D12Resource = chain
                .GetBuffer(chain.GetCurrentBackBufferIndex())
                .map_err(|e| format!("frame: {e}"))?;
            let desc = buffer.GetDesc();
            frame::set_screen_size(desc.Width as u32, desc.Height);
            let mut textures = frame::take_textures().unwrap_or_default();
            match renderer.draw(&buffer, overlay, &textures) {
                Ok(()) => {
                    textures.clear();
                    Ok(())
                }
                Err(e) => {
                    frame::give_back_textures(textures);
                    Err(e)
                }
            }
        })()
    };
    if let Err(e) = result {
        let n = ERRORS.fetch_add(1, Ordering::Relaxed);
        if n < 5 || n.is_power_of_two() {
            tracing::warn!("display: {e} ({} times)", n + 1);
        }
    }
}

/// Writes `value` into `vtable[slot]` and returns the old value.
///
/// # Safety
/// `vtable` is a live table that has this slot.
unsafe fn patch(vtable: *mut usize, slot: usize, value: usize) -> Result<usize, String> {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    // SAFETY: caller's contract; page made writable for an aligned write.
    unsafe {
        let at = vtable.add(slot);
        let mut old = 0;
        if VirtualProtect(at.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
            return Err("VirtualProtect".to_owned());
        }
        let previous = std::ptr::read_volatile(at);
        std::ptr::write_volatile(at, value);
        let mut ignored = 0;
        VirtualProtect(at.cast(), size_of::<usize>(), old, &mut ignored);
        Ok(previous)
    }
}

/// A hidden window of the `STATIC` class, destroyed on `drop`.
struct HiddenWindow(windows_sys::Win32::Foundation::HWND);

impl HiddenWindow {
    fn new() -> Result<Self, String> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_OVERLAPPED};
        let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "ucb-gta6".encode_utf16().chain(Some(0)).collect();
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
            Err("dummy window".to_owned())
        } else {
            Ok(Self(hwnd))
        }
    }
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        // SAFETY: our window.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
    }
}

/// Finds the swap chain table and replaces `Present` and `Present1` in it.
/// Once per session.
pub fn install() -> Result<(), String> {
    type CreateDevice =
        unsafe extern "system" fn(*mut c_void, i32, *const GUID, *mut *mut c_void) -> HRESULT;
    type CreateFactory = unsafe extern "system" fn(u32, *const GUID, *mut *mut c_void) -> HRESULT;
    // SAFETY: signatures of D3D12CreateDevice and CreateDXGIFactory2.
    let (create_device, create_factory): (CreateDevice, CreateFactory) = unsafe {
        (
            std::mem::transmute::<*const c_void, CreateDevice>(system_fn(
                "d3d12.dll",
                c"D3D12CreateDevice",
            )?),
            std::mem::transmute::<*const c_void, CreateFactory>(system_fn(
                "dxgi.dll",
                c"CreateDXGIFactory2",
            )?),
        )
    };
    let window = HiddenWindow::new()?;
    // SAFETY: D3D12/DXGI creations with valid outputs; everything is
    // released at the end of the function, the window destroyed after the
    // chain.
    unsafe {
        let mut raw = std::ptr::null_mut();
        create_device(
            std::ptr::null_mut(),
            D3D_FEATURE_LEVEL_11_0.0,
            &ID3D12Device::IID,
            &mut raw,
        )
        .ok()
        .map_err(|e| format!("D3D12CreateDevice: {e}"))?;
        let device = ID3D12Device::from_raw(raw);
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .map_err(|e| format!("dummy queue: {e}"))?;
        let mut raw = std::ptr::null_mut();
        create_factory(0, &IDXGIFactory2::IID, &mut raw)
            .ok()
            .map_err(|e| format!("CreateDXGIFactory2: {e}"))?;
        let factory = IDXGIFactory2::from_raw(raw);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 8,
            Height: 8,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let chain = factory
            .CreateSwapChainForHwnd(&queue, HWND(window.0), &desc, None, None)
            .map_err(|e| format!("dummy chain: {e}"))?;
        let factory_vtable = *(factory.as_raw() as *const *mut usize);
        ORIGINAL_CREATE.store(
            *factory_vtable.add(SLOT_CREATE_SWAP_CHAIN),
            Ordering::Release,
        );
        ORIGINAL_CREATE_FOR_HWND
            .store(*factory_vtable.add(SLOT_CREATE_FOR_HWND), Ordering::Release);
        patch(
            factory_vtable,
            SLOT_CREATE_SWAP_CHAIN,
            create_swap_chain as *const () as usize,
        )?;
        patch(
            factory_vtable,
            SLOT_CREATE_FOR_HWND,
            create_for_hwnd as *const () as usize,
        )?;
        let vtable = *(chain.as_raw() as *const *mut usize);
        ORIGINAL_PRESENT.store(*vtable.add(SLOT_PRESENT), Ordering::Release);
        ORIGINAL_PRESENT1.store(*vtable.add(SLOT_PRESENT1), Ordering::Release);
        patch(vtable, SLOT_PRESENT, present as *const () as usize)?;
        patch(vtable, SLOT_PRESENT1, present1 as *const () as usize)?;
        drop(chain);
    }
    drop(window);
    Ok(())
}
