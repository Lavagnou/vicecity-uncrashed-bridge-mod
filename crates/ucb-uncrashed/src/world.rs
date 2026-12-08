// SPDX-License-Identifier: GPL-3.0-or-later
//! The flight world: level, collision-free scenery, procedural shapes coming from the client.

use crate::ue::call::{Call, FTransform, TArrayRaw, fstring};
use crate::ue::{UObjectPtr, Ue, mem};
use std::collections::HashMap;
use ucb_proto::{ShapeDesc, ShapeKind};

/// Phase 1 flight level (notes § 2) and its world once loaded.
pub const LEVEL: &str = "Hangar";
pub const LEVEL_WORLD: &str = "/Game/LEVELS/Hangar.Hangar";

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(u: [f32; 3], v: [f32; 3]) -> [f32; 3] {
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

/// Box with half-extents `half_cm`, centered on the origin: 8 vertices, 12 triangles. Unreal's
/// winding (notes § 8): for each triangle `(a, b, c)`, `(c - a) × (b - a)` points outward.
pub fn box_mesh(half_cm: [f32; 3]) -> (Vec<[f32; 3]>, Vec<i32>) {
    let s = |i: usize, bit: usize, h: f32| if i & (1 << bit) != 0 { h } else { -h };
    let v: Vec<[f32; 3]> = (0..8)
        .map(|i| {
            [
                s(i, 0, half_cm[0]),
                s(i, 1, half_cm[1]),
                s(i, 2, half_cm[2]),
            ]
        })
        .collect();
    let mut idx = Vec::with_capacity(36);
    for axis in 0..3 {
        let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
        for side in 0..2usize {
            let corner = |su: usize, sw: usize| ((side << axis) | (su << u) | (sw << w)) as i32;
            let q = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
            let outward = if side == 1 { 1.0 } else { -1.0 };
            for (a, b, c) in [(q[0], q[1], q[2]), (q[0], q[2], q[3])] {
                let n = cross(
                    sub(v[c as usize], v[a as usize]),
                    sub(v[b as usize], v[a as usize]),
                );
                if n[axis] * outward > 0.0 {
                    idx.extend([a, b, c]);
                } else {
                    idx.extend([a, c, b]);
                }
            }
        }
    }
    (v, idx)
}

/// Opens level `name` (`UGameplayStatics::OpenLevel`); the change happens over the next frames.
pub fn open_level(ue: &Ue, world: UObjectPtr, name: &str) -> bool {
    let text = fstring(name);
    let Some(conv) = static_call(ue, "KismetStringLibrary", "Conv_StringToName", |c| {
        c.set("inString", TArrayRaw::of(&text));
    }) else {
        return false;
    };
    let Some(fname) = conv.get::<u64>("ReturnValue") else {
        return false;
    };
    static_call(ue, "GameplayStatics", "OpenLevel", |c| {
        c.set("WorldContextObject", world.0)
            .set("LevelName", fname)
            .set("bAbsolute", true)
            .set("Options", TArrayRaw::default());
    })
    .is_some()
}

/// Calls static function `func` of native class `class` in `/Script/Engine`; returns the call
/// made (to read its outputs).
pub fn static_call<'a>(
    ue: &'a Ue,
    class: &str,
    func: &str,
    fill: impl FnOnce(&mut Call<'a>),
) -> Option<Call<'a>> {
    let cdo = ue.find_path(&format!("/Script/Engine.Default__{class}"))?;
    let mut call = Call::new(ue, ue.find_class(class)?, func)?;
    fill(&mut call);
    // SAFETY: game thread; parameters written by name.
    unsafe { call.invoke(cdo) }.then_some(call)
}

/// Calls method `func` of `obj`.
pub fn method<'a>(
    ue: &'a Ue,
    obj: UObjectPtr,
    func: &str,
    fill: impl FnOnce(&mut Call<'a>),
) -> Option<Call<'a>> {
    let mut call = Call::new(ue, ue.class_of(obj)?, func)?;
    fill(&mut call);
    // SAFETY: game thread; parameters written by name; `obj` read alive in the object array.
    unsafe { call.invoke(obj) }.then_some(call)
}

/// Removes the scenery collisions of `world`: `SetCollisionEnabled(NoCollision)` on every
/// `PrimitiveComponent` of an actor in the world, except the actors in `keep` and those they own.
/// Returns the number of components affected.
pub fn disable_collisions(ue: &Ue, world: UObjectPtr, keep: &[UObjectPtr]) -> usize {
    let (Some(prim), Some(actor)) = (ue.find_class("PrimitiveComponent"), ue.find_class("Actor"))
    else {
        return 0;
    };
    let owner_off = ue.property_offset(actor, "Owner");
    let kept = |a: UObjectPtr| {
        keep.contains(&a)
            || owner_off
                .and_then(|o| mem::ptr(a.0 + o))
                .is_some_and(|owner| keep.contains(&UObjectPtr(owner)))
    };
    let mut n = 0;
    for c in ue.all_of(prim) {
        let Some(a) = ue.outer_of(c) else { continue };
        // components of actors in this world only (not the class templates)
        let in_world =
            ue.is_a(a, actor) && ue.outer_of(a).and_then(|level| ue.outer_of(level)) == Some(world);
        if !in_world || kept(a) {
            continue;
        }
        if method(ue, c, "SetCollisionEnabled", |call| {
            call.set("NewType", 0u8);
        })
        .is_some()
        {
            n += 1;
        }
    }
    n
}

/// The shapes sent by the client, each carried by a bridge actor.
/// An actor whose root is a `ProceduralMeshComponent` of these triangles, with collision (complex
/// as simple, default profile), at this place; its collision cooked asynchronously if asked
/// (re-notes § 8). Returns the actor and its mesh component; on failure, nothing is left behind.
pub fn spawn_mesh_body(
    ue: &Ue,
    world: UObjectPtr,
    verts: &[[f32; 3]],
    tris: &[i32],
    pos_cm: [f32; 3],
    rot_xyzw: [f32; 4],
    async_cooking: bool,
) -> Option<(UObjectPtr, UObjectPtr)> {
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
    let built = (|| {
        static_call(ue, "GameplayStatics", "FinishSpawningActor", |c| {
            c.set("Actor", actor.0)
                .set("SpawnTransform", FTransform::IDENTITY);
        })?;
        // root component: its relative transform is its place in the world
        let add = method(ue, actor, "AddComponentByClass", |c| {
            c.set("Class", mesh_class.0)
                .set("bManualAttachment", false)
                .set("RelativeTransform", FTransform::new(pos_cm, rot_xyzw))
                .set("bDeferredFinish", false);
        })?;
        let mesh = UObjectPtr(add.get::<usize>("ReturnValue").filter(|&p| p != 0)?);
        if async_cooking {
            crate::flight_settings::write_bool(ue, mesh, "bUseAsyncCooking", true);
        }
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
        Some(mesh)
    })();
    match built {
        Some(mesh) => Some((actor, mesh)),
        None => {
            method(ue, actor, "K2_DestroyActor", |_| {});
            None
        }
    }
}

#[derive(Default)]
pub struct Shapes {
    actors: HashMap<u32, UObjectPtr>,
}

impl Shapes {
    pub fn actors(&self) -> Vec<UObjectPtr> {
        self.actors.values().copied().collect()
    }

    /// Forgets the shapes (level change: their actors are destroyed by Unreal).
    pub fn forget(&mut self) {
        self.actors.clear();
    }

    pub fn add(&mut self, ue: &Ue, world: UObjectPtr, s: &ShapeDesc) -> bool {
        self.remove(ue, s.id);
        let ShapeKind::Box { half_cm } = s.kind;
        let (verts, tris) = box_mesh(half_cm);
        match spawn_mesh_body(ue, world, &verts, &tris, s.pos_cm, s.rot_xyzw, false) {
            Some((actor, _)) => {
                self.actors.insert(s.id, actor);
                true
            }
            None => {
                crate::log!("shape {} not created", s.id);
                false
            }
        }
    }

    pub fn remove(&mut self, ue: &Ue, id: u32) {
        if let Some(a) = self.actors.remove(&id) {
            method(ue, a, "K2_DestroyActor", |_| {});
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
    }

    fn cross(u: [f32; 3], v: [f32; 3]) -> [f32; 3] {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    #[test]
    fn box_closed_and_oriented() {
        let (v, idx) = box_mesh([100., 50., 25.]);
        assert_eq!(v.len(), 8);
        assert_eq!(idx.len(), 36);
        for p in &v {
            assert_eq!([p[0].abs(), p[1].abs(), p[2].abs()], [100., 50., 25.]);
        }
        assert!(idx.iter().all(|&i| (0..8).contains(&i)));
        for t in idx.chunks(3) {
            let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
            let n = cross(sub(c, a), sub(b, a));
            let center = [
                (a[0] + b[0] + c[0]) / 3.,
                (a[1] + b[1] + c[1]) / 3.,
                (a[2] + b[2] + c[2]) / 3.,
            ];
            let dot = n[0] * center[0] + n[1] * center[1] + n[2] * center[2];
            assert!(dot > 0.0, "triangle {t:?} faces inward");
        }
    }
}
