//! Software renderer written from scratch: perspective camera, near clipping,
//! z-buffer, perspective-correct texture mapping, vertex-colour tint and
//! two-sided directional lighting.
//!
//! It renders `World` geometry with decoded `TCDT` textures; no GPU or
//! external graphics library is used.

use crate::tex::TexArchive;
use crate::world::{World, WorldVertex};
use std::collections::HashMap;
use std::path::Path;

/// Height of a texture tile in world units per UV unit.
const UV_SCALE: f32 = 1.0;
/// Clear colour when no geometry covers a pixel.
pub const SKY_RGB: [u8; 3] = [22, 26, 34];
/// Alpha-test threshold for textures with an alpha channel.
const ALPHA_CUTOFF: u8 = 128;

/// Packed top-down RGBA texture (`[r, g, b, a]` in little-endian bytes).
#[derive(Debug, Clone)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Texture {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Texture {
        let pixels = rgba
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        Texture { width, height, pixels }
    }
}

/// Texture archives loaded for a world, indexed by lower-cased texture name.
pub struct TextureSet {
    archives: Vec<TexArchive>,
    index: HashMap<String, (usize, usize)>,
}

impl Default for TextureSet {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureSet {
    pub fn new() -> Self {
        Self { archives: Vec::new(), index: HashMap::new() }
    }

    /// Parse a `TCDT` archive and register its texture names (first hit wins).
    pub fn add_archive(&mut self, path: &Path) -> Result<(), String> {
        let raw = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let archive = TexArchive::parse(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
        let ai = self.archives.len();
        for (ti, t) in archive.textures.iter().enumerate() {
            self.index
                .entry(t.name.to_ascii_lowercase())
                .or_insert((ai, ti));
        }
        self.archives.push(archive);
        Ok(())
    }

    pub fn archive_count(&self) -> usize {
        self.archives.len()
    }

    pub fn find(&self, name: &str) -> Option<(usize, usize)> {
        self.index.get(&name.to_ascii_lowercase()).copied()
    }

    /// Decode the top mip level of the named texture.
    pub fn texture(&self, name: &str) -> Option<Texture> {
        let (ai, ti) = self.find(name)?;
        let img = self.archives[ai].decode_rgba(ti).ok()?;
        Some(Texture::from_rgba(img.width, img.height, &img.rgba))
    }
}

/// Decoded textures for every global material of a world.
pub struct WorldTextures {
    pub slots: Vec<Option<Texture>>,
    /// Material colour used when no texture is available.
    pub fallback: Vec<[u8; 3]>,
    pub missing: Vec<String>,
    pub found: usize,
}

impl WorldTextures {
    /// Append a material slot for a model texture and return its index.
    pub fn add_external(&mut self, set: &TextureSet, name: &str, rgba: [u8; 4]) -> u16 {
        self.slots.push(if name.is_empty() { None } else { set.texture(name) });
        self.fallback.push([rgba[0], rgba[1], rgba[2]]);
        (self.slots.len() - 1) as u16
    }
}

/// Entity geometry block (world-space vertices, faces, material slots).
pub struct ExtraBlock {
    pub vertices: Vec<WorldVertex>,
    pub faces: Vec<[u16; 3]>,
    pub face_materials: Vec<u16>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

/// Decode the texture of every world material from the loaded archives.
pub fn load_world_textures(world: &World, set: &TextureSet) -> WorldTextures {
    let mut slots = Vec::with_capacity(world.materials.len());
    let mut fallback = Vec::with_capacity(world.materials.len());
    let mut missing = Vec::new();
    let mut found = 0usize;
    for material in &world.materials {
        match set.texture(&material.name) {
            Some(texture) => {
                found += 1;
                slots.push(Some(texture));
            }
            None => {
                if !material.name.is_empty() {
                    missing.push(material.name.clone());
                }
                slots.push(None);
            }
        }
        fallback.push([material.rgba[0], material.rgba[1], material.rgba[2]]);
    }
    WorldTextures { slots, fallback, missing, found }
}

/// Free-fly perspective camera. Y is up, angles are radians.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y_deg: f32,
    pub near: f32,
}

impl Camera {
    pub fn new(pos: [f32; 3], yaw_deg: f32, pitch_deg: f32) -> Self {
        Camera {
            pos,
            yaw: yaw_deg.to_radians(),
            pitch: pitch_deg.to_radians(),
            fov_y_deg: 70.0,
            near: 0.08,
        }
    }

    /// Orthonormal basis `(right, up, forward)`.
    pub fn basis(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let forward = [sy * cp, sp, cy * cp];
        let right = [cy, 0.0, -sy];
        let up = [-sy * sp, cp, -cy * sp];
        (right, up, forward)
    }
}

/// Rendered RGBA8 frame, top-down.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct ClipVert {
    view: [f32; 3],
    pos: [f32; 3],
    color: [f32; 3],
    uv: [f32; 2],
}

fn pack(r: u8, g: u8, b: u8) -> u32 {
    u32::from_le_bytes([r, g, b, 0xff])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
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
    let len = dot(v, v).sqrt();
    if len > 1e-12 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl ClipVert {
    fn mix(&self, other: &ClipVert, t: f32) -> ClipVert {
        ClipVert {
            view: [
                lerp(self.view[0], other.view[0], t),
                lerp(self.view[1], other.view[1], t),
                lerp(self.view[2], other.view[2], t),
            ],
            pos: [
                lerp(self.pos[0], other.pos[0], t),
                lerp(self.pos[1], other.pos[1], t),
                lerp(self.pos[2], other.pos[2], t),
            ],
            color: [
                lerp(self.color[0], other.color[0], t),
                lerp(self.color[1], other.color[1], t),
                lerp(self.color[2], other.color[2], t),
            ],
            uv: [lerp(self.uv[0], other.uv[0], t), lerp(self.uv[1], other.uv[1], t)],
        }
    }
}

/// Sutherland-Hodgman clip of a triangle against the view-space plane `z >= near`.
fn clip_near(tri: &[ClipVert; 3], near: f32) -> Vec<ClipVert> {
    let mut out = Vec::with_capacity(4);
    for i in 0..3 {
        let cur = &tri[i];
        let next = &tri[(i + 1) % 3];
        let dc = cur.view[2] - near;
        let dn = next.view[2] - near;
        if dc >= 0.0 {
            out.push(*cur);
        }
        if (dc >= 0.0) != (dn >= 0.0) {
            let t = dc / (dc - dn);
            out.push(cur.mix(next, t));
        }
    }
    out
}

fn project(v: &ClipVert, focal: f32, aspect: f32, w: usize, h: usize) -> ([f32; 2], f32) {
    let z = v.view[2];
    let sx = (v.view[0] * focal / (aspect * z) * 0.5 + 0.5) * w as f32;
    let sy = (1.0 - (v.view[1] * focal / z * 0.5 + 0.5)) * h as f32;
    ([sx, sy], 1.0 / z)
}

fn wrap_tex(u: f32, size: u32) -> usize {
    let f = u - u.floor();
    ((f * size as f32) as u32).min(size.saturating_sub(1)) as usize
}

#[allow(clippy::too_many_arguments)]
fn raster_triangle(
    p: [[f32; 2]; 3],
    inv_z: [f32; 3],
    uv: [[f32; 2]; 3],
    col: [[f32; 3]; 3],
    tex: Option<&Texture>,
    fallback: [u8; 3],
    shade: f32,
    pixels: &mut [u32],
    depth: &mut [f32],
    w: usize,
    h: usize,
) {
    let (x0, y0) = (p[0][0], p[0][1]);
    let (x1, y1) = (p[1][0], p[1][1]);
    let (x2, y2) = (p[2][0], p[2][1]);
    let area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if !area.is_finite() || area.abs() < 1e-8 {
        return;
    }
    let raw_min_x = x0.min(x1).min(x2).floor();
    let raw_max_x = x0.max(x1).max(x2).ceil();
    let raw_min_y = y0.min(y1).min(y2).floor();
    let raw_max_y = y0.max(y1).max(y2).ceil();
    if raw_max_x < 0.0 || raw_min_x > (w as f32 - 1.0) {
        return;
    }
    if raw_max_y < 0.0 || raw_min_y > (h as f32 - 1.0) {
        return;
    }
    let min_x = raw_min_x.max(0.0) as usize;
    let max_x = raw_max_x.min(w as f32 - 1.0) as usize;
    let min_y = raw_min_y.max(0.0) as usize;
    let max_y = raw_max_y.min(h as f32 - 1.0) as usize;
    let inv_area = 1.0 / area;

    for py in min_y..=max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let mut b0 = ((y1 - y2) * (fx - x2) + (x2 - x1) * (fy - y2)) * inv_area;
            let mut b1 = ((y2 - y0) * (fx - x2) + (x0 - x2) * (fy - y2)) * inv_area;
            let mut b2 = 1.0 - b0 - b1;
            if b0 < -1e-5 || b1 < -1e-5 || b2 < -1e-5 {
                continue;
            }
            b0 = b0.max(0.0);
            b1 = b1.max(0.0);
            b2 = b2.max(0.0);
            let z0 = b0 * inv_z[0];
            let z1 = b1 * inv_z[1];
            let z2 = b2 * inv_z[2];
            let invz = z0 + z1 + z2;
            if invz <= 0.0 {
                continue;
            }
            let idx = py * w + px;
            if invz <= depth[idx] {
                continue;
            }
            let inv_sum = 1.0 / invz;
            let (tr, tg, tb) = if let Some(t) = tex {
                let u = (z0 * uv[0][0] + z1 * uv[1][0] + z2 * uv[2][0]) * inv_sum;
                let v = (z0 * uv[0][1] + z1 * uv[1][1] + z2 * uv[2][1]) * inv_sum;
                let tx = wrap_tex(u * UV_SCALE, t.width);
                let ty = wrap_tex(v * UV_SCALE, t.height);
                let tp = t.pixels[ty * t.width as usize + tx].to_le_bytes();
                if tp[3] < ALPHA_CUTOFF {
                    continue;
                }
                (tp[0] as f32, tp[1] as f32, tp[2] as f32)
            } else {
                (fallback[0] as f32, fallback[1] as f32, fallback[2] as f32)
            };
            let cr = (z0 * col[0][0] + z1 * col[1][0] + z2 * col[2][0]) * inv_sum;
            let cg = (z0 * col[0][1] + z1 * col[1][1] + z2 * col[2][1]) * inv_sum;
            let cb = (z0 * col[0][2] + z1 * col[1][2] + z2 * col[2][2]) * inv_sum;
            if invz <= depth[idx] {
                continue;
            }
            depth[idx] = invz;
            let r = (tr * shade * (0.35 + 1.8 * cr)).clamp(0.0, 255.0) as u8;
            let g = (tg * shade * (0.35 + 1.8 * cg)).clamp(0.0, 255.0) as u8;
            let b = (tb * shade * (0.35 + 1.8 * cb)).clamp(0.0, 255.0) as u8;
            pixels[idx] = pack(r, g, b);
        }
    }
}

/// Distance from a point to an axis-aligned box (0 when inside).
fn aabb_distance(p: [f32; 3], min: [f32; 3], max: [f32; 3]) -> f32 {
    let mut d2 = 0.0f32;
    for k in 0..3 {
        let v = if p[k] < min[k] {
            min[k] - p[k]
        } else if p[k] > max[k] {
            p[k] - max[k]
        } else {
            0.0
        };
        d2 += v * v;
    }
    d2.sqrt()
}

/// Transform world-space vertices into camera space.
fn view_space(
    vertices: &[WorldVertex],
    camera: &Camera,
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
) -> Vec<ClipVert> {
    let mut out = Vec::with_capacity(vertices.len());
    for v in vertices {
        let d = sub(v.pos, camera.pos);
        out.push(ClipVert {
            view: [dot(d, right), dot(d, up), dot(d, forward)],
            pos: v.pos,
            color: [
                v.color[0] as f32 / 255.0,
                v.color[1] as f32 / 255.0,
                v.color[2] as f32 / 255.0,
            ],
            uv: v.uv,
        });
    }
    out
}

/// Rasterize one triangle list (world block or extra entity block).
#[allow(clippy::too_many_arguments)]
fn draw_block(
    view_verts: &[ClipVert],
    faces: &[[u16; 3]],
    face_materials: &[u16],
    textures: &WorldTextures,
    focal: f32,
    aspect: f32,
    near: f32,
    light: [f32; 3],
    pixels: &mut [u32],
    depth: &mut [f32],
    w: usize,
    h: usize,
) {
    for (fi, tri) in faces.iter().enumerate() {
            let a = view_verts[tri[0] as usize];
            let b = view_verts[tri[1] as usize];
            let c = view_verts[tri[2] as usize];
            if a.view[2] < near && b.view[2] < near && c.view[2] < near {
                continue;
            }
            let n = cross(sub(b.pos, a.pos), sub(c.pos, a.pos));
            let nl = dot(n, n).sqrt();
            let ndotl = if nl > 1e-12 { dot(n, light).abs() / nl } else { 0.5 };
            let shade = 0.42 + 0.58 * ndotl;
            let material = face_materials.get(fi).copied().unwrap_or(0) as usize;
            let tex = textures.slots.get(material).and_then(|s| s.as_ref());
            let fallback = textures.fallback.get(material).copied().unwrap_or([128, 128, 128]);

            let clipped;
            let src: &[ClipVert] = if a.view[2] >= near && b.view[2] >= near && c.view[2] >= near {
                clipped = [a, b, c];
                &clipped[..]
            } else {
                clipped = [a, b, c];
                // `clipped_poly` keeps the clipped polygon alive for the fan loop.
                let poly = clip_near(&clipped, near);
                let projected: Vec<([f32; 2], f32)> =
                    poly.iter().map(|v| project(v, focal, aspect, w, h)).collect();
                for k in 1..poly.len().saturating_sub(1) {
                    let idxs = [0usize, k, k + 1];
                    raster_triangle(
                        [projected[idxs[0]].0, projected[idxs[1]].0, projected[idxs[2]].0],
                        [projected[idxs[0]].1, projected[idxs[1]].1, projected[idxs[2]].1],
                        [poly[idxs[0]].uv, poly[idxs[1]].uv, poly[idxs[2]].uv],
                        [poly[idxs[0]].color, poly[idxs[1]].color, poly[idxs[2]].color],
                        tex,
                        fallback,
                        shade,
                        pixels,
                        depth,
                        w,
                        h,
                    );
                }
                continue;
            };
            let pa = project(&src[0], focal, aspect, w, h);
            let pb = project(&src[1], focal, aspect, w, h);
            let pc = project(&src[2], focal, aspect, w, h);
            raster_triangle(
                [pa.0, pb.0, pc.0],
                [pa.1, pb.1, pc.1],
                [src[0].uv, src[1].uv, src[2].uv],
                [src[0].color, src[1].color, src[2].color],
                tex,
                fallback,
                shade,
                pixels,
                depth,
                w,
                h,
            );
    }
}

/// Draw distance for entity blocks (farther blocks are skipped).
const EXTRA_DRAW_DIST: f32 = 48.0;

/// Render the world from `camera` into an RGBA8 frame.
pub fn render_world(
    world: &World,
    textures: &WorldTextures,
    camera: &Camera,
    width: u32,
    height: u32,
) -> Frame {
    render_scene(world, &[], textures, camera, width, height)
}

/// Render the world plus optional entity blocks.
pub fn render_scene(
    world: &World,
    extra: &[ExtraBlock],
    textures: &WorldTextures,
    camera: &Camera,
    width: u32,
    height: u32,
) -> Frame {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut pixels = vec![pack(SKY_RGB[0], SKY_RGB[1], SKY_RGB[2]); w * h];
    let mut depth = vec![0.0f32; w * h];
    let (right, up, forward) = camera.basis();
    let focal = 1.0 / (camera.fov_y_deg.clamp(5.0, 170.0).to_radians() * 0.5).tan();
    let aspect = width as f32 / height as f32;
    let near = camera.near.max(0.001);
    let light = normalize([0.45, 0.8, 0.35]);

    for block in &world.blocks {
        let view_verts = view_space(&block.vertices, camera, right, up, forward);
        draw_block(
            &view_verts,
            &block.faces,
            &block.face_materials,
            textures,
            focal,
            aspect,
            near,
            light,
            &mut pixels,
            &mut depth,
            w,
            h,
        );
    }
    for block in extra {
        if aabb_distance(camera.pos, block.aabb_min, block.aabb_max) > EXTRA_DRAW_DIST {
            continue;
        }
        let view_verts = view_space(&block.vertices, camera, right, up, forward);
        draw_block(
            &view_verts,
            &block.faces,
            &block.face_materials,
            textures,
            focal,
            aspect,
            near,
            light,
            &mut pixels,
            &mut depth,
            w,
            h,
        );
    }

    let mut rgba = vec![0u8; w * h * 4];
    for (i, px) in pixels.iter().enumerate() {
        rgba[i * 4..i * 4 + 4].copy_from_slice(&px.to_le_bytes());
    }
    Frame { width: w as u32, height: h as u32, rgba }
}

/// Fraction of pixels covered by geometry (not the clear colour).
pub fn frame_coverage(frame: &Frame) -> f32 {
    let total = frame.rgba.chunks_exact(4).len().max(1);
    let covered = frame
        .rgba
        .chunks_exact(4)
        .filter(|p| p[0] != SKY_RGB[0] || p[1] != SKY_RGB[1] || p[2] != SKY_RGB[2])
        .count();
    covered as f32 / total as f32
}

/// Most populated horizontal vertex layer: the walking surface of the level.
pub fn ground_height(world: &World) -> f32 {
    let mut bins: HashMap<i32, usize> = HashMap::new();
    for block in &world.blocks {
        for v in &block.vertices {
            if v.pos[1].is_finite() {
                *bins.entry(v.pos[1].round() as i32).or_insert(0) += 1;
            }
        }
    }
    bins.into_iter()
        .max_by_key(|&(y, n)| (n, -y))
        .map(|(y, _)| y as f32)
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy)]
pub struct CameraCandidate {
    pub pos: [f32; 3],
    pub yaw_deg: f32,
    pub coverage: f32,
    pub score: f32,
}

fn view_score(coverage: f32) -> f32 {
    // A good spawn is open (some geometry) but not a wall right in the face.
    let over = (coverage - 0.90).max(0.0);
    coverage.min(0.85) - over * 3.0
}

/// Walkable floor triangles of the ground layer, projected to the XZ plane.
fn floor_triangles(world: &World, ground: f32) -> Vec<[[f32; 2]; 3]> {
    let mut out = Vec::new();
    for block in &world.blocks {
        for tri in &block.faces {
            let a = block.vertices[tri[0] as usize].pos;
            let b = block.vertices[tri[1] as usize].pos;
            let c = block.vertices[tri[2] as usize].pos;
            let n = cross(sub(b, a), sub(c, a));
            let len = dot(n, n).sqrt();
            if len < 1e-9 || n[1] / len <= 0.6 {
                continue;
            }
            if ((a[1] + b[1] + c[1]) / 3.0 - ground).abs() > 0.9 {
                continue;
            }
            out.push([[a[0], a[2]], [b[0], b[2]], [c[0], c[2]]]);
        }
    }
    out
}

fn point_in_tri(p: [f32; 2], t: &[[f32; 2]; 3]) -> bool {
    let d = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let d1 = d(p, t[0], t[1]);
    let d2 = d(p, t[1], t[2]);
    let d3 = d(p, t[2], t[0]);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

/// Test a grid of eye positions and yaw directions; returns the best candidates.
/// With `floor_only`, positions without a walkable floor triangle are skipped.
pub fn probe_cameras(
    world: &World,
    textures: &WorldTextures,
    y: f32,
    grid: usize,
    yaw_count: usize,
    width: u32,
    height: u32,
    floor_only: bool,
) -> Vec<CameraCandidate> {
    let grid = grid.max(1);
    let yaw_count = yaw_count.max(1);
    let floors = if floor_only {
        floor_triangles(world, ground_height(world))
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    let (min, max) = (world.bounds_min, world.bounds_max);
    for ix in 0..grid {
        for iz in 0..grid {
            let x = min[0] + (max[0] - min[0]) * (ix as f32 + 0.5) / grid as f32;
            let z = min[2] + (max[2] - min[2]) * (iz as f32 + 0.5) / grid as f32;
            if floor_only && !floors.iter().any(|t| point_in_tri([x, z], t)) {
                continue;
            }
            for yi in 0..yaw_count {
                let yaw = yi as f32 * 360.0 / yaw_count as f32;
                let cam = Camera::new([x, y, z], yaw, 0.0);
                let frame = render_world(world, textures, &cam, width, height);
                let coverage = frame_coverage(&frame);
                out.push(CameraCandidate {
                    pos: [x, y, z],
                    yaw_deg: yaw,
                    coverage,
                    score: view_score(coverage),
                });
            }
        }
    }
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Pick a start camera automatically: eye height 1.6 above the ground layer.
/// Stage 1 scans a coarse grid of floor-supported positions for the best view.
/// Stage 2 refines around the top three positions with a 3x3 sub-grid and 8 yaws.
pub fn auto_camera(world: &World, textures: &WorldTextures) -> Camera {
    let ground = ground_height(world);
    let eye = ground + 1.6;
    let grid = 14usize;
    let coarse = probe_cameras(world, textures, eye, grid, 4, 40, 22, true);
    let floors = floor_triangles(world, ground);
    let step_x = (world.bounds_max[0] - world.bounds_min[0]) / grid as f32;
    let step_z = (world.bounds_max[2] - world.bounds_min[2]) / grid as f32;
    let mut best: Option<CameraCandidate> = None;
    for c in coarse.iter().take(3) {
        for ox in [-0.5f32, 0.0, 0.5] {
            for oz in [-0.5f32, 0.0, 0.5] {
                let px = c.pos[0] + ox * step_x;
                let pz = c.pos[2] + oz * step_z;
                if !floors.is_empty() && !floors.iter().any(|t| point_in_tri([px, pz], t)) {
                    continue;
                }
                for yi in 0..8 {
                    let yaw = yi as f32 * 45.0;
                    let cam = Camera::new([px, eye, pz], yaw, 0.0);
                    let frame = render_world(world, textures, &cam, 64, 36);
                    let coverage = frame_coverage(&frame);
                    let cand = CameraCandidate {
                        pos: [px, eye, pz],
                        yaw_deg: yaw,
                        coverage,
                        score: view_score(coverage),
                    };
                    if best.map_or(true, |b| cand.score > b.score) {
                        best = Some(cand);
                    }
                }
            }
        }
    }
    match best.or_else(|| coarse.first().copied()) {
        Some(b) => Camera::new(b.pos, b.yaw_deg, 0.0),
        None => {
            let c = world.bounds_center();
            Camera::new([c[0], eye, c[2]], 0.0, 0.0)
        }
    }
}
