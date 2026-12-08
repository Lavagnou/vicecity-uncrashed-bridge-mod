// SPDX-License-Identifier: GPL-3.0-or-later
//! `--city`: the phase 3 path measured outside GTA. A 20 000-triangle waved grid 30 m away
//! (built while flying: the frame must not hitch), a platform under the armed drone raised at
//! 3 m/s for 0.4 s through the moves table (the drone, disarmed at the stop, must leave with
//! about the platform's speed and rise about 46 cm more), and the bridge's ground under it.

use std::time::{Duration, Instant};
use ucb_proto::{BodyMove, Command, DroneState, MeshData, MovesTable, Shared};

const GRID_MESH: u64 = 0xC17_0001;
const GRID_BODY: u64 = 0xC17_1001;
const PLATFORM_MESH: u64 = 0xC17_0002;
const PLATFORM_BODY: u64 = 0xC17_1002;
/// Platform half size (cm) and resting centre: its top 2 cm under the floor's.
const PLATFORM_HALF_CM: [f32; 3] = [60.0, 60.0, 10.0];
const PLATFORM_REST_Z_CM: f32 = -12.0;
const RISE_CM_S: f32 = 300.0;
const RISE: Duration = Duration::from_millis(400);
/// When the platform starts rising, after the scenario starts.
const RISE_AT: Duration = Duration::from_secs(6);
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Orients each triangle so its solid side, `(c−a)×(b−a)` in Unreal (re-notes § 8), faces
/// away from `inside` (for the grid: a point far below).
fn outward(m: &mut MeshData, inside: [f32; 3]) {
    let v = m.vertices_cm.clone();
    for t in &mut m.triangles {
        let [a, b, c] = t.map(|i| v[i as usize]);
        let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
        let (ca, ba) = (sub(c, a), sub(b, a));
        let n = [
            ca[1] * ba[2] - ca[2] * ba[1],
            ca[2] * ba[0] - ca[0] * ba[2],
            ca[0] * ba[1] - ca[1] * ba[0],
        ];
        let mid = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0 - inside[k]);
        if n[0] * mid[0] + n[1] * mid[1] + n[2] * mid[2] < 0.0 {
            t.swap(1, 2);
        }
    }
}

fn platform() -> MeshData {
    let [x, y, z] = PLATFORM_HALF_CM;
    let mut m = MeshData {
        vertices_cm: (0..8)
            .map(|i| {
                [
                    if i & 1 == 0 { -x } else { x },
                    if i & 2 == 0 { -y } else { y },
                    if i & 4 == 0 { -z } else { z },
                ]
            })
            .collect(),
        triangles: vec![
            [0, 1, 3],
            [0, 3, 2],
            [4, 5, 7],
            [4, 7, 6],
            [0, 1, 5],
            [0, 5, 4],
            [2, 3, 7],
            [2, 7, 6],
            [0, 2, 6],
            [0, 6, 4],
            [1, 3, 7],
            [1, 7, 5],
        ],
    };
    outward(&mut m, [0.0; 3]);
    m
}

/// 100 × 100 quads over 50 m, waved by ±50 cm, solid upwards.
fn grid() -> MeshData {
    let n = 100usize;
    let step = 5000.0 / n as f32;
    let mut m = MeshData::default();
    for j in 0..=n {
        for i in 0..=n {
            let (x, y) = (i as f32 * step, j as f32 * step);
            m.vertices_cm
                .push([x, y, 50.0 * (x * 0.01).sin() * (y * 0.013).cos()]);
        }
    }
    let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
    for j in 0..n {
        for i in 0..n {
            m.triangles.push([at(i, j), at(i + 1, j), at(i, j + 1)]);
            m.triangles
                .push([at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    outward(&mut m, [2500.0, 2500.0, -1.0e6]);
    m
}

pub struct CityScenario {
    started: Instant,
    seq: u64,
    /// After the stop: (when, drone z then, its vertical speed then, highest z since).
    after: Option<(Instant, f32, f32, f32)>,
    last_print: Instant,
    reported: bool,
    /// The arm button last sent after the stop.
    arm_sent: Option<f32>,
}

impl CityScenario {
    /// Sends the meshes and the bodies, and arms the drone (Uncrashed simulates only an armed
    /// drone: re-notes § 8).
    pub fn start(shared: &Shared, send: impl Fn(&Shared, Command)) -> Option<CityScenario> {
        for (mesh, body, data, pos) in [
            (GRID_MESH, GRID_BODY, grid(), [3000.0, -2500.0, 0.0]),
            (
                PLATFORM_MESH,
                PLATFORM_BODY,
                platform(),
                [0.0, 0.0, PLATFORM_REST_Z_CM],
            ),
        ] {
            // SAFETY: the bench is the pool's single writer.
            let Some(span) = (unsafe { shared.meshes.write(&data.encode()) }) else {
                println!("city: mesh {mesh:#x} does not fit in the pool");
                return None;
            };
            println!(
                "city: mesh {mesh:#x}: {} triangles, {} bytes",
                data.triangles.len(),
                span.len
            );
            send(shared, Command::DefineMesh { mesh, span });
            send(
                shared,
                Command::PlaceBody {
                    body,
                    mesh,
                    pos_cm: pos,
                    rot_xyzw: IDENTITY,
                },
            );
        }
        send(
            shared,
            Command::RawAxes([-1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
        );
        let now = Instant::now();
        Some(CityScenario {
            started: now,
            seq: 0,
            after: None,
            last_print: now,
            reported: false,
            arm_sent: None,
        })
    }

    /// Every loop of the bench: the platform's move, and what the drone does.
    pub fn tick(&mut self, shared: &Shared, s: &DroneState, send: impl Fn(&Shared, Command)) {
        let t = self.started.elapsed();
        let rising = t.saturating_sub(RISE_AT).min(RISE);
        let top_rise = RISE_CM_S * rising.as_secs_f32();
        let centre = PLATFORM_REST_Z_CM + top_rise;
        let vel = if t >= RISE_AT && t < RISE_AT + RISE {
            RISE_CM_S
        } else {
            0.0
        };
        self.seq += 1;
        let mut table = MovesTable {
            seq: self.seq,
            count: 1,
            ..MovesTable::default()
        };
        table.moves[0] = BodyMove {
            body: PLATFORM_BODY,
            pos_cm: [0.0, 0.0, centre],
            rot_xyzw: IDENTITY,
            vel_cm_s: [0.0, 0.0, vel],
            teleport: 0,
        };
        shared.moves.write(table);
        let top = centre + PLATFORM_HALF_CM[2];
        if t >= RISE_AT + RISE {
            // disarmed: what follows is the throw alone, not the motors. The arm button
            // toggles on a press (releasing it does not disarm, bench of 2026-12-08): released,
            // pressed again, released.
            let since = t - (RISE_AT + RISE);
            let arm = if since < Duration::from_millis(60) || since >= Duration::from_millis(250) {
                -1.0
            } else {
                1.0
            };
            if self.arm_sent != Some(arm) {
                self.arm_sent = Some(arm);
                send(
                    shared,
                    Command::RawAxes([-1.0, 0.0, 0.0, 0.0, arm, 0.0, 0.0, 0.0]),
                );
            }
            let (_, _, _, high) =
                self.after
                    .get_or_insert((Instant::now(), s.pos_cm[2], s.vel_cm_s[2], s.pos_cm[2]));
            *high = high.max(s.pos_cm[2]);
        }
        if t >= RISE_AT.saturating_sub(Duration::from_millis(500))
            && self.last_print.elapsed() >= Duration::from_millis(100)
            && t < RISE_AT + Duration::from_secs(3)
        {
            self.last_print = Instant::now();
            println!(
                "  city t={:.1}s platform top {top:.1} cm, drone z {:.1} cm, armed {}, floor {:.1} cm, ground {:.1} cm",
                t.as_secs_f32(),
                s.pos_cm[2],
                s.armed,
                s.floor_cm,
                s.ground_cm
            );
        }
        if let Some((at, z0, vz0, high)) = self.after
            && !self.reported
            && at.elapsed() >= Duration::from_millis(1500)
        {
            self.reported = true;
            println!(
                "city: at the platform's stop the drone went up at {vz0:.0} cm/s (platform: {RISE_CM_S:.0};                  a springy drone leaves at up to twice), then rose {:.1} cm more (free flight: {:.1}),                  armed now: {}",
                high - z0,
                vz0.max(0.0).powi(2) / (2.0 * 981.0),
                s.armed
            );
        }
    }
}
