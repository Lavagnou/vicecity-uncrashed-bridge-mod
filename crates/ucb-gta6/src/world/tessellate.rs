// SPDX-License-Identifier: GPL-3.0-or-later
//! GTA's shapes as triangles (Unreal knows only triangle meshes here: re-notes § 8), and the
//! mesh in Unreal's frame.

use crate::world::shapes::Shape;
use glam::DVec3;
use ucb_proto::MeshData;

/// Segments around a round shape; fewer under [`THIN_M`].
const SEGMENTS: usize = 12;
const THIN_SEGMENTS: usize = 6;
const THIN_M: f64 = 0.05;
/// Latitude bands of a sphere; rings of each half of a capsule.
const SPHERE_BANDS: usize = 6;
const CAP_RINGS: usize = 3;

/// The shapes as triangles, in the game's frame (metres), solid on the side of `(b−a)×(c−a)`.
#[must_use]
pub fn triangles(shapes: &[Shape]) -> Vec<[DVec3; 3]> {
    let mut out = Vec::new();
    for s in shapes {
        match *s {
            Shape::Triangle(t) => out.push(t),
            Shape::Box { center, axes, half } => boxed(center, axes, half, &mut out),
            Shape::Sphere { center, radius } => {
                let profile: Vec<(f64, f64)> = (0..=SPHERE_BANDS)
                    .map(|k| {
                        let phi = std::f64::consts::PI * k as f64 / SPHERE_BANDS as f64;
                        (radius * (1.0 - phi.cos()), radius * phi.sin())
                    })
                    .collect();
                lathe(
                    center - DVec3::Z * radius,
                    DVec3::Z,
                    &profile,
                    radius,
                    &mut out,
                );
            }
            Shape::Capsule { a, b, radius } => {
                let (d, len) = axis(a, b);
                let quarter = std::f64::consts::FRAC_PI_2 / CAP_RINGS as f64;
                let mut profile = vec![(0.0, 0.0)];
                for k in 1..=CAP_RINGS {
                    let phi = quarter * k as f64;
                    profile.push((radius * (1.0 - phi.cos()), radius * phi.sin()));
                }
                for k in 0..CAP_RINGS {
                    let phi = quarter * k as f64;
                    profile.push((radius + len + radius * phi.sin(), radius * phi.cos()));
                }
                profile.push((2.0 * radius + len, 0.0));
                lathe(a - d * radius, d, &profile, radius, &mut out);
            }
            Shape::Cylinder { a, b, radius } => {
                let (d, len) = axis(a, b);
                let profile = [(0.0, 0.0), (0.0, radius), (len, radius), (len, 0.0)];
                lathe(a, d, &profile, radius, &mut out);
            }
        }
    }
    out
}

/// Unit axis from `a` to `b` and its length (Z for a point).
fn axis(a: DVec3, b: DVec3) -> (DVec3, f64) {
    let len = (b - a).length();
    let d = (b - a).normalize_or_zero();
    if d == DVec3::ZERO {
        (DVec3::Z, 0.0)
    } else {
        (d, len)
    }
}

/// A shape of revolution around `d` from `origin`: `profile` gives (distance along `d`,
/// radius) from one pole (radius 0) to the other. Rings equal to the previous are skipped.
fn lathe(origin: DVec3, d: DVec3, profile: &[(f64, f64)], radius: f64, out: &mut Vec<[DVec3; 3]>) {
    let n = if radius < THIN_M {
        THIN_SEGMENTS
    } else {
        SEGMENTS
    };
    let (u, _) = d.any_orthonormal_pair();
    let v = d.cross(u);
    let ring = |(t, r): (f64, f64)| -> Vec<DVec3> {
        (0..n)
            .map(|k| {
                let th = std::f64::consts::TAU * k as f64 / n as f64;
                origin + d * t + (u * th.cos() + v * th.sin()) * r
            })
            .collect()
    };
    let mut rings: Vec<(f64, f64)> = Vec::new();
    for &(t, r) in profile {
        // a pole computed as `sin(π)` is 1e-17, not 0
        let p = (t, if r.abs() < 1e-9 { 0.0 } else { r });
        let same = rings
            .last()
            .is_some_and(|q| (q.0 - p.0).abs() < 1e-12 && (q.1 - p.1).abs() < 1e-12);
        if !same {
            rings.push(p);
        }
    }
    for w in rings.windows(2) {
        let (lo, hi) = (w[0], w[1]);
        let (a, b) = (ring(lo), ring(hi));
        for k in 0..n {
            let k1 = (k + 1) % n;
            if lo.1 == 0.0 {
                out.push([a[0], b[k1], b[k]]);
            } else if hi.1 == 0.0 {
                out.push([b[0], a[k], a[k1]]);
            } else {
                out.push([a[k], a[k1], b[k1]]);
                out.push([a[k], b[k1], b[k]]);
            }
        }
    }
}

/// An oriented box's 12 triangles, outward.
fn boxed(center: DVec3, axes: [DVec3; 3], half: DVec3, out: &mut Vec<[DVec3; 3]>) {
    let corner = |s: [f64; 3]| {
        center + axes[0] * (s[0] * half.x) + axes[1] * (s[1] * half.y) + axes[2] * (s[2] * half.z)
    };
    for i in 0..3 {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        for side in [-1.0, 1.0] {
            let p = |sj: f64, sk: f64| {
                let mut s = [0.0; 3];
                s[i] = side;
                s[j] = sj;
                s[k] = sk;
                corner(s)
            };
            let quad = [p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0)];
            for mut t in [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]] {
                let mid = (t[0] + t[1] + t[2]) / 3.0;
                if (t[1] - t[0]).cross(t[2] - t[0]).dot(mid - center) < 0.0 {
                    t.swap(1, 2);
                }
                out.push(t);
            }
        }
    }
}

/// A mesh in the game's frame as one in Unreal's (local frame only: Y mirrored, cm). Equal
/// vertices are shared. The index order is kept: the mirror and Unreal's solid side
/// (`(c−a)×(b−a)`, re-notes § 8) cancel out.
#[must_use]
pub fn to_unreal_mesh(tris: &[[DVec3; 3]]) -> MeshData {
    let mut index: std::collections::HashMap<[u32; 3], u32> = std::collections::HashMap::new();
    let mut m = MeshData::default();
    for t in tris {
        let tri = t.map(|p| {
            let v = [
                (p.x * 100.0) as f32,
                (-p.y * 100.0) as f32,
                (p.z * 100.0) as f32,
            ];
            *index.entry(v.map(f32::to_bits)).or_insert_with(|| {
                m.vertices_cm.push(v);
                (m.vertices_cm.len() - 1) as u32
            })
        });
        m.triangles.push(tri);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn round_shapes() -> Vec<Shape> {
        vec![
            Shape::Sphere {
                center: DVec3::new(1.0, 2.0, 3.0),
                radius: 0.5,
            },
            Shape::Capsule {
                a: DVec3::ZERO,
                b: DVec3::new(0.0, 0.0, 2.0),
                radius: 0.3,
            },
            Shape::Cylinder {
                a: DVec3::new(5.0, 0.0, 0.0),
                b: DVec3::new(5.0, 1.0, 1.0),
                radius: 0.4,
            },
            Shape::Box {
                center: DVec3::new(-3.0, 0.0, 1.0),
                axes: [DVec3::X, DVec3::Y, DVec3::Z],
                half: DVec3::new(1.0, 2.0, 0.5),
            },
        ]
    }

    fn center_of(s: &Shape) -> DVec3 {
        let (min, max) = s.aabb();
        (min + max) * 0.5
    }

    /// Every edge shared by exactly two triangles (closed), every face looking away from the
    /// shape's centre (outward).
    #[test]
    fn closed_and_outward() {
        for s in round_shapes() {
            let tris = triangles(&[s]);
            assert!(tris.len() >= 12, "{s:?}");
            let key = |p: DVec3| (p * 1e6).round().as_i64vec3().to_array();
            let mut edges: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
            let c = center_of(&s);
            for [a, b, t] in &tris {
                let n = (*b - *a).cross(*t - *a);
                let mid = (*a + *b + *t) / 3.0;
                assert!(n.dot(mid - c) > 0.0, "inward face on {s:?}");
                for (p, q) in [(a, b), (b, t), (t, a)] {
                    // a directed edge seen once, its reverse once
                    *edges.entry((key(*p), key(*q))).or_default() += 1;
                }
            }
            for ((p, q), n) in &edges {
                assert_eq!(*n, 1, "edge used twice in one direction on {s:?}");
                assert_eq!(edges.get(&(*q, *p)), Some(&1), "open edge on {s:?}");
            }
        }
    }

    #[test]
    fn small_round_shapes_coarser() {
        let thin = Shape::Cylinder {
            a: DVec3::ZERO,
            b: DVec3::Z,
            radius: 0.03,
        };
        let thick = Shape::Cylinder {
            a: DVec3::ZERO,
            b: DVec3::Z,
            radius: 0.5,
        };
        assert!(triangles(&[thin]).len() < triangles(&[thick]).len());
    }

    /// A ground facing up in GTA faces up in Unreal: its solid side is that of `(c−a)×(b−a)`
    /// there (re-notes § 8).
    #[test]
    fn mirror_keeps_the_solid_side() {
        let up = [DVec3::ZERO, DVec3::X, DVec3::Y];
        assert!(
            (up[1] - up[0]).cross(up[2] - up[0]).z > 0.0,
            "faces up in GTA"
        );
        let m = to_unreal_mesh(&[up]);
        let [a, b, c] = m.triangles[0].map(|i| {
            let [x, y, z] = m.vertices_cm[i as usize];
            DVec3::new(f64::from(x), f64::from(y), f64::from(z))
        });
        assert!((c - a).cross(b - a).z > 0.0, "solid from above in Unreal");
        assert_eq!(m.vertices_cm[1], [100.0, 0.0, 0.0]);
        assert_eq!(m.vertices_cm[2], [0.0, -100.0, 0.0], "Y mirrored, cm");
    }

    #[test]
    fn shared_vertices() {
        let b = Shape::Box {
            center: DVec3::ZERO,
            axes: [DVec3::X, DVec3::Y, DVec3::Z],
            half: DVec3::ONE,
        };
        let m = to_unreal_mesh(&triangles(&[b]));
        assert_eq!((m.vertices_cm.len(), m.triangles.len()), (8, 12));
    }

    #[test]
    fn triangles_kept() {
        let t = [DVec3::ZERO, DVec3::X, DVec3::Y];
        assert_eq!(triangles(&[Shape::Triangle(t)]), vec![t]);
    }
}
