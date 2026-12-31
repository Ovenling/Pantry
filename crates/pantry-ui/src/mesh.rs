//! Animated tile glyphs and image meshes.
use egui::{Color32, Mesh, Pos2, Rect, Vec2, epaint::Vertex};

// Animated glyphs are sampled between pixels. Rasterize at twice the
// native density and draw at the original logical size.
pub(crate) const TEXT_RASTER_SCALE: f32 = 2.0;

#[derive(Clone, Copy)]
pub(crate) struct Pose {
    pub center: Pos2,
    pub scale: f32,
    pub angle: f32,
    pub lift: f32,
    pub opacity: f32,
    pub offset: Vec2,
}
impl Pose {
    pub fn point(self, point: Pos2) -> Pos2 {
        let v = (point - self.center) * self.scale;
        let (s, c) = self.angle.sin_cos();
        self.center + egui::vec2(c * v.x - s * v.y, s * v.x + c * v.y - self.lift) + self.offset
    }
    pub fn apply(self, mesh: &mut Mesh) {
        for v in &mut mesh.vertices {
            v.pos = self.point(v.pos);
            v.color = v.color.gamma_multiply(self.opacity);
        }
    }
}

pub(crate) struct ImageRegion {
    pub rect: Rect,
    pub uv: Rect,
    pub corner_radius: f32,
    pub corners: Corners,
}

#[derive(Clone, Copy)]
pub(crate) enum Corners {
    Rounded,
    SquareRight,
    SquareTop,
    Badge,
}
impl From<Rect> for ImageRegion {
    fn from(rect: Rect) -> Self {
        Self {
            rect,
            uv: Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
            corner_radius: 0.0,
            corners: Corners::Rounded,
        }
    }
}

pub(crate) fn image(
    texture: egui::TextureId,
    region: impl Into<ImageRegion>,
    tint: Color32,
    pose: Pose,
    pixels_per_point: f32,
) -> Mesh {
    let ImageRegion {
        rect,
        uv,
        corner_radius,
        corners,
    } = region.into();
    if corner_radius > 0.0 && rect.width() > 0.0 && rect.height() > 0.0 {
        return flat_rounded_image(
            texture,
            rect,
            uv,
            corner_radius,
            corners,
            tint,
            pose,
            pixels_per_point,
        );
    }
    let xs = grid(1, corner_radius / rect.width());
    let ys = grid(1, corner_radius / rect.height());
    let columns = xs.len() as u32 - 1;
    let rows = ys.len() as u32 - 1;
    let mut mesh = Mesh::with_texture(texture);
    for &y in &ys {
        for &x in &xs {
            let mut pos = rect.min + rect.size() * egui::vec2(x, y);
            let round_corner = match corners {
                Corners::Rounded => true,
                Corners::SquareRight => x < 0.5,
                Corners::SquareTop => y >= 0.5,
                // The badge is attached to the tile's top and left edges.
                Corners::Badge => (x < 0.5) == (y < 0.5),
            };
            if corner_radius > 0.0 && round_corner {
                let center = rect.shrink(corner_radius).clamp(pos);
                let delta = pos - center;
                if delta.length_sq() > corner_radius * corner_radius {
                    pos = center + delta.normalized() * corner_radius;
                }
            }
            let coordinate = (pos - rect.min) / rect.size();
            mesh.vertices.push(Vertex {
                pos,
                uv: uv.min + uv.size() * coordinate,
                color: tint,
            });
        }
    }
    for y in 0..rows {
        for x in 0..columns {
            let i = y * (columns + 1) + x;
            mesh.add_triangle(i, i + 1, i + columns + 1);
            mesh.add_triangle(i + 1, i + columns + 2, i + columns + 1);
        }
    }
    pose.apply(&mut mesh);
    {
        // Texture filtering smooths image texels, but not the edge of this
        // custom mesh. Feather its boundary after animation so the
        // transition stays one physical pixel wide at every display density.
        let boundary: Vec<u32> = (0..=columns)
            .chain((1..=rows).map(|y| y * (columns + 1) + columns))
            .chain((0..columns).rev().map(|x| rows * (columns + 1) + x))
            .chain((1..rows).rev().map(|y| y * (columns + 1)))
            .collect();
        let half_width =
            (0.5 / pixels_per_point).min(rect.width().min(rect.height()) * pose.scale * 0.25);
        feather(&mut mesh, &boundary, half_width);
    }
    mesh
}

/// A flat rounded card needs a curved silhouette, not a Cartesian grid over
/// its entire interior. A center fan preserves affine image UVs while keeping
/// mesh work proportional to the perimeter instead of the area.
#[allow(clippy::too_many_arguments)]
fn flat_rounded_image(
    texture: egui::TextureId,
    rect: Rect,
    uv: Rect,
    corner_radius: f32,
    corners: Corners,
    tint: Color32,
    pose: Pose,
    pixels_per_point: f32,
) -> Mesh {
    let radius = corner_radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);
    let [top_left, top_right, bottom_right, bottom_left] = match corners {
        Corners::Rounded => [true; 4],
        Corners::SquareRight => [true, false, false, true],
        Corners::SquareTop => [false, false, true, true],
        Corners::Badge => [true, false, true, false],
    };
    let mut boundary = Vec::with_capacity(36);
    boundary.push(if top_left {
        egui::pos2(rect.left() + radius, rect.top())
    } else {
        rect.left_top()
    });
    let mut corner = |enabled: bool, center: Pos2, from: f32, to: f32, square: Pos2, last: bool| {
        const SEGMENTS: u32 = 4;
        if enabled {
            for step in 0..=SEGMENTS {
                if last && step == SEGMENTS {
                    break;
                }
                let angle = from + (to - from) * step as f32 / SEGMENTS as f32;
                boundary.push(center + radius * egui::vec2(angle.cos(), angle.sin()));
            }
        } else if !last {
            boundary.push(square);
        }
    };
    corner(
        top_right,
        rect.right_top() + egui::vec2(-radius, radius),
        -std::f32::consts::FRAC_PI_2,
        0.0,
        rect.right_top(),
        false,
    );
    corner(
        bottom_right,
        rect.right_bottom() - Vec2::splat(radius),
        0.0,
        std::f32::consts::FRAC_PI_2,
        rect.right_bottom(),
        false,
    );
    corner(
        bottom_left,
        rect.left_bottom() + egui::vec2(radius, -radius),
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
        rect.left_bottom(),
        false,
    );
    corner(
        top_left,
        rect.left_top() + Vec2::splat(radius),
        std::f32::consts::PI,
        std::f32::consts::PI * 1.5,
        rect.left_top(),
        true,
    );
    let mut mesh = Mesh::with_texture(texture);
    for pos in std::iter::once(rect.center()).chain(boundary.iter().copied()) {
        let coordinate = (pos - rect.min) / rect.size();
        mesh.vertices.push(Vertex {
            pos,
            uv: uv.min + uv.size() * coordinate,
            color: tint,
        });
    }
    for index in 0..boundary.len() as u32 {
        mesh.add_triangle(0, index + 1, (index + 1) % boundary.len() as u32 + 1);
    }
    pose.apply(&mut mesh);
    let outline = (1..=boundary.len() as u32).collect::<Vec<_>>();
    let half_width =
        (0.5 / pixels_per_point).min(rect.width().min(rect.height()) * pose.scale * 0.25);
    feather(&mut mesh, &outline, half_width);
    mesh
}

fn grid(steps: u32, corner: f32) -> Vec<f32> {
    let mut values: Vec<_> = (0..=steps).map(|i| i as f32 / steps as f32).collect();
    if corner > 0.0 {
        // A rounded corner is part of the mesh silhouette. Its old three-point
        // approximation stayed visibly angular even with a feathered edge.
        for i in 0..=8 {
            let offset = corner * i as f32 / 8.0;
            values.extend([offset, 1.0 - offset]);
        }
        values.sort_by(f32::total_cmp);
        values.dedup();
    }
    values
}

fn feather(mesh: &mut Mesh, boundary: &[u32], half_width: f32) {
    let original: Vec<_> = boundary
        .iter()
        .map(|&i| mesh.vertices[i as usize])
        .collect();
    let outer = mesh.vertices.len() as u32;
    for (i, vertex) in original.iter().enumerate() {
        let previous = original[(i + original.len() - 1) % original.len()].pos;
        let next = original[(i + 1) % original.len()].pos;
        let a = (vertex.pos - previous).normalized();
        let b = (next - vertex.pos).normalized();
        let a = egui::vec2(a.y, -a.x);
        let b = egui::vec2(b.y, -b.x);
        let normal = (a + b).normalized();
        let offset = normal * (half_width / normal.dot(b).max(0.1));
        mesh.vertices[boundary[i] as usize].pos -= offset;
        mesh.vertices.push(Vertex {
            pos: vertex.pos + offset,
            // Keep the edge texel throughout the transparent fringe. The
            // selected UV range remains in the opaque image mesh.
            uv: vertex.uv,
            color: Color32::TRANSPARENT,
        });
    }
    for i in 0..boundary.len() {
        let next = (i + 1) % boundary.len();
        mesh.add_triangle(boundary[i], outer + i as u32, boundary[next]);
        mesh.add_triangle(boundary[next], outer + i as u32, outer + next as u32);
    }
}

pub(crate) fn text(
    galley: &egui::Galley,
    pos: Pos2,
    atlas_size: Vec2,
    color: Color32,
    pose: Pose,
) -> Mesh {
    let mut mesh = Mesh::default();
    for row in &galley.rows {
        let mut part = row.visuals.mesh.clone();
        for v in &mut part.vertices {
            let point = pos + (row.pos.to_vec2() + v.pos.to_vec2()) / TEXT_RASTER_SCALE;
            v.pos = point;
            // Row meshes use atlas texels, unlike regular image meshes.
            v.uv.x /= atlas_size.x;
            v.uv.y /= atlas_size.y;
            v.color = color;
        }
        mesh.append(part);
    }
    pose.apply(&mut mesh);
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_flat_tiles_have_a_one_pixel_transparent_fringe() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(140.0));
        let pose = Pose {
            center: rect.center(),
            scale: 1.035,
            angle: 0.018,
            lift: 5.0,
            opacity: 1.0,
            offset: Vec2::ZERO,
        };
        for density in [1.0, 1.5, 2.0] {
            let mesh = image(
                egui::TextureId::default(),
                rect,
                Color32::WHITE,
                pose,
                density,
            );
            assert_eq!(mesh.vertices.len(), 8);
            assert!(mesh.is_valid());
            for vertex in mesh.vertices.iter().skip(4) {
                assert_eq!(vertex.color, Color32::TRANSPARENT);
                let inner = mesh
                    .vertices
                    .iter()
                    .take(4)
                    .find(|v| v.uv == vertex.uv)
                    .unwrap();
                assert!((inner.pos.distance(vertex.pos) * density - 2.0_f32.sqrt()).abs() < 0.001);
            }
        }
    }

    #[test]
    fn rounded_tile_corner_has_subpixel_silhouette_segments() {
        let samples = grid(1, 9.0 / 128.0);
        let corner: Vec<_> = samples.into_iter().filter(|x| *x <= 9.0 / 128.0).collect();
        assert!(corner.len() >= 9);
        assert!(
            corner
                .windows(2)
                .all(|pair| (pair[1] - pair[0]) * 128.0 <= 1.125)
        );
    }

    #[test]
    fn flat_rounded_tiles_keep_uvs_and_bound_mesh_work() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(128.0));
        let uv = Rect::from_min_max(egui::pos2(0.25, 0.0), egui::pos2(0.75, 1.0));
        let pose = Pose {
            center: rect.center(),
            scale: 1.0,
            angle: 0.0,
            lift: 0.0,
            opacity: 1.0,
            offset: Vec2::ZERO,
        };
        for corners in [
            Corners::Rounded,
            Corners::SquareRight,
            Corners::SquareTop,
            Corners::Badge,
        ] {
            let mesh = image(
                egui::TextureId::Managed(1),
                ImageRegion {
                    rect,
                    uv,
                    corner_radius: 9.0,
                    corners,
                },
                Color32::WHITE,
                pose,
                1.0,
            );
            assert!(mesh.is_valid());
            assert!(mesh.indices.len() / 3 <= 60);
            assert_eq!(mesh.vertices[0].uv, uv.center());
            assert!(mesh.vertices.iter().all(|vertex| uv.contains(vertex.uv)));
        }
    }
}
