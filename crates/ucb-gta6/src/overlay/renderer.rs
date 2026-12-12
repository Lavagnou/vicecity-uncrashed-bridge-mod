// SPDX-License-Identifier: GPL-3.0-or-later
//! The D3D12 pass, on the swap chain's command queue, just before its
//! presentation: copy of the frame, lens distortion into the frame
//! (`lens.hlsl`), then the OSD on top (`osd.hlsl`). The frame is handed back
//! to presentation in the state it was in (`PRESENT`).

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR};

use super::frame::OverlayFrame;
use super::osd_image::{self, Held, Liveness, OpenRing};
use super::shaders::{Shaders, compile_all, system_fn};

/// At most this many frames in flight on the GPU (rotating allocators and buffers).
const IN_FLIGHT: usize = 3;
/// Descriptor slots: 0 is the frame copy, 1 to 4 the slots of Uncrashed's OSD image, then the
/// egui textures.
const SLOTS: u32 = 64;
/// The first descriptor of Uncrashed's OSD image slots.
const IMAGE_SLOT: u32 = 1;
/// Beyond this, we give up waiting for the GPU for this frame (nothing is drawn).
const GPU_WAIT: Duration = Duration::from_millis(100);

/// A state transition barrier.
fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: pointer copy without a reference count; the resource
                // outlives the barrier.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    }
}

fn texture_desc(width: u64, height: u32, format: DXGI_FORMAT) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    }
}

fn committed(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let props = D3D12_HEAP_PROPERTIES {
        Type: heap,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid descriptions, valid output.
    unsafe {
        device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut out)
    }
    .map_err(|e| format!("resource: {e}"))?;
    out.ok_or_else(|| "resource: none".to_owned())
}

/// The format under which to read and write a presented frame.
fn view_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_TYPELESS => {
            Some(DXGI_FORMAT_R8G8B8A8_UNORM)
        }
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_TYPELESS => {
            Some(DXGI_FORMAT_B8G8R8A8_UNORM)
        }
        DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R10G10B10A2_TYPELESS => {
            Some(DXGI_FORMAT_R10G10B10A2_UNORM)
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        _ => None,
    }
}

/// An upload buffer (`UPLOAD` heap) kept mapped.
struct Upload {
    buffer: ID3D12Resource,
    size: u64,
    mapped: *mut u8,
}

impl Upload {
    fn new(device: &ID3D12Device, size: u64) -> Result<Self, String> {
        let buffer = committed(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            &buffer_desc(size),
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let mut mapped = std::ptr::null_mut();
        // SAFETY: upload buffer, subresource 0.
        unsafe { buffer.Map(0, None, Some(&mut mapped)) }.map_err(|e| format!("Map: {e}"))?;
        Ok(Self {
            buffer,
            size,
            mapped: mapped.cast(),
        })
    }
}

/// What belongs to a frame in flight.
struct InFlight {
    allocator: ID3D12CommandAllocator,
    /// Value of this frame's end fence.
    fence_value: u64,
    meshes: Option<Upload>,
    /// Resources to keep until the end of this frame (texture uploads).
    keep: Vec<ID3D12Resource>,
    /// Rings of Uncrashed's OSD image let go while frames still sampled them.
    rings: Vec<OpenRing>,
}

struct Texture {
    resource: ID3D12Resource,
    slot: u32,
    size: [usize; 2],
}

/// The copy of the presented frame, read by the distortion.
struct Copy {
    resource: ID3D12Resource,
    width: u64,
    height: u32,
    format: DXGI_FORMAT,
}

pub struct Renderer {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    root: ID3D12RootSignature,
    shaders: Shaders,
    /// Pipelines per frame format: (lens, OSD, Uncrashed's OSD image).
    pipelines: HashMap<i32, Pipelines>,
    srv_heap: ID3D12DescriptorHeap,
    srv_step: u32,
    rtv_heap: ID3D12DescriptorHeap,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    next_fence: u64,
    frames: Vec<InFlight>,
    frame: usize,
    copy: Option<Copy>,
    textures: HashMap<egui::TextureId, Texture>,
    free_slots: Vec<u32>,
    /// Uncrashed's OSD image ring, once opened.
    ring: Option<OpenRing>,
    held: Held,
    liveness: Liveness,
    /// LUID of this renderer's adapter.
    luid: u64,
    started: Instant,
    /// The analog look's glitches.
    glitches: crate::analog::Glitches,
    /// The video frame of the frame drawn (60 a second): the analog look's and the static's.
    video_frame: u64,
}

type Pipelines = (
    ID3D12PipelineState,
    ID3D12PipelineState,
    ID3D12PipelineState,
    ID3D12PipelineState,
);

// SAFETY: D3D12 objects are usable from any thread; the upload pointer is
// only touched under the renderer's lock.
unsafe impl Send for Renderer {}

impl Renderer {
    pub fn new(queue: ID3D12CommandQueue) -> Result<Self, String> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: live queue, valid output.
        unsafe { queue.GetDevice(&mut device) }.map_err(|e| format!("device: {e}"))?;
        let device = device.ok_or("device: none")?;
        let shaders = compile_all()?;
        let root = root_signature(&device)?;
        // SAFETY: simple D3D12 creations on a live device.
        unsafe {
            let srv_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: SLOTS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("SRV heap: {e}"))?;
            let rtv_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: IN_FLIGHT as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("RTV heap: {e}"))?;
            let mut frames = Vec::with_capacity(IN_FLIGHT);
            for _ in 0..IN_FLIGHT {
                frames.push(InFlight {
                    allocator: device
                        .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        .map_err(|e| format!("allocator: {e}"))?,
                    fence_value: 0,
                    meshes: None,
                    keep: Vec::new(),
                    rings: Vec::new(),
                });
            }
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_DIRECT,
                    &frames[0].allocator,
                    None,
                )
                .map_err(|e| format!("list: {e}"))?;
            list.Close().map_err(|e| format!("list: {e}"))?;
            let fence: ID3D12Fence = device
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(|e| format!("fence: {e}"))?;
            let luid = {
                let l = device.GetAdapterLuid();
                u64::from(l.LowPart) | (u64::from(l.HighPart as u32) << 32)
            };
            osd_image::set_gta_luid(luid);
            Ok(Self {
                srv_step: device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
                device,
                queue,
                root,
                shaders,
                pipelines: HashMap::new(),
                srv_heap,
                rtv_heap,
                list,
                fence,
                next_fence: 1,
                frames,
                frame: 0,
                copy: None,
                textures: HashMap::new(),
                free_slots: (IMAGE_SLOT + ucb_proto::OSD_SLOTS as u32..SLOTS)
                    .rev()
                    .collect(),
                ring: None,
                held: Held::default(),
                liveness: Liveness::default(),
                luid,
                started: Instant::now(),
                glitches: crate::analog::Glitches::new(u64::from(std::process::id())),
                video_frame: 0,
            })
        }
    }

    /// The queue this renderer submits to.
    pub fn queue(&self) -> &ID3D12CommandQueue {
        &self.queue
    }

    fn wait_for(&self, value: u64) -> bool {
        let start = Instant::now();
        // SAFETY: live fence.
        while unsafe { self.fence.GetCompletedValue() } < value {
            if start.elapsed() > GPU_WAIT {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    /// Waits until the GPU has finished everything the renderer submitted.
    fn wait_idle(&self) -> bool {
        self.wait_for(self.next_fence - 1)
    }

    fn srv_cpu(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: live heap.
        let start = unsafe { self.srv_heap.GetCPUDescriptorHandleForHeapStart() };
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + (slot * self.srv_step) as usize,
        }
    }

    fn srv_gpu(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        // SAFETY: live heap.
        let start = unsafe { self.srv_heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + u64::from(slot * self.srv_step),
        }
    }

    fn srv(&self, resource: &ID3D12Resource, format: DXGI_FORMAT, slot: u32) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 0,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        // SAFETY: live resource and heap.
        unsafe {
            self.device
                .CreateShaderResourceView(resource, Some(&desc), self.srv_cpu(slot))
        };
    }

    fn pipelines_for(&mut self, format: DXGI_FORMAT) -> Result<Pipelines, String> {
        if let Some(p) = self.pipelines.get(&format.0) {
            return Ok(p.clone());
        }
        let lens = pipeline(
            &self.device,
            &self.root,
            &self.shaders.lens_vs.0,
            &self.shaders.lens_ps.0,
            format,
            false,
            false,
        )?;
        let osd = pipeline(
            &self.device,
            &self.root,
            &self.shaders.osd_vs.0,
            &self.shaders.osd_ps.0,
            format,
            true,
            true,
        )?;
        let image = pipeline(
            &self.device,
            &self.root,
            &self.shaders.image_vs.0,
            &self.shaders.image_ps.0,
            format,
            true,
            false,
        )?;
        // the signal screen's static, blended premultiplied like the image
        let signal = pipeline(
            &self.device,
            &self.root,
            &self.shaders.lens_vs.0,
            &self.shaders.signal_ps.0,
            format,
            true,
            false,
        )?;
        let p = (lens, osd, image, signal);
        self.pipelines.insert(format.0, p.clone());
        Ok(p)
    }

    /// Uncrashed's ring as this frame uses it: `ring` held from now on, its slots' views written.
    fn hold_ring(&mut self, ring: OpenRing) {
        for (i, t) in ring.textures.iter().enumerate() {
            self.srv(t, ring.format, IMAGE_SLOT + i as u32);
        }
        self.held.opened(ring.pid, ring.generation);
        self.ring = Some(ring);
    }

    #[cfg(test)]
    pub(crate) fn set_ring_for_test(&mut self, ring: OpenRing) {
        self.hold_ring(ring);
    }

    /// The slot of Uncrashed's OSD image to draw this frame, and the read-fence value releasing
    /// it; the ring is (re)opened or dropped as the bridge's block says. Never waits on
    /// Uncrashed (only on this renderer's own frames, before dropping a ring).
    fn image_slot(&mut self, index: usize, flight: bool) -> Option<(usize, u64)> {
        osd_image::with_link(|link| {
            let slot = match link {
                Some(link) => self.image_slot_of(link, index, flight),
                None => {
                    // the session is over: let go without waiting, the frames in flight keep it
                    if let Some(ring) = self.ring.take() {
                        self.frames[index].rings.push(ring);
                    }
                    self.held = Held::default();
                    self.liveness = Liveness::default();
                    None
                }
            };
            if slot.is_none() {
                osd_image::set_live(false);
            }
            slot
        })
    }

    fn image_slot_of(
        &mut self,
        link: osd_image::Link,
        index: usize,
        flight: bool,
    ) -> Option<(usize, u64)> {
        use std::sync::atomic::Ordering::SeqCst;
        let generation = link.image.generation.load(SeqCst);
        let bridge_luid = link.image.luid.load(SeqCst);
        if !osd_image::should_open(bridge_luid, Some(self.luid)) {
            if self.held.needs_open(link.pid, generation) {
                tracing::warn!("osd image: Uncrashed renders on another adapter, mod's OSD kept");
                self.held.failed(link.pid, generation);
            }
            return None;
        }
        if self.held.needs_open(link.pid, generation) {
            // the slots' views are rewritten: only once no frame in flight reads them
            if !self.wait_idle() {
                return None;
            }
            if let Some(old) = self.ring.take() {
                self.frames[index].rings.push(old);
            }
            match OpenRing::open(&self.device, link.image, link.pid, generation) {
                Ok(ring) => {
                    tracing::info!("osd image: ring {generation} opened");
                    self.hold_ring(ring);
                }
                Err(e) => {
                    tracing::warn!("osd image: ring {generation} not opened ({e}), mod's OSD kept");
                    self.held.failed(link.pid, generation);
                }
            }
        }
        if !flight {
            // the next flight shows only frames copied during it
            self.liveness = Liveness::default();
            return None;
        }
        let ring = self
            .ring
            .as_mut()
            .filter(|r| (r.pid, r.generation) == (link.pid, generation))?;
        let newest = link
            .image
            // SAFETY: fence opened from the ring.
            .newest(unsafe { ring.written.GetCompletedValue() })
            .map_or(0, |(_, f)| f);
        if !self.liveness.update(newest) {
            return None;
        }
        let (slot, _frame, release) = ring.claim(link.image)?;
        osd_image::set_live(true);
        Some((slot, release))
    }

    /// The frame copy, made at its size and format.
    fn copy_for(
        &mut self,
        desc: &D3D12_RESOURCE_DESC,
        format: DXGI_FORMAT,
    ) -> Result<ID3D12Resource, String> {
        if let Some(c) = &self.copy
            && c.width == desc.Width
            && c.height == desc.Height
            && c.format == desc.Format
        {
            return Ok(c.resource.clone());
        }
        if !self.wait_idle() {
            return Err("GPU busy".to_owned());
        }
        let resource = committed(
            &self.device,
            D3D12_HEAP_TYPE_DEFAULT,
            &texture_desc(desc.Width, desc.Height, desc.Format),
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        )?;
        self.srv(&resource, format, 0);
        self.copy = Some(Copy {
            resource: resource.clone(),
            width: desc.Width,
            height: desc.Height,
            format: desc.Format,
        });
        Ok(resource)
    }

    /// Submits egui's texture changes (on the open list).
    fn apply_textures(
        &mut self,
        delta: &egui::TexturesDelta,
        keep: &mut Vec<ID3D12Resource>,
    ) -> Result<(), String> {
        let replaces =
            delta.set.iter().any(|(id, ds)| {
                ds.iter().any(|d| d.pos.is_none()) && self.textures.contains_key(id)
            }) || !delta.free.is_empty();
        if replaces && !self.wait_idle() {
            return Err("GPU busy".to_owned());
        }
        for id in &delta.free {
            if let Some(t) = self.textures.remove(id) {
                self.free_slots.push(t.slot);
            }
        }
        for (id, image) in delta
            .set
            .iter()
            .flat_map(|(id, ds)| ds.iter().map(move |d| (id, d)))
        {
            let egui::ImageData::Color(color) = &image.image;
            let [w, h] = color.size;
            if w == 0 || h == 0 {
                continue;
            }
            let at = match image.pos {
                None => {
                    let slot = match self.textures.remove(id) {
                        Some(old) => old.slot,
                        None => self.free_slots.pop().ok_or("no texture slot left")?,
                    };
                    let resource = committed(
                        &self.device,
                        D3D12_HEAP_TYPE_DEFAULT,
                        &texture_desc(w as u64, h as u32, DXGI_FORMAT_R8G8B8A8_UNORM),
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )?;
                    self.srv(&resource, DXGI_FORMAT_R8G8B8A8_UNORM, slot);
                    self.textures.insert(
                        *id,
                        Texture {
                            resource,
                            slot,
                            size: [w, h],
                        },
                    );
                    None
                }
                Some(pos) => Some(pos),
            };
            let Some(texture) = self.textures.get(id) else {
                continue;
            };
            let [x, y] = at.unwrap_or([0, 0]);
            if x + w > texture.size[0] || y + h > texture.size[1] {
                continue;
            }
            // the upload: rows aligned to 256 bytes
            let pitch = (w * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
            let staging = Upload::new(&self.device, (pitch * h) as u64)?;
            for row in 0..h {
                let src = &color.pixels[row * w..(row + 1) * w];
                // SAFETY: the buffer is `pitch * h` bytes; Color32 is 4 x u8.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src.as_ptr().cast::<u8>(),
                        staging.mapped.add(row * pitch),
                        w * 4,
                    );
                }
            }
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: pointer copy without a count, live resource.
                pResource: unsafe { std::mem::transmute_copy(&texture.resource) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(&staging.buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: w as u32,
                            Height: h as u32,
                            Depth: 1,
                            RowPitch: pitch as u32,
                        },
                    },
                },
            };
            // SAFETY: open list; the texture is in COPY_DEST (new) or moved to
            // COPY_DEST here.
            unsafe {
                if at.is_some() {
                    self.list.ResourceBarrier(&[transition(
                        &texture.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
                self.list
                    .CopyTextureRegion(&dst, x as u32, y as u32, 0, &src, None);
                self.list.ResourceBarrier(&[transition(
                    &texture.resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                )]);
            }
            keep.push(staging.buffer);
        }
        Ok(())
    }

    /// Draws `frame` into the frame `target` (`PRESENT` state) and submits it
    /// to the queue; `textures`: egui changes to submit first.
    pub fn draw(
        &mut self,
        target: &ID3D12Resource,
        frame: &OverlayFrame,
        textures: &egui::TexturesDelta,
    ) -> Result<(), String> {
        let video_frame =
            self.started.elapsed().as_millis() as u64 * crate::analog::VIDEO_FPS / 1000;
        let analog = frame.analog.then(|| self.glitches.frame(video_frame));
        self.video_frame = video_frame;
        self.draw_with(target, frame, textures, analog)
    }

    /// [`Renderer::draw`] with the analog look's frame given (`None`: off).
    fn draw_with(
        &mut self,
        target: &ID3D12Resource,
        frame: &OverlayFrame,
        textures: &egui::TexturesDelta,
        analog: Option<crate::analog::AnalogFrame>,
    ) -> Result<(), String> {
        // SAFETY: live resource.
        let desc = unsafe { target.GetDesc() };
        let format = view_format(desc.Format)
            .ok_or_else(|| format!("frame format {} not supported", desc.Format.0))?;
        let (lens_pso, osd_pso, image_pso, signal_pso) = self.pipelines_for(format)?;
        let copy = self.copy_for(&desc, format)?;

        let index = self.frame % IN_FLIGHT;
        if !self.wait_for(self.frames[index].fence_value) {
            return Err("GPU busy".to_owned());
        }
        self.frames[index].keep.clear();
        self.frames[index].rings.clear();
        let mut keep = Vec::new();
        let image = self.image_slot(index, frame.flight);

        // OSD meshes: vertices then indices, in this frame's buffer
        let (mut vertices, mut indices) = (0usize, 0usize);
        for p in &frame.osd {
            if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
                vertices += m.vertices.len();
                indices += m.indices.len();
            }
        }
        let vertex_bytes = (vertices * size_of::<egui::epaint::Vertex>()) as u64;
        let need = (vertex_bytes + (indices * 4) as u64).max(1);
        if self.frames[index]
            .meshes
            .as_ref()
            .is_none_or(|u| u.size < need)
        {
            self.frames[index].meshes = Some(Upload::new(
                &self.device,
                need.next_power_of_two().max(1 << 16),
            )?);
        }

        // SAFETY: allocator free (fence passed), list closed.
        unsafe {
            self.frames[index]
                .allocator
                .Reset()
                .map_err(|e| format!("allocator: {e}"))?;
            self.list
                .Reset(&self.frames[index].allocator, None)
                .map_err(|e| format!("list: {e}"))?;
        }
        let applied = self.apply_textures(textures, &mut keep);

        let rtv = {
            // SAFETY: live heap.
            let start = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() };
            // SAFETY: live device.
            let step = unsafe {
                self.device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)
            };
            D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + index * step as usize,
            }
        };
        let rtv_desc = D3D12_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_RTV {
                    MipSlice: 0,
                    PlaneSlice: 0,
                },
            },
        };
        let (w, h) = (desc.Width as f32, desc.Height as f32);
        let constants = constants(
            frame,
            analog,
            analog.map_or(self.video_frame, |a| u64::from(a.video_frame)),
        );
        let signal = frame.signal.filter(|s| *s > 0.0);
        // the picture is redrawn for the lens or the analog look
        let picture_pass = frame.lens.warp || analog.is_some();
        let viewport = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w,
            Height: h,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let full = RECT {
            left: 0,
            top: 0,
            right: desc.Width as i32,
            bottom: desc.Height as i32,
        };
        // SAFETY: recording on our open list, live objects; the transitions
        // hand the frame back in the presentation state.
        unsafe {
            self.device
                .CreateRenderTargetView(target, Some(&rtv_desc), rtv);
            let list = &self.list;
            if picture_pass {
                list.ResourceBarrier(&[
                    transition(
                        target,
                        D3D12_RESOURCE_STATE_PRESENT,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    ),
                    transition(
                        &copy,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ),
                ]);
                list.CopyResource(&copy, target);
                list.ResourceBarrier(&[
                    transition(
                        target,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    ),
                    transition(
                        &copy,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    ),
                ]);
            } else {
                list.ResourceBarrier(&[transition(
                    target,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
            }
            list.SetDescriptorHeaps(&[Some(self.srv_heap.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetGraphicsRoot32BitConstants(0, CONSTANTS as u32, constants.as_ptr().cast(), 0);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetViewports(&[viewport]);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            if picture_pass {
                list.RSSetScissorRects(&[full]);
                list.SetPipelineState(&lens_pso);
                list.SetGraphicsRootDescriptorTable(1, self.srv_gpu(0));
                list.DrawInstanced(3, 1, 0, 0);
            }
            if let Some((slot, _)) = image {
                list.RSSetScissorRects(&[full]);
                list.SetPipelineState(&image_pso);
                list.SetGraphicsRootDescriptorTable(1, self.srv_gpu(IMAGE_SLOT + slot as u32));
                list.DrawInstanced(3, 1, 0, 0);
            }
            if signal.is_some() {
                list.RSSetScissorRects(&[full]);
                list.SetPipelineState(&signal_pso);
                list.DrawInstanced(3, 1, 0, 0);
            }
            if applied.is_ok() && indices > 0 {
                let upload = self.frames[index].meshes.as_ref().ok_or("mesh buffer")?;
                let (mut v_at, mut i_at) = (0usize, vertex_bytes as usize);
                let base = upload.buffer.GetGPUVirtualAddress();
                list.SetPipelineState(&osd_pso);
                list.IASetVertexBuffers(
                    0,
                    Some(&[D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: base,
                        SizeInBytes: vertex_bytes.max(1) as u32,
                        StrideInBytes: size_of::<egui::epaint::Vertex>() as u32,
                    }]),
                );
                list.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                    BufferLocation: base + vertex_bytes,
                    SizeInBytes: (indices * 4) as u32,
                    Format: DXGI_FORMAT_R32_UINT,
                }));
                let (mut first_vertex, mut first_index) = (0u32, 0u32);
                let sx = w / frame.screen[0].max(1.0);
                let sy = h / frame.screen[1].max(1.0);
                for p in &frame.osd {
                    let egui::epaint::Primitive::Mesh(m) = &p.primitive else {
                        continue;
                    };
                    let vb = m.vertices.len() * size_of::<egui::epaint::Vertex>();
                    std::ptr::copy_nonoverlapping(
                        m.vertices.as_ptr().cast::<u8>(),
                        upload.mapped.add(v_at),
                        vb,
                    );
                    std::ptr::copy_nonoverlapping(
                        m.indices.as_ptr().cast::<u8>(),
                        upload.mapped.add(i_at),
                        m.indices.len() * 4,
                    );
                    v_at += vb;
                    i_at += m.indices.len() * 4;
                    let clip = p.clip_rect;
                    let scissor = RECT {
                        left: (clip.min.x * sx).floor().max(0.0) as i32,
                        top: (clip.min.y * sy).floor().max(0.0) as i32,
                        right: (clip.max.x * sx).ceil().min(w) as i32,
                        bottom: (clip.max.y * sy).ceil().min(h) as i32,
                    };
                    if let Some(t) = self.textures.get(&m.texture_id)
                        && scissor.right > scissor.left
                        && scissor.bottom > scissor.top
                    {
                        list.RSSetScissorRects(&[scissor]);
                        list.SetGraphicsRootDescriptorTable(1, self.srv_gpu(t.slot));
                        list.DrawIndexedInstanced(
                            m.indices.len() as u32,
                            1,
                            first_index,
                            first_vertex as i32,
                            0,
                        );
                    }
                    first_vertex += m.vertices.len() as u32;
                    first_index += m.indices.len() as u32;
                }
            }
            list.ResourceBarrier(&[transition(
                target,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            list.Close().map_err(|e| format!("list: {e}"))?;
            self.queue
                .ExecuteCommandLists(&[Some(self.list.cast().map_err(|e| format!("list: {e}"))?)]);
            let value = self.next_fence;
            self.next_fence += 1;
            self.queue
                .Signal(&self.fence, value)
                .map_err(|e| format!("Signal : {e}"))?;
            self.frames[index].fence_value = value;
            // the slot sampled is released once this pass is done
            if let (Some((_, release)), Some(ring)) = (image, self.ring.as_ref()) {
                self.queue
                    .Signal(&ring.read, release)
                    .map_err(|e| format!("Signal: {e}"))?;
            }
        }
        self.frames[index].keep = keep;
        self.frame += 1;
        applied
    }
}

/// Root constants of the passes: the lens (4), the OSD's screen (4), the analog look (4) and its
/// bands of colour (4 x 4), the signal screen (4), as `shaders/lens.hlsl` declares them.
const CONSTANTS: usize = 32;

/// The passes' constants for `frame`, with the analog look's frame if it is on, at
/// `video_frame` (60 a second).
fn constants(
    frame: &OverlayFrame,
    analog: Option<crate::analog::AnalogFrame>,
    video_frame: u64,
) -> [f32; CONSTANTS] {
    let mut c = [0.0; CONSTANTS];
    // the shader reads the frame as a float: exact up to 2^24 (77 hours at 60 frames/s)
    c[8] = (video_frame % (1 << 24)) as f32;
    c[28] = frame.signal.unwrap_or(0.0);
    c[0] = frame.lens.k;
    c[1] = frame.lens.aspect;
    c[2] = if frame.lens.warp { 1.0 } else { 0.0 };
    c[4] = frame.screen[0];
    c[5] = frame.screen[1];
    if let Some(a) = analog {
        c[3] = 1.0;
        c[9] = a.glitch;
        c[10] = a.jitter;
        for (i, b) in a.bands.iter().enumerate() {
            c[12 + 4 * i..15 + 4 * i].copy_from_slice(&[b.y0, b.y1, b.segment]);
        }
    }
    c
}

fn root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature, String> {
    let range = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let parameters = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: CONSTANTS as u32,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ];
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
        MinLOD: 0.0,
        MaxLOD: 0.0,
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: parameters.len() as u32,
        pParameters: parameters.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &sampler,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    type Serialize = unsafe extern "system" fn(
        *const D3D12_ROOT_SIGNATURE_DESC,
        i32,
        *mut Option<windows::Win32::Graphics::Direct3D::ID3DBlob>,
        *mut Option<windows::Win32::Graphics::Direct3D::ID3DBlob>,
    ) -> windows::core::HRESULT;
    // SAFETY: D3D12SerializeRootSignature has this signature.
    let serialize: Serialize =
        unsafe { std::mem::transmute(system_fn("d3d12.dll", c"D3D12SerializeRootSignature")?) };
    let (mut blob, mut errors) = (None, None);
    // SAFETY: the description and its arrays live for the call.
    let hr = unsafe { serialize(&desc, 1, &mut blob, &mut errors) };
    let blob = match (hr.is_ok(), blob) {
        (true, Some(b)) => b,
        _ => return Err(format!("root signature: {hr}")),
    };
    // SAFETY: the blob describes its bytes; live device.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device
            .CreateRootSignature(0, bytes)
            .map_err(|e| format!("root signature: {e}"))
    }
}

fn pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    vs: &[u8],
    ps: &[u8],
    format: DXGI_FORMAT,
    blended: bool,
    layout: bool,
) -> Result<ID3D12PipelineState, String> {
    let elements = [
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(c"POSITION".as_ptr().cast()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(c"TEXCOORD".as_ptr().cast()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 8,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(c"COLOR".as_ptr().cast()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            InputSlot: 0,
            AlignedByteOffset: 16,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: blended.into(),
        LogicOpEnable: false.into(),
        // egui's premultiplied colors
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_INV_DEST_ALPHA,
        DestBlendAlpha: D3D12_BLEND_ONE,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: pointer copy without a count; the signature outlives the
        // call.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        VS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: vs.as_ptr().cast(),
            BytecodeLength: vs.len(),
        },
        PS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: ps.as_ptr().cast(),
            BytecodeLength: ps.len(),
        },
        BlendState: blend,
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    desc.RTVFormats[0] = format;
    if layout {
        desc.InputLayout = D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: elements.as_ptr(),
            NumElements: elements.len() as u32,
        };
    }
    // SAFETY: complete description, arrays alive during the call.
    unsafe { device.CreateGraphicsPipelineState(&desc) }.map_err(|e| format!("pipeline: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{LensPass, OsdFrame};

    const W: u32 = 1280;
    const H: u32 = 720;

    struct Gpu {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        value: u64,
        /// Two D3D12 devices created by tests at the same time sometimes kill
        /// the test process: one GPU test at a time (dropped last).
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    static GPU_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Gpu {
        fn new() -> Gpu {
            let serial = GPU_TESTS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            type CreateDevice = unsafe extern "system" fn(
                *mut std::ffi::c_void,
                i32,
                *const windows::core::GUID,
                *mut *mut std::ffi::c_void,
            ) -> windows::core::HRESULT;
            // SAFETY: signature of D3D12CreateDevice; test objects.
            unsafe {
                // the validation layer, if the Windows graphics tools are present
                type GetDebug = unsafe extern "system" fn(
                    *const windows::core::GUID,
                    *mut *mut std::ffi::c_void,
                )
                    -> windows::core::HRESULT;
                let get_debug: GetDebug =
                    std::mem::transmute(system_fn("d3d12.dll", c"D3D12GetDebugInterface").unwrap());
                let mut raw = std::ptr::null_mut();
                if get_debug(&ID3D12Debug::IID, &mut raw).is_ok() {
                    ID3D12Debug::from_raw(raw).EnableDebugLayer();
                }
                let create: CreateDevice =
                    std::mem::transmute(system_fn("d3d12.dll", c"D3D12CreateDevice").unwrap());
                let mut raw = std::ptr::null_mut();
                create(std::ptr::null_mut(), 0xb000, &ID3D12Device::IID, &mut raw)
                    .ok()
                    .unwrap();
                let device = ID3D12Device::from_raw(raw);
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .unwrap();
                let allocator: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .unwrap();
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .unwrap();
                list.Close().unwrap();
                let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                Gpu {
                    device,
                    queue,
                    allocator,
                    list,
                    fence,
                    value: 0,
                    _serial: serial,
                }
            }
        }

        /// Records `f` on a list, submits it and waits for completion.
        fn run(&mut self, f: impl FnOnce(&ID3D12GraphicsCommandList)) {
            // SAFETY: test objects; we wait for completion before reuse.
            unsafe {
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
                f(&self.list);
                self.list.Close().unwrap();
                self.queue
                    .ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
                self.value += 1;
                self.queue.Signal(&self.fence, self.value).unwrap();
            }
            self.wait();
        }

        fn wait(&mut self) {
            self.value += 1;
            // SAFETY: test objects.
            unsafe { self.queue.Signal(&self.fence, self.value).unwrap() };
            while unsafe { self.fence.GetCompletedValue() } < self.value {
                std::thread::yield_now();
            }
        }

        /// A white frame, in the `PRESENT` state like a swap chain frame.
        fn white_target(&mut self) -> ID3D12Resource {
            self.target_of([1.0, 1.0, 1.0, 1.0])
        }

        /// A frame of one colour, in the `PRESENT` state like a swap chain frame.
        fn target_of(&mut self, color: [f32; 4]) -> ID3D12Resource {
            self.target_sized(color, [W, H])
        }

        /// A frame of one colour and `size`, in the `PRESENT` state.
        fn target_sized(&mut self, color: [f32; 4], [w, h]: [u32; 2]) -> ID3D12Resource {
            let mut desc = texture_desc(u64::from(w), h, DXGI_FORMAT_R8G8B8A8_UNORM);
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            let target = committed(
                &self.device,
                D3D12_HEAP_TYPE_DEFAULT,
                &desc,
                D3D12_RESOURCE_STATE_PRESENT,
            )
            .unwrap();
            // SAFETY: test objects.
            let heap: ID3D12DescriptorHeap = unsafe {
                self.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                        NumDescriptors: 1,
                        ..Default::default()
                    })
                    .unwrap()
            };
            let rtv = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
            unsafe { self.device.CreateRenderTargetView(&target, None, rtv) };
            self.run(|list| unsafe {
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.ClearRenderTargetView(rtv, &color, None);
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            });
            target
        }

        /// A frame holding `rgba` (W x H, rows top first), in the `PRESENT` state.
        fn target_from(&mut self, rgba: &[u8]) -> ID3D12Resource {
            assert_eq!(rgba.len(), (W * H * 4) as usize);
            let target = self.target_of([0.0; 4]);
            let pitch = (W * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
            let upload = Upload::new(&self.device, u64::from(pitch * H)).unwrap();
            for y in 0..H as usize {
                let row = &rgba[y * W as usize * 4..(y + 1) * W as usize * 4];
                // SAFETY: the upload buffer is pitch * H bytes, kept mapped.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        row.as_ptr(),
                        upload.mapped.add(y * pitch as usize),
                        row.len(),
                    );
                }
            }
            self.run(|list| unsafe {
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
                let src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&upload.buffer),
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
                let dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&target),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: 0,
                    },
                };
                list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            });
            target
        }

        /// The RGBA pixels of `target`.
        fn read(&mut self, target: &ID3D12Resource) -> Vec<[u8; 4]> {
            self.read_sized(target, [W, H])
        }

        /// The RGBA pixels of `target`, of `size`.
        fn read_sized(&mut self, target: &ID3D12Resource, [w, h]: [u32; 2]) -> Vec<[u8; 4]> {
            let pitch = (w * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
            let props = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            // SAFETY: test objects.
            unsafe {
                self.device
                    .CreateCommittedResource(
                        &props,
                        D3D12_HEAP_FLAG_NONE,
                        &buffer_desc(u64::from(pitch * h)),
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut buffer,
                    )
                    .unwrap();
            }
            let buffer = buffer.unwrap();
            self.run(|list| unsafe {
                list.ResourceBarrier(&[transition(
                    target,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                let dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                                Width: w,
                                Height: h,
                                Depth: 1,
                                RowPitch: pitch,
                            },
                        },
                    },
                };
                let src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(target),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: 0,
                    },
                };
                list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                list.ResourceBarrier(&[transition(
                    target,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            });
            let mut mapped = std::ptr::null_mut();
            // SAFETY: readback buffer, copy finished.
            unsafe {
                buffer.Map(0, None, Some(&mut mapped)).unwrap();
                let bytes = std::slice::from_raw_parts(mapped.cast::<u8>(), (pitch * h) as usize);
                (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .map(|(x, y)| {
                        let at = (y * pitch + x * 4) as usize;
                        [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
                    })
                    .collect()
            }
        }
    }

    fn pixel(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
        pixels[(y * W + x) as usize]
    }

    #[test]
    fn renders_lens_and_osd_offscreen() {
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();

        // the lens alone: center intact, corners black
        let target = gpu.white_target();
        let lens = LensPass {
            k: 1.0,
            aspect: W as f32 / H as f32,
            warp: true,
        };
        let frame = OverlayFrame {
            lens,
            osd: Vec::new(),
            screen: [W as f32, H as f32],
            flight: true,
            analog: false,
            signal: None,
        };
        renderer
            .draw(&target, &frame, &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let pixels = gpu.read(&target);
        assert_eq!(pixel(&pixels, W / 2, H / 2), [255, 255, 255, 255]);
        assert!(
            pixel(&pixels, 0, 0)[..3].iter().all(|c| *c < 8),
            "{:?}",
            pixel(&pixels, 0, 0)
        );
        assert!(pixel(&pixels, W - 1, H - 1)[..3].iter().all(|c| *c < 8));
        // the middle of the side reads inside the rendered image: untouched
        assert_eq!(pixel(&pixels, W - 1, H / 2), [255, 255, 255, 255]);

        // a message alone, without the lens: pixels that are no longer white
        let target = gpu.white_target();
        let mut screen = OsdFrame::new();
        let mut out = screen.draw(
            [W, H],
            crate::view::ScreenContent {
                notice: Some("Uncrashed starting…"),
                ..Default::default()
            },
        );
        let frame = OverlayFrame {
            lens: LensPass {
                warp: false,
                ..lens
            },
            osd: std::mem::take(&mut out.primitives),
            screen: out.screen,
            flight: true,
            analog: false,
            signal: None,
        };
        renderer.draw(&target, &frame, &out.textures).unwrap();
        out.textures.clear();
        renderer.wait_idle();
        let pixels = gpu.read(&target);
        let marked = pixels.iter().filter(|p| p[..3] != [255, 255, 255]).count();
        assert!(marked > 200, "{marked} pixels drawn");
        // the bottom of the frame stays free (the message is at the top)
        assert_eq!(pixel(&pixels, W / 2, H - 10), [255, 255, 255, 255]);

        // no validation layer error (if the layer is present)
        if let Ok(info) = gpu.device.cast::<ID3D12InfoQueue>() {
            // SAFETY: message queue of the test device.
            let errors: Vec<String> = unsafe {
                (0..info.GetNumStoredMessages())
                    .filter_map(|i| {
                        let mut len = 0;
                        info.GetMessage(i, None, &mut len).ok()?;
                        let mut bytes = vec![0u8; len];
                        let m = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                        info.GetMessage(i, Some(m), &mut len).ok()?;
                        let m = &*m;
                        (m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0).then(|| {
                            String::from_utf8_lossy(std::slice::from_raw_parts(
                                m.pDescription.cast::<u8>(),
                                m.DescriptionByteLength,
                            ))
                            .into_owned()
                        })
                    })
                    .collect()
            };
            assert!(errors.is_empty(), "{errors:#?}");
            eprintln!("validation layer active: no errors");
        } else {
            eprintln!("validation layer absent");
        }
    }

    /// A ring on the test device as Uncrashed would publish it: slot 2 holds the newest finished
    /// frame (half-transparent red), the others opaque blue; slot 1 is newer but unfinished.
    fn ring_fixture(
        gpu: &mut Gpu,
    ) -> (
        super::super::osd_image::OpenRing,
        &'static ucb_proto::OsdImage,
    ) {
        use super::super::osd_image::OpenRing;
        use ucb_proto::{OSD_SLOTS, OsdImage};
        // SAFETY: test objects.
        let heap: ID3D12DescriptorHeap = unsafe {
            gpu.device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .unwrap()
        };
        let rtv = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let mut textures = Vec::new();
        for i in 0..OSD_SLOTS {
            let mut desc = texture_desc(u64::from(W), H, DXGI_FORMAT_R8G8B8A8_UNORM);
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            let t = committed(
                &gpu.device,
                D3D12_HEAP_TYPE_DEFAULT,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
            )
            .unwrap();
            unsafe { gpu.device.CreateRenderTargetView(&t, None, rtv) };
            let colour = if i == 2 {
                [0.5, 0.0, 0.0, 0.5]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            gpu.run(|list| unsafe {
                list.ResourceBarrier(&[transition(
                    &t,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.ClearRenderTargetView(rtv, &colour, None);
                list.ResourceBarrier(&[transition(
                    &t,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            });
            textures.push(t);
        }
        // SAFETY: test objects.
        let (written, read) = unsafe {
            (
                gpu.device.CreateFence(2, D3D12_FENCE_FLAG_NONE).unwrap(),
                gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
            )
        };
        let image: &'static OsdImage = Box::leak(Box::default());
        image
            .generation
            .store(1, std::sync::atomic::Ordering::SeqCst);
        // the renderer's own adapter: the ring is on it
        let l = unsafe { gpu.device.GetAdapterLuid() };
        image.luid.store(
            u64::from(l.LowPart) | (u64::from(l.HighPart as u32) << 32),
            std::sync::atomic::Ordering::SeqCst,
        );
        image.publish(0, 1);
        image.publish(2, 2);
        image.publish(1, 3); // not finished: the written fence is at 2
        let ring = OpenRing {
            pid: 0,
            generation: 1,
            textures,
            written,
            read,
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            read_value: 0,
        };
        (ring, image)
    }

    /// Mean and spread of the pixels' luma in the box (x0, y0, x1, y1), 0 to 255.
    fn luma_stats(pixels: &[[u8; 4]], (x0, y0, x1, y1): (u32, u32, u32, u32)) -> (f64, f64) {
        let v: Vec<f64> = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| {
                let p = pixel(pixels, x, y);
                0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
            })
            .collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let var = v.iter().map(|a| (a - mean) * (a - mean)).sum::<f64>() / v.len() as f64;
        (mean, var.sqrt())
    }

    /// The analog look over a grey picture: noise around the grey (its level kept within the
    /// curve's reach), a dark border, a new noise each video frame; off, the picture is untouched.
    #[test]
    fn analog_look_noisy_around_the_picture() {
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let grey = [0.5, 0.5, 0.5, 1.0];
        let frame = OverlayFrame {
            analog: true,
            ..frame_for_test(true)
        };
        let target = gpu.target_of(grey);
        renderer
            .draw(&target, &frame, &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let first = gpu.read(&target);
        let centre = (W / 4, H / 4, 3 * W / 4, 3 * H / 4);
        let (mean, spread) = luma_stats(&first, centre);
        assert!((mean - 128.0).abs() < 25.0, "level {mean}");
        assert!(spread > 3.0, "noise spread {spread}");
        assert!(
            luma_stats(&first, (0, H / 4, 1, 3 * H / 4)).0 < mean * 0.5,
            "left border"
        );
        assert!(
            luma_stats(&first, (W / 4, 0, 3 * W / 4, 1)).0 < mean * 0.5,
            "top border"
        );
        // two video frames later
        std::thread::sleep(std::time::Duration::from_millis(40));
        let target = gpu.target_of(grey);
        renderer
            .draw(&target, &frame, &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let second = gpu.read(&target);
        let changed = first.iter().zip(&second).filter(|(a, b)| a != b).count();
        assert!(changed > (W * H / 2) as usize, "{changed} pixels changed");
        // off: untouched
        let target = gpu.target_of(grey);
        let before = gpu.read(&target);
        renderer
            .draw(
                &target,
                &frame_for_test(true),
                &egui::TexturesDelta::default(),
            )
            .unwrap();
        renderer.wait_idle();
        assert_eq!(gpu.read(&target), before);
    }

    /// The signal screen's static covers the picture (red here) with grey snow, changing each
    /// video frame; half faded, the picture shows through.
    #[test]
    fn signal_static_covers_the_picture() {
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let red = [1.0, 0.0, 0.0, 1.0];
        let at = |strength| OverlayFrame {
            signal: Some(strength),
            ..frame_for_test(false)
        };
        let channel = |pixels: &[[u8; 4]], c: usize| {
            let centre: Vec<f64> = (H / 4..3 * H / 4)
                .flat_map(|y| (W / 4..3 * W / 4).map(move |x| (x, y)))
                .map(|(x, y)| f64::from(pixel(pixels, x, y)[c]))
                .collect();
            centre.iter().sum::<f64>() / centre.len() as f64
        };
        let target = gpu.target_of(red);
        renderer
            .draw(&target, &at(1.0), &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let first = gpu.read(&target);
        let centre = (W / 4, H / 4, 3 * W / 4, 3 * H / 4);
        let (mean, spread) = luma_stats(&first, centre);
        assert!((25.0..140.0).contains(&mean), "level {mean}");
        assert!(spread > 20.0, "snow spread {spread}");
        let (r, g) = (channel(&first, 0), channel(&first, 1));
        assert!((r - g).abs() < 10.0, "no red left: {r} {g}");
        std::thread::sleep(std::time::Duration::from_millis(40));
        let target = gpu.target_of(red);
        renderer
            .draw(&target, &at(1.0), &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let second = gpu.read(&target);
        let changed = first.iter().zip(&second).filter(|(a, b)| a != b).count();
        assert!(changed > (W * H / 2) as usize, "{changed} pixels changed");
        let target = gpu.target_of(red);
        renderer
            .draw(&target, &at(0.5), &egui::TexturesDelta::default())
            .unwrap();
        renderer.wait_idle();
        let half = gpu.read(&target);
        assert!(
            channel(&half, 0) > channel(&half, 1) + 90.0,
            "the picture shows through"
        );
    }

    /// For `tools/analog_fit.py compare`: Uncrashed's image as rendered (`UCB_ANALOG_REF`, raw
    /// RGBA 1280 x 720 from `analog_fit.py export-ref`) through the mod's analog look, 60 quiet
    /// video frames written to `UCB_ANALOG_OUT` as `ucb-analog-NNNN.bmp`, then one of each kind
    /// of glitch (`ucb-glitch-dashes.bmp`, `-jitter`, `-bands`).
    #[test]
    #[ignore = "renders captures for the analog fit"]
    fn analog_renders_for_the_fit() {
        let (Ok(src), Ok(out)) = (
            std::env::var("UCB_ANALOG_REF"),
            std::env::var("UCB_ANALOG_OUT"),
        ) else {
            panic!("UCB_ANALOG_REF and UCB_ANALOG_OUT not set");
        };
        let rgba = std::fs::read(src).unwrap();
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let frame = frame_for_test(true);
        // 60 quiet frames, then the first frames of each kind of glitch the CPU decides
        let mut glitches = crate::analog::Glitches::new(3);
        let mut found = [None; 3];
        for f in 0..20_000 {
            let a = glitches.frame(f);
            let kind = if a.bands[0].y1 > a.bands[0].y0 {
                2
            } else if a.jitter > 0.0 {
                1
            } else if a.glitch > 0.5 {
                0
            } else {
                continue;
            };
            found[kind].get_or_insert(a);
        }
        let quiet = (0..60u32).map(|i| crate::analog::AnalogFrame {
            video_frame: 1000 + i,
            ..Default::default()
        });
        let names = ["dashes", "jitter", "bands"];
        let shots = quiet
            .enumerate()
            .map(|(i, a)| (format!("ucb-analog-{i:04}.bmp"), a))
            .chain(
                found
                    .iter()
                    .zip(names)
                    .filter_map(|(a, n)| a.map(|a| (format!("ucb-glitch-{n}.bmp"), a))),
            );
        for (name, analog) in shots {
            let target = gpu.target_from(&rgba);
            renderer
                .draw_with(
                    &target,
                    &frame,
                    &egui::TexturesDelta::default(),
                    Some(analog),
                )
                .unwrap();
            renderer.wait_idle();
            write_bmp(&format!("{out}/{name}"), &gpu.read(&target));
        }
    }

    /// A frame read back, as a 24-bit BMP.
    fn write_bmp(path: &str, px: &[[u8; 4]]) {
        let mut bmp = Vec::with_capacity(54 + px.len() * 3);
        let size = 54 + W * H * 3;
        bmp.extend(b"BM");
        bmp.extend(size.to_le_bytes());
        bmp.extend([0u8; 4]);
        bmp.extend(54u32.to_le_bytes());
        bmp.extend(40u32.to_le_bytes());
        bmp.extend(W.to_le_bytes());
        bmp.extend(H.to_le_bytes());
        bmp.extend(1u16.to_le_bytes());
        bmp.extend(24u16.to_le_bytes());
        bmp.extend([0u8; 24]);
        for y in (0..H).rev() {
            for x in 0..W {
                let p = pixel(px, x, y);
                bmp.extend([p[2], p[1], p[0]]);
            }
        }
        std::fs::write(path, bmp).unwrap();
    }

    /// To look at the signal screen: a picture (`UCB_ANALOG_REF`, raw RGBA 1280 x 720) under the
    /// static and its texts, full then fading, written to `UCB_SIGNAL_OUT` as
    /// `ucb-signal-NNN.bmp` (strength in hundredths).
    #[test]
    #[ignore = "renders the signal screen to look at"]
    fn signal_screen_renders() {
        let (Ok(src), Ok(out)) = (
            std::env::var("UCB_ANALOG_REF"),
            std::env::var("UCB_SIGNAL_OUT"),
        ) else {
            panic!("UCB_ANALOG_REF and UCB_SIGNAL_OUT not set");
        };
        let rgba = std::fs::read(src).unwrap();
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let mut screen = OsdFrame::new();
        for strength in [1.0f32, 0.75, 0.5, 0.25] {
            let mut drawn = screen.draw(
                [W, H],
                crate::view::ScreenContent {
                    signal: Some(crate::view::SignalScreen {
                        strength,
                        status: "Placing the drone…".into(),
                    }),
                    ..Default::default()
                },
            );
            let frame = OverlayFrame {
                osd: std::mem::take(&mut drawn.primitives),
                screen: drawn.screen,
                signal: Some(strength),
                ..frame_for_test(true)
            };
            let target = gpu.target_from(&rgba);
            renderer.draw(&target, &frame, &drawn.textures).unwrap();
            drawn.textures.clear();
            renderer.wait_idle();
            let name = format!("{out}/ucb-signal-{:03}.bmp", (strength * 100.0) as u32);
            write_bmp(&name, &gpu.read(&target));
        }
    }

    fn frame_for_test(flight: bool) -> OverlayFrame {
        OverlayFrame {
            lens: LensPass::NONE,
            osd: Vec::new(),
            screen: [W as f32, H as f32],
            flight,
            analog: false,
            signal: None,
        }
    }

    /// Uncrashed's OSD image, premultiplied, over the frame: the newest finished slot only.
    #[test]
    fn image_composited_premultiplied() {
        use super::super::osd_image;
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let (ring, image) = ring_fixture(&mut gpu);
        // SAFETY: leaked, never freed.
        unsafe { osd_image::attach(image, 0) };
        renderer.set_ring_for_test(ring);
        // the flight began before these frames were published (an older frame is not shown)
        renderer.liveness.update(0);
        let target = gpu.white_target();
        let drawn = renderer.draw(
            &target,
            &frame_for_test(true),
            &egui::TexturesDelta::default(),
        );
        renderer.wait_idle();
        let live = osd_image::is_live();
        let released = image.release[2].load(std::sync::atomic::Ordering::SeqCst);
        osd_image::detach();
        drawn.unwrap();
        let p = pixel(&gpu.read(&target), W / 2, H / 2);
        // 0.5 red + white × (1 − 0.5)
        assert!(
            p[0] >= 253 && (126..=130).contains(&p[1]) && (126..=130).contains(&p[2]),
            "{p:?}"
        );
        assert!(live);
        assert!(released > 0, "slot 2 claimed until the read fence passes");
    }

    /// Outside flight (menu on foot after landing, notices), Uncrashed's image is not drawn even
    /// though Uncrashed still publishes frames.
    #[test]
    fn image_not_drawn_outside_flight() {
        use super::super::osd_image;
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let (ring, image) = ring_fixture(&mut gpu);
        // SAFETY: leaked, never freed.
        unsafe { osd_image::attach(image, 0) };
        renderer.set_ring_for_test(ring);
        let target = gpu.white_target();
        let drawn = renderer.draw(
            &target,
            &frame_for_test(false),
            &egui::TexturesDelta::default(),
        );
        renderer.wait_idle();
        let live = osd_image::is_live();
        osd_image::detach();
        drawn.unwrap();
        assert_eq!(
            pixel(&gpu.read(&target), W / 2, H / 2),
            [255, 255, 255, 255]
        );
        assert!(!live);
    }

    /// Landed then off again: the last frame of the previous flight (Uncrashed copies none while
    /// paused) is not drawn at the takeoff.
    #[test]
    fn frame_from_before_the_takeoff_not_drawn() {
        use super::super::osd_image;
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let (ring, image) = ring_fixture(&mut gpu);
        // SAFETY: leaked, never freed.
        unsafe { osd_image::attach(image, 0) };
        renderer.set_ring_for_test(ring);
        renderer.liveness.update(0);
        let target = gpu.white_target();
        let mut drawn = Vec::new();
        for flight in [true, false, true] {
            drawn.push(renderer.draw(
                &target,
                &frame_for_test(flight),
                &egui::TexturesDelta::default(),
            ));
            renderer.wait_idle();
        }
        let live = osd_image::is_live();
        osd_image::detach();
        assert!(drawn.iter().all(Result::is_ok));
        assert!(!live, "no frame copied since the takeoff");
    }

    /// The session ends: the ring is let go without waiting, its textures kept until the frames
    /// that sampled them are done.
    #[test]
    fn ring_kept_alive_by_the_frames_in_flight() {
        use super::super::osd_image;
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let (ring, image) = ring_fixture(&mut gpu);
        // SAFETY: leaked, never freed.
        unsafe { osd_image::attach(image, 0) };
        renderer.set_ring_for_test(ring);
        let target = gpu.white_target();
        let first = renderer.draw(
            &target,
            &frame_for_test(true),
            &egui::TexturesDelta::default(),
        );
        osd_image::detach();
        let second = renderer.draw(
            &target,
            &frame_for_test(true),
            &egui::TexturesDelta::default(),
        );
        let kept = renderer.frames[(renderer.frame - 1) % IN_FLIGHT]
            .rings
            .len();
        renderer.wait_idle();
        first.unwrap();
        second.unwrap();
        assert!(renderer.ring.is_none());
        assert_eq!(kept, 1, "the ring kept by the frame");
    }

    #[test]
    fn menu_frames_keep_their_textures() {
        use crate::view::ScreenContent;
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let mut screen = OsdFrame::new();
        let lens = LensPass::NONE;
        for n in 0..6 {
            let draw = |ctx: &egui::Context| {
                egui::Window::new("Menu").show(ctx, |ui| {
                    ui.heading(format!("Uncrashed: ready ({n})"));
                    let _ = ui.button("Start FPV mode");
                });
            };
            let mut out = screen.draw(
                [W, H],
                ScreenContent {
                    menu: Some(Box::new(draw)),
                    time_s: n as f64 * 0.05,
                    ..ScreenContent::default()
                },
            );
            let frame = OverlayFrame {
                lens,
                osd: std::mem::take(&mut out.primitives),
                screen: out.screen,
                flight: true,
                analog: false,
                signal: None,
            };
            let target = gpu.white_target();
            renderer.draw(&target, &frame, &out.textures).unwrap();
            out.textures.clear();
            // the test target is dropped at the end of the iteration: GPU done first
            renderer.wait_idle();
            for p in &frame.osd {
                if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
                    assert!(
                        renderer.textures.contains_key(&m.texture_id),
                        "frame {n}: texture {:?} missing",
                        m.texture_id
                    );
                }
            }
            // the first frame of an egui window measures it without drawing it
            if n >= 2 {
                let marked = gpu
                    .read(&target)
                    .iter()
                    .filter(|p| p[..3] != [255, 255, 255])
                    .count();
                assert!(marked > 1000, "frame {n}: {marked} pixels drawn");
            }
        }
    }

    /// Capture of the real F11 menu rendered by D3D12 on a 1080p screen (for the docs), one
    /// raw 1920 × 1080 RGBA file per tab in the `UCB_CAPTURE` folder. By hand:
    /// `UCB_CAPTURE=… cargo test -p ucb-gta6 menu_capture -- --ignored`.
    #[test]
    #[ignore = "capture for the docs"]
    fn menu_capture() {
        use crate::binding::Binding;
        use crate::bridge::Uncrashed;
        use crate::config::Settings;
        use crate::menu::{DroneCard, MenuData, MenuModel, Tab, show};
        use crate::uncrashed_files::{AxisRates, DroneEntry, Rates};
        use crate::view::ScreenContent;
        // a 1080p screen: the docs' pictures sharp
        const SIZE: [u32; 2] = [1920, 1080];
        let Some(dir) = std::env::var_os("UCB_CAPTURE") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let mut gpu = Gpu::new();
        let mut renderer = Renderer::new(gpu.queue.clone()).unwrap();
        let mut screen = OsdFrame::new();
        let mut settings = Settings {
            fpv_toggle: Some(Binding::Axis {
                device: "Radiomaster Pocket".into(),
                index: 5,
                positive: true,
            }),
            rates: Some(Rates {
                roll: AxisRates {
                    rate: 400.0,
                    rc_rate: 50.0,
                    expo: 1.0,
                },
                pitch: AxisRates {
                    rate: 400.0,
                    rc_rate: 50.0,
                    expo: 1.0,
                },
                yaw: AxisRates {
                    rate: 600.0,
                    rc_rate: 60.0,
                    expo: 0.56,
                },
                kind: 1,
                preset: "DJI_Neo_2".into(),
                ..Rates::default()
            }),
            ..Settings::default()
        };
        // empty cells only: the player's thumbnails are Uncrashed renders, never put in the docs
        let entries: Vec<DroneEntry> = ["Build 1", "Build 2", "Build 3"]
            .iter()
            .enumerate()
            .map(|(i, n)| DroneEntry {
                name: (*n).into(),
                thumbnail: None,
                current: i == 2,
            })
            .collect();
        let drones: Vec<DroneCard> = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                let texture = entry
                    .thumbnail
                    .as_deref()
                    .and_then(|p| crate::thumbs::load(p, crate::menu::PICTURE_PX))
                    .map(|img| {
                        screen.ctx().load_texture(
                            format!("d{i}"),
                            img,
                            egui::TextureOptions::LINEAR,
                        )
                    });
                DroneCard { entry, texture }
            })
            .collect();
        // the official drones of Uncrashed 26145167, as the bridge names them (RE notes § 14)
        let presets: Vec<crate::menu::PresetCard> = [
            ("air65", "AIR65 Champion"),
            ("AIR75", "AIR75 Racing"),
            ("METEOR75", "Meteor75"),
            ("KM", "Kayou Mini"),
            ("5race", "5race"),
            ("5freestyle", "5freestyle"),
            ("7Msurfer", "Mountain Surfer"),
        ]
        .map(|(row, name)| crate::menu::PresetCard {
            preset: ucb_proto::Preset {
                row: row.into(),
                name: name.into(),
            },
            icon: None,
        })
        .to_vec();
        settings.drone = Some("METEOR75".into());
        // the Updates tab as it is now, or (`UCB_CAPTURE_SAMPLE_UPDATE`) with a sample newer
        // version, to show what a player sees when one is out
        let mut updates = crate::update::Updates::new().view().clone();
        if std::env::var_os("UCB_CAPTURE_SAMPLE_UPDATE").is_some() {
            use crate::update::{Release, Status, Version};
            let i = updates.installed;
            let next = Version(i.0, i.1 + 1, 0);
            let mut list = vec![Release {
                version: next,
                date: "2027-01-20".into(),
                lines: crate::update::parse_notes(
                    "- **Drone races**: the race drone flown with Uncrashed's physics.
- **Pilot pose**: your character holds the radio, goggles on.
- **Crowd reactions**: people step aside, flee or get angry.
- **Collisions**: the drone passes under trailers too.",
                ),
            }];
            list.extend(updates.releases.iter().cloned());
            updates.releases = std::sync::Arc::new(list);
            updates.status = Status::Checked { newer: Some(next) };
        } else {
            updates.status = crate::update::Status::Checked { newer: None };
        }
        let updates = &updates;
        for tab in Tab::ALL {
            let mut model = MenuModel {
                open: true,
                tab,
                ..MenuModel::default()
            };
            let mut last = Vec::new();
            for n in 0..4 {
                let m = &mut model;
                let r = &mut settings;
                let d = &drones;
                let p = &presets;
                let mut out = screen.draw(
                    SIZE,
                    ScreenContent {
                        menu: Some(Box::new(move |ctx: &egui::Context| {
                            let _ = show(
                                ctx,
                                m,
                                MenuData {
                                    state: &Uncrashed::Ready,
                                    flying: false,
                                    settings: r,
                                    drones: d,
                                    presets: p,
                                    pads: &[],
                                    updates,
                                    uncrashed_view: crate::menu::UncrashedView {
                                        fov_deg: Some(135.0),
                                        lens: Some(1.0),
                                        damage: Some(2),
                                        infinite_battery: Some(false),
                                        cam_angle_deg: Some(25.0),
                                        volume: Some(0.6),
                                        analog_video: Some(false),
                                    },
                                },
                            );
                        })),
                        time_s: n as f64 * 0.05,
                        // `UCB_CAPTURE_SCALE`: the menu at another UI size
                        scale: std::env::var("UCB_CAPTURE_SCALE")
                            .ok()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(1.0),
                        ..ScreenContent::default()
                    },
                );
                let frame = OverlayFrame {
                    lens: LensPass::NONE,
                    osd: std::mem::take(&mut out.primitives),
                    screen: out.screen,
                    flight: true,
                    analog: false,
                    signal: None,
                };
                let target = gpu.target_sized([1.0, 1.0, 1.0, 1.0], SIZE);
                renderer.draw(&target, &frame, &out.textures).unwrap();
                out.textures.clear();
                renderer.wait_idle();
                last = gpu.read_sized(&target, SIZE);
            }
            let bytes: Vec<u8> = last.iter().flatten().copied().collect();
            std::fs::write(dir.join(format!("menu-{}.rgba", tab.label())), bytes).unwrap();
        }
    }
}
