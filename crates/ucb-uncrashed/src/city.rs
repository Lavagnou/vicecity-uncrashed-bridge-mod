// SPDX-License-Identifier: GPL-3.0-or-later
//! GTA's city in Uncrashed's flight world (phase 3): a copy of every mesh, one actor and
//! `ProceduralMeshComponent` per body, built under a time budget with asynchronous cooking, and
//! the moving bodies moved every frame as kinematic targets (re-notes § 8: a teleported body
//! does not push the drone).

use crate::ue::call::{FTransform, TArrayRaw};
use crate::ue::{UObjectPtr, Ue};
use crate::world::{method, spawn_mesh_body, static_call};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use ucb_proto::{BodyMove, MeshData, MovesTable};

/// Longest extrapolation of a move (s): beyond, the pose stays where it was sent.
pub const MAX_EXTRAPOLATION_S: f64 = 0.1;
/// A body farther than this from where it should be jumps there (cm).
pub const TELEPORT_JUMP_CM: f32 = 500.0;
/// Building time per frame.
pub const BUILD_BUDGET: Duration = Duration::from_millis(4);

/// Where a move puts its body `age_s` after the bridge saw it (the age clamped to
/// 0..=[`MAX_EXTRAPOLATION_S`]).
#[must_use]
pub fn extrapolate(m: &BodyMove, age_s: f64) -> [f32; 3] {
    let age = age_s.clamp(0.0, MAX_EXTRAPOLATION_S) as f32;
    [0, 1, 2].map(|i| m.pos_cm[i] + m.vel_cm_s[i] * age)
}

/// Does the body jump to the move instead of being driven to `target_cm` (the move
/// extrapolated)? Compared with the target, not the move's own pose: a fast body extrapolated
/// ahead of it is where it should be.
#[must_use]
pub fn needs_teleport(m: &BodyMove, target_cm: [f32; 3], current_cm: [f32; 3]) -> bool {
    let far = (0..3)
        .map(|i| (target_cm[i] - current_cm[i]).powi(2))
        .sum::<f32>()
        .sqrt()
        > TELEPORT_JUMP_CM;
    m.teleport != 0 || far
}

/// Bodies waiting to be built, oldest first.
#[derive(Debug, Default)]
pub struct BuildQueue {
    waiting: VecDeque<u64>,
}

impl BuildQueue {
    pub fn push(&mut self, body: u64) {
        if !self.waiting.contains(&body) {
            self.waiting.push_back(body);
        }
    }

    pub fn remove(&mut self, body: u64) {
        self.waiting.retain(|b| *b != body);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Builds bodies with `build` while `elapsed()` stays under `budget` (at least one per
    /// call). A body `build` refuses (`false`) is dropped.
    pub fn run(
        &mut self,
        budget: Duration,
        mut elapsed: impl FnMut() -> Duration,
        mut build: impl FnMut(u64) -> bool,
    ) -> usize {
        let mut built = 0;
        while let Some(body) = self.waiting.front().copied() {
            if built > 0 && elapsed() >= budget {
                break;
            }
            self.waiting.pop_front();
            if build(body) {
                built += 1;
            }
        }
        built
    }
}

/// How often the lowest ground under the drone is measured.
const GROUND_PERIOD: Duration = Duration::from_millis(100);
/// How far below the drone the ground is looked for (cm).
const GROUND_DEPTH_CM: f32 = 30_000.0;
/// Surfaces crossed at most when looking for the lowest one.
const GROUND_LAYERS: usize = 16;

/// A mesh copied from the pool, ready for `CreateMeshSection`.
struct Mesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<i32>,
}

struct Body {
    mesh: u64,
    pos_cm: [f32; 3],
    rot_xyzw: [f32; 4],
    /// Its actor and mesh component, once built.
    built: Option<(UObjectPtr, UObjectPtr)>,
}

/// GTA's bodies in Uncrashed's flight world.
#[derive(Default)]
pub struct City {
    meshes: HashMap<u64, Mesh>,
    bodies: HashMap<u64, Body>,
    queue: BuildQueue,
    /// Last moves table seen, and when the bridge first saw it.
    moves_seen: Option<(u64, Instant)>,
    ground: Option<(Instant, Option<(f32, f32)>)>,
    failed_logged: bool,
}

impl City {
    pub fn define(&mut self, mesh: u64, data: &MeshData) {
        self.meshes.insert(
            mesh,
            Mesh {
                vertices: data.vertices_cm.clone(),
                triangles: data.triangles.iter().flatten().map(|&i| i as i32).collect(),
            },
        );
    }

    pub fn forget_mesh(&mut self, mesh: u64) {
        self.meshes.remove(&mesh);
    }

    /// A body to build (built later, under the frame budget).
    pub fn place(&mut self, ue: &Ue, body: u64, mesh: u64, pos_cm: [f32; 3], rot_xyzw: [f32; 4]) {
        self.remove(ue, body);
        self.bodies.insert(
            body,
            Body {
                mesh,
                pos_cm,
                rot_xyzw,
                built: None,
            },
        );
        self.queue.push(body);
    }

    pub fn remove(&mut self, ue: &Ue, body: u64) {
        self.queue.remove(body);
        if let Some((actor, _)) = self.bodies.remove(&body).and_then(|b| b.built) {
            method(ue, actor, "K2_DestroyActor", |_| {});
        }
    }

    /// End of a flight: every body goes (its place belongs to that flight's takeoff point); the
    /// meshes stay for the next one.
    pub fn clear_bodies(&mut self, ue: &Ue) {
        for (_, b) in self.bodies.drain() {
            if let Some((actor, _)) = b.built {
                method(ue, actor, "K2_DestroyActor", |_| {});
            }
        }
        self.queue = BuildQueue::default();
        self.moves_seen = None;
        self.ground = None;
    }

    /// The level changed: Unreal destroyed the actors. The mesh copies go too: GTA, told by
    /// the city epoch, defines and places everything again.
    pub fn forget(&mut self) {
        self.meshes.clear();
        self.bodies.clear();
        self.queue = BuildQueue::default();
        self.moves_seen = None;
        self.ground = None;
    }

    /// Bodies placed (built or waiting).
    #[must_use]
    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    /// Bodies still to build.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    #[must_use]
    pub fn has_mesh(&self, mesh: u64) -> bool {
        self.meshes.contains_key(&mesh)
    }

    /// One frame: bodies built under the budget, moving bodies moved (not while paused).
    pub fn tick(
        &mut self,
        ue: &Ue,
        world: UObjectPtr,
        moves: &MovesTable,
        now: Instant,
        paused: bool,
    ) {
        let start = Instant::now();
        let (meshes, bodies) = (&self.meshes, &mut self.bodies);
        let mut failed = 0;
        self.queue.run(
            BUILD_BUDGET,
            || start.elapsed(),
            |id| {
                let Some(b) = bodies.get_mut(&id) else {
                    return false;
                };
                let Some(m) = meshes.get(&b.mesh) else {
                    failed += 1;
                    return false;
                };
                b.built = spawn_mesh_body(
                    ue,
                    world,
                    &m.vertices,
                    &m.triangles,
                    b.pos_cm,
                    b.rot_xyzw,
                    true,
                );
                if b.built.is_none() {
                    failed += 1;
                }
                b.built.is_some()
            },
        );
        if failed > 0 && !self.failed_logged {
            self.failed_logged = true;
            crate::log!("city: {failed} bodies not built (mesh unknown or spawn refused)");
        }
        if paused {
            return;
        }
        let seen = match self.moves_seen {
            Some((seq, at)) if seq == moves.seq => at,
            _ => {
                self.moves_seen = Some((moves.seq, now));
                now
            }
        };
        let age_s = now.saturating_duration_since(seen).as_secs_f64();
        for m in moves.moves() {
            let Some(b) = self.bodies.get_mut(&m.body) else {
                continue;
            };
            let target = extrapolate(m, age_s);
            let teleport = needs_teleport(m, target, b.pos_cm);
            let pos = if teleport { m.pos_cm } else { target };
            b.pos_cm = pos;
            b.rot_xyzw = m.rot_xyzw;
            if let Some((_, component)) = b.built {
                method(ue, component, "K2_SetWorldTransform", |c| {
                    c.set("NewTransform", FTransform::new(pos, m.rot_xyzw))
                        .set("bSweep", false)
                        .set("bTeleport", teleport);
                });
            }
        }
    }

    /// Unreal z (cm) of the first and of the lowest surface under the drone (the drone and the
    /// bridge's own shapes in `ignore`: a trace starting inside the sea box would find its
    /// bottom), measured every
    /// [`GROUND_PERIOD`]: traces go down through each surface met (the roof, the floors, the
    /// ground), never through more than [`GROUND_LAYERS`].
    pub fn grounds(
        &mut self,
        ue: &Ue,
        world: UObjectPtr,
        ignore: &[UObjectPtr],
        drone_cm: [f32; 3],
        now: Instant,
    ) -> Option<(f32, f32)> {
        if let Some((at, z)) = self.ground
            && now.saturating_duration_since(at) < GROUND_PERIOD
        {
            return z;
        }
        let bottom = drone_cm[2] - GROUND_DEPTH_CM;
        let found = ground_under(drone_cm[2], |z| {
            trace_down(ue, world, ignore, [drone_cm[0], drone_cm[1], z], bottom)
        });
        self.ground = Some((now, found));
        found
    }
}

/// How far above the drone the ground probe starts: a drone resting on a surface (the takeoff
/// hold snaps it to the ground) has its origin on it, and a trace from there hits where it
/// starts.
const PROBE_ABOVE_CM: f32 = 10.0;

/// The first and the lowest surface under a drone at `drone_z` (or within
/// [`PROBE_ABOVE_CM`] above its origin: the one it rests on).
fn ground_under(drone_z: f32, hit_below: impl FnMut(f32) -> Option<f32>) -> Option<(f32, f32)> {
    surfaces(drone_z + PROBE_ABOVE_CM, hit_below)
}

/// The first and the lowest surface going down from `start_z`; `hit_below(z)` traces down
/// from `z`. A hit that is not below its start (a trace starting inside a solid) is no
/// surface and ends the descent.
fn surfaces(start_z: f32, mut hit_below: impl FnMut(f32) -> Option<f32>) -> Option<(f32, f32)> {
    let mut from = start_z;
    let mut found: Option<(f32, f32)> = None;
    for _ in 0..GROUND_LAYERS {
        let Some(z) = hit_below(from).filter(|z| *z <= from - 0.5) else {
            break;
        };
        found = Some((found.map_or(z, |(first, _)| first), z));
        from = z - 1.0;
    }
    found
}

/// Z of the first surface hit going down from `from` to `bottom`, ignoring `ignore`.
fn trace_down(
    ue: &Ue,
    world: UObjectPtr,
    ignore: &[UObjectPtr],
    from: [f32; 3],
    bottom: f32,
) -> Option<f32> {
    let ignore: Vec<usize> = ignore.iter().map(|a| a.0).collect();
    let call = static_call(ue, "KismetSystemLibrary", "LineTraceSingle", |c| {
        c.set("WorldContextObject", world.0)
            .set("Start", from)
            .set("End", [from[0], from[1], bottom])
            .set("TraceChannel", 0u8)
            .set("bTraceComplex", true)
            .set("ActorsToIgnore", TArrayRaw::of(&ignore))
            .set("DrawDebugType", 0u8)
            .set("bIgnoreSelf", true);
    })?;
    if !call.get::<bool>("ReturnValue")? {
        return None;
    }
    let hit = call.get_bytes("OutHit")?;
    let k = ue.find_path("/Script/Engine.HitResult")?;
    let off = ue.property_offset(k, "ImpactPoint")?;
    let z = hit.get(off + 8..off + 12)?;
    Some(f32::from_le_bytes(z.try_into().ok()?)).filter(|z| z.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn moving() -> BodyMove {
        BodyMove {
            body: 1,
            pos_cm: [100.0, 0.0, 0.0],
            rot_xyzw: [0.0, 0.0, 0.0, 1.0],
            vel_cm_s: [1000.0, 0.0, 0.0],
            teleport: 0,
        }
    }

    #[test]
    fn extrapolation_clamped() {
        let m = moving();
        assert_eq!(extrapolate(&m, 0.05), [150.0, 0.0, 0.0]);
        assert_eq!(
            extrapolate(&m, 3.0),
            [200.0, 0.0, 0.0],
            "after a pause: 0.1 s at most"
        );
        assert_eq!(extrapolate(&m, -1.0), [100.0, 0.0, 0.0]);
    }

    #[test]
    fn teleport_rules() {
        let m = moving();
        assert!(needs_teleport(
            &BodyMove { teleport: 1, ..m },
            m.pos_cm,
            m.pos_cm
        ));
        assert!(needs_teleport(&m, m.pos_cm, [-500.0, 0.0, 0.0]));
        assert!(!needs_teleport(&m, m.pos_cm, [80.0, 0.0, 0.0]));
    }

    /// The review's car: extrapolated 6 m ahead of its last pose during a stall of GTA, it is
    /// where it should be, not pulled back to that pose (and swept forward again).
    #[test]
    fn fast_car_is_not_pulled_back() {
        let m = BodyMove {
            body: 1,
            pos_cm: [0.0; 3],
            rot_xyzw: [0.0, 0.0, 0.0, 1.0],
            vel_cm_s: [6000.0, 0.0, 0.0],
            teleport: 0,
        };
        let target = extrapolate(&m, MAX_EXTRAPOLATION_S);
        assert!(!needs_teleport(&m, target, [600.0, 0.0, 0.0]));
    }

    #[test]
    fn build_budget_respected() {
        let mut q = BuildQueue::default();
        for b in 0..10 {
            q.push(b);
        }
        let clock = Cell::new(Duration::ZERO);
        let built = q.run(
            BUILD_BUDGET,
            || clock.get(),
            |_| {
                clock.set(clock.get() + Duration::from_millis(1));
                true
            },
        );
        assert_eq!(built, 4);
        assert_eq!(q.len(), 6);
    }

    #[test]
    fn one_build_even_over_budget() {
        let mut q = BuildQueue::default();
        q.push(1);
        q.push(2);
        let built = q.run(Duration::ZERO, || Duration::from_secs(1), |_| true);
        assert_eq!(built, 1, "a slow frame still makes progress");
    }

    #[test]
    fn surfaces_down_to_the_lowest() {
        // a roof at 5 m, a floor at 3 m, the ground at 0
        let hits = [500.0, 300.0, 0.0];
        let found = surfaces(1000.0, |from| hits.iter().copied().find(|h| *h < from));
        assert_eq!(found, Some((500.0, 0.0)));
        assert_eq!(surfaces(1000.0, |_| None), None);
    }

    /// The takeoff hold snaps the drone to the ground: its origin rests on the surface. A trace
    /// from there hits where it starts, which reads as "inside a solid": the ground was never
    /// found and the drone was let go after 5 s (seen in GTA: the drone at -10 cm, no floor).
    #[test]
    fn ground_found_under_a_drone_resting_on_it() {
        let ground = -10.27;
        let hit = |from: f32| (from >= ground).then_some(ground);
        assert_eq!(ground_under(ground, hit), Some((ground, ground)));
        assert_eq!(ground_under(ground + 40.0, hit), Some((ground, ground)));
    }

    #[test]
    fn trace_starting_inside_a_solid_stops() {
        // inside the sea box, a trace hits where it starts: no endless 1 cm steps
        let mut calls = 0;
        let found = surfaces(1000.0, |from| {
            calls += 1;
            Some(if from > 0.0 { 0.0 } else { from })
        });
        assert_eq!(found, Some((0.0, 0.0)));
        assert_eq!(calls, 2);
    }

    #[test]
    fn landing_clears_the_bodies_not_the_meshes() {
        use crate::ue::fake::Fake;
        use crate::ue::layout::{BUILD_26145167, UE427};
        let mut f = Fake::new();
        let arr = f.object_array(&[]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        let mut city = City::default();
        let tri = MeshData {
            vertices_cm: vec![[0.0; 3], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        };
        city.define(7, &tri);
        city.place(&ue, 1, 7, [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        city.place(&ue, 2, 7, [500.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
        city.clear_bodies(&ue);
        assert!(city.is_empty());
        assert_eq!(city.waiting(), 0);
        assert!(
            city.has_mesh(7),
            "the next flight places its bodies with the same meshes"
        );
    }

    #[test]
    fn level_change_forgets_everything() {
        use crate::ue::fake::Fake;
        use crate::ue::layout::{BUILD_26145167, UE427};
        let mut f = Fake::new();
        let arr = f.object_array(&[]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        let mut city = City::default();
        let quad = MeshData {
            vertices_cm: vec![[0.0; 3], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        };
        city.define(7, &quad);
        city.place(&ue, 1, 7, [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(city.waiting(), 1);
        city.forget();
        assert!(city.is_empty());
        assert_eq!(
            city.waiting(),
            0,
            "nothing left to build from the old level"
        );
        assert!(
            !city.has_mesh(7),
            "GTA defines its meshes again: no copy left behind"
        );
    }

    #[test]
    fn removed_bodies_are_not_built() {
        let mut q = BuildQueue::default();
        q.push(1);
        q.push(2);
        q.push(1);
        q.remove(1);
        let mut seen = Vec::new();
        q.run(
            BUILD_BUDGET,
            || Duration::ZERO,
            |b| {
                seen.push(b);
                true
            },
        );
        assert_eq!(seen, [2], "removed, and never queued twice");
    }
}
