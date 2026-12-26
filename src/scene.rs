//! Scene assembly: world geometry plus static entities from
//! `entity_pc.inst`, drawn with models from the sibling `modelspc.mdl`.
//!
//! INST positions and rotations use a Z-up frame (x, y, z-up); DLRW and the
//! software renderer use Y-up, so the conversion is `world = (x, z, -y)`.
//! MDL meshes are drawn in their bind pose: rigid parts use the parent bone
//! world matrix. Skinned parts approximate the bind pose with the same matrix
//! (the skin palette is not decoded yet).

use crate::inst::InstFile;
use crate::mdl::Mdl;
use crate::raster::{ExtraBlock, TextureSet, WorldTextures};
use crate::world::WorldVertex;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

#[derive(Debug, Default)]
pub struct SceneStats {
    pub entities: usize,
    pub instances: usize,
    pub triangles: usize,
    pub model_textures_found: usize,
    pub model_textures_missing: usize,
    pub missing_models: BTreeSet<String>,
    pub has_inst: bool,
    pub has_mdl: bool,
}

/// Convert a Y-up world vector to the Z-up INST frame.
pub fn world_to_inst(p: [f32; 3]) -> [f32; 3] {
    [p[0], -p[2], p[1]]
}

/// Convert a Z-up INST vector to the Y-up world frame.
pub fn inst_to_world(p: [f32; 3]) -> [f32; 3] {
    [p[0], p[2], -p[1]]
}

fn quat_matrix(q: [f32; 4]) -> [[f32; 3]; 3] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n < 1e-8 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let (x, y, z, w) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

fn mat_vec(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn new_block() -> ExtraBlock {
    ExtraBlock {
        vertices: Vec::new(),
        faces: Vec::new(),
        face_materials: Vec::new(),
        aabb_min: [f32::INFINITY; 3],
        aabb_max: [f32::NEG_INFINITY; 3],
    }
}

/// Load `entity_pc.inst` from the scene folder and return the `player` spawn
/// position in world coordinates.
pub fn player_spawn(bsp: &Path) -> Option<[f32; 3]> {
    let inst_path = bsp.parent()?.join("entity_pc.inst");
    let raw = std::fs::read(inst_path).ok()?;
    let inst = InstFile::parse(&raw).ok()?;
    inst.entities
        .iter()
        .find(|e| e.class_name.eq_ignore_ascii_case("player"))
        .map(|e| inst_to_world(e.pos))
}

/// Instance every entity that matches a model entry (by root bone name) and
/// append its geometry as `ExtraBlock`s. Model textures are resolved through
/// `set` (the sibling `modelspc.tex` archive is added here).
pub fn add_entities(
    bsp: &Path,
    textures: &mut WorldTextures,
    set: &mut TextureSet,
) -> (Vec<ExtraBlock>, SceneStats) {
    let mut stats = SceneStats::default();
    let mut extra: Vec<ExtraBlock> = Vec::new();
    let Some(dir) = bsp.parent() else { return (extra, stats) };

    let inst_path = dir.join("entity_pc.inst");
    let inst = match std::fs::read(&inst_path) {
        Ok(raw) => match InstFile::parse(&raw) {
            Ok(f) => {
                stats.has_inst = true;
                f
            }
            Err(e) => {
                eprintln!("warning: {}: {e}", inst_path.display());
                return (extra, stats);
            }
        },
        Err(_) => return (extra, stats),
    };

    let mdl_path = dir.join("modelspc.mdl");
    let mdl = match std::fs::read(&mdl_path) {
        Ok(raw) => match Mdl::parse(&raw) {
            Ok(m) => {
                stats.has_mdl = true;
                m
            }
            Err(e) => {
                eprintln!("warning: {}: {e}", mdl_path.display());
                return (extra, stats);
            }
        },
        Err(_) => return (extra, stats),
    };

    let tex_path = dir.join("modelspc.tex");
    if tex_path.is_file() {
        if let Err(e) = set.add_archive(&tex_path) {
            eprintln!("warning: {}: {e}", tex_path.display());
        }
    }

    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (ei, entry) in mdl.entries.iter().enumerate() {
        let name = entry.root_bone_name();
        if !name.is_empty() {
            by_name.entry(name.to_ascii_lowercase()).or_insert(ei);
        }
    }

    let mut slots: HashMap<String, u16> = HashMap::new();
    for e in &inst.entities {
        let key = e.class_name.to_ascii_lowercase();
        let Some(&ei) = by_name.get(&key) else {
            stats.missing_models.insert(e.class_name.clone());
            continue;
        };
        let entry = &mdl.entries[ei];
        stats.instances += 1;
        let rot = quat_matrix(e.quat);
        let pos_inst = e.pos;
        let mut block = new_block();

        for mesh in &entry.meshes {
            if mesh.faces.is_empty() || mesh.vertices.is_empty() || mesh.vertices.len() > 60_000 {
                continue;
            }
            if !block.faces.is_empty() && block.vertices.len() + mesh.vertices.len() > 60_000 {
                stats.triangles += block.faces.len();
                extra.push(block);
                block = new_block();
            }

            let mut slot_map: Vec<u16> = Vec::with_capacity(mesh.materials.len());
            for m in &mesh.materials {
                let name = m.texture.trim();
                let slot_key = format!("{}|{:?}", name.to_ascii_lowercase(), m.rgba);
                let slot = match slots.get(&slot_key) {
                    Some(&s) => s,
                    None => {
                        if !name.is_empty() {
                            if set.find(name).is_some() {
                                stats.model_textures_found += 1;
                            } else {
                                stats.model_textures_missing += 1;
                            }
                        }
                        let s = textures.add_external(set, name, m.rgba);
                        slots.insert(slot_key, s);
                        s
                    }
                };
                slot_map.push(slot);
            }
            if slot_map.is_empty() {
                let s = textures.add_external(set, "", [128, 128, 128, 255]);
                slot_map.push(s);
            }

            let base = block.vertices.len() as u16;
            let bone = entry.bone(mesh.parent_bone);
            for v in &mesh.vertices {
                let local = bone.map(|b| b.transform_point(v.pos)).unwrap_or(v.pos);
                let inst_p = world_to_inst(local);
                let rp = mat_vec(&rot, inst_p);
                let wp = inst_to_world([
                    rp[0] + pos_inst[0],
                    rp[1] + pos_inst[1],
                    rp[2] + pos_inst[2],
                ]);
                let n_local = bone.map(|b| b.transform_normal(v.normal)).unwrap_or(v.normal);
                let n_world = inst_to_world(mat_vec(&rot, world_to_inst(n_local)));
                block.vertices.push(WorldVertex {
                    pos: wp,
                    normal: n_world,
                    color: v.color,
                    uv: v.uv[0],
                });
                for k in 0..3 {
                    if wp[k] < block.aabb_min[k] {
                        block.aabb_min[k] = wp[k];
                    }
                    if wp[k] > block.aabb_max[k] {
                        block.aabb_max[k] = wp[k];
                    }
                }
            }
            for (fi, f) in mesh.faces.iter().enumerate() {
                let mat = mesh.face_materials.get(fi).copied().unwrap_or(0) as usize;
                block.faces.push([base + f[0], base + f[1], base + f[2]]);
                block
                    .face_materials
                    .push(slot_map.get(mat).copied().unwrap_or(slot_map[0]));
            }
        }
        if !block.faces.is_empty() {
            stats.triangles += block.faces.len();
            extra.push(block);
        }
    }
    stats.entities = inst.entities.len();
    (extra, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inst_to_world_round_trip() {
        let p = [1.5, -2.5, 7.0];
        let w = inst_to_world(p);
        assert_eq!(w, [1.5, 7.0, 2.5]);
        assert_eq!(world_to_inst(w), p);
    }

    #[test]
    fn quat_rotation_maps_axes() {
        // 90 degrees about Z (up) in INST space: x -> y.
        let s = (std::f32::consts::FRAC_PI_4).sin();
        let m = quat_matrix([0.0, 0.0, s, s]);
        let r = mat_vec(&m, [1.0, 0.0, 0.0]);
        assert!((r[0]).abs() < 1e-5);
        assert!((r[1] - 1.0).abs() < 1e-5);
    }
}
