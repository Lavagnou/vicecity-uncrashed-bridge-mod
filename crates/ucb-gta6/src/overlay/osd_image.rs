// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's own OSD image, shared on the GPU by the bridge (spec
//! `2026-12-07-osd-image-design.md`): the ring of [`ucb_proto::OSD_SLOTS`] textures is opened by
//! name on the overlay's D3D12 device, and each presented frame samples the newest slot Uncrashed
//! has finished writing. GTA's queue never waits on Uncrashed: a slot is claimed through the
//! shared block, and released by signalling the *read* fence after the pass.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use ucb_proto::{OSD_SLOTS, OsdImage, OsdObject, osd_object_name};
use windows::Win32::Foundation::GENERIC_ALL;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::HSTRING;

/// The bridge's block, as the bridge client hands it over.
#[derive(Clone, Copy)]
pub struct Link {
    pub image: &'static OsdImage,
    /// Uncrashed's process, which names the shared objects.
    pub pid: u32,
}

static LINK: Mutex<Option<Link>> = Mutex::new(None);
static LIVE: AtomicBool = AtomicBool::new(false);
/// LUID of the adapter GTA presents on (0: not known yet).
static GTA_LUID: AtomicU64 = AtomicU64::new(0);
/// Beyond this without a new frame, Uncrashed's image is dropped for the mod's OSD. Uncrashed
/// stalls up to about 900 ms while it loads the drone after takeoff.
pub const STALE_MS: u64 = 1500;

/// The bridge's ring is to be drawn from now on.
///
/// # Safety
/// `image` stays valid until [`detach`] has returned (the shared memory of a session).
pub unsafe fn attach(image: &OsdImage, pid: u32) {
    // SAFETY: caller's contract; every use is under `LINK`'s lock, which `detach` takes.
    let image: &'static OsdImage = unsafe { &*std::ptr::from_ref(image) };
    *LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(Link { image, pid });
}

/// The session is over: once this returns, the overlay no longer touches the block.
pub fn detach() {
    *LINK.lock().unwrap_or_else(PoisonError::into_inner) = None;
    LIVE.store(false, Ordering::Relaxed);
}

/// Runs `f` with the link, which stays valid meanwhile (`detach` waits).
pub(crate) fn with_link<R>(f: impl FnOnce(Option<Link>) -> R) -> R {
    let link = LINK.lock().unwrap_or_else(PoisonError::into_inner);
    f(*link)
}

/// The adapter GTA presents on, as the overlay found it.
pub(crate) fn set_gta_luid(luid: u64) {
    GTA_LUID.store(luid, Ordering::Relaxed);
}

/// The adapter GTA presents on, once the overlay runs.
#[must_use]
pub fn gta_luid() -> Option<u64> {
    Some(GTA_LUID.load(Ordering::Relaxed)).filter(|l| *l != 0)
}

/// Whether Uncrashed's image is still coming: a new frame within [`STALE_MS`]. Reset when a
/// flight starts: a frame already published then (Uncrashed paused before the takeoff, its last
/// copy maybe of its level with the world still drawn) is not shown.
#[derive(Default)]
pub(crate) struct Liveness {
    /// The newest frame seen, once watching (`None`: not yet).
    frame: Option<u64>,
    /// When a frame newer than the first seen came (0: none yet).
    since_ms: u64,
}

impl Liveness {
    /// `newest_frame`: the newest frame published (0: none) at `now_ms`; returns live.
    pub(crate) fn update(&mut self, newest_frame: u64, now_ms: u64) -> bool {
        match self.frame {
            None => self.frame = Some(newest_frame),
            Some(f) if f != newest_frame => {
                self.frame = Some(newest_frame);
                self.since_ms = now_ms;
            }
            Some(_) => {}
        }
        newest_frame != 0 && self.since_ms != 0 && now_ms.saturating_sub(self.since_ms) <= STALE_MS
    }
}

/// Uncrashed's image is drawn (the mod's own OSD is then not).
#[must_use]
pub fn is_live() -> bool {
    LIVE.load(Ordering::Relaxed)
}

pub(crate) fn set_live(live: bool) {
    LIVE.store(live, Ordering::Relaxed);
}

/// The ring may be opened: published (`bridge_luid` set) on GTA's adapter (or GTA's unknown).
#[must_use]
pub fn should_open(bridge_luid: u64, gta_luid: Option<u64>) -> bool {
    bridge_luid != 0 && gta_luid.is_none_or(|g| g == bridge_luid)
}

/// Which ring the overlay holds, as (Uncrashed's process, generation): each session numbers its
/// rings from 1.
#[derive(Default)]
pub(crate) struct Held {
    ring: (u32, u32),
    /// A ring that could not be opened (not tried again).
    failed: Option<(u32, u32)>,
}

impl Held {
    pub(crate) fn needs_open(&self, pid: u32, generation: u32) -> bool {
        generation != 0 && (pid, generation) != self.ring && self.failed != Some((pid, generation))
    }

    pub(crate) fn opened(&mut self, pid: u32, generation: u32) {
        self.ring = (pid, generation);
    }

    pub(crate) fn failed(&mut self, pid: u32, generation: u32) {
        self.failed = Some((pid, generation));
    }
}

/// The ring opened on the overlay's device.
pub(crate) struct OpenRing {
    pub pid: u32,
    pub generation: u32,
    pub textures: Vec<ID3D12Resource>,
    pub written: ID3D12Fence,
    pub read: ID3D12Fence,
    pub format: DXGI_FORMAT,
    /// The last value signalled (or to be signalled) on the read fence.
    pub read_value: u64,
}

impl OpenRing {
    /// Opens the ring `generation` of Uncrashed's process `pid` on `device`.
    pub(crate) fn open(
        device: &ID3D12Device,
        image: &OsdImage,
        pid: u32,
        generation: u32,
    ) -> Result<OpenRing, String> {
        let handle = |object| {
            let name = HSTRING::from(osd_object_name(pid, generation, object));
            // SAFETY: name zero-terminated; the handle is ours to close (by the opening below).
            unsafe { device.OpenSharedHandleByName(&name, GENERIC_ALL.0) }
                .map_err(|e| format!("{name}: {e}"))
        };
        let open_one = |object| -> Result<windows::core::IUnknown, String> {
            let h = handle(object)?;
            let mut out: Option<windows::core::IUnknown> = None;
            // SAFETY: handle of a shared object, closed right after the opening.
            let r = unsafe { device.OpenSharedHandle(h, &mut out) };
            // SAFETY: the handle opened above; the object keeps its own reference.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
            r.map_err(|e| format!("open: {e}"))?;
            out.ok_or_else(|| "open: none".to_owned())
        };
        use windows::core::Interface;
        let mut textures = Vec::with_capacity(OSD_SLOTS);
        for i in 0..OSD_SLOTS {
            textures.push(
                open_one(OsdObject::Texture(i))?
                    .cast::<ID3D12Resource>()
                    .map_err(|e| format!("texture: {e}"))?,
            );
        }
        let written = open_one(OsdObject::Written)?
            .cast::<ID3D12Fence>()
            .map_err(|e| format!("written fence: {e}"))?;
        let read = open_one(OsdObject::Read)?
            .cast::<ID3D12Fence>()
            .map_err(|e| format!("read fence: {e}"))?;
        image.reader_generation.store(generation, Ordering::SeqCst);
        Ok(OpenRing {
            pid,
            generation,
            textures,
            written,
            read,
            format: DXGI_FORMAT(image.format.load(Ordering::SeqCst) as i32),
            read_value: 0,
        })
    }

    /// Claims the newest finished slot for this frame (until the read fence reaches the value
    /// returned).
    pub(crate) fn claim(&mut self, image: &OsdImage) -> Option<(usize, u64, u64)> {
        // SAFETY: fence opened from the ring.
        let written = unsafe { self.written.GetCompletedValue() };
        self.read_value += 1;
        image
            .reader_claim(written, self.read_value)
            .map(|(slot, frame)| (slot, frame, self.read_value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_image_falls_back() {
        let mut l = Liveness::default();
        assert!(!l.update(1, 900), "already there when watching starts");
        assert!(l.update(2, 1000));
        assert!(l.update(2, 1000 + STALE_MS), "still live");
        assert!(!l.update(2, 1001 + STALE_MS), "no new frame: fallback");
        assert!(l.update(3, 1100 + STALE_MS));
        assert!(!Liveness::default().update(0, 5), "no frame yet");
    }

    /// Uncrashed copies no frame while the mod pauses it: the last one, from before the flight
    /// (a frame of its level, the world still drawn), is not shown at takeoff.
    #[test]
    fn frame_from_before_the_flight_is_not_shown() {
        let mut l = Liveness::default();
        assert!(!l.update(7, 1000));
        assert!(!l.update(7, 1010));
        assert!(l.update(8, 1020), "a frame of this flight");
    }

    /// Uncrashed stalls up to about 900 ms while it loads the drone after takeoff: the last
    /// image stays rather than switching to the mod's OSD and back.
    #[test]
    fn short_stalls_keep_the_image() {
        let mut l = Liveness::default();
        l.update(1, 0);
        assert!(l.update(2, 1000));
        assert!(l.update(2, 1900), "900 ms stall");
    }

    #[test]
    fn different_adapters_never_open() {
        assert!(!should_open(7, Some(9)));
        assert!(should_open(7, Some(7)));
        assert!(should_open(7, None), "GTA's adapter unknown: tried");
        assert!(!should_open(0, Some(7)), "no ring yet");
    }

    #[test]
    fn new_generation_reopens() {
        let mut h = Held::default();
        assert!(h.needs_open(10, 1));
        h.opened(10, 1);
        assert!(!h.needs_open(10, 1));
        assert!(h.needs_open(10, 2));
        assert!(!h.needs_open(10, 0), "no ring published");
    }

    /// Each session numbers its rings from 1: the session counts too.
    #[test]
    fn another_session_same_generation_reopens() {
        let mut h = Held::default();
        h.opened(10, 1);
        assert!(h.needs_open(11, 1));
    }

    /// A ring that failed to open is not tried again, but the next ones are.
    #[test]
    fn a_failed_open_is_not_retried_but_the_next_ring_is() {
        let mut h = Held::default();
        h.failed(10, 1);
        assert!(!h.needs_open(10, 1));
        assert!(h.needs_open(10, 2));
        assert!(h.needs_open(11, 1));
    }
}
