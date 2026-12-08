// SPDX-License-Identifier: GPL-3.0-or-later
//! GTA's collision shapes (the polygons and primitives of RAGE bounds), in the game's frame
//! (metres, right-handed, Z up), `f64`.

use glam::DVec3;

/// A collision shape, in the game's coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Solid on the side of `(b−a)×(c−a)`.
    Triangle([DVec3; 3]),
    /// Oriented box: `axes` unit and orthogonal, `half` the half sizes along each.
    Box {
        center: DVec3,
        axes: [DVec3; 3],
        half: DVec3,
    },
    Capsule {
        a: DVec3,
        b: DVec3,
        radius: f64,
    },
    Sphere {
        center: DVec3,
        radius: f64,
    },
    Cylinder {
        a: DVec3,
        b: DVec3,
        radius: f64,
    },
}

const TINY: f64 = 1e-18;

impl Shape {
    #[must_use]
    pub fn aabb(&self) -> (DVec3, DVec3) {
        match *self {
            Shape::Triangle([a, b, c]) => (a.min(b).min(c), a.max(b).max(c)),
            Shape::Box { center, axes, half } => {
                let ext = axes[0].abs() * half.x + axes[1].abs() * half.y + axes[2].abs() * half.z;
                (center - ext, center + ext)
            }
            Shape::Capsule { a, b, radius } | Shape::Cylinder { a, b, radius } => (
                a.min(b) - DVec3::splat(radius),
                a.max(b) + DVec3::splat(radius),
            ),
            Shape::Sphere { center, radius } => {
                (center - DVec3::splat(radius), center + DVec3::splat(radius))
            }
        }
    }

    /// The shape in this frame; `None` if the frame is not finite or flattens a box.
    #[must_use]
    pub fn placed(&self, at: &Placement) -> Option<Shape> {
        if !at.is_finite() {
            return None;
        }
        let shape = match *self {
            Shape::Triangle(v) => Shape::Triangle(v.map(|p| at.apply(p))),
            Shape::Box { center, axes, half } => {
                // a scaled frame lengthens the half size
                let mapped = axes.map(|a| at.linear(a));
                let lengths =
                    DVec3::new(mapped[0].length(), mapped[1].length(), mapped[2].length());
                if lengths.min_element() < 1e-9 {
                    return None;
                }
                Shape::Box {
                    center: at.apply(center),
                    axes: [
                        mapped[0] / lengths.x,
                        mapped[1] / lengths.y,
                        mapped[2] / lengths.z,
                    ],
                    half: half * lengths,
                }
            }
            Shape::Capsule { a, b, radius } => Shape::Capsule {
                a: at.apply(a),
                b: at.apply(b),
                radius,
            },
            Shape::Sphere { center, radius } => Shape::Sphere {
                center: at.apply(center),
                radius,
            },
            Shape::Cylinder { a, b, radius } => Shape::Cylinder {
                a: at.apply(a),
                b: at.apply(b),
                radius,
            },
        };
        Some(shape)
    }
}

/// A frame: three columns (the images of X, Y, Z) and an origin. That of a child shape in a
/// composite, or of a game object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub cols: [DVec3; 3],
    pub origin: DVec3,
}

impl Placement {
    pub const IDENTITY: Placement = Placement {
        cols: [DVec3::X, DVec3::Y, DVec3::Z],
        origin: DVec3::ZERO,
    };

    /// The image of a point.
    #[must_use]
    pub fn apply(&self, p: DVec3) -> DVec3 {
        self.linear(p) + self.origin
    }

    /// The image of a vector (without the origin).
    #[must_use]
    pub fn linear(&self, v: DVec3) -> DVec3 {
        self.cols[0] * v.x + self.cols[1] * v.y + self.cols[2] * v.z
    }

    /// `self` first, then `outer` (a child in its object).
    #[must_use]
    pub fn then(&self, outer: &Placement) -> Placement {
        Placement {
            cols: self.cols.map(|c| outer.linear(c)),
            origin: outer.apply(self.origin),
        }
    }

    #[must_use]
    pub fn is_finite(&self) -> bool {
        self.cols.iter().all(|c| c.is_finite()) && self.origin.is_finite()
    }
}

/// A box given by four alternate corners (none shares an edge with another): centre = mean,
/// the four other corners are `2·centre − corner`. `None` if the corners are not a box.
#[must_use]
pub fn box_from_corners(c: [DVec3; 4]) -> Option<Shape> {
    let center = (c[0] + c[1] + c[2] + c[3]) * 0.25;
    let v = c.map(|p| p - center);
    let r = v[0].length();
    if !r.is_finite()
        || r * r < TINY
        || v.iter().any(|x| (x.length() - r).abs() > 1e-3 * r.max(1.0))
    {
        return None;
    }
    // the sum of two alternate half diagonals is twice a half edge
    let edges = [v[0] + v[1], v[0] + v[2], v[0] + v[3]];
    let half = DVec3::new(edges[0].length(), edges[1].length(), edges[2].length()) * 0.5;
    let flat: Vec<usize> = (0..3).filter(|&i| half[i] < 1e-6).collect();
    let mut axes = edges.map(|e| e.normalize_or_zero());
    match flat.as_slice() {
        [] => {}
        [i] => {
            axes[*i] = axes[(i + 1) % 3]
                .cross(axes[(i + 2) % 3])
                .normalize_or_zero()
        }
        _ => return None,
    }
    let orthogonal = (0..3).all(|i| {
        axes[i].dot(axes[(i + 1) % 3]).abs() < 1e-2 && (axes[i].length() - 1.0).abs() < 1e-6
    });
    orthogonal.then_some(Shape::Box { center, axes, half })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;

    fn reference_box() -> Shape {
        let c = DVec3::new(5.0, 0.0, 0.0);
        let h = DVec3::new(1.0, 2.0, 3.0);
        let corner = |sx: f64, sy: f64, sz: f64| c + DVec3::new(sx * h.x, sy * h.y, sz * h.z);
        box_from_corners([
            corner(1.0, 1.0, 1.0),
            corner(1.0, -1.0, -1.0),
            corner(-1.0, 1.0, -1.0),
            corner(-1.0, -1.0, 1.0),
        ])
        .unwrap()
    }

    #[test]
    fn box_from_alternate_corners() {
        let Shape::Box { center, axes, half } = reference_box() else {
            panic!("not a box")
        };
        assert!((center - DVec3::new(5.0, 0.0, 0.0)).length() < EPS);
        // half sizes (1, 2, 3) along unit axes, whatever their order
        let mut sizes: Vec<f64> = (0..3).map(|i| half[i]).collect();
        sizes.sort_by(f64::total_cmp);
        assert!(
            (sizes[0] - 1.0).abs() < EPS
                && (sizes[1] - 2.0).abs() < EPS
                && (sizes[2] - 3.0).abs() < EPS,
            "{half}"
        );
        for a in axes {
            assert!((a.length() - 1.0).abs() < EPS);
        }
        // four points that are not alternate corners
        assert!(
            box_from_corners([DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::new(5.0, 5.0, 5.0)])
                .is_none()
        );
    }

    #[test]
    fn shapes_follow_their_placement() {
        let quarter = Placement {
            cols: [DVec3::Y, -DVec3::X, DVec3::Z],
            origin: DVec3::new(10.0, 0.0, 0.0),
        };
        assert!((quarter.apply(DVec3::X) - DVec3::new(10.0, 1.0, 0.0)).length() < EPS);
        let tri = Shape::Triangle([DVec3::ZERO, DVec3::X, DVec3::Y])
            .placed(&quarter)
            .unwrap();
        assert_eq!(
            tri,
            Shape::Triangle([
                DVec3::new(10.0, 0.0, 0.0),
                DVec3::new(10.0, 1.0, 0.0),
                DVec3::new(9.0, 0.0, 0.0)
            ])
        );
        let b = Shape::Box {
            center: DVec3::X,
            axes: [DVec3::X, DVec3::Y, DVec3::Z],
            half: DVec3::new(2.0, 0.5, 0.1),
        };
        let Some(Shape::Box { center, axes, half }) = b.placed(&quarter) else {
            panic!("box")
        };
        assert!((center - DVec3::new(10.0, 1.0, 0.0)).length() < EPS);
        assert!((axes[0] - DVec3::Y).length() < EPS && (axes[1] + DVec3::X).length() < EPS);
        assert!((half - DVec3::new(2.0, 0.5, 0.1)).length() < EPS);
        let Some(Shape::Capsule { a, b, radius }) = (Shape::Capsule {
            a: DVec3::ZERO,
            b: DVec3::Z,
            radius: 0.1,
        })
        .placed(&quarter) else {
            panic!("capsule")
        };
        assert!(
            (a - DVec3::new(10.0, 0.0, 0.0)).length() < EPS
                && (b - DVec3::new(10.0, 0.0, 1.0)).length() < EPS
        );
        assert_eq!(radius, 0.1);
        // composition: the child first, then the instance
        let up = Placement {
            cols: [DVec3::X, DVec3::Y, DVec3::Z],
            origin: DVec3::Z,
        };
        assert!((quarter.then(&up).apply(DVec3::ZERO) - DVec3::new(10.0, 0.0, 1.0)).length() < EPS);
        assert!((up.then(&quarter).apply(DVec3::X) - DVec3::new(10.0, 1.0, 1.0)).length() < EPS);
        // an unreadable matrix places nothing
        let bad = Placement {
            cols: [DVec3::NAN, DVec3::Y, DVec3::Z],
            origin: DVec3::ZERO,
        };
        assert!(tri.placed(&bad).is_none());
    }
}
