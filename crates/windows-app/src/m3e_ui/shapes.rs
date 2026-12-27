//! Material 3 Expressive geometric shape library and twist-free morphing renderer.
//!
//! Every `MaterialShape` is sampled uniformly by polar angle `theta in [0, 2*PI)` so any
//! two shapes share a 1:1 angular vertex correspondence and morph seamlessly without twist.
//! Shapes are rendered via an `egui::epaint::Mesh` triangle fan anchored at `center`,
//! accurately rendering concave expressive silhouettes (`Cookie8`, `SoftBurst`, `Clover4`)
//! without convex-hull artifacts.

use std::f32::consts::{FRAC_PI_4, TAU};

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{Color32, Painter, Pos2, Shape, Stroke};

/// Material 3 Expressive shape vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialShape {
    Circle,
    RoundedSquare,
    Pill,
    Squircle,
    Cookie8,
    SoftBurst,
    Clover4,
}

/// Computes the exact ray distance from the origin to the perimeter of a centered
/// rounded rectangle `(half_w, half_h)` with corner radius `corner_r` along angle `theta`.
fn rounded_rect_ray_radius(theta: f32, half_w: f32, half_h: f32, corner_r: f32) -> f32 {
    let dx = theta.cos().abs().max(1e-6);
    let dy = theta.sin().abs().max(1e-6);
    let r = corner_r.min(half_w).min(half_h);
    let inner_x = (half_w - r).max(0.0);
    let inner_y = (half_h - r).max(0.0);

    // Intersection with the outer bounding box first.
    let tx = half_w / dx;
    let ty = half_h / dy;
    let t_box = tx.min(ty);
    let hit_x = t_box * dx;
    let hit_y = t_box * dy;

    if hit_x <= inner_x || hit_y <= inner_y || r <= 1e-5 {
        return t_box;
    }

    // Ray passes through the rounded corner arc centered at (inner_x, inner_y).
    // Solve |(t*dx - inner_x, t*dy - inner_y)|^2 = r^2 for the larger positive root.
    let b = dx * inner_x + dy * inner_y;
    let c = inner_x * inner_x + inner_y * inner_y - r * r;
    let disc = (b * b - c).max(0.0);
    b + disc.sqrt()
}

/// Evaluates the normalized radial distance `r(theta) in (0, 1.0]` for `shape`.
fn shape_radius_at_angle(shape: MaterialShape, theta: f32) -> f32 {
    match shape {
        MaterialShape::Circle => 0.94,
        MaterialShape::Squircle => {
            let ca = theta.cos().abs();
            let sa = theta.sin().abs();
            let denom = (ca.powi(4) + sa.powi(4)).powf(0.25).max(1e-5);
            0.84 / denom
        }
        MaterialShape::RoundedSquare => rounded_rect_ray_radius(theta, 0.78, 0.78, 0.28),
        MaterialShape::Pill => rounded_rect_ray_radius(theta, 1.0, 0.68, 0.68),
        MaterialShape::Cookie8 => 0.86 + 0.12 * (8.0 * theta).cos(),
        MaterialShape::SoftBurst => {
            let wave = 0.5 + 0.5 * (10.0 * theta).cos();
            0.80 + 0.18 * wave.powf(1.35)
        }
        MaterialShape::Clover4 => {
            let wave = 0.5 + 0.5 * (4.0 * (theta - FRAC_PI_4)).cos();
            0.74 + 0.24 * wave.powf(0.85)
        }
    }
}

/// Samples `segments` evenly-spaced angular points around `shape` centered at `center`.
#[allow(dead_code)]
pub fn sample_shape_points(
    shape: MaterialShape,
    center: Pos2,
    radius: f32,
    segments: usize,
) -> Vec<Pos2> {
    let count = segments.max(12);
    let mut pts = Vec::with_capacity(count);
    let inv = TAU / (count as f32);
    for i in 0..count {
        let theta = (i as f32) * inv;
        let r = shape_radius_at_angle(shape, theta) * radius;
        pts.push(Pos2::new(
            center.x + r * theta.cos(),
            center.y + r * theta.sin(),
        ));
    }
    pts
}

/// Morphs smoothly between `from` and `to` at progress `t` (typically `0.0..=1.0`,
/// allowing subtle spatial spring overshoot within `[-0.25, 1.25]`).
pub fn morph_shape_points(
    from: MaterialShape,
    to: MaterialShape,
    t: f32,
    center: Pos2,
    radius: f32,
    segments: usize,
) -> Vec<Pos2> {
    let count = segments.max(12);
    let t_safe = t.clamp(-0.25, 1.25);
    let mut pts = Vec::with_capacity(count);
    let inv = TAU / (count as f32);
    for i in 0..count {
        let theta = (i as f32) * inv;
        let r_from = shape_radius_at_angle(from, theta);
        let r_to = shape_radius_at_angle(to, theta);
        let r = (r_from + (r_to - r_from) * t_safe).max(0.1) * radius;
        pts.push(Pos2::new(
            center.x + r * theta.cos(),
            center.y + r * theta.sin(),
        ));
    }
    pts
}

/// Renders a star-shaped polygon (including concave M3 Expressive shapes) using an
/// `egui::epaint::Mesh` triangle fan anchored at `center`, plus an optional perimeter stroke.
pub fn draw_morphed_shape(
    painter: &Painter,
    center: Pos2,
    points: &[Pos2],
    fill: Color32,
    stroke: Stroke,
) {
    let n = points.len();
    if n < 3 {
        return;
    }

    if fill != Color32::TRANSPARENT {
        let mut mesh = Mesh::default();
        mesh.vertices.reserve(n + 1);
        mesh.indices.reserve(n * 3);

        mesh.vertices.push(Vertex {
            pos: center,
            uv: WHITE_UV,
            color: fill,
        });
        for &pos in points {
            mesh.vertices.push(Vertex {
                pos,
                uv: WHITE_UV,
                color: fill,
            });
        }
        for i in 0..n {
            let curr = (i + 1) as u32;
            let next = if i + 1 == n { 1 } else { (i + 2) as u32 };
            mesh.indices.extend_from_slice(&[0, curr, next]);
        }
        painter.add(Shape::mesh(mesh));
    }

    if stroke.width > 0.0 && stroke.color != Color32::TRANSPARENT {
        painter.add(Shape::closed_line(points.to_vec(), stroke));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_SHAPES: [MaterialShape; 7] = [
        MaterialShape::Circle,
        MaterialShape::RoundedSquare,
        MaterialShape::Pill,
        MaterialShape::Squircle,
        MaterialShape::Cookie8,
        MaterialShape::SoftBurst,
        MaterialShape::Clover4,
    ];

    #[test]
    fn sample_points_count_finite_and_symmetric() {
        let center = Pos2::new(100.0, 50.0);
        let radius = 24.0;
        let segs = 64;

        for shape in ALL_SHAPES {
            let pts = sample_shape_points(shape, center, radius, segs);
            assert_eq!(pts.len(), segs);
            for p in &pts {
                assert!(p.x.is_finite() && p.y.is_finite());
                let dist = p.distance(center);
                assert!(
                    dist > radius * 0.4 && dist <= radius * 1.05,
                    "Shape {shape:?} vertex out of expected radial bounds: {dist}"
                );
            }
            // Opposite vertices (index i and i + segs/2) must be point-symmetric around center.
            for i in 0..(segs / 2) {
                let a = pts[i];
                let b = pts[i + segs / 2];
                let mid_x = 0.5 * (a.x + b.x);
                let mid_y = 0.5 * (a.y + b.y);
                assert!(
                    (mid_x - center.x).abs() < 1e-3 && (mid_y - center.y).abs() < 1e-3,
                    "Shape {shape:?} failed central symmetry at index {i}"
                );
            }
        }
    }

    #[test]
    fn morph_endpoints_and_midpoint_are_exact() {
        let center = Pos2::new(20.0, 30.0);
        let radius = 16.0;
        let segs = 48;

        let p0 = sample_shape_points(MaterialShape::Circle, center, radius, segs);
        let p1 = sample_shape_points(MaterialShape::Cookie8, center, radius, segs);

        let m0 = morph_shape_points(
            MaterialShape::Circle,
            MaterialShape::Cookie8,
            0.0,
            center,
            radius,
            segs,
        );
        let m_mid = morph_shape_points(
            MaterialShape::Circle,
            MaterialShape::Cookie8,
            0.5,
            center,
            radius,
            segs,
        );
        let m1 = morph_shape_points(
            MaterialShape::Circle,
            MaterialShape::Cookie8,
            1.0,
            center,
            radius,
            segs,
        );

        for i in 0..segs {
            assert!(m0[i].distance(p0[i]) < 1e-4);
            assert!(m1[i].distance(p1[i]) < 1e-4);
            let expected_mid = Pos2::new(0.5 * (p0[i].x + p1[i].x), 0.5 * (p0[i].y + p1[i].y));
            assert!(m_mid[i].distance(expected_mid) < 1e-4);
        }
    }
}
