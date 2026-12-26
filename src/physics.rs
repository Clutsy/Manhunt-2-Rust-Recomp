//! First-person player collision and movement against the DLRW world
//! triangles (no original collision files or physics code are used).
//!
//! The collider stores every world triangle in an XZ spatial hash. Floor
//! queries cast a vertical line against up-facing triangles; horizontal
//! movement pushes a vertical cylinder out of wall-like triangles, with
//! step-up over small ledges, gravity and jumping.

use crate::world::World;
use std::collections::HashMap;

const CELL: f32 = 4.0;
/// Triangles with `normal.y` at or above this value count as floors.
const FLOOR_NY: f32 = 0.55;
/// Triangles with `|normal.y|` below this value count as walls.
const WALL_NY: f32 = 0.6;
pub const STEP_HEIGHT: f32 = 0.55;
pub const EYE_HEIGHT: f32 = 1.62;
const GRAVITY: f32 = 20.0;
const JUMP_SPEED: f32 = 6.2;

fn cell_of(v: f32) -> i32 {
    (v / CELL).floor() as i32
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-12 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 0.0, 0.0]
    }
}

pub struct Collider {
    tris: Vec<[[f32; 3]; 3]>,
    normals: Vec<[f32; 3]>,
    cells: HashMap<(i32, i32), Vec<u32>>,
}

/// Barycentric coordinates of (x, z) in the XZ projection of `t`, with a
/// small tolerance so adjacent floor tiles do not leave cracks.
fn bary_xz(x: f32, z: f32, t: &[[f32; 3]; 3]) -> Option<(f32, f32, f32)> {
    let (ax, az) = (t[0][0], t[0][2]);
    let (bx, bz) = (t[1][0], t[1][2]);
    let (cx, cz) = (t[2][0], t[2][2]);
    let den = (bz - cz) * (ax - cx) + (cx - bx) * (az - cz);
    if den.abs() < 1e-9 {
        return None;
    }
    let u = ((bz - cz) * (x - cx) + (cx - bx) * (z - cz)) / den;
    let v = ((cz - az) * (x - cx) + (ax - cx) * (z - cz)) / den;
    let w = 1.0 - u - v;
    const EPS: f32 = 0.02;
    if u < -EPS || v < -EPS || w < -EPS {
        return None;
    }
    Some((u, v, w))
}

fn closest_on_segment_2d(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [p[0] - a[0], p[1] - a[1]];
    let d = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if d > 1e-12 {
        ((ap[0] * ab[0] + ap[1] * ab[1]) / d).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [a[0] + ab[0] * t, a[1] + ab[1] * t]
}

fn closest_point_xz(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> [f32; 2] {
    let d1 = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let d2 = (c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0]);
    let d3 = (a[0] - c[0]) * (p[1] - c[1]) - (a[1] - c[1]) * (p[0] - c[0]);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    if !(neg && pos) {
        return p;
    }
    let q1 = closest_on_segment_2d(p, a, b);
    let q2 = closest_on_segment_2d(p, b, c);
    let q3 = closest_on_segment_2d(p, c, a);
    let dist2 = |q: [f32; 2]| (q[0] - p[0]) * (q[0] - p[0]) + (q[1] - p[1]) * (q[1] - p[1]);
    let mut best = q1;
    let mut bd = dist2(q1);
    let d2v = dist2(q2);
    if d2v < bd {
        best = q2;
        bd = d2v;
    }
    if dist2(q3) < bd {
        best = q3;
    }
    best
}

impl Collider {
    pub fn from_world(world: &World) -> Collider {
        let mut c = Collider { tris: Vec::new(), normals: Vec::new(), cells: HashMap::new() };
        for block in &world.blocks {
            for f in &block.faces {
                let a = block.vertices[f[0] as usize].pos;
                let b = block.vertices[f[1] as usize].pos;
                let cc = block.vertices[f[2] as usize].pos;
                if !a.iter().chain(b.iter()).chain(cc.iter()).all(|v| v.is_finite()) {
                    continue;
                }
                let n = normalize(cross(sub(b, a), sub(cc, a)));
                if n == [0.0, 0.0, 0.0] {
                    continue;
                }
                let ti = c.tris.len() as u32;
                c.tris.push([a, b, cc]);
                c.normals.push(n);
                let x0 = cell_of(a[0].min(b[0]).min(cc[0]));
                let x1 = cell_of(a[0].max(b[0]).max(cc[0]));
                let z0 = cell_of(a[2].min(b[2]).min(cc[2]));
                let z1 = cell_of(a[2].max(b[2]).max(cc[2]));
                let mut inserted = 0usize;
                'outer: for cx in x0..=x1 {
                    for cz in z0..=z1 {
                        c.cells.entry((cx, cz)).or_default().push(ti);
                        inserted += 1;
                        if inserted >= 512 {
                            break 'outer;
                        }
                    }
                }
            }
        }
        c
    }

    pub fn triangle_count(&self) -> usize {
        self.tris.len()
    }

    /// Highest walkable floor surface at (x, z) with height in
    /// `[from_y - max_drop, from_y]`.
    pub fn floor_below(&self, x: f32, z: f32, from_y: f32, max_drop: f32) -> Option<f32> {
        let key = (cell_of(x), cell_of(z));
        let mut best: Option<f32> = None;
        if let Some(list) = self.cells.get(&key) {
            for &ti in list {
                let n = &self.normals[ti as usize];
                if n[1] < FLOOR_NY {
                    continue;
                }
                let t = &self.tris[ti as usize];
                if let Some((u, v, w)) = bary_xz(x, z, t) {
                    let y = u * t[0][1] + v * t[1][1] + w * t[2][1];
                    if y <= from_y + 1e-3 && y >= from_y - max_drop {
                        if best.map_or(true, |b| y > b) {
                            best = Some(y);
                        }
                    }
                }
            }
        }
        best
    }

    /// Push a vertical cylinder (feet at `pos`, given radius and height) out
    /// of wall triangles. Returns the adjusted position (x, z change only).
    pub fn resolve_circle(&self, pos: [f32; 3], radius: f32, height: f32) -> [f32; 3] {
        let (mut x, mut z) = (pos[0], pos[2]);
        for _ in 0..4 {
            let key = (cell_of(x), cell_of(z));
            let mut best: Option<(f32, f32, f32)> = None;
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let Some(list) = self.cells.get(&(key.0 + dx, key.1 + dz)) else { continue };
                    for &ti in list {
                        let n = &self.normals[ti as usize];
                        if n[1].abs() >= WALL_NY {
                            continue;
                        }
                        let t = &self.tris[ti as usize];
                        let tri_min_y = t[0][1].min(t[1][1]).min(t[2][1]);
                        let tri_max_y = t[0][1].max(t[1][1]).max(t[2][1]);
                        if tri_max_y < pos[1] + 0.35 || tri_min_y > pos[1] + height {
                            continue;
                        }
                        let q = closest_point_xz(
                            [x, z],
                            [t[0][0], t[0][2]],
                            [t[1][0], t[1][2]],
                            [t[2][0], t[2][2]],
                        );
                        let vx = x - q[0];
                        let vz = z - q[1];
                        let d2 = vx * vx + vz * vz;
                        if d2 >= radius * radius {
                            continue;
                        }
                        let d = d2.sqrt();
                        let (nx, nz, pen) = if d > 1e-5 {
                            (vx / d, vz / d, radius - d)
                        } else {
                            let nl = (n[0] * n[0] + n[2] * n[2]).sqrt().max(1e-6);
                            (n[0] / nl, n[2] / nl, radius)
                        };
                        if best.map_or(true, |b| pen > b.0) {
                            best = Some((pen, nx, nz));
                        }
                    }
                }
            }
            match best {
                Some((pen, nx, nz)) => {
                    x += nx * (pen + 1e-4);
                    z += nz * (pen + 1e-4);
                }
                None => break,
            }
        }
        [x, pos[1], z]
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MoveInput {
    pub forward: f32,
    pub right: f32,
    pub jump: bool,
    pub run: bool,
}

#[derive(Debug, Clone)]
pub struct Player {
    /// Feet position in world coordinates (Y-up).
    pub pos: [f32; 3],
    pub vy: f32,
    pub grounded: bool,
    pub radius: f32,
    pub height: f32,
}

impl Player {
    pub fn new(feet: [f32; 3]) -> Player {
        Player { pos: feet, vy: 0.0, grounded: false, radius: 0.32, height: 1.75 }
    }

    pub fn eye_pos(&self) -> [f32; 3] {
        [self.pos[0], self.pos[1] + EYE_HEIGHT, self.pos[2]]
    }

    /// Advance one physics step. `yaw` is in radians (same convention as
    /// `Camera::yaw`: forward = `[sin(yaw), 0, cos(yaw)]`).
    pub fn step(&mut self, col: &Collider, yaw: f32, input: &MoveInput, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return;
        }
        let (sy, cy) = yaw.sin_cos();
        let speed = if input.run { 5.4 } else { 3.1 };
        let mut wx = sy * input.forward + cy * input.right;
        let mut wz = cy * input.forward - sy * input.right;
        let wl = (wx * wx + wz * wz).sqrt();
        if wl > 1.0 {
            wx /= wl;
            wz /= wl;
        }
        let dx = wx * speed * dt;
        let dz = wz * speed * dt;
        let dist = (dx * dx + dz * dz).sqrt();
        let substeps = ((dist / 0.12).ceil() as usize).max(1);
        let (sdx, sdz) = (dx / substeps as f32, dz / substeps as f32);
        for _ in 0..substeps {
            let target = [self.pos[0] + sdx, self.pos[1], self.pos[2] + sdz];
            let mut p = col.resolve_circle(target, self.radius, self.height);
            if self.grounded {
                if let Some(gy) = col.floor_below(p[0], p[2], p[1] + STEP_HEIGHT, STEP_HEIGHT + 0.05) {
                    if gy > p[1] {
                        p[1] = gy;
                    }
                }
            }
            self.pos[0] = p[0];
            self.pos[1] = p[1];
            self.pos[2] = p[2];
        }

        if input.jump && self.grounded {
            self.vy = JUMP_SPEED;
            self.grounded = false;
        }
        self.vy -= GRAVITY * dt;
        let mut new_y = self.pos[1] + self.vy * dt;
        let from_y = if self.grounded { self.pos[1] + STEP_HEIGHT } else { self.pos[1] + 0.05 };
        let max_drop = (from_y - new_y).max(0.0) + STEP_HEIGHT + 0.1;
        let ground = col.floor_below(self.pos[0], self.pos[2], from_y, max_drop);
        match ground {
            Some(gy) if self.vy <= 0.0 && new_y <= gy + 1e-3 => {
                new_y = gy;
                self.vy = 0.0;
                self.grounded = true;
            }
            _ => {
                if self.grounded {
                    // Still supported (flat floor or a descending step) or
                    // walked off an edge and started to fall.
                    match col.floor_below(self.pos[0], self.pos[2], self.pos[1] + 0.05, STEP_HEIGHT + 0.1) {
                        Some(gy) if self.vy <= 0.0 && (self.pos[1] - gy).abs() <= STEP_HEIGHT + 0.02 => {
                            new_y = gy;
                            self.vy = 0.0;
                        }
                        _ => {
                            self.grounded = false;
                        }
                    }
                }
            }
        }
        self.pos[1] = new_y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{World, WorldBlock, WorldVertex};

    fn v(pos: [f32; 3]) -> WorldVertex {
        WorldVertex { pos, normal: [0.0, 1.0, 0.0], color: [255, 255, 255, 255], uv: [0.0, 0.0] }
    }

    /// 10x10 floor at y=0 plus a 3-high wall at x=5 (z from 0 to 10).
    fn test_world() -> World {
        let vertices = vec![
            v([0.0, 0.0, 0.0]),
            v([10.0, 0.0, 0.0]),
            v([10.0, 0.0, 10.0]),
            v([0.0, 0.0, 10.0]),
            v([5.0, 0.0, 0.0]),
            v([5.0, 3.0, 0.0]),
            v([5.0, 3.0, 10.0]),
            v([5.0, 0.0, 10.0]),
        ];
        let faces = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
        let block = WorldBlock {
            offset: 0,
            size: 0,
            vertex_element_type: 0,
            vertex_stride: 0,
            material_ids: Vec::new(),
            vertices,
            faces,
            face_materials: vec![0; 4],
            invalid_vertices: 0,
            invalid_face_indices: 0,
        };
        World {
            packed: false,
            file_size: 0,
            decoded_size: 0,
            reloc_count: 0,
            bounds_min: [0.0, 0.0, 0.0],
            bounds_max: [10.0, 3.0, 10.0],
            materials: Vec::new(),
            blocks: vec![block],
            rejected_candidates: 0,
        }
    }

    #[test]
    fn floor_queries_find_ground() {
        let w = test_world();
        let col = Collider::from_world(&w);
        assert_eq!(col.floor_below(2.0, 5.0, 1.0, 2.0), Some(0.0));
        assert_eq!(col.floor_below(20.0, 5.0, 1.0, 2.0), None);
        assert_eq!(col.floor_below(2.0, 5.0, -1.0, 2.0), None);
    }

    #[test]
    fn player_falls_and_lands_on_floor() {
        let w = test_world();
        let col = Collider::from_world(&w);
        let mut p = Player::new([2.0, 3.0, 5.0]);
        let idle = MoveInput::default();
        let mut min_y = p.pos[1];
        for _ in 0..180 {
            p.step(&col, 0.0, &idle, 1.0 / 60.0);
            min_y = min_y.min(p.pos[1]);
        }
        assert!(p.grounded, "must land");
        assert!((p.pos[1]).abs() < 1e-3, "feet on floor, got {}", p.pos[1]);
        assert!(min_y >= -0.01, "never sinks through the floor: {min_y}");
    }

    #[test]
    fn wall_blocks_horizontal_movement() {
        let w = test_world();
        let col = Collider::from_world(&w);
        let mut p = Player::new([2.0, 0.02, 5.0]);
        let idle = MoveInput::default();
        for _ in 0..30 {
            p.step(&col, 0.0, &idle, 1.0 / 60.0);
        }
        assert!(p.grounded);
        let input = MoveInput { forward: 1.0, ..Default::default() };
        let yaw = std::f32::consts::FRAC_PI_2; // forward = +x
        for _ in 0..180 {
            p.step(&col, yaw, &input, 1.0 / 60.0);
        }
        assert!(p.pos[0] > 4.4, "walked toward the wall: x={}", p.pos[0]);
        assert!(p.pos[0] <= 5.0 - 0.32 + 0.02, "stopped by the wall: x={}", p.pos[0]);
        assert!((p.pos[1]).abs() < 1e-3, "stays on the floor: y={}", p.pos[1]);
        assert!((p.pos[2] - 5.0).abs() < 0.05, "no sideways drift: z={}", p.pos[2]);
    }

    #[test]
    fn jump_rises_and_lands() {
        let w = test_world();
        let col = Collider::from_world(&w);
        let mut p = Player::new([2.0, 0.02, 5.0]);
        let idle = MoveInput::default();
        for _ in 0..40 {
            p.step(&col, 0.0, &idle, 1.0 / 60.0);
        }
        assert!(p.grounded);
        let base = p.pos[1];
        p.step(&col, 0.0, &MoveInput { jump: true, ..Default::default() }, 1.0 / 60.0);
        let mut apex = p.pos[1];
        for _ in 0..150 {
            p.step(&col, 0.0, &idle, 1.0 / 60.0);
            apex = apex.max(p.pos[1]);
        }
        assert!(apex - base > 0.5, "jump apex {} too low", apex - base);
        assert!(p.grounded, "landed after the jump");
        assert!((p.pos[1] - base).abs() < 1e-3, "back on the floor");
    }
}
