// SPDX-License-Identifier: GPL-3.0-or-later
//! Bridge protocol: a named shared memory region, created by the client (bench or GTA mod)
//! before the bridge is injected into Uncrashed. The bridge publishes the drone state there (seqlock) and
//! reads commands from it (single-producer, single-consumer ring). Unreal's frame and units, as is.

pub mod command;
pub mod geometry;
pub mod osd;
pub mod osd_image;
pub mod presets;
pub mod ring;
pub mod seqlock;
pub mod state;
pub mod track;

pub use command::{
    Command, DAMAGE_LEVELS, DecodeError, DroneSource, EncodeError, FlightRates, FlightSettings,
    RATES_TYPES, RawCommand, ShapeDesc, ShapeKind, VideoSystem,
};
pub use geometry::{
    BodyMove, MAX_MESH_TRIANGLES, MAX_MOVES, MESH_POOL_LEN, MeshData, MeshError, MeshPool,
    MovesTable, PoolSpan,
};
pub use osd::{
    MAX_OSD_FACES, MAX_OSD_ITEMS, OSD_BLINK, OSD_FACE_LEN, OSD_TEXT_LEN, OsdItem, OsdKind, OsdTable,
};
pub use osd_image::{OSD_SLOTS, OsdImage, OsdObject, osd_object_name};
pub use presets::{MAX_PRESETS, Preset, PresetTable};
pub use ring::{CommandRing, PushError, RING_SLOTS};
pub use seqlock::SeqLock;
pub use state::{BridgeStatus, DroneState, Header, LENS_UNKNOWN, TRY_READS, UncrashedSettings};
pub use track::{InputTrack, MAX_TRACK_ROWS, TrackError, TrackRow, row_at};

/// "UCB1" in little-endian.
pub const MAGIC: u32 = 0x3142_4355;
pub const PROTO_VERSION: u32 = 13;
/// Size of the shared region.
pub const SHM_SIZE: usize = 32 << 20;

/// Name of the shared region of the bridge loaded into the Uncrashed process `uncrashed_pid`.
pub fn shm_name(uncrashed_pid: u32) -> String {
    format!("Local\\ucb-shm-{uncrashed_pid}")
}

/// The whole shared region.
#[repr(C)]
pub struct Shared {
    pub header: Header,
    pub state: SeqLock<DroneState>,
    pub commands: CommandRing,
    /// Input sequence to replay (version 2).
    pub track: InputTrack,
    /// Official drones, written by the bridge once reflection is ready (version 4).
    pub presets: SeqLock<PresetTable>,
    /// Uncrashed's OSD, written by the bridge while flying (version 6).
    pub osd: SeqLock<OsdTable>,
    /// Uncrashed's own OSD image, shared on the GPU (version 7).
    pub osd_image: OsdImage,
    /// GTA's collision meshes in transit (version 9).
    pub meshes: MeshPool,
    /// GTA's moving bodies, rewritten every GTA frame (version 9).
    pub moves: SeqLock<MovesTable>,
}

const _: () = assert!(size_of::<Shared>() <= SHM_SIZE);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("version", &self.header.version)
            .field("status", &self.header.status())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachError {
    BadMagic,
    Version { found: u32 },
}

impl Shared {
    /// Prepares a fresh region (client side, before injection).
    ///
    /// # Safety
    /// `ptr` points to at least `SHM_SIZE` writable bytes, 8-aligned, that live
    /// until the end of the process and are initialised only once.
    pub unsafe fn init(ptr: *mut u8) -> &'static Shared {
        // SAFETY: function contract; a zeroed region is valid for every field
        // (atomics, seqlocks, empty ring), then magic and version are set.
        unsafe {
            ptr.write_bytes(0, size_of::<Shared>());
            let shared = ptr.cast::<Shared>();
            (&raw mut (*shared).header.magic).write(MAGIC);
            (&raw mut (*shared).header.version).write(PROTO_VERSION);
            &*shared
        }
    }

    /// Attaches to a region prepared by [`Shared::init`] (bridge side).
    ///
    /// # Safety
    /// `ptr` points to at least `SHM_SIZE` 8-aligned bytes, alive until the end of the
    /// process.
    pub unsafe fn attach(ptr: *const u8) -> Result<&'static Shared, AttachError> {
        // SAFETY: function contract; magic and version are at bytes 0 and 4.
        let (magic, version) = unsafe {
            (
                ptr.cast::<u32>().read_volatile(),
                ptr.add(4).cast::<u32>().read_volatile(),
            )
        };
        if magic != MAGIC {
            return Err(AttachError::BadMagic);
        }
        if version != PROTO_VERSION {
            return Err(AttachError::Version { found: version });
        }
        // SAFETY: the region was prepared by `init` (magic and version recognised).
        Ok(unsafe { &*ptr.cast::<Shared>() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region() -> Vec<u64> {
        vec![0u64; SHM_SIZE / 8]
    }

    #[test]
    fn attach_rejects_wrong_version() {
        let mut z = region();
        let p = z.as_mut_ptr().cast::<u8>();
        let shared = unsafe { Shared::init(p) };
        assert_eq!(shared.header.magic, MAGIC);
        assert!(unsafe { Shared::attach(p) }.is_ok());
        assert_eq!(
            PROTO_VERSION, 13,
            "the drone's setting up added in version 13"
        );
        unsafe { p.add(4).cast::<u32>().write(1) };
        assert_eq!(
            unsafe { Shared::attach(p) }.unwrap_err(),
            AttachError::Version { found: 1 }
        );
        unsafe { p.cast::<u32>().write(0xDEAD_BEEF) };
        assert_eq!(
            unsafe { Shared::attach(p) }.unwrap_err(),
            AttachError::BadMagic
        );
    }

    #[test]
    fn region_name() {
        assert_eq!(shm_name(4242), "Local\\ucb-shm-4242");
    }

    #[test]
    fn fresh_region_has_absent_status() {
        let mut z = region();
        let shared = unsafe { Shared::init(z.as_mut_ptr().cast()) };
        assert_eq!(shared.header.status(), BridgeStatus::Absent);
        assert!(shared.commands.pop().is_none());
        assert_eq!(shared.state.read(), DroneState::default());
    }

    /// Shared between two builds: every byte of the state is a declared field.
    #[test]
    fn drone_state_has_no_hidden_padding() {
        let s = DroneState {
            lens_k: 1.0,
            ..DroneState::default()
        };
        assert_eq!(std::mem::size_of::<DroneState>(), 152);
        assert_eq!(std::mem::offset_of!(DroneState, lens_k), 88);
        assert_eq!(s.lens_k, 1.0);
    }
}
