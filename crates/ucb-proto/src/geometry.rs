// SPDX-License-Identifier: GPL-3.0-or-later
//! GTA's collision shapes on their way to Uncrashed (phase 3): triangle meshes through a transit
//! pool, and the moves of the moving bodies through a seqlocked table. Unreal's frame and units.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering};

/// Bytes of the mesh pool.
pub const MESH_POOL_LEN: usize = 16 << 20;
/// Moving bodies per table.
pub const MAX_MOVES: usize = 512;
/// Largest mesh sent (triangles).
pub const MAX_MESH_TRIANGLES: u32 = 200_000;

/// Transit ring for mesh blobs: the client writes, the bridge copies then releases. Positions
/// are monotonic byte counters; a blob never wraps (it starts over at the beginning instead).
#[repr(C)]
pub struct MeshPool {
    /// End of what the client wrote (monotonic).
    written: AtomicU64,
    /// End of what the bridge released (monotonic).
    released: AtomicU64,
    bytes: UnsafeCell<[u8; MESH_POOL_LEN]>,
}

// SAFETY: one writer and one reader by contract; a span is read only after its writer published
// it (`written`), and rewritten only after its reader released it (`released`).
unsafe impl Sync for MeshPool {}

/// Where a blob lies in the pool: its monotonic start and its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolSpan {
    pub start: u64,
    pub len: u32,
}

impl PoolSpan {
    /// The position to release once this blob is copied.
    #[must_use]
    pub fn end(self) -> u64 {
        self.start + u64::from(self.len)
    }
}

impl MeshPool {
    /// Bytes that can be written now (before any padding).
    #[must_use]
    pub fn free(&self) -> usize {
        let used = self.written.load(Ordering::Acquire) - self.released.load(Ordering::Acquire);
        MESH_POOL_LEN - used as usize
    }

    /// End of what the bridge released.
    #[must_use]
    pub fn released(&self) -> u64 {
        self.released.load(Ordering::Acquire)
    }

    /// Copies `blob` into the pool; `None` if it does not fit until the bridge releases more.
    ///
    /// # Safety
    /// Single writer (the client).
    pub unsafe fn write(&self, blob: &[u8]) -> Option<PoolSpan> {
        let len = blob.len();
        if len == 0 || len > MESH_POOL_LEN {
            return None;
        }
        let written = self.written.load(Ordering::Relaxed);
        let at = (written % MESH_POOL_LEN as u64) as usize;
        let pad = if at + len > MESH_POOL_LEN {
            MESH_POOL_LEN - at
        } else {
            0
        };
        if pad + len > self.free() {
            return None;
        }
        let start = written + pad as u64;
        let index = (start % MESH_POOL_LEN as u64) as usize;
        // SAFETY: `index + len <= MESH_POOL_LEN`; those bytes were released by the reader.
        unsafe {
            std::ptr::copy_nonoverlapping(
                blob.as_ptr(),
                self.bytes.get().cast::<u8>().add(index),
                len,
            );
        }
        self.written.store(start + len as u64, Ordering::Release);
        Some(PoolSpan {
            start,
            len: len as u32,
        })
    }

    /// A copy of the blob at `span`; `None` if the span is not a written, unreleased one.
    ///
    /// # Safety
    /// Single reader (the bridge).
    pub unsafe fn read(&self, span: PoolSpan) -> Option<Vec<u8>> {
        let len = span.len as usize;
        let index = (span.start % MESH_POOL_LEN as u64) as usize;
        let valid = span.start >= self.released.load(Ordering::Relaxed)
            && span.end() <= self.written.load(Ordering::Acquire)
            && index + len <= MESH_POOL_LEN;
        if !valid {
            return None;
        }
        let mut out = vec![0u8; len];
        // SAFETY: within the pool, published by the writer, not released yet.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.bytes.get().cast::<u8>().add(index),
                out.as_mut_ptr(),
                len,
            );
        }
        Some(out)
    }

    /// Frees everything up to `up_to` (a blob's [`PoolSpan::end`]) for the writer.
    pub fn release(&self, up_to: u64) {
        let up_to = up_to.min(self.written.load(Ordering::Acquire));
        self.released.fetch_max(up_to, Ordering::AcqRel);
    }
}

/// A triangle mesh in Unreal's frame (cm); a triangle's solid side is that of `(c−a)×(b−a)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    pub vertices_cm: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshError {
    Short,
    TooMany,
    BadIndex,
    NotFinite,
}

impl MeshData {
    /// Vertex count, triangle count (`u32`), vertices, indices; little-endian.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(8 + 12 * (self.vertices_cm.len() + self.triangles.len()));
        b.extend_from_slice(&(self.vertices_cm.len() as u32).to_le_bytes());
        b.extend_from_slice(&(self.triangles.len() as u32).to_le_bytes());
        for v in &self.vertices_cm {
            for x in v {
                b.extend_from_slice(&x.to_le_bytes());
            }
        }
        for t in &self.triangles {
            for i in t {
                b.extend_from_slice(&i.to_le_bytes());
            }
        }
        b
    }

    pub fn decode(b: &[u8]) -> Result<MeshData, MeshError> {
        let word = |i: usize| -> Result<[u8; 4], MeshError> {
            b.get(4 * i..4 * i + 4)
                .map(|w| w.try_into().expect("4 bytes"))
                .ok_or(MeshError::Short)
        };
        let nv = u32::from_le_bytes(word(0)?) as usize;
        let nt = u32::from_le_bytes(word(1)?);
        if nt > MAX_MESH_TRIANGLES {
            return Err(MeshError::TooMany);
        }
        let nt = nt as usize;
        if b.len() != 4 * (2 + 3 * nv + 3 * nt) {
            return Err(MeshError::Short);
        }
        let mut vertices_cm = Vec::with_capacity(nv);
        for v in 0..nv {
            let mut p = [0f32; 3];
            for (k, x) in p.iter_mut().enumerate() {
                *x = f32::from_le_bytes(word(2 + 3 * v + k)?);
                if !x.is_finite() {
                    return Err(MeshError::NotFinite);
                }
            }
            vertices_cm.push(p);
        }
        let mut triangles = Vec::with_capacity(nt);
        for t in 0..nt {
            let mut tri = [0u32; 3];
            for (k, i) in tri.iter_mut().enumerate() {
                *i = u32::from_le_bytes(word(2 + 3 * nv + 3 * t + k)?);
                if *i as usize >= nv {
                    return Err(MeshError::BadIndex);
                }
            }
            triangles.push(tri);
        }
        Ok(MeshData {
            vertices_cm,
            triangles,
        })
    }
}

/// One moving body's pose for this frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyMove {
    pub body: u64,
    pub pos_cm: [f32; 3],
    pub rot_xyzw: [f32; 4],
    pub vel_cm_s: [f32; 3],
    /// Non-zero: put it there at once (it jumped), with no speed.
    pub teleport: u32,
}

/// The bodies that moved during the last second, nearest to the drone first. The client
/// increments `seq` at each write; the bridge extrapolates from when it first saw it.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MovesTable {
    pub seq: u64,
    pub count: u32,
    pub _pad: u32,
    pub moves: [BodyMove; MAX_MOVES],
}

impl Default for MovesTable {
    fn default() -> Self {
        MovesTable {
            seq: 0,
            count: 0,
            _pad: 0,
            moves: [BodyMove::default(); MAX_MOVES],
        }
    }
}

impl MovesTable {
    /// The moves written (`count` clamped to the table).
    #[must_use]
    pub fn moves(&self) -> &[BodyMove] {
        &self.moves[..(self.count as usize).min(MAX_MOVES)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> Box<MeshPool> {
        // SAFETY: all-zero is a valid empty pool (counters 0, bytes 0).
        unsafe { Box::<MeshPool>::new_zeroed().assume_init() }
    }

    fn quad() -> MeshData {
        MeshData {
            vertices_cm: vec![
                [0., 0., 0.],
                [100., 0., 0.],
                [0., 100., 0.],
                [100., 100., 0.],
            ],
            triangles: vec![[0, 1, 2], [1, 3, 2]],
        }
    }

    #[test]
    fn mesh_data_round_trip() {
        assert_eq!(MeshData::decode(&quad().encode()), Ok(quad()));
    }

    #[test]
    fn bad_meshes_rejected() {
        let b = quad().encode();
        assert_eq!(MeshData::decode(&b[..b.len() - 1]), Err(MeshError::Short));
        let bad_index = MeshData {
            vertices_cm: vec![[0.; 3]; 3],
            triangles: vec![[0, 1, 3]],
        };
        assert_eq!(
            MeshData::decode(&bad_index.encode()),
            Err(MeshError::BadIndex)
        );
        let nan = MeshData {
            vertices_cm: vec![[f32::NAN, 0., 0.], [0.; 3], [0.; 3]],
            triangles: vec![[0, 1, 2]],
        };
        assert_eq!(MeshData::decode(&nan.encode()), Err(MeshError::NotFinite));
        let mut too_many = vec![0u8; 8];
        too_many[0..4].copy_from_slice(&3u32.to_le_bytes());
        too_many[4..8].copy_from_slice(&(MAX_MESH_TRIANGLES + 1).to_le_bytes());
        assert_eq!(MeshData::decode(&too_many), Err(MeshError::TooMany));
    }

    #[test]
    fn pool_write_read_release() {
        let p = pool();
        let blobs: Vec<Vec<u8>> = (1..=3u8).map(|k| vec![k; 1000 * usize::from(k)]).collect();
        // SAFETY: this test is the single writer and reader.
        let spans: Vec<PoolSpan> = blobs
            .iter()
            .map(|b| unsafe { p.write(b) }.expect("room"))
            .collect();
        for (b, s) in blobs.iter().zip(&spans) {
            assert_eq!(unsafe { p.read(*s) }.as_ref(), Some(b));
        }
        assert_eq!(p.free(), MESH_POOL_LEN - 6000);
        p.release(spans[1].end());
        assert_eq!(p.free(), MESH_POOL_LEN - 3000);
        assert_eq!(unsafe { p.read(spans[0]) }, None, "released: gone");
    }

    #[test]
    fn pool_never_overwrites_unreleased() {
        let p = pool();
        let big = vec![7u8; MESH_POOL_LEN - 100];
        // SAFETY: single writer and reader.
        let first = unsafe { p.write(&big) }.expect("room");
        let small = vec![9u8; 200];
        assert_eq!(unsafe { p.write(&small) }, None, "would overwrite");
        p.release(first.end());
        let s = unsafe { p.write(&small) }.expect("room after release");
        assert_eq!(s.start % MESH_POOL_LEN as u64, 0, "wrapped to the start");
        assert_eq!(unsafe { p.read(s) }, Some(small));
    }

    #[test]
    fn moves_clamped_to_the_table() {
        let t = MovesTable {
            count: 9999,
            ..MovesTable::default()
        };
        assert_eq!(t.moves().len(), MAX_MOVES);
    }
}
