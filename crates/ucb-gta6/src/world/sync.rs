// SPDX-License-Identifier: GPL-3.0-or-later
//! Sending the city to the bridge (phase 3): meshes through the pool, bodies as commands,
//! moving bodies through the moves table, a little every frame, never losing anything when the
//! ring or the pool is full.

use crate::adapter::Anchor;
use crate::bridge::Link;
use crate::world::city::{City, MeshKey};
use crate::world::motion::{Motion, Velocity};
use crate::world::shapes::Placement;
use crate::world::tessellate::{to_unreal_mesh, triangles};
use glam::{DMat3, DQuat, DVec3};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use ucb_proto::{BodyMove, Command, MAX_MESH_TRIANGLES, MAX_MOVES, MovesTable, PoolSpan};

/// City commands per frame at most: the ring (256 slots) is shared with the drone's inputs.
pub const COMMANDS_PER_FRAME: usize = 64;
/// A body that moved this recently is in the moves table.
pub const MOVED_RECENTLY_S: f64 = 1.0;
/// A jump stays flagged this long: the bridge, slower than the game, may miss a moves table.
pub const TELEPORT_HOLD: std::time::Duration = std::time::Duration::from_millis(100);

/// What the game thread hands over every frame.
#[derive(Clone, Debug)]
pub struct CityFrame {
    pub anchor: Anchor,
    pub city: Arc<City>,
    /// The objects' poses read this frame.
    pub poses: Vec<(u64, Placement)>,
    /// The drone, absolute (nearest bodies first).
    pub focus: DVec3,
    pub now: Instant,
}

/// Two frames are the same when they share the snapshot and the poses.
impl PartialEq for CityFrame {
    fn eq(&self, o: &CityFrame) -> bool {
        Arc::ptr_eq(&self.city, &o.city)
            && self.anchor == o.anchor
            && self.poses == o.poses
            && self.focus == o.focus
            && self.now == o.now
    }
}

/// A GTA placement as an Unreal pose relative to the takeoff anchor: cm, XYZW quaternion
/// (inverse of `adapter::unreal_to_game`). The placement's axes are taken as a rotation.
#[must_use]
pub fn body_pose(anchor: &Anchor, at: &Placement) -> ([f32; 3], [f32; 4]) {
    let back = DQuat::from_rotation_z(anchor.heading_deg.to_radians()).inverse();
    let local = back * (at.origin - anchor.origin_m);
    let cols = at.cols.map(|c| c.normalize_or_zero());
    let q = DQuat::from_mat3(&DMat3::from_cols(cols[0], cols[1], cols[2]));
    let q = if q.is_finite() { q } else { DQuat::IDENTITY };
    let m = (back * q).normalize();
    (
        [
            (local.x * 100.0) as f32,
            (-local.y * 100.0) as f32,
            (local.z * 100.0) as f32,
        ],
        [-m.x as f32, m.y as f32, -m.z as f32, m.w as f32],
    )
}

/// A GTA velocity (m/s) in Unreal's frame relative to the anchor (cm/s).
#[must_use]
pub fn body_velocity(anchor: &Anchor, v: DVec3) -> [f32; 3] {
    let local = DQuat::from_rotation_z(anchor.heading_deg.to_radians()).inverse() * v;
    [
        (local.x * 100.0) as f32,
        (-local.y * 100.0) as f32,
        (local.z * 100.0) as f32,
    ]
}

#[derive(Debug)]
struct Sent {
    /// The mesh the body was placed with (an object may change: recycled, ragdoll).
    mesh: MeshKey,
    at: Placement,
    /// Placed from an older anchor: placed again.
    stale: bool,
}

#[derive(Clone, Copy, Debug)]
struct Moved {
    last: Instant,
    vel_cm_s: [f32; 3],
    /// Flagged as a jump until then.
    teleport_until: Option<Instant>,
}

/// What the bridge was sent, and what is left to send.
#[derive(Debug)]
pub struct CitySync {
    anchor: Anchor,
    defined: HashSet<MeshKey>,
    skipped: HashSet<MeshKey>,
    /// A mesh written in the pool whose `DefineMesh` the ring refused: sent first next frame.
    pending: Option<(MeshKey, PoolSpan)>,
    placed: HashMap<u64, Sent>,
    motion: Motion,
    moved: HashMap<u64, Moved>,
    seq: u64,
    /// The game frame whose moves were last written.
    moves_of: Option<Instant>,
    /// A frame (time, snapshot) all sent: seen again, there is nothing to do.
    done: Option<(Instant, usize)>,
}

impl CitySync {
    #[must_use]
    pub fn new(anchor: Anchor) -> CitySync {
        CitySync {
            anchor,
            defined: HashSet::new(),
            skipped: HashSet::new(),
            pending: None,
            placed: HashMap::new(),
            motion: Motion::default(),
            moved: HashMap::new(),
            seq: 0,
            moves_of: None,
            done: None,
        }
    }

    /// A new flight: same meshes, every body placed again from the new anchor.
    pub fn set_anchor(&mut self, anchor: Anchor) {
        if anchor != self.anchor {
            self.anchor = anchor;
            self.done = None;
            for s in self.placed.values_mut() {
                s.stale = true;
            }
        }
    }

    /// End of a flight: the bridge clears its bodies (`ClearBodies`) and keeps the meshes.
    pub fn clear_bodies(&mut self) {
        self.done = None;
        self.placed.clear();
        self.motion = Motion::default();
        self.moved.clear();
        self.moves_of = None;
    }

    /// The bridge lost everything (level reloaded): everything is sent again.
    pub fn forget_all(&mut self) {
        self.done = None;
        self.defined.clear();
        self.pending = None;
        self.placed.clear();
        self.motion = Motion::default();
        self.moved.clear();
        self.moves_of = None;
    }

    /// One frame's worth of commands.
    pub fn step(&mut self, frame: &CityFrame, link: &dyn Link) {
        self.set_anchor(frame.anchor);
        // the client turns faster than the game: a frame all sent is not walked again
        let this = (frame.now, Arc::as_ptr(&frame.city) as usize);
        if self.done == Some(this) {
            return;
        }
        let mut budget = COMMANDS_PER_FRAME;
        let mut push = |c: Command| -> bool {
            if budget == 0 {
                return false;
            }
            let ok = link.push_quiet(c);
            if ok {
                budget -= 1;
            }
            ok
        };
        let poses: HashMap<u64, Placement> = frame.poses.iter().copied().collect();
        let wanted: HashMap<u64, (MeshKey, Placement)> = frame
            .city
            .statics
            .iter()
            .chain(&frame.city.objects)
            .map(|p| {
                (
                    p.body,
                    (p.mesh, poses.get(&p.body).copied().unwrap_or(p.at)),
                )
            })
            .collect();
        // what left
        let gone: Vec<u64> = self
            .placed
            .keys()
            .filter(|b| !wanted.contains_key(b))
            .copied()
            .collect();
        for body in gone {
            if !push(Command::RemoveBody { body }) {
                return;
            }
            self.placed.remove(&body);
            self.motion.forget(body);
            self.moved.remove(&body);
        }
        // a mesh still used by a placed body (not yet placed again with its new one) stays
        let used: HashSet<MeshKey> = wanted
            .values()
            .map(|(m, _)| *m)
            .chain(self.placed.values().map(|s| s.mesh))
            .collect();
        let unused: Vec<MeshKey> = self
            .defined
            .iter()
            .filter(|m| !used.contains(m))
            .copied()
            .collect();
        for mesh in unused {
            if !push(Command::ForgetMesh { mesh: mesh.0 }) {
                return;
            }
            self.defined.remove(&mesh);
        }
        if let Some((mesh, span)) = self.pending {
            if !push(Command::DefineMesh { mesh: mesh.0, span }) {
                return;
            }
            self.defined.insert(mesh);
            self.pending = None;
        }
        // what is new, placed from an older anchor or with another mesh, nearest first
        let mut todo: Vec<(f64, u64, MeshKey, Placement)> = wanted
            .iter()
            .filter(|(b, (m, _))| self.placed.get(b).is_none_or(|s| s.stale || s.mesh != *m))
            .map(|(b, (m, at))| ((at.origin - frame.focus).length(), *b, *m, *at))
            .collect();
        todo.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut complete = true;
        for (_, body, mesh, at) in todo {
            if self.skipped.contains(&mesh) {
                continue;
            }
            if !self.defined.contains(&mesh) {
                let Some(shapes) = frame.city.meshes.get(&mesh) else {
                    continue;
                };
                let data = to_unreal_mesh(&triangles(shapes));
                let finite = data.vertices_cm.iter().flatten().all(|x| x.is_finite());
                if data.triangles.len() > MAX_MESH_TRIANGLES as usize || !finite {
                    tracing::warn!(
                        mesh = mesh.0,
                        triangles = data.triangles.len(),
                        finite,
                        "city mesh skipped"
                    );
                    self.skipped.insert(mesh);
                    continue;
                }
                let Some(span) = link.write_mesh(&data.encode()) else {
                    complete = false;
                    break;
                };
                if !push(Command::DefineMesh { mesh: mesh.0, span }) {
                    self.pending = Some((mesh, span));
                    complete = false;
                    break;
                }
                self.defined.insert(mesh);
            }
            let (pos_cm, rot_xyzw) = body_pose(&self.anchor, &at);
            if !push(Command::PlaceBody {
                body,
                mesh: mesh.0,
                pos_cm,
                rot_xyzw,
            }) {
                complete = false;
                break;
            }
            self.motion.update(body, at.origin, frame.now);
            self.placed.insert(
                body,
                Sent {
                    mesh,
                    at,
                    stale: false,
                },
            );
        }
        // done once a pass had nothing left to send (a placement may leave a mesh to forget)
        if complete && self.pending.is_none() && budget == COMMANDS_PER_FRAME {
            self.done = Some(this);
        }
        // a game frame seen again: the bridge keeps extrapolating from its moves
        if self.moves_of != Some(frame.now) {
            self.moves_of = Some(frame.now);
            self.write_moves(frame, &poses, link);
        }
    }

    /// The bodies that moved during the last second, nearest first.
    fn write_moves(&mut self, frame: &CityFrame, poses: &HashMap<u64, Placement>, link: &dyn Link) {
        for (body, at) in poses {
            let Some(sent) = self.placed.get_mut(body) else {
                continue;
            };
            let changed = sent.at != *at;
            let recent = self.moved.get(body).is_some_and(|m| {
                frame.now.saturating_duration_since(m.last).as_secs_f64() < MOVED_RECENTLY_S
            });
            if !changed && !recent {
                continue;
            }
            let held = self.moved.get(body).and_then(|m| m.teleport_until);
            let (vel_cm_s, teleport_until) = match self.motion.update(*body, at.origin, frame.now) {
                Velocity::Teleport => ([0.0; 3], Some(frame.now + TELEPORT_HOLD)),
                Velocity::Moving(v) => (body_velocity(&self.anchor, v), held),
            };
            let last = if changed {
                frame.now
            } else {
                self.moved.get(body).map_or(frame.now, |m| m.last)
            };
            sent.at = *at;
            self.moved.insert(
                *body,
                Moved {
                    last,
                    vel_cm_s,
                    teleport_until,
                },
            );
        }
        self.moved.retain(|b, m| {
            self.placed.contains_key(b)
                && frame.now.saturating_duration_since(m.last).as_secs_f64() < MOVED_RECENTLY_S
        });
        let mut list: Vec<(f64, u64)> = self
            .moved
            .keys()
            .filter_map(|b| {
                self.placed
                    .get(b)
                    .map(|s| ((s.at.origin - frame.focus).length(), *b))
            })
            .collect();
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.seq += 1;
        let mut table = MovesTable {
            seq: self.seq,
            ..MovesTable::default()
        };
        for (i, (_, body)) in list.iter().take(MAX_MOVES).enumerate() {
            let (sent, m) = (&self.placed[body], self.moved[body]);
            let (pos_cm, rot_xyzw) = body_pose(&self.anchor, &sent.at);
            table.moves[i] = BodyMove {
                body: *body,
                pos_cm,
                rot_xyzw,
                vel_cm_s: m.vel_cm_s,
                teleport: u32::from(m.teleport_until.is_some_and(|u| frame.now < u)),
            };
            table.count = i as u32 + 1;
        }
        link.write_moves(&table);
    }

    /// Bodies the bridge has.
    #[must_use]
    pub fn placed(&self) -> usize {
        self.placed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::city::{Placed, key_of};
    use crate::world::shapes::Shape;
    use std::cell::RefCell;
    use ucb_proto::{BridgeStatus, DroneState, MESH_POOL_LEN, MeshData, OsdTable, Preset};

    /// Accepts `per_frame` commands, then refuses until `next_frame`; a pool of `pool` bytes
    /// released at each frame.
    struct FakeLink {
        per_frame: usize,
        pool: usize,
        accepted: RefCell<usize>,
        used: RefCell<usize>,
        sent: RefCell<Vec<Command>>,
        moves: RefCell<Option<MovesTable>>,
        pos: RefCell<u64>,
    }

    impl FakeLink {
        fn new(per_frame: usize, pool: usize) -> FakeLink {
            FakeLink {
                per_frame,
                pool,
                accepted: RefCell::new(0),
                used: RefCell::new(0),
                sent: RefCell::new(Vec::new()),
                moves: RefCell::new(None),
                pos: RefCell::new(0),
            }
        }
        fn next_frame(&self) {
            *self.accepted.borrow_mut() = 0;
            *self.used.borrow_mut() = 0;
        }
    }

    impl Link for FakeLink {
        fn status(&self) -> BridgeStatus {
            BridgeStatus::DroneReady
        }
        fn message(&self) -> String {
            String::new()
        }
        fn alive(&self) -> bool {
            true
        }
        fn push(&self, c: Command) -> bool {
            let mut a = self.accepted.borrow_mut();
            if *a >= self.per_frame {
                return false;
            }
            *a += 1;
            self.sent.borrow_mut().push(c);
            true
        }
        fn read(&self) -> Option<DroneState> {
            None
        }
        fn beat(&self, _: u64) {}
        fn shutdown(self) {}
        fn presets(&self) -> Vec<Preset> {
            Vec::new()
        }
        fn osd(&self) -> Option<OsdTable> {
            None
        }
        fn write_mesh(&self, blob: &[u8]) -> Option<PoolSpan> {
            let mut u = self.used.borrow_mut();
            if *u + blob.len() > self.pool {
                return None;
            }
            *u += blob.len();
            let mut p = self.pos.borrow_mut();
            let span = PoolSpan {
                start: *p,
                len: blob.len() as u32,
            };
            *p += blob.len() as u64;
            Some(span)
        }
        fn write_moves(&self, table: &MovesTable) {
            *self.moves.borrow_mut() = Some(*table);
        }
    }

    fn anchor() -> Anchor {
        Anchor {
            origin_m: DVec3::new(1000.0, 2000.0, 30.0),
            heading_deg: 30.0,
        }
    }

    fn cube(half: f64) -> Arc<Vec<Shape>> {
        Arc::new(vec![Shape::Box {
            center: DVec3::ZERO,
            axes: [DVec3::X, DVec3::Y, DVec3::Z],
            half: DVec3::splat(half),
        }])
    }

    fn at(x: f64) -> Placement {
        Placement {
            cols: [DVec3::X, DVec3::Y, DVec3::Z],
            origin: DVec3::new(1000.0 + x, 2000.0, 30.0),
        }
    }

    /// `bodies` statics over `meshes` meshes, along X.
    fn city(meshes: u64, bodies: u64) -> City {
        let mut c = City::default();
        for m in 0..meshes {
            c.meshes.insert(MeshKey(m), cube(0.5));
        }
        for b in 0..bodies {
            c.statics.push(Placed {
                body: key_of(&[b]),
                mesh: MeshKey(b % meshes),
                at: at(b as f64),
            });
        }
        c
    }

    fn frame(city: City) -> CityFrame {
        CityFrame {
            anchor: anchor(),
            city: Arc::new(city),
            poses: Vec::new(),
            focus: anchor().origin_m,
            now: Instant::now(),
        }
    }

    fn run(sync: &mut CitySync, f: &CityFrame, link: &FakeLink, frames: usize) {
        for _ in 0..frames {
            sync.step(f, link);
            link.next_frame();
        }
    }

    #[test]
    fn everything_arrives_under_backpressure() {
        let link = FakeLink::new(50, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let f = frame(city(200, 3000));
        run(&mut sync, &f, &link, 200);
        let sent = link.sent.borrow();
        let mut defined = HashSet::new();
        let mut placed = HashSet::new();
        for c in sent.iter() {
            match c {
                Command::DefineMesh { mesh, .. } => assert!(defined.insert(*mesh), "defined twice"),
                Command::PlaceBody { body, mesh, .. } => {
                    assert!(defined.contains(mesh), "placed before its mesh");
                    assert!(placed.insert(*body), "placed twice");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!((defined.len(), placed.len()), (200, 3000));
        assert_eq!(sync.placed(), 3000);
    }

    #[test]
    fn few_commands_per_frame() {
        let link = FakeLink::new(10_000, MESH_POOL_LEN);
        let mut sync = CitySync::new(anchor());
        sync.step(&frame(city(10, 1000)), &link);
        assert!(
            link.sent.borrow().len() <= COMMANDS_PER_FRAME,
            "the inputs need room"
        );
    }

    #[test]
    fn resent_after_bridge_lost_everything() {
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let f = frame(city(3, 10));
        run(&mut sync, &f, &link, 5);
        link.sent.borrow_mut().clear();
        sync.forget_all();
        run(&mut sync, &f, &link, 5);
        let sent = link.sent.borrow();
        let defines = sent
            .iter()
            .filter(|c| matches!(c, Command::DefineMesh { .. }))
            .count();
        let places = sent
            .iter()
            .filter(|c| matches!(c, Command::PlaceBody { .. }))
            .count();
        assert_eq!((defines, places), (3, 10));
    }

    #[test]
    fn new_anchor_places_again_without_meshes() {
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let f = frame(city(3, 10));
        run(&mut sync, &f, &link, 5);
        link.sent.borrow_mut().clear();
        sync.set_anchor(Anchor {
            origin_m: DVec3::ZERO,
            heading_deg: 0.0,
        });
        run(&mut sync, &f, &link, 5);
        let sent = link.sent.borrow();
        assert!(sent.iter().all(|c| matches!(c, Command::PlaceBody { .. })));
        assert_eq!(sent.len(), 10);
    }

    #[test]
    fn pose_round_trip() {
        let a = anchor();
        let turn = glam::DQuat::from_rotation_z(0.7) * glam::DQuat::from_rotation_x(0.2);
        let m = glam::DMat3::from_quat(turn);
        let p = Placement {
            cols: [m.x_axis, m.y_axis, m.z_axis],
            origin: DVec3::new(1012.0, 1990.0, 35.5),
        };
        let (pos, rot) = body_pose(&a, &p);
        let back = crate::adapter::unreal_to_game(&a, pos, rot);
        assert!((back.position_m - p.origin).length() < 1e-3);
        let r = glam::DMat3::from_quat(back.orientation);
        for (got, want) in [r.x_axis, r.y_axis, r.z_axis].iter().zip(p.cols) {
            assert!((*got - want).length() < 1e-5, "{got} vs {want}");
        }
    }

    #[test]
    fn moves_nearest_first() {
        let link = FakeLink::new(10_000, 1 << 24);
        let mut sync = CitySync::new(anchor());
        let mut c = City::default();
        c.meshes.insert(MeshKey(1), cube(0.5));
        for b in 0..600u64 {
            c.objects.push(Placed {
                body: b,
                mesh: MeshKey(1),
                at: at(b as f64),
            });
        }
        let mut f = frame(c);
        run(&mut sync, &f, &link, 30);
        // everyone moves 0.5 m in X
        f.now += std::time::Duration::from_millis(16);
        f.poses = (0..600u64)
            .map(|b| {
                let mut p = at(b as f64);
                p.origin.x += 0.5;
                (b, p)
            })
            .collect();
        sync.step(&f, &link);
        let table = link.moves.borrow().expect("moves written");
        assert_eq!(table.count as usize, ucb_proto::MAX_MOVES);
        let bodies: HashSet<u64> = table.moves().iter().map(|m| m.body).collect();
        assert!(bodies.contains(&0) && bodies.contains(&511) && !bodies.contains(&599));
    }

    #[test]
    fn same_game_frame_keeps_the_moves() {
        // the client turns faster than the game: a frame seen twice must not restart the
        // bridge's extrapolation
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let mut c = City::default();
        c.meshes.insert(MeshKey(1), cube(0.5));
        c.objects.push(Placed {
            body: 3,
            mesh: MeshKey(1),
            at: at(0.0),
        });
        let mut f = frame(c);
        run(&mut sync, &f, &link, 2);
        f.now += std::time::Duration::from_millis(16);
        let mut moved = at(0.0);
        moved.origin.x += 0.3;
        f.poses = vec![(3, moved)];
        sync.step(&f, &link);
        let seq = link.moves.borrow().expect("moves").seq;
        sync.step(&f, &link);
        sync.step(&f, &link);
        assert_eq!(link.moves.borrow().expect("moves").seq, seq);
    }

    /// The review's recycled object: same body id, another mesh.
    #[test]
    fn object_with_a_new_mesh_is_placed_again() {
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let object = |mesh: u64| {
            let mut c = City::default();
            c.meshes.insert(MeshKey(mesh), cube(0.5 * mesh as f64));
            c.objects.push(Placed {
                body: 5,
                mesh: MeshKey(mesh),
                at: at(0.0),
            });
            c
        };
        run(&mut sync, &frame(object(1)), &link, 2);
        link.sent.borrow_mut().clear();
        run(&mut sync, &frame(object(2)), &link, 2);
        let sent = link.sent.borrow();
        let placed = sent
            .iter()
            .position(|c| {
                matches!(
                    c,
                    Command::PlaceBody {
                        body: 5,
                        mesh: 2,
                        ..
                    }
                )
            })
            .expect("placed again with its new mesh");
        let forgot = sent
            .iter()
            .position(|c| *c == Command::ForgetMesh { mesh: 1 })
            .expect("the old mesh forgotten");
        assert!(
            forgot > placed,
            "never forgotten while the body still uses it"
        );
    }

    /// The review's missed teleport: the bridge may skip a moves table; a jump stays flagged
    /// for [`TELEPORT_HOLD`].
    #[test]
    fn teleport_flag_lasts() {
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let mut c = City::default();
        c.meshes.insert(MeshKey(1), cube(0.5));
        c.objects.push(Placed {
            body: 3,
            mesh: MeshKey(1),
            at: at(0.0),
        });
        let mut f = frame(c);
        run(&mut sync, &f, &link, 2);
        let flag = |sync: &mut CitySync, f: &mut CityFrame, x: f64, ms: u64| {
            f.now += std::time::Duration::from_millis(ms);
            let mut p = at(0.0);
            p.origin.x += x;
            f.poses = vec![(3, p)];
            sync.step(f, &link);
            link.moves.borrow().expect("moves").moves()[0].teleport
        };
        assert_eq!(flag(&mut sync, &mut f, 0.1, 16), 0);
        assert_eq!(flag(&mut sync, &mut f, 10.0, 16), 1, "a 10 m jump");
        assert_eq!(
            flag(&mut sync, &mut f, 10.3, 16),
            1,
            "still, for a bridge that missed it"
        );
        assert_eq!(flag(&mut sync, &mut f, 11.0, 120), 0, "then driven again");
    }

    #[test]
    fn leaving_objects_removed() {
        let link = FakeLink::new(1000, 1 << 20);
        let mut sync = CitySync::new(anchor());
        let mut c = city(2, 2);
        let f = frame(c.clone());
        run(&mut sync, &f, &link, 3);
        link.sent.borrow_mut().clear();
        let gone = c.statics.remove(1);
        run(&mut sync, &frame(c), &link, 3);
        let sent = link.sent.borrow();
        assert!(sent.contains(&Command::RemoveBody { body: gone.body }));
        assert!(sent.contains(&Command::ForgetMesh { mesh: gone.mesh.0 }));
    }

    #[test]
    fn oversized_mesh_skipped() {
        let link = FakeLink::new(1000, MESH_POOL_LEN);
        let mut sync = CitySync::new(anchor());
        let mut c = city(1, 1);
        let tri = Shape::Triangle([DVec3::ZERO, DVec3::X, DVec3::Y]);
        c.meshes.insert(
            MeshKey(99),
            Arc::new(vec![tri; ucb_proto::MAX_MESH_TRIANGLES as usize + 1]),
        );
        c.statics.push(Placed {
            body: 4242,
            mesh: MeshKey(99),
            at: at(1.0),
        });
        run(&mut sync, &frame(c), &link, 3);
        let sent = link.sent.borrow();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, Command::PlaceBody { body: 4242, .. }))
        );
        assert!(
            sent.iter().any(|c| matches!(c, Command::PlaceBody { .. })),
            "the others are"
        );
        assert_eq!(sync.placed(), 1);
        let _ = MeshData::default();
    }
}
