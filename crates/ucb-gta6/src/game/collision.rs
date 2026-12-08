// SPDX-License-Identifier: GPL-3.0-or-later
//! The city around the drone, copied from the game's memory.
//!
//! A thread of its own (`ucb-gta6-city`) re-reads the `StaticBounds` store
//! every 250 ms, copies the composites within 150 m of the focus (the drone)
//! and forgets those beyond 300 m or unloaded by the game. The game thread
//! only takes the latest [`City`] ([`CityCache::snapshot`]) and, if the drone
//! reaches a place where nothing is copied yet, copies right away
//! ([`CityCache::ensure`]).
//!
//! The same thread also lists the objects of the physics level (vehicles,
//! bollards, poles, trees, peds, interiors) within 60 m of the focus and
//! copies their bound's shapes once per bound, in the bound's own frame; the
//! game thread re-reads their frame every frame ([`CityCache::poses`]): a
//! moving object is followed, a still one keeps its pose.
//!
//! No lock is held while game memory is read.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use glam::DVec3;

use super::bounds::{
    BOUND_MAX, BOUND_MIN, Memory, Slot, Vtables, loaded_slots, read_bound_shapes, read_composite,
};
use super::level;
use crate::world::city::{City, MeshKey, Placed, key_of};
use crate::world::shapes::{Placement, Shape};

/// Copy radius around the focus.
pub const COPY_RADIUS_M: f64 = 150.0;
/// Beyond it, a copy is forgotten.
pub const FORGET_RADIUS_M: f64 = 300.0;
/// Radius around the focus within which level objects are listed (plus their
/// bound's radius).
pub const OBJECT_RADIUS_M: f64 = 60.0;
/// Period of the thread.
pub const PERIOD: Duration = Duration::from_millis(250);

/// Where to read the physics level and the local player (absolute
/// addresses).
#[derive(Clone, Copy, Debug)]
pub struct LevelAccess {
    /// The global that leads to the level.
    pub holder: usize,
    /// The level's vtable.
    pub vtable: usize,
    /// The local player's global (the player's own objects do not count).
    pub player: usize,
}

/// A piece of a copied composite, relative to its centre.
struct StaticPiece {
    body: u64,
    mesh: MeshKey,
    at: Placement,
    shapes: Arc<Vec<Shape>>,
}

/// The copy of one composite of the store.
struct SlotCopy {
    composite: usize,
    min: DVec3,
    max: DVec3,
    /// Empty if the read failed (retried on the thread's next pass).
    pieces: Vec<StaticPiece>,
    failed: bool,
}

/// The shapes of a game bound in its own frame, and the header box they were
/// read with (a different box at the same address is another bound).
#[derive(Clone)]
struct BoundMesh {
    min: DVec3,
    max: DVec3,
    key: MeshKey,
    shapes: Arc<Vec<Shape>>,
}

/// A level object listed by the thread.
struct Object {
    address: usize,
    index: usize,
    bound: usize,
    body: u64,
    mesh: MeshKey,
    /// Its frame when listed.
    at: Placement,
    shapes: Arc<Vec<Shape>>,
}

#[derive(Default)]
struct State {
    slots: Vec<Slot>,
    copies: HashMap<u32, SlotCopy>,
    focus: Option<DVec3>,
    copy_time: Duration,
    /// The level objects near the focus, at the thread's last pass (those
    /// with shapes only).
    objects: Vec<Object>,
    /// The bounds of those objects.
    bounds: HashMap<usize, BoundMesh>,
    /// The last snapshot; `None` once something has changed.
    snapshot: Option<Arc<City>>,
}

struct Inner {
    mem: Box<dyn Memory>,
    store: usize,
    vtables: Vtables,
    level: Option<LevelAccess>,
    state: Mutex<State>,
    stop: AtomicBool,
}

/// The copies of the city and the thread that keeps them up to date.
pub struct CityCache {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

/// Distance from a point to a box (0 inside).
fn distance_to_box(p: DVec3, min: DVec3, max: DVec3) -> f64 {
    (p.clamp(min, max) - p).length()
}

impl CityCache {
    /// In the game: our process's memory, the image's store, and the thread.
    #[cfg(windows)]
    #[must_use]
    pub fn start(image: &crate::image::TitleImage) -> CityCache {
        use super::addresses;
        use super::bounds::SelfMemory;
        let vtables = Vtables::of(image);
        let level = LevelAccess {
            holder: image.va(addresses::LEVEL_HOLDER),
            vtable: image.va(addresses::LEVEL_VTABLE),
            player: image.va(addresses::LOCAL_PLAYER),
        };
        let mut cache = CityCache::with_memory(
            Box::new(SelfMemory),
            image.va(addresses::STATIC_BOUNDS),
            vtables,
        )
        .with_level(level);
        let inner = Arc::clone(&cache.inner);
        let spawned = std::thread::Builder::new()
            .name("ucb-gta6-city".into())
            .spawn(move || {
                let mut perf = crate::perf::Timings::new(Instant::now());
                while !inner.stop.load(Ordering::Acquire) {
                    refresh(&inner, &mut perf);
                    {
                        let state = inner.lock();
                        perf.set("composites", state.copies.len() as f64);
                        perf.set("objects", state.objects.len() as f64);
                    }
                    perf.bump("reads", crate::perf::take_reads() as f64);
                    if let Some(l) = perf.report(Instant::now()) {
                        tracing::info!(target: "perf", "city thread: {l}");
                    }
                    std::thread::park_timeout(PERIOD);
                }
            });
        match spawned {
            Ok(handle) => cache.thread = Some(handle),
            Err(e) => tracing::error!("city thread not started: {e}; copies made on demand"),
        }
        cache
    }

    /// Without a thread: passes are made by [`CityCache::refresh`].
    #[must_use]
    pub fn with_memory(mem: Box<dyn Memory>, store: usize, vtables: Vtables) -> CityCache {
        let inner = Inner {
            mem,
            store,
            vtables,
            level: None,
            state: Mutex::new(State::default()),
            stop: AtomicBool::new(false),
        };
        CityCache {
            inner: Arc::new(inner),
            thread: None,
        }
    }

    /// Also reads the objects of the physics level (before the thread
    /// starts).
    #[must_use]
    pub fn with_level(mut self, level: LevelAccess) -> CityCache {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.level = Some(level);
        }
        self
    }

    /// The point (absolute) around which the thread copies.
    pub fn set_focus(&self, absolute: DVec3) {
        if absolute.is_finite() {
            self.inner.lock().focus = Some(absolute);
        }
    }

    /// One pass of the thread: re-read the store, copy near the focus,
    /// forget, list the level objects.
    pub fn refresh(&self) {
        refresh(&self.inner, &mut crate::perf::Timings::new(Instant::now()));
    }

    /// Copies right away, on the calling thread, the store's composites that
    /// touch the zone and are not copied yet.
    pub fn ensure(&self, absolute: DVec3, radius: f64) {
        let listed = !self.inner.lock().slots.is_empty();
        if !listed {
            let slots = loaded_slots(
                self.inner.mem.as_ref(),
                self.inner.store,
                &self.inner.vtables,
            );
            self.inner.lock().slots = slots;
        }
        let wanted: Vec<Slot> = {
            let state = self.inner.lock();
            state
                .slots
                .iter()
                .filter(|s| {
                    distance_to_box(absolute, s.min, s.max) <= radius
                        && !state.copies.contains_key(&s.index)
                })
                .copied()
                .collect()
        };
        copy_slots(&self.inner, &wanted);
    }

    /// The city as copied now: one static body per piece of every copied
    /// composite, one object body per listed level object (at its frame when
    /// listed). The same `Arc` is returned until a pass changes the set of
    /// bodies or meshes.
    #[must_use]
    pub fn snapshot(&self) -> Arc<City> {
        let mut state = self.inner.lock();
        if let Some(city) = &state.snapshot {
            return Arc::clone(city);
        }
        let city = Arc::new(build(&state));
        state.snapshot = Some(Arc::clone(&city));
        city
    }

    /// The listed objects' frames now (on the game thread, every frame):
    /// `(body, frame)`. An object whose instance has vanished or changed is
    /// left out until the next pass.
    #[must_use]
    pub fn poses(&self) -> Vec<(u64, Placement)> {
        let listed: Vec<(usize, usize, usize, u64)> = self
            .inner
            .lock()
            .objects
            .iter()
            .map(|o| (o.address, o.index, o.bound, o.body))
            .collect();
        listed
            .into_iter()
            .filter_map(|(address, index, bound, body)| {
                let now = level::read_instance(self.inner.mem.as_ref(), address)?;
                (now.index == index && now.bound == bound).then_some((body, now.at))
            })
            .collect()
    }

    /// Time spent copying since the last call, on every thread.
    pub fn take_copy_time(&self) -> Duration {
        std::mem::take(&mut self.inner.lock().copy_time)
    }
}

impl Drop for CityCache {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A [`City`] from the current copies and objects.
fn build(state: &State) -> City {
    let mut city = City::default();
    let mut indices: Vec<u32> = state.copies.keys().copied().collect();
    indices.sort_unstable();
    for piece in indices.iter().flat_map(|i| &state.copies[i].pieces) {
        city.meshes
            .entry(piece.mesh)
            .or_insert_with(|| Arc::clone(&piece.shapes));
        city.statics.push(Placed {
            body: piece.body,
            mesh: piece.mesh,
            at: piece.at,
        });
    }
    for object in &state.objects {
        city.meshes
            .entry(object.mesh)
            .or_insert_with(|| Arc::clone(&object.shapes));
        city.objects.push(Placed {
            body: object.body,
            mesh: object.mesh,
            at: object.at,
        });
    }
    city
}

fn refresh(inner: &Inner, perf: &mut crate::perf::Timings) {
    let started = Instant::now();
    let slots = loaded_slots(inner.mem.as_ref(), inner.store, &inner.vtables);
    perf.add("store scan", started.elapsed());
    perf.set("store slots", slots.len() as f64);
    let wanted: Vec<Slot> = {
        let mut state = inner.lock();
        let by_index: HashMap<u32, &Slot> = slots.iter().map(|s| (s.index, s)).collect();
        let focus = state.focus;
        let mut forgotten = false;
        state.copies.retain(|index, c| {
            let same = by_index
                .get(index)
                .is_some_and(|s| s.composite == c.composite && s.min == c.min && s.max == c.max);
            let kept = same
                && !c.failed
                && focus.is_none_or(|f| distance_to_box(f, c.min, c.max) <= FORGET_RADIUS_M);
            forgotten |= !kept && !c.pieces.is_empty();
            kept
        });
        if forgotten {
            state.snapshot = None;
        }
        let wanted = match focus {
            Some(f) => slots
                .iter()
                .filter(|s| {
                    distance_to_box(f, s.min, s.max) <= COPY_RADIUS_M
                        && !state.copies.contains_key(&s.index)
                })
                .copied()
                .collect(),
            None => Vec::new(),
        };
        state.slots = slots;
        wanted
    };
    let started = Instant::now();
    copy_slots(inner, &wanted);
    if !wanted.is_empty() {
        perf.add("composite copy", started.elapsed());
        perf.set("copied", wanted.len() as f64);
    }
    let started = Instant::now();
    refresh_objects(inner);
    perf.add("object scan", started.elapsed());
}

/// The box in a bound's header.
fn read_header_box(mem: &dyn Memory, bound: usize) -> Option<(DVec3, DVec3)> {
    let vec3 = |addr: usize| {
        let mut b = [0u8; 12];
        mem.read(addr, &mut b).then(|| {
            let f = |i: usize| {
                f64::from(f32::from_le_bytes([
                    b[4 * i],
                    b[4 * i + 1],
                    b[4 * i + 2],
                    b[4 * i + 3],
                ]))
            };
            DVec3::new(f(0), f(1), f(2))
        })
    };
    Some((vec3(bound + BOUND_MIN)?, vec3(bound + BOUND_MAX)?))
}

fn bits(v: DVec3) -> [u64; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

/// Lists the level objects near the focus and copies the new bounds.
fn refresh_objects(inner: &Inner) {
    let Some(level) = inner.level else { return };
    let Some(focus) = inner.lock().focus else {
        return;
    };
    let mem = inner.mem.as_ref();
    let started = Instant::now();
    let mut player = [0u8; 8];
    let player = if mem.read(level.player, &mut player) {
        u64::from_le_bytes(player) as usize
    } else {
        0
    };
    let found = level::near(
        mem,
        level.holder,
        level.vtable,
        focus,
        OBJECT_RADIUS_M,
        player,
    );
    let mut used: Vec<usize> = found.iter().map(|i| i.bound).collect();
    used.sort_unstable();
    used.dedup();
    let known: HashMap<usize, BoundMesh> = {
        let state = inner.lock();
        used.iter()
            .filter_map(|b| state.bounds.get(b).map(|m| (*b, m.clone())))
            .collect()
    };
    let mut bounds = HashMap::with_capacity(used.len());
    for bound in used {
        // an unreadable bound (loading) is not kept: read again next pass
        let Some((min, max)) = read_header_box(mem, bound) else {
            continue;
        };
        if let Some(m) = known.get(&bound).filter(|m| m.min == min && m.max == max) {
            bounds.insert(bound, m.clone());
            continue;
        }
        match read_bound_shapes(mem, bound, &inner.vtables, &Placement::IDENTITY) {
            Ok(shapes) => {
                let mut words = vec![bound as u64];
                words.extend(bits(min));
                words.extend(bits(max));
                words.push(shapes.len() as u64);
                let key = MeshKey(key_of(&words));
                let shapes = Arc::new(shapes);
                bounds.insert(
                    bound,
                    BoundMesh {
                        min,
                        max,
                        key,
                        shapes,
                    },
                );
            }
            Err(e) => tracing::debug!("city: object bound {bound:#x} not read ({e:?})"),
        }
    }
    let objects: Vec<Object> = found
        .iter()
        .filter_map(|i| {
            let m = bounds.get(&i.bound).filter(|m| !m.shapes.is_empty())?;
            Some(Object {
                address: i.address,
                index: i.index,
                bound: i.bound,
                body: key_of(&[2, i.address as u64, i.index as u64]),
                mesh: m.key,
                at: i.at,
                shapes: Arc::clone(&m.shapes),
            })
        })
        .collect();
    let mut state = inner.lock();
    let same = state.objects.len() == objects.len()
        && state
            .objects
            .iter()
            .zip(&objects)
            .all(|(a, b)| a.body == b.body && a.mesh == b.mesh);
    if !same {
        state.snapshot = None;
    }
    state.objects = objects;
    state.bounds = bounds;
    state.copy_time += started.elapsed();
}

/// The pieces of a composite, each relative to its centre.
fn local_pieces(slot: &Slot, pieces: Vec<super::bounds::Piece>) -> Vec<StaticPiece> {
    pieces
        .into_iter()
        .map(|piece| {
            let mut words = vec![u64::from(slot.index), slot.composite as u64];
            words.extend(bits(slot.min));
            words.extend(bits(slot.max));
            words.push(u64::from(piece.child));
            let mesh = MeshKey(key_of(&words));
            let centre = (piece.min + piece.max) * 0.5;
            let to_local = Placement {
                origin: -centre,
                ..Placement::IDENTITY
            };
            let shapes = piece
                .shapes
                .iter()
                .filter_map(|s| s.placed(&to_local))
                .collect();
            StaticPiece {
                body: key_of(&[1, mesh.0]),
                mesh,
                at: Placement {
                    origin: centre,
                    ..Placement::IDENTITY
                },
                shapes: Arc::new(shapes),
            }
        })
        .collect()
}

/// Copies these composites (without holding the lock while reading).
fn copy_slots(inner: &Inner, slots: &[Slot]) {
    for slot in slots {
        let started = Instant::now();
        let result = read_composite(inner.mem.as_ref(), slot.composite, &inner.vtables);
        let (pieces, failed) = match result {
            Ok(pieces) => (local_pieces(slot, pieces), false),
            Err(e) => {
                tracing::debug!("city: slot {} not copied ({e:?})", slot.index);
                (Vec::new(), true)
            }
        };
        let spent = started.elapsed();
        let copy = SlotCopy {
            composite: slot.composite,
            min: slot.min,
            max: slot.max,
            pieces,
            failed,
        };
        let mut state = inner.lock();
        state.copy_time += spent;
        let changed = !copy.pieces.is_empty();
        let replaced = state
            .copies
            .insert(slot.index, copy)
            .is_some_and(|old| !old.pieces.is_empty());
        if changed || replaced {
            state.snapshot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::bounds::fake::*;
    use crate::game::level::fake::{
        HOLDER, LEVEL_VT, PED, add_instance, add_level, instance_at, move_instance,
    };

    const PLAYER_SLOT: usize = 0x4006_0000;

    fn f32s(v: DVec3) -> [f32; 3] {
        [v.x as f32, v.y as f32, v.z as f32]
    }

    /// Gives the composite of `m` a header box of `p ± half`.
    fn set_box(m: &mut FakeMemory, p: DVec3, half: f64) {
        m.set(COMPOSITE, BOUND_MAX, &vec3(f32s(p + DVec3::splat(half))));
        m.set(COMPOSITE, BOUND_MIN, &vec3(f32s(p - DVec3::splat(half))));
    }

    /// The test world of the bounds, stored in slot 2 of a store.
    fn cache() -> (CityCache, DVec3) {
        let mut m = world(&standard(), [0.0; 3]);
        let p = absolute(0);
        set_box(&mut m, p, 20.0);
        let store = add_store(&mut m, &[0, 0, COMPOSITE as u64]);
        (CityCache::with_memory(Box::new(m), store, VT), p)
    }

    /// The test memory, shared: the test changes it while the cache reads.
    struct Shared(Arc<Mutex<FakeMemory>>);

    impl Memory for Shared {
        fn read(&self, addr: usize, out: &mut [u8]) -> bool {
            self.0.lock().unwrap().read(addr, out)
        }
    }

    fn shared(m: FakeMemory) -> (Arc<Mutex<FakeMemory>>, Box<Shared>) {
        let mem = Arc::new(Mutex::new(m));
        let boxed = Box::new(Shared(Arc::clone(&mem)));
        (mem, boxed)
    }

    fn level_access() -> LevelAccess {
        LevelAccess {
            holder: HOLDER,
            vtable: LEVEL_VT,
            player: PLAYER_SLOT,
        }
    }

    #[test]
    fn missing_copy_is_built_on_demand() {
        let (cache, p) = cache();
        assert!(cache.snapshot().statics.is_empty());
        cache.ensure(p, 25.0);
        let city = cache.snapshot();
        assert_eq!(city.statics.len(), 1);
        assert_eq!(city.meshes[&city.statics[0].mesh].len(), 3);
        // far from everything: nothing more
        cache.ensure(p + DVec3::X * 500.0, 25.0);
        assert!(Arc::ptr_eq(&city, &cache.snapshot()));
    }

    #[test]
    fn refresh_follows_focus() {
        let (cache, p) = cache();
        cache.refresh();
        assert!(cache.snapshot().statics.is_empty(), "no focus, no copy");
        cache.set_focus(p + DVec3::X * 100.0);
        cache.refresh();
        assert_eq!(
            cache.snapshot().statics.len(),
            1,
            "within 150 m of the focus"
        );
        cache.set_focus(p + DVec3::X * 1000.0);
        cache.refresh();
        assert!(
            cache.snapshot().statics.is_empty(),
            "forgotten beyond 300 m"
        );
    }

    /// The level objects near the focus are listed by the thread, except the
    /// player's; their frame is re-read every frame: a moving car is
    /// followed.
    #[test]
    fn level_objects_follow_their_instance() {
        let mut m = world(&standard(), [0.0; 3]);
        add_level(&mut m, 8);
        add_instance(&mut m, 1, [0.0; 3], (0, 0), 0x1234_5678);
        add_instance(&mut m, 2, [0.0; 3], (0, 0), PED);
        m.put(PLAYER_SLOT, (PED as u64).to_le_bytes().to_vec());
        let store = add_store(&mut m, &[0]);
        let (mem, boxed) = shared(m);
        let cache = CityCache::with_memory(boxed, store, VT).with_level(level_access());
        assert!(cache.poses().is_empty(), "nothing before the thread's pass");
        assert!(cache.snapshot().objects.is_empty());
        cache.set_focus(DVec3::ZERO);
        cache.refresh();
        let city = cache.snapshot();
        assert_eq!(city.objects.len(), 1, "{:?}", city.objects);
        let object = city.objects[0];
        assert_eq!(object.body, key_of(&[2, instance_at(1) as u64, 1]));
        // the mesh is in the bound's own frame, placed by the instance
        let triangles: Vec<DVec3> = city.meshes[&object.mesh]
            .iter()
            .filter_map(|s| match s {
                Shape::Triangle([a, ..]) => Some(*a),
                _ => None,
            })
            .collect();
        assert_eq!(triangles.len(), 1, "{triangles:?}");
        assert!((object.at.apply(triangles[0]) - absolute(0)).length() < 1e-3);
        let poses = cache.poses();
        assert_eq!(poses.len(), 1);
        assert_eq!(poses[0].0, object.body);
        assert!(poses[0].1.origin.length() < 1e-6);
        // the car moves 10 m: followed from the next frame, same body
        move_instance(&mut mem.lock().unwrap(), 1, [10.0, 0.0, 0.0], (0, 0));
        let poses = cache.poses();
        assert_eq!(poses[0].0, object.body);
        assert!((poses[0].1.apply(triangles[0]) - (absolute(0) + DVec3::X * 10.0)).length() < 1e-3);
        // a moving object does not change the snapshot's bodies
        cache.refresh();
        assert!(Arc::ptr_eq(&city, &cache.snapshot()));
        // its bound unreadable a while (loading): read again on the next pass
        let saved = mem.lock().unwrap().blocks.remove(&POLYGONS).unwrap();
        let cache2 = CityCache::with_memory(Box::new(Shared(Arc::clone(&mem))), store, VT)
            .with_level(level_access());
        cache2.set_focus(DVec3::ZERO);
        cache2.refresh();
        assert!(cache2.snapshot().objects.is_empty());
        assert!(cache2.poses().is_empty());
        mem.lock().unwrap().put(POLYGONS, saved);
        cache2.refresh();
        assert_eq!(cache2.snapshot().objects.len(), 1);
        assert_eq!(cache2.poses().len(), 1);
        // the game removes it from the level: no pose at once, no body on
        // the next pass
        mem.lock()
            .unwrap()
            .set(instance_at(1), level::INSTANCE_INDEX, &77u16.to_le_bytes());
        assert!(cache.poses().is_empty());
        cache.refresh();
        assert!(cache.snapshot().objects.is_empty());
    }

    #[test]
    fn unloaded_slot_is_forgotten() {
        let mut m = world(&standard(), [0.0; 3]);
        let p = absolute(0);
        set_box(&mut m, p, 20.0);
        let store = add_store(&mut m, &[COMPOSITE as u64]);
        let (mem, boxed) = shared(m);
        let cache = CityCache::with_memory(boxed, store, VT);
        cache.set_focus(p);
        cache.refresh();
        assert_eq!(cache.snapshot().statics.len(), 1);
        // the game unloads the file: the slot no longer points to a composite
        mem.lock()
            .unwrap()
            .put(0x3001_0000, 0u64.to_le_bytes().to_vec());
        cache.refresh();
        let city = cache.snapshot();
        assert!(city.statics.is_empty());
        assert!(city.meshes.is_empty());
    }

    /// The game reuses a composite's address for another file (another
    /// box): a new mesh and a new body.
    #[test]
    fn reused_address_is_a_new_mesh() {
        let mut m = world(&standard(), [0.0; 3]);
        let p = absolute(0);
        set_box(&mut m, p, 20.0);
        let store = add_store(&mut m, &[COMPOSITE as u64]);
        let (mem, boxed) = shared(m);
        let cache = CityCache::with_memory(boxed, store, VT);
        cache.set_focus(p);
        cache.refresh();
        let before = cache.snapshot();
        assert_eq!(before.statics.len(), 1);
        // nothing changed: the same snapshot
        cache.refresh();
        assert!(Arc::ptr_eq(&before, &cache.snapshot()));
        set_box(&mut mem.lock().unwrap(), p, 25.0);
        cache.refresh();
        let after = cache.snapshot();
        assert_eq!(after.statics.len(), 1);
        let (old, new) = (before.statics[0], after.statics[0]);
        assert_ne!(old.mesh, new.mesh);
        assert_ne!(old.body, new.body);
        assert!(!after.meshes.contains_key(&old.mesh));
        assert!(after.meshes.contains_key(&new.mesh));
    }

    /// Objects are listed within 60 m of the focus plus their bound's
    /// radius (2 m here).
    #[test]
    fn objects_within_60_m() {
        let mut m = world(&standard(), [0.0; 3]);
        add_level(&mut m, 8);
        add_instance(&mut m, 1, [59.0, 0.0, 0.0], (0, 0), 0x1234_5678);
        add_instance(&mut m, 2, [-63.0, 0.0, 0.0], (0, 0), 0x1234_5678);
        // 61 m, but its bound reaches within 60 m
        add_instance(&mut m, 3, [0.0, 61.0, 0.0], (0, 0), 0x1234_5678);
        let store = add_store(&mut m, &[0]);
        let cache = CityCache::with_memory(Box::new(m), store, VT).with_level(level_access());
        cache.set_focus(DVec3::ZERO);
        cache.refresh();
        let city = cache.snapshot();
        let mut bodies: Vec<u64> = city.objects.iter().map(|o| o.body).collect();
        bodies.sort_unstable();
        let mut expected = vec![
            key_of(&[2, instance_at(1) as u64, 1]),
            key_of(&[2, instance_at(3) as u64, 3]),
        ];
        expected.sort_unstable();
        assert_eq!(bodies, expected);
        // one bound, one mesh
        assert_eq!(city.meshes.len(), 1);
        assert_eq!(city.objects[0].mesh, city.objects[1].mesh);
    }

    /// A composite far from the map's origin: its meshes are relative to the
    /// piece's centre, the body placed at that centre.
    #[test]
    fn static_meshes_are_local() {
        let translation = [3000.0 - CENTER[0], 0.0, 0.0];
        let mut m = world(&standard(), translation);
        let p = absolute(0) + DVec3::new(f64::from(translation[0]), 0.0, 0.0);
        set_box(&mut m, p, 20.0);
        let piece = read_composite(&m, COMPOSITE, &VT).unwrap().remove(0);
        let centre = (piece.min + piece.max) * 0.5;
        let half = (piece.max - piece.min) * 0.5;
        let store = add_store(&mut m, &[COMPOSITE as u64]);
        let cache = CityCache::with_memory(Box::new(m), store, VT);
        cache.ensure(p, 25.0);
        let city = cache.snapshot();
        assert_eq!(city.statics.len(), 1);
        let placed = city.statics[0];
        assert!(placed.at.origin.x > 2990.0, "{}", placed.at.origin);
        assert!((placed.at.origin - centre).length() < 1e-9);
        assert_eq!(placed.at.cols, Placement::IDENTITY.cols);
        let shapes = &city.meshes[&placed.mesh];
        assert_eq!(shapes.len(), 3);
        let eps = DVec3::splat(1e-6);
        for s in shapes.iter() {
            let (lo, hi) = s.aabb();
            assert!(
                lo.cmpge(-half - eps).all() && hi.cmple(half + eps).all(),
                "{s:?}"
            );
        }
    }
}
