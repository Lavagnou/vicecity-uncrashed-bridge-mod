// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's physics level: every loaded solid object (vehicles, props,
//! trees, peds, interior rooms), each with its bound and its world frame.
//!
//! Path: the global [`LEVEL_HOLDER`] points to the physics manager, whose
//! first field is the level (vtable [`LEVEL_VTABLE`]); the level holds at
//! [`LEVEL_ARRAY`] an array of 16-byte entries, the first field of entry `i`
//! being the pointer to the instance of index `i`. Every read goes through
//! [`Memory`]: an instance freed between two reads is ignored.
//!
//! [`LEVEL_HOLDER`]: super::addresses::LEVEL_HOLDER
//! [`LEVEL_VTABLE`]: super::addresses::LEVEL_VTABLE

use glam::DVec3;

use super::bounds::Memory;
use crate::world::shapes::Placement;

/// Level: the array of entries.
pub const LEVEL_ARRAY: usize = 0x28;
/// Size of an entry (instance pointer, then flags).
pub const ENTRY_SIZE: usize = 0x10;
/// Most entries read (12,000 seen).
pub const MAX_ENTRIES: usize = 16_384;
/// Instance: the archetype (its bound at [`ARCHETYPE_BOUND`]).
pub const INSTANCE_ARCHETYPE: usize = 0x08;
/// Instance: `u16`, its index in the level.
pub const INSTANCE_INDEX: usize = 0x10;
/// Instance: the owning entity (the ped, for the ped's own instances).
pub const INSTANCE_OWNER: usize = 0x48;
/// Instance: world frame, rows right, forward, up, position (`4 × vec4`);
/// the 32 m cell as two `i16` at `+0x3c` of the frame.
pub const INSTANCE_MATRIX: usize = 0x50;
/// Archetype: the bound.
pub const ARCHETYPE_BOUND: usize = 0x20;
/// Bound: `f32`, radius of the bounding sphere.
pub const BOUND_RADIUS: usize = 0x14;

/// An instance of the level, at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub address: usize,
    /// Its index in the level (changes when an instance is freed then
    /// reused).
    pub index: usize,
    pub bound: usize,
    /// Local frame → world (absolute).
    pub at: Placement,
}

/// The level's array, if the level is there.
fn array(mem: &dyn Memory, holder: usize, level_vtable: usize) -> Option<usize> {
    let manager = read_u64(mem, holder)? as usize;
    let level = read_u64(mem, manager)? as usize;
    (read_u64(mem, level)? as usize == level_vtable).then_some(())?;
    Some(read_u64(mem, level + LEVEL_ARRAY)? as usize)
}

/// The occupied entries of the level: (index, instance address).
fn entries(mem: &dyn Memory, holder: usize, level_vtable: usize) -> Vec<(usize, usize)> {
    let Some(array) = array(mem, holder, level_vtable) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    const CHUNK: usize = 1024;
    let mut buf = vec![0u8; CHUNK * ENTRY_SIZE];
    for first in (0..MAX_ENTRIES).step_by(CHUNK) {
        let mut readable = CHUNK;
        if !mem.read(array + first * ENTRY_SIZE, &mut buf) {
            // the end of the array falls within this chunk: entry by entry
            readable = (0..CHUNK)
                .take_while(|k| {
                    mem.read(
                        array + (first + k) * ENTRY_SIZE,
                        &mut buf[k * ENTRY_SIZE..(k + 1) * ENTRY_SIZE],
                    )
                })
                .count();
        }
        for (k, entry) in buf[..readable * ENTRY_SIZE]
            .as_chunks::<ENTRY_SIZE>()
            .0
            .iter()
            .enumerate()
        {
            let instance = u64::from_le_bytes(entry[..8].try_into().unwrap_or_default()) as usize;
            if instance >= 0x1_0000 && instance.is_multiple_of(8) {
                out.push((first + k, instance));
            }
        }
        if readable < CHUNK {
            break;
        }
    }
    out
}

/// What is read of an instance in one go: from the archetype to the end of
/// the frame.
const BLOCK: usize = INSTANCE_MATRIX + 0x40;

/// An instance read in one go.
struct Block([u8; BLOCK]);

impl Block {
    fn read(mem: &dyn Memory, address: usize) -> Option<Block> {
        let mut b = [0u8; BLOCK];
        mem.read(address, &mut b).then_some(Block(b))
    }

    fn u64(&self, at: usize) -> usize {
        u64::from_le_bytes(self.0[at..at + 8].try_into().unwrap_or_default()) as usize
    }

    fn index(&self) -> usize {
        usize::from(u16::from_le_bytes([
            self.0[INSTANCE_INDEX],
            self.0[INSTANCE_INDEX + 1],
        ]))
    }

    /// The local → world frame (absolute), if finite.
    fn placement(&self) -> Option<Placement> {
        let m = &self.0[INSTANCE_MATRIX..];
        let f = |o: usize| {
            f64::from(f32::from_le_bytes(
                m[o..o + 4].try_into().unwrap_or_default(),
            ))
        };
        let row = |i: usize| DVec3::new(f(16 * i), f(16 * i + 4), f(16 * i + 8));
        let cell = |o: usize| f64::from(i16::from_le_bytes([m[o], m[o + 1]]));
        let origin = row(3) + DVec3::new(32.0 * cell(0x3c), 32.0 * cell(0x3e), 0.0);
        let at = Placement {
            cols: [row(0), row(1), row(2)],
            origin,
        };
        at.is_finite().then_some(at)
    }

    fn instance(&self, mem: &dyn Memory, address: usize) -> Option<Instance> {
        let archetype = self.u64(INSTANCE_ARCHETYPE);
        if archetype < 0x1_0000 {
            return None;
        }
        let bound = read_u64(mem, archetype + ARCHETYPE_BOUND)? as usize;
        (bound >= 0x1_0000).then_some(())?;
        Some(Instance {
            address,
            index: self.index(),
            bound,
            at: self.placement()?,
        })
    }
}

/// The instances of the level (an entry occupied by an instance that carries
/// its index: not an empty or reused entry).
#[must_use]
pub fn instances(mem: &dyn Memory, holder: usize, level_vtable: usize) -> Vec<usize> {
    entries(mem, holder, level_vtable)
        .into_iter()
        .filter(|&(i, a)| Block::read(mem, a).is_some_and(|b| b.index() == i))
        .map(|(_, a)| a)
        .collect()
}

/// The instance's frame and its bound, now.
#[must_use]
pub fn read_instance(mem: &dyn Memory, address: usize) -> Option<Instance> {
    Block::read(mem, address)?.instance(mem, address)
}

/// Largest bound radius taken into account (an interior room, a large
/// bridge).
const MAX_BOUND_RADIUS_M: f64 = 100.0;

/// The instances within `radius` (plus the radius of their bound) of
/// `center` (absolute), except those whose owning entity is `excluded`.
#[must_use]
pub fn near(
    mem: &dyn Memory,
    holder: usize,
    level_vtable: usize,
    center: DVec3,
    radius: f64,
    excluded: usize,
) -> Vec<Instance> {
    let mut out = Vec::new();
    for (i, address) in entries(mem, holder, level_vtable) {
        let Some(block) = Block::read(mem, address) else {
            continue;
        };
        if block.index() != i || (excluded != 0 && block.u64(INSTANCE_OWNER) == excluded) {
            continue;
        }
        // coarse filter on the frame before reading the bound
        let Some(at) = block.placement() else {
            continue;
        };
        let distance = (at.origin - center).length();
        if distance > radius + MAX_BOUND_RADIUS_M {
            continue;
        }
        let Some(instance) = block.instance(mem, address) else {
            continue;
        };
        let r = read_f32(mem, instance.bound + BOUND_RADIUS).map_or(0.0, f64::from);
        if r.is_finite() && distance <= radius + r.clamp(0.0, MAX_BOUND_RADIUS_M) {
            out.push(instance);
        }
    }
    out
}

fn read_u64(mem: &dyn Memory, addr: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    mem.read(addr, &mut b).then(|| u64::from_le_bytes(b))
}

fn read_f32(mem: &dyn Memory, addr: usize) -> Option<f32> {
    let mut b = [0u8; 4];
    mem.read(addr, &mut b).then(|| f32::from_le_bytes(b))
}

/// A fake level for tests (here and in other modules' tests).
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::game::bounds::fake::{COMPOSITE, FakeMemory};

    pub(crate) const HOLDER: usize = 0x4000_0000;
    pub(crate) const LEVEL_VT: usize = 0x7100_0000;
    const MANAGER: usize = 0x4001_0000;
    const LEVEL: usize = 0x4002_0000;
    const ARRAY: usize = 0x4003_0000;
    const ARCHETYPE: usize = 0x4004_0000;
    pub(crate) const PED: usize = 0x4005_0000;

    /// The address of the instance of index `i`.
    pub(crate) fn instance_at(i: usize) -> usize {
        0x4100_0000 + i * 0x100
    }

    /// A level of `n` entries; every instance's bound is the composite of
    /// `bounds::fake::world`.
    pub(crate) fn add_level(m: &mut FakeMemory, n: usize) {
        add_level_sized(m, n.max(1024));
    }

    /// A level whose array has exactly `n` readable entries.
    pub(crate) fn add_level_sized(m: &mut FakeMemory, n: usize) {
        m.put(HOLDER, (MANAGER as u64).to_le_bytes().to_vec());
        m.put(MANAGER, (LEVEL as u64).to_le_bytes().to_vec());
        let mut level = vec![0u8; 0x40];
        level[..8].copy_from_slice(&(LEVEL_VT as u64).to_le_bytes());
        level[LEVEL_ARRAY..LEVEL_ARRAY + 8].copy_from_slice(&(ARRAY as u64).to_le_bytes());
        m.put(LEVEL, level);
        m.put(ARRAY, vec![0u8; n * ENTRY_SIZE]);
        let mut archetype = vec![0u8; 0x30];
        archetype[ARCHETYPE_BOUND..ARCHETYPE_BOUND + 8]
            .copy_from_slice(&(COMPOSITE as u64).to_le_bytes());
        m.put(ARCHETYPE, archetype);
        m.set(COMPOSITE, BOUND_RADIUS, &2.0f32.to_le_bytes());
    }

    /// An instance of index `i`, identity frame placed at `local`, in cell
    /// `cell`, with this owner.
    pub(crate) fn add_instance(
        m: &mut FakeMemory,
        i: usize,
        local: [f32; 3],
        cell: (i16, i16),
        owner: usize,
    ) {
        let at = instance_at(i);
        let mut b = vec![0u8; 0x100];
        b[INSTANCE_ARCHETYPE..INSTANCE_ARCHETYPE + 8]
            .copy_from_slice(&(ARCHETYPE as u64).to_le_bytes());
        b[INSTANCE_INDEX..INSTANCE_INDEX + 2].copy_from_slice(&(i as u16).to_le_bytes());
        b[INSTANCE_OWNER..INSTANCE_OWNER + 8].copy_from_slice(&(owner as u64).to_le_bytes());
        m.put(at, b);
        move_instance(m, i, local, cell);
        m.set(ARRAY, i * ENTRY_SIZE, &(at as u64).to_le_bytes());
    }

    /// Moves instance `i` (identity frame).
    pub(crate) fn move_instance(m: &mut FakeMemory, i: usize, local: [f32; 3], cell: (i16, i16)) {
        let mut rows = Vec::new();
        for r in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], local] {
            rows.extend(r.iter().flat_map(|x: &f32| x.to_le_bytes()));
            rows.extend(0f32.to_le_bytes());
        }
        rows[0x3c..0x3e].copy_from_slice(&cell.0.to_le_bytes());
        rows[0x3e..0x40].copy_from_slice(&cell.1.to_le_bytes());
        m.set(instance_at(i), INSTANCE_MATRIX, &rows);
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::game::bounds::fake::{COMPOSITE, standard, world};

    /// Nearby instances are listed with their frame (cell included); the
    /// ped's own, the distant ones and stale entries are not.
    #[test]
    fn instances_near_the_drone_are_listed() {
        let mut m = world(&standard(), [0.0; 3]);
        add_level(&mut m, 20);
        add_instance(&mut m, 2, [4.0, 5.0, 6.0], (1, -1), 0x1234_5678);
        add_instance(&mut m, 3, [0.0, 0.0, 0.0], (1, -1), PED);
        add_instance(&mut m, 5, [0.0, 0.0, 0.0], (100, 100), 0x1234_5678);
        add_instance(&mut m, 7, [0.0, 0.0, 0.0], (1, -1), 0x1234_5678);
        // entry 7 points to an instance whose index has changed
        m.set(instance_at(7), INSTANCE_INDEX, &9u16.to_le_bytes());
        assert_eq!(instances(&m, HOLDER, LEVEL_VT).len(), 3);

        let center = DVec3::new(32.0, -32.0, 0.0);
        let found = near(&m, HOLDER, LEVEL_VT, center, 30.0, PED);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].address, instance_at(2));
        assert_eq!(found[0].bound, COMPOSITE);
        assert!((found[0].at.origin - DVec3::new(36.0, -27.0, 6.0)).length() < 1e-6);
        // with no ped to exclude, its instance too
        assert_eq!(near(&m, HOLDER, LEVEL_VT, center, 30.0, 0).len(), 2);
        // another level (different vtable): nothing
        assert!(near(&m, HOLDER, LEVEL_VT + 8, center, 30.0, PED).is_empty());
    }

    /// The array ends in the middle of a read chunk: the entries before its
    /// end are read all the same.
    #[test]
    fn array_ending_mid_chunk_is_read() {
        let mut m = world(&standard(), [0.0; 3]);
        add_level_sized(&mut m, 1500);
        add_instance(&mut m, 1400, [0.0; 3], (0, 0), 0x1234_5678);
        assert_eq!(instances(&m, HOLDER, LEVEL_VT), vec![instance_at(1400)]);
    }
}
