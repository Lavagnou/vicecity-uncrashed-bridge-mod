// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading the city's collisions from the game's memory (the `StaticBounds`
//! store, RAGE bounds), copied into our own shapes.
//!
//! Every read goes through [`Memory`]: in the game, `ReadProcessMemory` on
//! our own process, which fails cleanly if the game has freed the page in the
//! meantime (collision file unloaded). Nothing is read in place.

use glam::DVec3;

use super::addresses::{BVH_VTABLE, COMPOSITE_VTABLE, GEOMETRY_VTABLE, PRIMITIVE_VTABLES};
use crate::world::shapes::{Placement, Shape, box_from_corners};

/// Offsets in the `StaticBounds` store: the slot array.
pub const STORE_ARRAY: usize = 0x40;
/// `u32`: number of slots in the array.
pub const STORE_CAPACITY: usize = 0x4c;

/// Common header: byte, the bound type (5 geometry, 6 composite, 8 wheel…).
pub const BOUND_TYPE: usize = 0x10;
/// Common header: bounding box (absolute for the city), maximum.
pub const BOUND_MAX: usize = 0x20;
/// See [`BOUND_MAX`]: minimum.
pub const BOUND_MIN: usize = 0x30;
/// Composite: array of pointers to the child bounds.
pub const COMPOSITE_CHILDREN: usize = 0x70;
/// Composite: the children's matrices (`4 × vec4`, columns, the 4th being the
/// translation).
pub const COMPOSITE_MATRICES: usize = 0x78;
/// Composite: per child, two `u64` (16 bytes): its type flags, then its include flags (the
/// types it stops). Null: no flags.
pub const COMPOSITE_FLAGS: usize = 0x88;
/// Composite: `u16`, number of children.
pub const COMPOSITE_COUNT: usize = 0x98;
/// Include flags: the vehicle types (bits 6, 7, 8). A child whose include flags have none
/// of them does not stop a vehicle in GTA: bullets, camera, AI cover, rivers, pedestrian
/// stair ramps (re-notes § 8).
pub const VEHICLE_TYPES: u64 = 0x1c0;
/// Geometry: polygons (16 bytes each).
pub const GEOMETRY_POLYGONS: usize = 0x88;
/// Geometry: vertex quantization step (`vec3`).
pub const GEOMETRY_QUANTUM: usize = 0x90;
/// Geometry: centre of the vertices (`vec3`).
pub const GEOMETRY_CENTER: usize = 0xa0;
/// Geometry: vertices (`i16 × 3`: vertex = `i16 · step + centre`).
pub const GEOMETRY_VERTICES: usize = 0xb0;
/// Geometry: `u32`, number of vertices.
pub const GEOMETRY_VERTEX_COUNT: usize = 0xd0;
/// Geometry: `u32`, number of polygons.
pub const GEOMETRY_POLYGON_COUNT: usize = 0xd4;

/// Primitive bound type of a wheel (a disc).
const WHEEL_TYPE: u8 = 8;

const MAX_CHILDREN: usize = 256;
const MAX_ELEMENTS: usize = 2_000_000;
const MAX_RADIUS_M: f64 = 50.0;

/// Reads bytes at an address; `false` if any part is unreadable.
pub trait Memory: Send + Sync {
    fn read(&self, addr: usize, out: &mut [u8]) -> bool;
}

/// The memory of our own process, through `ReadProcessMemory`.
#[cfg(windows)]
pub struct SelfMemory;

#[cfg(windows)]
impl Memory for SelfMemory {
    fn read(&self, addr: usize, out: &mut [u8]) -> bool {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        if out.is_empty() {
            return true;
        }
        crate::perf::count_read();
        let mut got = 0usize;
        // SAFETY: `ReadProcessMemory` checks the source address and fails
        // without faulting if it is not readable; `out` is ours.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                addr as *const _,
                out.as_mut_ptr().cast(),
                out.len(),
                &mut got,
            )
        };
        ok != 0 && got == out.len()
    }
}

/// Actual addresses of the vtables (loaded image).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vtables {
    pub composite: usize,
    pub geometry: usize,
    pub bvh: usize,
    pub primitives: [usize; 8],
}

impl Vtables {
    /// Those of the loaded image.
    #[must_use]
    pub fn of(image: &crate::image::TitleImage) -> Vtables {
        Vtables {
            composite: image.va(COMPOSITE_VTABLE),
            geometry: image.va(GEOMETRY_VTABLE),
            bvh: image.va(BVH_VTABLE),
            primitives: PRIMITIVE_VTABLES.map(|v| image.va(v)),
        }
    }
}

/// A loaded slot of the store: its composite and its (absolute) box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub index: u32,
    pub composite: usize,
    pub min: DVec3,
    pub max: DVec3,
}

/// The shapes of one child of a composite, in absolute coordinates, and
/// their bounding box.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Index of the child in its composite.
    pub child: u16,
    pub shapes: Vec<Shape>,
    pub min: DVec3,
    pub max: DVec3,
}

/// Why a composite could not be copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundError {
    Unreadable,
    BadVtable,
    BadCounts,
}

/// The store slots whose pointer is readable and carries the composite
/// vtable.
#[must_use]
pub fn loaded_slots(mem: &dyn Memory, store: usize, vtables: &Vtables) -> Vec<Slot> {
    let (Some(array), Some(capacity)) = (
        read_u64(mem, store + STORE_ARRAY),
        read_u32(mem, store + STORE_CAPACITY),
    ) else {
        return Vec::new();
    };
    let capacity = capacity.min(1_000_000) as usize;
    let Some(raw) = read_vec(mem, array as usize, capacity * 8) else {
        return Vec::new();
    };
    raw.as_chunks::<8>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(index, b)| {
            let composite = u64::from_le_bytes(*b) as usize;
            if composite < 0x10000 || read_u64(mem, composite)? as usize != vtables.composite {
                return None;
            }
            let (max, min) = (
                read_vec3(mem, composite + BOUND_MAX)?,
                read_vec3(mem, composite + BOUND_MIN)?,
            );
            Some(Slot {
                index: index as u32,
                composite,
                min,
                max,
            })
        })
        .collect()
}

/// Per child of a composite, does it stop a vehicle? `None` (all of them) if the composite
/// has no flags or they cannot be read.
fn solid_children(mem: &dyn Memory, composite: usize, count: usize) -> Option<Vec<bool>> {
    let flags = read_u64(mem, composite + COMPOSITE_FLAGS)? as usize;
    if flags == 0 {
        return None;
    }
    let table = read_vec(mem, flags, count * 16)?;
    Some(
        table
            .as_chunks::<16>()
            .0
            .iter()
            .map(|e| {
                let include = u64::from_le_bytes(e[8..].try_into().expect("8 bytes"));
                include & VEHICLE_TYPES != 0
            })
            .collect(),
    )
}

/// The shapes of a composite, one [`Piece`] per child that yields any (and stops a vehicle),
/// in absolute coordinates.
pub fn read_composite(
    mem: &dyn Memory,
    composite: usize,
    vtables: &Vtables,
) -> Result<Vec<Piece>, BoundError> {
    let vtable = read_u64(mem, composite).ok_or(BoundError::Unreadable)?;
    if vtable as usize != vtables.composite {
        return Err(BoundError::BadVtable);
    }
    let count = read_u16(mem, composite + COMPOSITE_COUNT).ok_or(BoundError::Unreadable)? as usize;
    if count > MAX_CHILDREN {
        return Err(BoundError::BadCounts);
    }
    let children =
        read_u64(mem, composite + COMPOSITE_CHILDREN).ok_or(BoundError::Unreadable)? as usize;
    let matrices =
        read_u64(mem, composite + COMPOSITE_MATRICES).ok_or(BoundError::Unreadable)? as usize;
    let pointers = read_vec(mem, children, count * 8).ok_or(BoundError::Unreadable)?;
    let solid = solid_children(mem, composite, count);
    let mut pieces = Vec::new();
    for (k, b) in pointers.as_chunks::<8>().0.iter().enumerate() {
        let child = u64::from_le_bytes(*b) as usize;
        if child == 0 || solid.as_ref().is_some_and(|s| !s[k]) {
            continue;
        }
        let matrix = if matrices == 0 {
            Placement::IDENTITY
        } else {
            read_matrix(mem, matrices + k * 0x40).ok_or(BoundError::Unreadable)?
        };
        let shapes = read_leaf(mem, child, vtables, &matrix)?;
        let Some((min, max)) = shapes
            .iter()
            .map(Shape::aabb)
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
        else {
            continue;
        };
        pieces.push(Piece {
            // `k < MAX_CHILDREN`
            child: k as u16,
            shapes,
            min,
            max,
        });
    }
    Ok(pieces)
}

/// All the shapes of a game bound (one-level composite, geometry, BVH or
/// primitive), placed by `at` (local frame → world).
pub fn read_bound_shapes(
    mem: &dyn Memory,
    bound: usize,
    vtables: &Vtables,
    at: &Placement,
) -> Result<Vec<Shape>, BoundError> {
    let vtable = read_u64(mem, bound).ok_or(BoundError::Unreadable)? as usize;
    if vtable != vtables.composite {
        return read_leaf(mem, bound, vtables, at);
    }
    let count = read_u16(mem, bound + COMPOSITE_COUNT).ok_or(BoundError::Unreadable)? as usize;
    if count > MAX_CHILDREN {
        return Err(BoundError::BadCounts);
    }
    let children =
        read_u64(mem, bound + COMPOSITE_CHILDREN).ok_or(BoundError::Unreadable)? as usize;
    let matrices =
        read_u64(mem, bound + COMPOSITE_MATRICES).ok_or(BoundError::Unreadable)? as usize;
    let pointers = read_vec(mem, children, count * 8).ok_or(BoundError::Unreadable)?;
    let solid = solid_children(mem, bound, count);
    let mut shapes = Vec::new();
    for (k, b) in pointers.as_chunks::<8>().0.iter().enumerate() {
        let child = u64::from_le_bytes(*b) as usize;
        if child == 0 || solid.as_ref().is_some_and(|s| !s[k]) {
            continue;
        }
        let local = if matrices == 0 {
            Placement::IDENTITY
        } else {
            read_matrix(mem, matrices + k * 0x40).ok_or(BoundError::Unreadable)?
        };
        shapes.extend(read_leaf(mem, child, vtables, &local.then(at))?);
    }
    Ok(shapes)
}

/// Minimum half size of a primitive read from its box (a flat plank keeps
/// some thickness).
const MIN_HALF_M: f64 = 0.005;

/// A bound that is not a composite: mesh (geometry, BVH) or primitive (see
/// [`primitive_shape`]); an unknown bound yields nothing.
fn read_leaf(
    mem: &dyn Memory,
    bound: usize,
    vtables: &Vtables,
    at: &Placement,
) -> Result<Vec<Shape>, BoundError> {
    let vtable = read_u64(mem, bound).ok_or(BoundError::Unreadable)? as usize;
    if vtable == vtables.geometry || vtable == vtables.bvh {
        return read_geometry(mem, bound, at);
    }
    if !vtables.primitives.contains(&vtable) {
        return Ok(Vec::new());
    }
    let kind = read_u8(mem, bound + BOUND_TYPE).ok_or(BoundError::Unreadable)?;
    let (max, min) = (
        read_vec3(mem, bound + BOUND_MAX).ok_or(BoundError::Unreadable)?,
        read_vec3(mem, bound + BOUND_MIN).ok_or(BoundError::Unreadable)?,
    );
    // a single aberrant primitive is skipped, the rest of the composite is kept
    Ok(primitive_shape(kind, min, max)
        .and_then(|local| local.placed(at))
        .into_iter()
        .collect())
}

/// The shape of a primitive bound of type `kind` from its local bounding box
/// (`min`, `max`), in its local frame (before placement); `None` if the box is
/// aberrant (not finite, inverted, or too large).
///
/// A wheel (type 8, a disc) becomes a cylinder along the axis of the shortest
/// extent, through the centre of the box, as long as that extent, its radius
/// the mean of the two other half extents. The other kinds are not identified
/// yet (their shapes are to be read from their own fields later): they keep
/// their bounding box.
fn primitive_shape(kind: u8, min: DVec3, max: DVec3) -> Option<Shape> {
    if !(max.is_finite() && min.is_finite())
        || (max - min).max_element() > 2.0 * MAX_RADIUS_M
        || max.cmplt(min).any()
    {
        return None;
    }
    let center = (max + min) * 0.5;
    let half = (max - min) * 0.5;
    if kind == WHEEL_TYPE {
        let axis = if half.x <= half.y && half.x <= half.z {
            0
        } else if half.y <= half.z {
            1
        } else {
            2
        };
        let along = [DVec3::X, DVec3::Y, DVec3::Z][axis] * half[axis].max(MIN_HALF_M);
        let radius = (half.element_sum() - half[axis]) * 0.5;
        return Some(Shape::Cylinder {
            a: center - along,
            b: center + along,
            radius: radius.max(MIN_HALF_M),
        });
    }
    Some(Shape::Box {
        center,
        axes: [DVec3::X, DVec3::Y, DVec3::Z],
        half: half.max(DVec3::splat(MIN_HALF_M)),
    })
}

/// Frame of a child: three columns and a translation (`4 × vec4`).
fn read_matrix(mem: &dyn Memory, at: usize) -> Option<Placement> {
    let m = Placement {
        cols: [
            read_vec3(mem, at)?,
            read_vec3(mem, at + 0x10)?,
            read_vec3(mem, at + 0x20)?,
        ],
        origin: read_vec3(mem, at + 0x30)?,
    };
    m.is_finite().then_some(m)
}

fn read_geometry(
    mem: &dyn Memory,
    geometry: usize,
    matrix: &Placement,
) -> Result<Vec<Shape>, BoundError> {
    let mut head = [0u8; 0xd8];
    if !mem.read(geometry, &mut head) {
        return Err(BoundError::Unreadable);
    }
    let u64_at =
        |o: usize| u64::from_le_bytes(head[o..o + 8].try_into().unwrap_or_default()) as usize;
    let u32_at =
        |o: usize| u32::from_le_bytes(head[o..o + 4].try_into().unwrap_or_default()) as usize;
    let vec3_at = |o: usize| vec3_from(&head[o..o + 12]);
    let (nvert, npoly) = (
        u32_at(GEOMETRY_VERTEX_COUNT),
        u32_at(GEOMETRY_POLYGON_COUNT),
    );
    if nvert > MAX_ELEMENTS || npoly > MAX_ELEMENTS {
        return Err(BoundError::BadCounts);
    }
    let (quantum, center) = (vec3_at(GEOMETRY_QUANTUM), vec3_at(GEOMETRY_CENTER));
    if !(quantum.is_finite() && center.is_finite()) {
        return Err(BoundError::BadCounts);
    }
    let raw_vertices =
        read_vec(mem, u64_at(GEOMETRY_VERTICES), nvert * 6).ok_or(BoundError::Unreadable)?;
    let polygons =
        read_vec(mem, u64_at(GEOMETRY_POLYGONS), npoly * 16).ok_or(BoundError::Unreadable)?;
    let vertices: Vec<DVec3> = raw_vertices
        .as_chunks::<6>()
        .0
        .iter()
        .map(|v| {
            let q = |i: usize| f64::from(i16::from_le_bytes([v[2 * i], v[2 * i + 1]]));
            matrix.apply(DVec3::new(q(0), q(1), q(2)) * quantum + center)
        })
        .collect();
    Ok(polygons
        .as_chunks::<16>()
        .0
        .iter()
        .filter_map(|p| polygon(p, &vertices))
        .collect())
}

/// A 16-byte polygon, or `None` if it is out of bounds or degenerate.
fn polygon(p: &[u8], vertices: &[DVec3]) -> Option<Shape> {
    let index = |o: usize| {
        vertices
            .get(u16::from_le_bytes([p[o], p[o + 1]]) as usize)
            .copied()
    };
    let radius = || {
        let r = f64::from(f32::from_le_bytes([p[4], p[5], p[6], p[7]]));
        (r.is_finite() && r > 0.0 && r <= MAX_RADIUS_M).then_some(r)
    };
    let shape = match p[3] {
        0 => {
            let (a, b, c) = (index(4)?, index(6)?, index(8)?);
            if (b - a).cross(c - a).length_squared() < 1e-12 {
                return None;
            }
            Shape::Triangle([a, b, c])
        }
        1 => Shape::Sphere {
            center: index(0)?,
            radius: radius()?,
        },
        2 => Shape::Capsule {
            a: index(0)?,
            b: index(8)?,
            radius: radius()?,
        },
        3 => box_from_corners([index(4)?, index(6)?, index(8)?, index(10)?])?,
        4 => {
            let (a, b) = (index(0)?, index(8)?);
            if (b - a).length_squared() < 1e-12 {
                return None;
            }
            Shape::Cylinder {
                a,
                b,
                radius: radius()?,
            }
        }
        _ => return None,
    };
    let (lo, hi) = shape.aabb();
    (lo.is_finite() && hi.is_finite()).then_some(shape)
}

fn read_vec(mem: &dyn Memory, addr: usize, len: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; len];
    (len == 0 || (addr != 0 && mem.read(addr, &mut out))).then_some(out)
}

fn read_u64(mem: &dyn Memory, addr: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    mem.read(addr, &mut b).then(|| u64::from_le_bytes(b))
}

fn read_u32(mem: &dyn Memory, addr: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    mem.read(addr, &mut b).then(|| u32::from_le_bytes(b))
}

fn read_u16(mem: &dyn Memory, addr: usize) -> Option<u16> {
    let mut b = [0u8; 2];
    mem.read(addr, &mut b).then(|| u16::from_le_bytes(b))
}

fn read_u8(mem: &dyn Memory, addr: usize) -> Option<u8> {
    let mut b = [0u8; 1];
    mem.read(addr, &mut b).then_some(b[0])
}

fn vec3_from(b: &[u8]) -> DVec3 {
    let f = |i: usize| {
        f64::from(f32::from_le_bytes([
            b[4 * i],
            b[4 * i + 1],
            b[4 * i + 2],
            b[4 * i + 3],
        ]))
    };
    DVec3::new(f(0), f(1), f(2))
}

fn read_vec3(mem: &dyn Memory, addr: usize) -> Option<DVec3> {
    let mut b = [0u8; 12];
    mem.read(addr, &mut b).then(|| vec3_from(&b))
}

/// A fake game memory for tests (here and in other modules' tests).
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::BTreeMap;

    use super::*;

    /// A memory made of blocks; a read must fit within one block.
    #[derive(Default)]
    pub(crate) struct FakeMemory {
        pub(crate) blocks: BTreeMap<usize, Vec<u8>>,
    }

    impl FakeMemory {
        pub(crate) fn put(&mut self, addr: usize, bytes: Vec<u8>) {
            self.blocks.insert(addr, bytes);
        }
        pub(crate) fn block(&mut self, addr: usize, len: usize) -> &mut Vec<u8> {
            self.blocks.entry(addr).or_insert_with(|| vec![0; len])
        }
        pub(crate) fn set(&mut self, addr: usize, at: usize, bytes: &[u8]) {
            let b = self.blocks.get_mut(&addr).expect("block");
            b[at..at + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl Memory for FakeMemory {
        fn read(&self, addr: usize, out: &mut [u8]) -> bool {
            let Some((&base, b)) = self.blocks.range(..=addr).next_back() else {
                return false;
            };
            let off = addr - base;
            if off + out.len() > b.len() {
                return false;
            }
            out.copy_from_slice(&b[off..off + out.len()]);
            true
        }
    }

    pub(crate) const VT: Vtables = Vtables {
        composite: 0x7000_0000,
        geometry: 0x7000_1000,
        bvh: 0x7000_2000,
        primitives: [
            0x7000_3000,
            0x7000_3100,
            0x7000_3200,
            0x7000_3300,
            0x7000_3400,
            0x7000_3500,
            0x7000_3600,
            0x7000_3700,
        ],
    };
    pub(crate) const COMPOSITE: usize = 0x1000_0000;
    pub(crate) const CHILDREN: usize = 0x1001_0000;
    pub(crate) const MATRICES: usize = 0x1002_0000;
    pub(crate) const GEOMETRY: usize = 0x1003_0000;
    pub(crate) const VERTICES: usize = 0x1004_0000;
    pub(crate) const POLYGONS: usize = 0x1005_0000;
    pub(crate) const QUANTUM: f32 = 0.001;
    pub(crate) const CENTER: [f32; 3] = [-2365.0, -5527.0, 1.8];

    pub(crate) fn vec3(v: [f32; 3]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// Vertices in metres around the centre.
    pub(crate) fn local_vertices() -> Vec<[f64; 3]> {
        let (c, h) = ([5.0, 5.0, 1.0], [1.0, 0.5, 0.25]);
        let corner = |s: [f64; 3]| [c[0] + s[0] * h[0], c[1] + s[1] * h[1], c[2] + s[2] * h[2]];
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 2.0],
            corner([1.0, 1.0, 1.0]),
            corner([1.0, -1.0, -1.0]),
            corner([-1.0, 1.0, -1.0]),
            corner([-1.0, -1.0, 1.0]),
        ]
    }

    pub(crate) fn triangle(a: u16, b: u16, c: u16) -> [u8; 16] {
        let mut p = [0u8; 16];
        p[3] = 0;
        p[4..6].copy_from_slice(&a.to_le_bytes());
        p[6..8].copy_from_slice(&b.to_le_bytes());
        p[8..10].copy_from_slice(&c.to_le_bytes());
        p
    }

    pub(crate) fn capsule(kind: u8, a: u16, radius: f32, b: u16) -> [u8; 16] {
        let mut p = [0u8; 16];
        p[0..2].copy_from_slice(&a.to_le_bytes());
        p[3] = kind;
        p[4..8].copy_from_slice(&radius.to_le_bytes());
        p[8..10].copy_from_slice(&b.to_le_bytes());
        p
    }

    pub(crate) fn boxed(c: [u16; 4]) -> [u8; 16] {
        let mut p = [0u8; 16];
        p[3] = 3;
        for (i, v) in c.iter().enumerate() {
            p[4 + 2 * i..6 + 2 * i].copy_from_slice(&v.to_le_bytes());
        }
        p
    }

    /// A composite with one geometry child, these polygons, the given
    /// translation.
    pub(crate) fn world(polygons: &[[u8; 16]], translation: [f32; 3]) -> FakeMemory {
        let mut m = FakeMemory::default();
        let c = m.block(COMPOSITE, 0x100);
        c[0..8].copy_from_slice(&(VT.composite as u64).to_le_bytes());
        c[0x10] = 6;
        m.set(
            COMPOSITE,
            COMPOSITE_CHILDREN,
            &(CHILDREN as u64).to_le_bytes(),
        );
        m.set(
            COMPOSITE,
            COMPOSITE_MATRICES,
            &(MATRICES as u64).to_le_bytes(),
        );
        m.set(COMPOSITE, COMPOSITE_COUNT, &1u16.to_le_bytes());
        m.put(CHILDREN, (GEOMETRY as u64).to_le_bytes().to_vec());
        let mut mat = Vec::new();
        for col in [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            translation,
        ] {
            mat.extend(vec3(col));
            mat.extend(0f32.to_le_bytes());
        }
        m.put(MATRICES, mat);
        let verts = local_vertices();
        m.block(GEOMETRY, 0x150);
        m.set(GEOMETRY, 0, &(VT.geometry as u64).to_le_bytes());
        m.set(GEOMETRY, 0x10, &[5]);
        m.set(
            GEOMETRY,
            GEOMETRY_POLYGONS,
            &(POLYGONS as u64).to_le_bytes(),
        );
        m.set(GEOMETRY, GEOMETRY_QUANTUM, &vec3([QUANTUM; 3]));
        m.set(GEOMETRY, GEOMETRY_CENTER, &vec3(CENTER));
        m.set(
            GEOMETRY,
            GEOMETRY_VERTICES,
            &(VERTICES as u64).to_le_bytes(),
        );
        m.set(
            GEOMETRY,
            GEOMETRY_VERTEX_COUNT,
            &(verts.len() as u32).to_le_bytes(),
        );
        m.set(
            GEOMETRY,
            GEOMETRY_POLYGON_COUNT,
            &(polygons.len() as u32).to_le_bytes(),
        );
        let quantized: Vec<u8> = verts
            .iter()
            .flat_map(|v| {
                v.iter()
                    .flat_map(|x| ((x / f64::from(QUANTUM)).round() as i16).to_le_bytes())
            })
            .collect();
        m.put(VERTICES, quantized);
        m.put(POLYGONS, polygons.concat());
        m
    }

    /// A store whose array holds these slots; returns its address.
    pub(crate) fn add_store(m: &mut FakeMemory, slots: &[u64]) -> usize {
        let (store, array) = (0x3000_0000, 0x3001_0000);
        let mut s = vec![0u8; 0x60];
        s[STORE_ARRAY..STORE_ARRAY + 8].copy_from_slice(&(array as u64).to_le_bytes());
        s[STORE_CAPACITY..STORE_CAPACITY + 4].copy_from_slice(&(slots.len() as u32).to_le_bytes());
        m.put(store, s);
        m.put(array, slots.iter().flat_map(|v| v.to_le_bytes()).collect());
        store
    }

    pub(crate) fn absolute(i: usize) -> DVec3 {
        let v = local_vertices()[i];
        DVec3::new(
            f64::from(CENTER[0]) + v[0],
            f64::from(CENTER[1]) + v[1],
            f64::from(CENTER[2]) + v[2],
        )
    }

    pub(crate) fn standard() -> Vec<[u8; 16]> {
        vec![
            triangle(0, 1, 2),
            boxed([4, 5, 6, 7]),
            capsule(2, 0, 0.05, 3),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    const PRIMITIVE: usize = 0x1006_0000;

    fn close(a: DVec3, b: DVec3) -> bool {
        (a - b).length() < 1e-3
    }

    /// A composite whose only child is a primitive of type `kind` with this
    /// local box, under the identity.
    fn primitive_world(kind: u8, min: [f32; 3], max: [f32; 3]) -> FakeMemory {
        let mut m = world(&[], [0.0; 3]);
        m.put(CHILDREN, (PRIMITIVE as u64).to_le_bytes().to_vec());
        // the vtables of types 8 and 1, in the order of `PRIMITIVE_VTABLES`
        let vtable = if kind == WHEEL_TYPE {
            VT.primitives[4]
        } else {
            VT.primitives[1]
        };
        m.block(PRIMITIVE, 0x70);
        m.set(PRIMITIVE, 0, &(vtable as u64).to_le_bytes());
        m.set(PRIMITIVE, BOUND_TYPE, &[kind]);
        m.set(PRIMITIVE, BOUND_MAX, &vec3(max));
        m.set(PRIMITIVE, BOUND_MIN, &vec3(min));
        m
    }

    #[test]
    fn reads_a_composite() {
        let pieces = read_composite(&world(&standard(), [0.0; 3]), COMPOSITE, &VT).unwrap();
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].child, 0);
        let shapes = &pieces[0].shapes;
        assert_eq!(shapes.len(), 3);
        assert!(shapes.iter().any(|s| matches!(s, Shape::Triangle([a, b, c])
            if close(*a, absolute(0)) && close(*b, absolute(1)) && close(*c, absolute(2)))));
        let box_center = (absolute(4) + absolute(5) + absolute(6) + absolute(7)) / 4.0;
        assert!(
            shapes
                .iter()
                .any(|s| matches!(s, Shape::Box { center, .. } if close(*center, box_center)))
        );
        assert!(
            shapes
                .iter()
                .any(|s| matches!(s, Shape::Capsule { a, b, radius }
            if close(*a, absolute(0)) && close(*b, absolute(3)) && (*radius - 0.05).abs() < 1e-6))
        );
        // the piece's box is that of its shapes
        let (min, max) = shapes
            .iter()
            .map(Shape::aabb)
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
            .unwrap();
        assert_eq!((pieces[0].min, pieces[0].max), (min, max));
        assert!(close(min, absolute(0) - DVec3::splat(0.05)));
    }

    #[test]
    fn child_matrix_applies() {
        let pieces = read_composite(
            &world(&[triangle(0, 1, 2)], [1.0, 2.0, 3.0]),
            COMPOSITE,
            &VT,
        )
        .unwrap();
        let Shape::Triangle([a, ..]) = pieces[0].shapes[0] else {
            panic!()
        };
        assert!((a - (absolute(0) + DVec3::new(1.0, 2.0, 3.0))).length() < 1e-3);
    }

    #[test]
    fn vanished_bound_is_an_error() {
        let mut m = world(&standard(), [0.0; 3]);
        m.blocks.remove(&POLYGONS);
        assert_eq!(
            read_composite(&m, COMPOSITE, &VT).unwrap_err(),
            BoundError::Unreadable
        );
        let m = world(&standard(), [0.0; 3]);
        let other = Vtables {
            composite: 0x6000_0000,
            ..VT
        };
        assert_eq!(
            read_composite(&m, COMPOSITE, &other).unwrap_err(),
            BoundError::BadVtable
        );
        assert_eq!(
            read_composite(&m, 0x5000_0000, &VT).unwrap_err(),
            BoundError::Unreadable
        );
        let mut m = world(&standard(), [0.0; 3]);
        m.set(GEOMETRY, GEOMETRY_POLYGON_COUNT, &u32::MAX.to_le_bytes());
        assert_eq!(
            read_composite(&m, COMPOSITE, &VT).unwrap_err(),
            BoundError::BadCounts
        );
    }

    #[test]
    fn degenerate_polygons_are_skipped() {
        let polygons = vec![
            triangle(0, 0, 1),
            capsule(2, 0, 0.0, 3),
            capsule(2, 0, f32::NAN, 3),
            triangle(0, 1, 99),
            capsule(4, 0, 0.1, 200),
            {
                let mut p = triangle(0, 1, 2);
                p[3] = 9;
                p
            },
            triangle(0, 1, 2),
            capsule(1, 3, 0.3, 0),
        ];
        let pieces = read_composite(&world(&polygons, [0.0; 3]), COMPOSITE, &VT).unwrap();
        let shapes = &pieces[0].shapes;
        assert_eq!(shapes.len(), 2, "{shapes:?}");
        assert!(
            shapes
                .iter()
                .any(|s| matches!(s, Shape::Sphere { radius, .. } if (*radius - 0.3).abs() < 1e-6))
        );
    }

    /// An object composite: a BVH mesh (like a car body) and a primitive (its
    /// local box), placed by their matrix then by the object's frame.
    #[test]
    fn bvh_and_simple_children_are_placed() {
        let mut m = world(&[triangle(0, 1, 2)], [0.0; 3]);
        m.set(GEOMETRY, 0, &(VT.bvh as u64).to_le_bytes());
        m.set(COMPOSITE, COMPOSITE_COUNT, &2u16.to_le_bytes());
        m.put(
            CHILDREN,
            [GEOMETRY as u64, PRIMITIVE as u64]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        );
        let mut mat = Vec::new();
        for translation in [[0.0f32; 3], [0.0, 0.0, 3.0]] {
            for col in [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                translation,
            ] {
                mat.extend(vec3(col));
                mat.extend(0f32.to_le_bytes());
            }
        }
        m.put(MATRICES, mat);
        m.block(PRIMITIVE, 0x70);
        m.set(PRIMITIVE, 0, &(VT.primitives[3] as u64).to_le_bytes());
        m.set(PRIMITIVE, BOUND_MAX, &vec3([1.0, 0.5, 0.25]));
        m.set(PRIMITIVE, BOUND_MIN, &vec3([-1.0, -0.5, -0.25]));
        let at = Placement {
            origin: DVec3::new(100.0, 0.0, 0.0),
            ..Placement::IDENTITY
        };
        let shapes = read_bound_shapes(&m, COMPOSITE, &VT, &at).unwrap();
        assert_eq!(shapes.len(), 2, "{shapes:?}");
        assert!(
            shapes.iter().any(
                |s| matches!(s, Shape::Triangle([a, ..]) if close(*a, absolute(0) + at.origin))
            )
        );
        assert!(shapes.iter().any(|s| matches!(s, Shape::Box { center, half, .. }
            if close(*center, DVec3::new(100.0, 0.0, 3.0)) && close(*half, DVec3::new(1.0, 0.5, 0.25)))));
        // one piece per child, the box child placed by its own matrix
        let pieces = read_composite(&m, COMPOSITE, &VT).unwrap();
        assert_eq!(pieces.iter().map(|p| p.child).collect::<Vec<_>>(), [0, 1]);
        assert!(close(pieces[1].min, DVec3::new(-1.0, -0.5, 2.75)));
        assert!(close(pieces[1].max, DVec3::new(1.0, 0.5, 3.25)));
        // an unknown bound is not read
        m.set(PRIMITIVE, 0, &0x7100_0000u64.to_le_bytes());
        assert_eq!(read_bound_shapes(&m, COMPOSITE, &VT, &at).unwrap().len(), 1);
        // an aberrant primitive (inverted box) is skipped, the rest of the
        // composite (a city slot) is kept
        m.set(PRIMITIVE, 0, &(VT.primitives[3] as u64).to_le_bytes());
        m.set(PRIMITIVE, BOUND_MAX, &vec3([-1.0, -0.5, -0.25]));
        m.set(PRIMITIVE, BOUND_MIN, &vec3([1.0, 0.5, 0.25]));
        assert_eq!(read_bound_shapes(&m, COMPOSITE, &VT, &at).unwrap().len(), 1);
        assert_eq!(read_composite(&m, COMPOSITE, &VT).unwrap().len(), 1);
    }

    /// A composite with a mesh child (0) and a box child (1), both at the origin, and this
    /// table of (type, include) flags per child.
    fn flagged(flags: &[(u64, u64)]) -> FakeMemory {
        const FLAGS: usize = 0x1007_0000;
        let mut m = world(&[triangle(0, 1, 2)], [0.0; 3]);
        m.set(COMPOSITE, COMPOSITE_COUNT, &2u16.to_le_bytes());
        m.put(
            CHILDREN,
            [GEOMETRY as u64, PRIMITIVE as u64]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        );
        let mut mat = Vec::new();
        for _ in 0..2 {
            for col in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0; 3]] {
                mat.extend(vec3(col));
                mat.extend(0f32.to_le_bytes());
            }
        }
        m.put(MATRICES, mat);
        m.block(PRIMITIVE, 0x70);
        m.set(PRIMITIVE, 0, &(VT.primitives[3] as u64).to_le_bytes());
        m.set(PRIMITIVE, BOUND_MAX, &vec3([1.0, 0.5, 0.25]));
        m.set(PRIMITIVE, BOUND_MIN, &vec3([-1.0, -0.5, -0.25]));
        m.set(COMPOSITE, COMPOSITE_FLAGS, &(FLAGS as u64).to_le_bytes());
        m.put(
            FLAGS,
            flags
                .iter()
                .flat_map(|(t, i)| t.to_le_bytes().into_iter().chain(i.to_le_bytes()))
                .collect(),
        );
        m
    }

    /// The probe's invisible floor (re-notes § 8, collision flags): GTA's bullet-only and cover meshes over a
    /// whole block. Only what stops a vehicle is read; values seen in game.
    #[test]
    fn only_what_stops_a_vehicle_is_read() {
        let at = Placement::IDENTITY;
        let children = |m: &FakeMemory| {
            read_composite(m, COMPOSITE, &VT)
                .unwrap()
                .iter()
                .map(|p| p.child)
                .collect::<Vec<_>>()
        };
        // map: mover mesh kept, bullet-only box dropped
        let m = flagged(&[(0x3c, 0x20_07d3_3e40), (0x2, 0x71_0000)]);
        assert_eq!(children(&m), [0]);
        assert_eq!(read_bound_shapes(&m, COMPOSITE, &VT, &at).unwrap().len(), 1);
        // AI cover shell dropped, a pedestrian (stops everything) kept
        let m = flagged(&[(0x10, 0x80_0000), (0x200, u64::MAX)]);
        assert_eq!(children(&m), [1]);
        // a car's whole-body box with no flags at all dropped, its vehicle mesh kept
        let m = flagged(&[(0x1000_0000_0080, 0x1_0020_03f3_3e40), (0, 0)]);
        assert_eq!(children(&m), [0]);
        // river surface, stair ramp for pedestrians
        let m = flagged(&[(0x800_0000, 0x3e0_0000), (0x4000_0000, 0x3e0_0a00)]);
        assert!(children(&m).is_empty());
    }

    #[test]
    fn wheel_primitive_is_a_cylinder() {
        let m = primitive_world(8, [-0.3, -0.1, -0.3], [0.3, 0.1, 0.3]);
        let pieces = read_composite(&m, COMPOSITE, &VT).unwrap();
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].shapes.len(), 1);
        let Shape::Cylinder { a, b, radius } = pieces[0].shapes[0] else {
            panic!("{:?}", pieces[0].shapes)
        };
        assert!(close(a, DVec3::new(0.0, -0.1, 0.0)), "{a}");
        assert!(close(b, DVec3::new(0.0, 0.1, 0.0)), "{b}");
        assert!((radius - 0.3).abs() < 1e-6, "{radius}");
    }

    #[test]
    fn other_primitives_keep_their_box() {
        let m = primitive_world(1, [-0.3, -0.1, -0.2], [0.3, 0.1, 0.4]);
        let pieces = read_composite(&m, COMPOSITE, &VT).unwrap();
        assert_eq!(pieces.len(), 1);
        let Shape::Box { center, axes, half } = pieces[0].shapes[0] else {
            panic!("{:?}", pieces[0].shapes)
        };
        assert!(close(center, DVec3::new(0.0, 0.0, 0.1)));
        assert_eq!(axes, [DVec3::X, DVec3::Y, DVec3::Z]);
        assert!(close(half, DVec3::new(0.3, 0.1, 0.3)));
    }

    #[test]
    fn store_lists_loaded_slots() {
        let mut m = world(&standard(), [0.0; 3]);
        m.set(COMPOSITE, BOUND_MAX, &vec3([1.0, 2.0, 3.0]));
        m.set(COMPOSITE, BOUND_MIN, &vec3([-1.0, -2.0, -3.0]));
        let second = 0x2000_0000;
        let mut c = vec![0u8; 0x100];
        c[0..8].copy_from_slice(&(VT.composite as u64).to_le_bytes());
        m.put(second, c);
        let foreign = 0x2100_0000;
        m.put(foreign, 0x1234_5678u64.to_le_bytes().repeat(4));
        let slots: Vec<u64> = vec![
            0,
            COMPOSITE as u64,
            0x1234,
            foreign as u64,
            second as u64,
            0xffff_ffff_ffff_0000,
        ];
        let store = add_store(&mut m, &slots);
        let found = loaded_slots(&m, store, &VT);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].index, found[0].composite), (1, COMPOSITE));
        assert_eq!(found[0].max, DVec3::new(1.0, 2.0, 3.0));
        assert_eq!(found[0].min, DVec3::new(-1.0, -2.0, -3.0));
        assert_eq!((found[1].index, found[1].composite), (4, second));
        // unreadable store: nothing
        assert!(loaded_slots(&m, 0x4000_0000, &VT).is_empty());
    }
}
