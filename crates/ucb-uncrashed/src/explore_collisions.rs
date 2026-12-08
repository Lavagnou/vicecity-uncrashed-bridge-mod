// SPDX-License-Identifier: GPL-3.0-or-later
//! Development probe (`collisions` in `ucb-explore.txt`): what Unreal offers for the shapes
//! coming from GTA, measured in flight before the design is settled.
//! - time to build the collision of a triangle mesh (2 000, 20 000, 100 000 triangles), and
//!   whether asynchronous cooking keeps the frame short;
//! - a convex hull (a faceted sphere) as simple collision: a trace beside its top finds the
//!   sphere's height, not a box's;
//! - a rising platform, moved teleported then as a kinematic target: does the drone keep the
//!   platform's speed (thrown up when it stops) only in the second case?
//!
//! Results in `ucb-explore-collisions.txt`, next to the bridge.

use crate::ue::call::{FTransform, TArrayRaw};
use crate::ue::{UObjectPtr, Ue};
use crate::world::{method, static_call};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

/// Platform: half size (cm), resting centre (its top 2 cm under the ground's top, z = 0).
const PLATFORM_HALF_CM: [f32; 3] = [60., 60., 10.];
const PLATFORM_REST_Z_CM: f32 = -12.;
/// Rise: 3 m/s for 0.4 s (a drone keeping that speed rises 46 cm more after the stop).
const RISE_CM_S: f32 = 300.;
const RISE_MS: u64 = 400;

/// Sphere hull: radius and centre (cm), away from the drone.
const SPHERE_RADIUS_CM: f32 = 100.;
const SPHERE_CENTRE_CM: [f32; 3] = [2000., 0., 100.];

#[derive(Default)]
pub struct CollisionProbe {
    dir: PathBuf,
    log: String,
    step: u8,
    platform: Option<UObjectPtr>,
    async_mesh: Option<[f32; 3]>,
    /// Rise under way: (start, teleported).
    rise: Option<(u64, bool)>,
    /// Side wall and when it started.
    wall: Option<UObjectPtr>,
    push: Option<u64>,
    /// After a rise: (end, resting drone z at the stop, highest drone z since).
    watch: Option<(u64, f32, f32)>,
}

impl CollisionProbe {
    #[must_use]
    pub fn new(dir: PathBuf) -> CollisionProbe {
        CollisionProbe {
            dir,
            ..CollisionProbe::default()
        }
    }

    /// `t` ms into the flight.
    pub fn tick(&mut self, ue: &Ue, t: u64, world: UObjectPtr, pawn: UObjectPtr) {
        self.motion(ue, t, pawn);
        let due = [3000, 5000, 6000, 9000, 10000, 13000, 16000];
        let Some(&at) = due.get(usize::from(self.step)) else {
            return;
        };
        if t < at {
            return;
        }
        let _ = writeln!(self.log, "\n=== step {} at {t} ms", self.step);
        match self.step {
            0 => {
                self.cooking(ue, world);
                self.sphere(ue, world);
                self.platform = spawn_mesh(
                    ue,
                    world,
                    &box_mesh(PLATFORM_HALF_CM),
                    [0., 0., PLATFORM_REST_Z_CM],
                );
                let _ = writeln!(self.log, "platform: {}", describe(ue, self.platform));
                if let Some(r) = self.platform.and_then(|p| root(ue, p)) {
                    let ok = method(ue, r, "SetMobility", |c| {
                        c.set("NewMobility", 2u8);
                    })
                    .is_some();
                    let _ = writeln!(
                        self.log,
                        "SetMobility(Movable) {ok}: {}",
                        describe(ue, self.platform)
                    );
                }
            }
            1 => {
                let [x, y, z] = SPHERE_CENTRE_CM;
                for dy in [0., 50., 70., 90.] {
                    let hit = trace_down(ue, world, [x, y + dy, z + 500.], false);
                    let hit = format!(
                        "{hit}
   "
                    );
                    let sphere = z + (SPHERE_RADIUS_CM.powi(2) - dy * dy).sqrt();
                    let _ = writeln!(
                        self.log,
                        "simple trace on the hull at dy={dy} cm: {hit} (sphere {sphere:.1}, box {:.1})",
                        z + SPHERE_RADIUS_CM
                    );
                }
                if let Some([x, y, z]) = self.async_mesh {
                    let hit = trace_down(ue, world, [x, y, z + 1000.], true);
                    let _ = writeln!(self.log, "complex trace on the async mesh: {hit}");
                }
            }
            2 => {
                let mut dump = String::new();
                for name in ["DronePhysics", "OldPhysics"] {
                    let c = ue
                        .class_of(pawn)
                        .and_then(|k| ue.property_offset(k, name))
                        .and_then(|o| crate::ue::mem::read::<usize>(pawn.0 + o))
                        .filter(|&p| p != 0);
                    let _ = writeln!(dump, "=== {name}: {c:?}");
                    if let Some(c) = c {
                        crate::explore::describe_object(ue, &mut dump, UObjectPtr(c));
                    }
                }
                let _ = std::fs::write(self.dir.join("ucb-explore-drone-physics.txt"), &dump);
                let _ = writeln!(
                    self.log,
                    "drone: {}",
                    physics_state(ue, pawn, self.platform)
                );
                wake(ue, pawn);
                let _ = writeln!(
                    self.log,
                    "after SimuPhysics: {}",
                    physics_state(ue, pawn, self.platform)
                );
                self.rise = Some((t, true));
            }
            3 => {
                // back under the ground, teleported: the drone falls back
                self.move_platform(ue, PLATFORM_REST_Z_CM, true);
            }
            4 => {
                let _ = writeln!(
                    self.log,
                    "drone: {}",
                    physics_state(ue, pawn, self.platform)
                );
                wake(ue, pawn);
                self.rise = Some((t, false));
            }
            5 => {
                // a wall coming from the side at the drone's height, as a kinematic target
                self.wall = spawn_mesh(ue, world, &box_mesh([10., 60., 30.]), [-100., 0., 30.]);
                let _ = writeln!(self.log, "wall: {}", describe(ue, self.wall));
                wake(ue, pawn);
                self.push = Some(t);
            }
            _ => {
                let _ = std::fs::write(self.dir.join("ucb-explore-collisions.txt"), &self.log);
                crate::log!("explore: collisions written");
            }
        }
        self.step += 1;
    }

    fn motion(&mut self, ue: &Ue, t: u64, pawn: UObjectPtr) {
        let z = actor_z(ue, pawn);
        if let Some(start) = self.push {
            let dt = (t - start).min(800);
            let x = -100. + RISE_CM_S * dt as f32 / 1000.;
            if let Some(r) = self.wall.and_then(|w| root(ue, w)) {
                method(ue, r, "K2_SetWorldLocation", |c| {
                    c.set("NewLocation", [x, 0f32, 30.])
                        .set("bSweep", false)
                        .set("bTeleport", false);
                });
            }
            let p = method(ue, pawn, "K2_GetActorLocation", |_| {})
                .and_then(|c| c.get::<[f32; 3]>("ReturnValue"));
            let _ = writeln!(self.log, "  {} ms wall x {x:.1} drone at {p:?}", t - start);
            if t - start >= 1500 {
                self.push = None;
            }
        }
        if let Some((start, teleport)) = self.rise {
            let dt = (t - start).min(RISE_MS);
            let top = PLATFORM_REST_Z_CM + RISE_CM_S * dt as f32 / 1000.;
            self.move_platform(ue, top, teleport);
            let r = self.platform.and_then(|p| root(ue, p));
            let v = r.and_then(|r| {
                method(ue, r, "GetPhysicsLinearVelocity", |c| {
                    c.set("BoneName", 0u64);
                })
                .and_then(|c| c.get::<[f32; 3]>("ReturnValue"))
            });
            let at = r.and_then(|r| component_location(ue, r));
            let _ = writeln!(
                self.log,
                "  {} ms teleport={teleport} platform wanted z {top:.1} at {at:?} velocity {v:?} drone z {z:?}",
                t - start
            );
            if t - start >= RISE_MS {
                self.rise = None;
                let z = z.unwrap_or(f32::NAN);
                self.watch = Some((t, z, z));
                let _ = writeln!(self.log, "stopped (teleport={teleport}), drone z {z:.1}");
            }
        }
        if let Some((end, rest, high)) = self.watch.as_mut() {
            if let Some(z) = z {
                *high = high.max(z);
            }
            if t - *end >= 1500 {
                let _ = writeln!(
                    self.log,
                    "drone rose {:.1} cm above its height at the stop (kept speed: ~46)",
                    *high - *rest
                );
                self.watch = None;
            }
        }
    }

    fn move_platform(&self, ue: &Ue, centre_z: f32, teleport: bool) {
        let Some(root) = self.platform.and_then(|p| root(ue, p)) else {
            return;
        };
        method(ue, root, "K2_SetWorldLocation", |c| {
            c.set("NewLocation", [0f32, 0., centre_z])
                .set("bSweep", false)
                .set("bTeleport", teleport);
        });
    }

    fn cooking(&mut self, ue: &Ue, world: UObjectPtr) {
        for (i, (n, asynchronous)) in [(32, false), (100, false), (224, false), (224, true)]
            .into_iter()
            .enumerate()
        {
            let (verts, tris) = grid(n, 5000.);
            let at = [30000. + 20000. * i as f32, 0., 0.];
            let start = Instant::now();
            let ok = spawn_with(ue, world, &verts, &tris, at, |mesh| {
                if asynchronous {
                    set_bool(ue, mesh, "bUseAsyncCooking", true);
                }
            });
            let _ = writeln!(
                self.log,
                "{} triangles, async={asynchronous}: built={} in {:.1} ms",
                tris.len() / 3,
                ok.is_some(),
                start.elapsed().as_secs_f64() * 1000.
            );
            let _ = writeln!(self.log, "  {}", describe(ue, ok));
            if asynchronous && ok.is_some() {
                self.async_mesh = Some(at);
            }
        }
    }

    fn sphere(&mut self, ue: &Ue, world: UObjectPtr) {
        let hull = sphere_points(SPHERE_RADIUS_CM, 4, 8);
        let start = Instant::now();
        let ok = spawn_with(ue, world, &[], &[], SPHERE_CENTRE_CM, |mesh| {
            set_bool(ue, mesh, "bUseComplexAsSimpleCollision", false);
            let added = method(ue, mesh, "AddCollisionConvexMesh", |c| {
                c.set("ConvexVerts", TArrayRaw::of(&hull));
            });
            let _ = writeln!(self.log, "convex hull added: {}", added.is_some());
        });
        let _ = writeln!(self.log, "sphere actor: {}", describe(ue, ok));
        let _ = writeln!(
            self.log,
            "sphere hull ({} points): {} in {:.1} ms",
            hull.len(),
            ok.is_some(),
            start.elapsed().as_secs_f64() * 1000.
        );
    }
}

fn set_bool(ue: &Ue, obj: UObjectPtr, name: &str, v: bool) {
    let ok = crate::flight_settings::write_bool(ue, obj, name, v);
    crate::log!("explore: {name} = {v}: {ok}");
}

fn actor_z(ue: &Ue, a: UObjectPtr) -> Option<f32> {
    method(ue, a, "K2_GetActorLocation", |_| {})
        .and_then(|c| c.get::<[f32; 3]>("ReturnValue"))
        .map(|p| p[2])
}

/// Highest hit z of a vertical trace from `from` down 20 m (visibility channel).
/// The drone's root: simulated? awake? its object type, and how it answers the platform's.
fn physics_state(ue: &Ue, pawn: UObjectPtr, platform: Option<UObjectPtr>) -> String {
    let Some(r) = root(ue, pawn) else {
        return "no root".into();
    };
    let ask = |name: &str| {
        method(ue, r, name, |c| {
            c.set("BoneName", 0u64);
        })
        .and_then(|c| c.get::<bool>("ReturnValue"))
    };
    let simulating = ask("IsSimulatingPhysics");
    let awake =
        method(ue, r, "IsAnyRigidBodyAwake", |_| {}).and_then(|c| c.get::<bool>("ReturnValue"));
    let kind = |c: UObjectPtr| {
        method(ue, c, "GetCollisionObjectType", |_| {}).and_then(|c| c.get::<u8>("ReturnValue"))
    };
    let enabled =
        method(ue, r, "GetCollisionEnabled", |_| {}).and_then(|c| c.get::<u8>("ReturnValue"));
    let platform_kind = platform.and_then(|p| root(ue, p)).and_then(kind);
    let response = platform_kind.and_then(|k| {
        method(ue, r, "GetCollisionResponseToChannel", |c| {
            c.set("Channel", k);
        })
        .and_then(|c| c.get::<u8>("ReturnValue"))
    });
    let components: Vec<String> = method(ue, pawn, "K2_GetComponentsByClass", |c| {
        c.set(
            "ComponentClass",
            ue.find_class("PrimitiveComponent").map_or(0, |k| k.0),
        );
    })
    .and_then(|c| c.get::<TArrayRaw>("ReturnValue"))
    .map(|a| {
        (0..a.num.max(0) as usize)
            .filter_map(|i| crate::ue::mem::read::<usize>(a.data + 8 * i))
            .map(|p| {
                let p = UObjectPtr(p);
                let sim = method(ue, p, "IsSimulatingPhysics", |c| {
                    c.set("BoneName", 0u64);
                })
                .and_then(|c| c.get::<bool>("ReturnValue"));
                format!(
                    "{} sim={sim:?} type={:?}",
                    ue.name_of(p).unwrap_or_default(),
                    kind(p)
                )
            })
            .collect()
    })
    .unwrap_or_default();
    format!(
        "root {} simulating {simulating:?} awake {awake:?} collision {enabled:?} type {:?}, platform type {platform_kind:?} answered {response:?}; components [{}]",
        ue.full_name(r),
        kind(r),
        components.join(", ")
    )
}

/// Uncrashed simulates its drone only in flight (`SimuPhysics`): turned on here, as when armed.
fn wake(ue: &Ue, pawn: UObjectPtr) {
    let ok = method(ue, pawn, "SimuPhysics", |c| {
        c.set("bSimulate", true);
    })
    .is_some();
    crate::log!("explore: SimuPhysics(true) {ok}");
    if let Some(r) = root(ue, pawn) {
        method(ue, r, "WakeAllRigidBodies", |_| {});
    }
}

fn root(ue: &Ue, actor: UObjectPtr) -> Option<UObjectPtr> {
    method(ue, actor, "K2_GetRootComponent", |_| {})
        .and_then(|c| c.get::<usize>("ReturnValue"))
        .filter(|&r| r != 0)
        .map(UObjectPtr)
}

fn component_location(ue: &Ue, c: UObjectPtr) -> Option<[f32; 3]> {
    method(ue, c, "K2_GetComponentLocation", |_| {}).and_then(|c| c.get::<[f32; 3]>("ReturnValue"))
}

/// An actor's root component: its class, mobility byte, world location.
fn describe(ue: &Ue, actor: Option<UObjectPtr>) -> String {
    let Some(a) = actor else {
        return "no actor".into();
    };
    let Some(r) = root(ue, a) else {
        return format!("{} without root", ue.full_name(a));
    };
    let mobility = ue
        .class_of(r)
        .and_then(|k| ue.property_offset(k, "Mobility"))
        .and_then(|o| crate::ue::mem::read::<u8>(r.0 + o));
    format!(
        "root {} mobility {mobility:?} at {:?}",
        ue.full_name(r),
        component_location(ue, r)
    )
}

fn trace_down(ue: &Ue, world: UObjectPtr, from: [f32; 3], complex: bool) -> String {
    match trace_raw(ue, world, from, complex) {
        Some(s) => s,
        None => "call failed".into(),
    }
}

fn trace_raw(ue: &Ue, world: UObjectPtr, from: [f32; 3], complex: bool) -> Option<String> {
    let to = [from[0], from[1], from[2] - 2000.];
    let call = static_call(ue, "KismetSystemLibrary", "LineTraceSingle", |c| {
        c.set("WorldContextObject", world.0)
            .set("Start", from)
            .set("End", to)
            .set("TraceChannel", 0u8)
            .set("bTraceComplex", complex)
            .set("ActorsToIgnore", TArrayRaw::default())
            .set("DrawDebugType", 0u8)
            .set("bIgnoreSelf", true);
    })?;
    let hit_any = call.get::<bool>("ReturnValue");
    let hit = call.get_bytes("OutHit")?;
    let k = ue.find_path("/Script/Engine.HitResult");
    let off = k.and_then(|k| ue.property_offset(k, "ImpactPoint"));
    let floats: Vec<String> = hit
        .as_chunks::<4>()
        .0
        .iter()
        .take(24)
        .map(|b| format!("{:.1}", f32::from_le_bytes(*b)))
        .collect();
    Some(format!(
        "returned {hit_any:?}, {} bytes, ImpactPoint at {off:?}, floats [{}]",
        hit.len(),
        floats.join(" ")
    ))
}

fn spawn_mesh(
    ue: &Ue,
    world: UObjectPtr,
    mesh: &(Vec<[f32; 3]>, Vec<i32>),
    at: [f32; 3],
) -> Option<UObjectPtr> {
    spawn_with(ue, world, &mesh.0, &mesh.1, at, |_| {})
}

/// An actor at `at` whose root is a procedural mesh; `before` runs on the component before its
/// section (if any) is created.
fn spawn_with(
    ue: &Ue,
    world: UObjectPtr,
    verts: &[[f32; 3]],
    tris: &[i32],
    at: [f32; 3],
    before: impl FnOnce(UObjectPtr),
) -> Option<UObjectPtr> {
    let actor_class = ue.find_class("Actor")?;
    let mesh_class = ue.find_class("ProceduralMeshComponent")?;
    let spawn = static_call(
        ue,
        "GameplayStatics",
        "BeginDeferredActorSpawnFromClass",
        |c| {
            c.set("WorldContextObject", world.0)
                .set("ActorClass", actor_class.0)
                .set("SpawnTransform", FTransform::IDENTITY)
                .set("CollisionHandlingOverride", 1u8)
                .set("Owner", 0usize);
        },
    )?;
    let actor = UObjectPtr(spawn.get::<usize>("ReturnValue").filter(|&p| p != 0)?);
    static_call(ue, "GameplayStatics", "FinishSpawningActor", |c| {
        c.set("Actor", actor.0)
            .set("SpawnTransform", FTransform::IDENTITY);
    })?;
    let add = method(ue, actor, "AddComponentByClass", |c| {
        c.set("Class", mesh_class.0)
            .set("bManualAttachment", false)
            .set("RelativeTransform", FTransform::new(at, [0., 0., 0., 1.]))
            .set("bDeferredFinish", false);
    })?;
    let mesh = UObjectPtr(add.get::<usize>("ReturnValue").filter(|&p| p != 0)?);
    before(mesh);
    if !tris.is_empty() {
        method(ue, mesh, "CreateMeshSection", |c| {
            c.set("SectionIndex", 0i32)
                .set("Vertices", TArrayRaw::of(verts))
                .set("Triangles", TArrayRaw::of(tris))
                .set("Normals", TArrayRaw::default())
                .set("UV0", TArrayRaw::default())
                .set("VertexColors", TArrayRaw::default())
                .set("Tangents", TArrayRaw::default())
                .set("bCreateCollision", true);
        })?;
    }
    Some(actor)
}

fn box_mesh(half: [f32; 3]) -> (Vec<[f32; 3]>, Vec<i32>) {
    crate::world::box_mesh(half)
}

/// An `n`×`n` grid of `size` cm, gently waved, solid upwards.
fn grid(n: usize, size: f32) -> (Vec<[f32; 3]>, Vec<i32>) {
    let step = size / n as f32;
    let mut verts = Vec::with_capacity((n + 1) * (n + 1));
    for j in 0..=n {
        for i in 0..=n {
            let (x, y) = (i as f32 * step, j as f32 * step);
            verts.push([x, y, 50. * (x * 0.01).sin() * (y * 0.013).cos()]);
        }
    }
    let at = |i: usize, j: usize| (j * (n + 1) + i) as i32;
    let mut tris = Vec::with_capacity(n * n * 6);
    for j in 0..n {
        for i in 0..n {
            let (p00, p10, p01, p11) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
            tris.extend([p00, p01, p10, p10, p01, p11]);
        }
    }
    (verts, tris)
}

/// Points of a sphere of radius `r`: poles plus `rings` × `per_ring`.
fn sphere_points(r: f32, rings: usize, per_ring: usize) -> Vec<[f32; 3]> {
    let mut p = vec![[0., 0., r], [0., 0., -r]];
    for k in 1..=rings {
        let lat = std::f32::consts::PI * (k as f32 / (rings + 1) as f32 - 0.5);
        for m in 0..per_ring {
            let lon = std::f32::consts::TAU * m as f32 / per_ring as f32;
            p.push([
                r * lat.cos() * lon.cos(),
                r * lat.cos() * lon.sin(),
                r * lat.sin(),
            ]);
        }
    }
    p
}
