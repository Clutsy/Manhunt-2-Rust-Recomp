//! Scene assembly: world entities from `entity_pc.inst`, models from
//! `modelspc.mdl`, skinning and IFP animation playback.
//!
//! Coordinates: INST positions/rotations use Z-up `(x, y, z-up)`; DLRW worlds
//! and the renderer use Y-up, conversion `world = (x, z, -y)`. MDL meshes are
//! treated as Y-up like the world.
//!
//! Skinning: vertex bone indices address the entry's skin palette, which is
//! the DFS order of the bone hierarchy (also stored in the entry animation-id
//! table). Bind pose uses the bones' stored world matrices; animation replaces
//! local bone transforms with sampled IFP tracks (matched by `anim_id`).

use crate::anim::IfpClip;
use crate::ifp::IfpFile;
use crate::inst::{Entity, InstFile};
use crate::mdl::{Mdl, MdlEntry, Mesh};
use crate::raster::{ExtraBlock, TextureSet, WorldTextures};
use crate::world::WorldVertex;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

#[derive(Debug, Default)]
pub struct SceneStats {
    pub entities: usize,
    pub instances: usize,
    pub skinned_instances: usize,
    pub triangles: usize,
    pub model_textures_found: usize,
    pub model_textures_missing: usize,
    pub missing_models: BTreeSet<String>,
    pub has_inst: bool,
    pub has_mdl: bool,
}

/// One animated (skinned) entity: its blocks in `EntityScene::extra`.
#[derive(Debug, Clone, Copy)]
pub struct SkinnedRef {
    pub entity_idx: usize,
    pub entry_idx: usize,
    pub block_start: usize,
    pub block_count: usize,
}

pub struct EntityScene {
    pub extra: Vec<ExtraBlock>,
    pub stats: SceneStats,
    pub mdl: Option<Mdl>,
    pub inst: Option<InstFile>,
    pub skinned: Vec<SkinnedRef>,
}

type Mat = [f32; 16]; // column-major, translation at 12..14

fn mat_identity() -> Mat {
    [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

fn mat_from_quat_trans(q: [f32; 4], t: [f32; 3]) -> Mat {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let (x, y, z, w) = if n > 1e-8 {
        (q[0] / n, q[1] / n, q[2] / n, q[3] / n)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    let (r00, r01, r02) = (1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w));
    let (r10, r11, r12) = (2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w));
    let (r20, r21, r22) = (2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y));
    [
        r00, r10, r20, 0.0, r01, r11, r21, 0.0, r02, r12, r22, 0.0, t[0], t[1], t[2], 1.0,
    ]
}

fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + row] * b[col * 4 + k];
            }
            r[col * 4 + row] = s;
        }
    }
    r
}

fn mat_point(m: &Mat, p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn mat_dir(m: &Mat, v: [f32; 3]) -> [f32; 3] {
    [
        m[0] * v[0] + m[4] * v[1] + m[8] * v[2],
        m[1] * v[0] + m[5] * v[1] + m[9] * v[2],
        m[2] * v[0] + m[6] * v[1] + m[10] * v[2],
    ]
}

/// Inverse of a rigid/affine 4x4 matrix stored column-major.
fn mat_inverse(m: &Mat) -> Mat {
    let (a, b, c) = (m[0], m[4], m[8]);
    let (d, e, f) = (m[1], m[5], m[9]);
    let (g, h, i) = (m[2], m[6], m[10]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 {
        return mat_identity();
    }
    let k = 1.0 / det;
    let (r00, r01, r02) = ((e * i - f * h) * k, -(b * i - c * h) * k, (b * f - c * e) * k);
    let (r10, r11, r12) = (-(d * i - f * g) * k, (a * i - c * g) * k, -(a * f - c * d) * k);
    let (r20, r21, r22) = ((d * h - e * g) * k, -(a * h - b * g) * k, (a * e - b * d) * k);
    let t = [m[12], m[13], m[14]];
    let tx = -(r00 * t[0] + r01 * t[1] + r02 * t[2]);
    let ty = -(r10 * t[0] + r11 * t[1] + r12 * t[2]);
    let tz = -(r20 * t[0] + r21 * t[1] + r22 * t[2]);
    [
        r00, r10, r20, 0.0, r01, r11, r21, 0.0, r02, r12, r22, 0.0, tx, ty, tz, 1.0,
    ]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-8 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 0.0, 1.0]
    }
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

/// Load the level animation library (`allanims_pc.ifp` next to the BSP).
pub fn load_ifp(bsp: &Path) -> Option<IfpFile> {
    let path = bsp.parent()?.join("allanims_pc.ifp");
    let raw = std::fs::read(path).ok()?;
    IfpFile::parse(&raw).ok()
}

/// World matrix of a bone at `clip` time (or bind pose when `clip` is None).
fn bone_world(
    off: u32,
    entry: &MdlEntry,
    clip: Option<(&IfpClip, f32)>,
    memo: &mut HashMap<u32, Mat>,
) -> Mat {
    if let Some(&m) = memo.get(&off) {
        return m;
    }
    let Some(b) = entry.bone(off) else { return mat_identity() };
    let mut local = b.local;
    if let Some((clip, t)) = clip {
        if let Some(id) = entry.anim_id_of(off) {
            if let Some((q, mut tr)) = clip.sample(id, t) {
                // Rotation-only tracks (frame type 1) carry no translation:
                // keep the bone's bind-pose local translation.
                if clip.frame_type(id) == Some(1) {
                    tr = [b.local[12], b.local[13], b.local[14]];
                }
                // IFP quaternions are the inverse of the MDL local rotation
                // (rotation-only tracks match the conjugate of the bind local).
                let qc = [-q[0], -q[1], -q[2], q[3]];
                local = mat_from_quat_trans(qc, tr);
            }
        }
    }
    let m = if b.parent == 0 || b.parent == off || entry.bone(b.parent).is_none() {
        local
    } else {
        let pm = bone_world(b.parent, entry, clip, memo);
        mat_mul(&pm, &local)
    };
    memo.insert(off, m);
    m
}

fn valid_meshes(entry: &MdlEntry) -> impl Iterator<Item = &Mesh> {
    entry
        .meshes
        .iter()
        .filter(|m| !m.faces.is_empty() && !m.vertices.is_empty() && m.vertices.len() <= 60_000)
}

/// Pose one mesh: skinning with the animated (or bind) bone matrices, then the
/// entity world transform and world-axis conversion.
///
/// Mesh vertices are stored in bind-pose model space, so each bone applies the
/// delta `animated_world * inverse(bind_world)`; in bind pose the delta is the
/// identity and vertices are unchanged.
fn pose_mesh(
    entry: &MdlEntry,
    e: &crate::inst::Entity,
    clip: Option<(&IfpClip, f32)>,
    mesh: &Mesh,
    memo: &mut HashMap<u32, Mat>,
) -> Vec<WorldVertex> {
    let rot = quat_matrix(e.quat);
    let delta_of = |off: u32, memo: &mut HashMap<u32, Mat>| -> Mat {
        match clip {
            None => mat_identity(),
            Some(_) => {
                let bind = entry.bone(off).map(|b| b.world).unwrap_or_else(mat_identity);
                let anim = bone_world(off, entry, clip, memo);
                mat_mul(&anim, &mat_inverse(&bind))
            }
        }
    };
    let parent_delta = delta_of(mesh.parent_bone, memo);
    let skin_mats: Vec<Mat> = entry.skin_order.iter().map(|off| delta_of(*off, memo)).collect();
    let skinned = mesh.vertex_format.has_skin() && !skin_mats.is_empty();
    let mut out = Vec::with_capacity(mesh.vertices.len());
    for v in &mesh.vertices {
        let (lp, ln) = if skinned && v.bone_weights.iter().any(|w| *w > 0.0) {
            let (mut p, mut n, mut wsum) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
            for k in 0..4 {
                let w = v.bone_weights[k];
                if w <= 0.0 {
                    continue;
                }
                let m = skin_mats.get(v.bone_indices[k] as usize).unwrap_or(&parent_delta);
                let tp = mat_point(m, v.pos);
                let tn = mat_dir(m, v.normal);
                for j in 0..3 {
                    p[j] += tp[j] * w;
                    n[j] += tn[j] * w;
                }
                wsum += w;
            }
            if wsum > 1e-6 {
                for j in 0..3 {
                    p[j] /= wsum;
                    n[j] /= wsum;
                }
            }
            (p, normalize3(n))
        } else {
            (mat_point(&parent_delta, v.pos), normalize3(mat_dir(&parent_delta, v.normal)))
        };
        let rp = mat_vec(&rot, world_to_inst(lp));
        let wp = inst_to_world([
            rp[0] + e.pos[0],
            rp[1] + e.pos[1],
            rp[2] + e.pos[2],
        ]);
        let n_world = inst_to_world(mat_vec(&rot, world_to_inst(ln)));
        out.push(WorldVertex { pos: wp, normal: n_world, color: v.color, uv: v.uv[0] });
    }
    out
}

fn material_slots(
    mesh: &Mesh,
    slots: &mut HashMap<String, u16>,
    textures: &mut WorldTextures,
    set: &TextureSet,
    stats: &mut SceneStats,
) -> Vec<u16> {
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
        slot_map.push(textures.add_external(set, "", [128, 128, 128, 255]));
    }
    slot_map
}

fn update_aabb(block: &mut ExtraBlock, wp: [f32; 3]) {
    for k in 0..3 {
        if wp[k] < block.aabb_min[k] {
            block.aabb_min[k] = wp[k];
        }
        if wp[k] > block.aabb_max[k] {
            block.aabb_max[k] = wp[k];
        }
    }
}

/// Instance every entity that matches a model entry (by root bone name) and
/// append its geometry as `ExtraBlock`s. Model textures are resolved through
/// `set` (the sibling `modelspc.tex` archive is added here).
pub fn build_entities(
    bsp: &Path,
    textures: &mut WorldTextures,
    set: &mut TextureSet,
) -> EntityScene {
    let mut out = EntityScene {
        extra: Vec::new(),
        stats: SceneStats::default(),
        mdl: None,
        inst: None,
        skinned: Vec::new(),
    };
    let Some(dir) = bsp.parent() else { return out };

    let inst_path = dir.join("entity_pc.inst");
    let inst = match std::fs::read(&inst_path) {
        Ok(raw) => match InstFile::parse(&raw) {
            Ok(f) => {
                out.stats.has_inst = true;
                f
            }
            Err(e) => {
                eprintln!("warning: {}: {e}", inst_path.display());
                return out;
            }
        },
        Err(_) => return out,
    };

    let mdl_path = dir.join("modelspc.mdl");
    let mdl = match std::fs::read(&mdl_path) {
        Ok(raw) => match Mdl::parse(&raw) {
            Ok(m) => {
                out.stats.has_mdl = true;
                m
            }
            Err(e) => {
                eprintln!("warning: {}: {e}", mdl_path.display());
                out.inst = Some(inst);
                return out;
            }
        },
        Err(_) => {
            out.inst = Some(inst);
            return out;
        }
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
    for (entity_idx, e) in inst.entities.iter().enumerate() {
        let key = e.class_name.to_ascii_lowercase();
        let Some(&ei) = by_name.get(&key) else {
            out.stats.missing_models.insert(e.class_name.clone());
            continue;
        };
        let entry = &mdl.entries[ei];
        out.stats.instances += 1;
        let rot = quat_matrix(e.quat);
        let pos_inst = e.pos;

        if entry.has_skin() {
            // Skinned entity: one block per mesh, posed with the bone palette.
            let block_start = out.extra.len();
            let mut memo = HashMap::new();
            for mesh in valid_meshes(entry) {
                let posed = pose_mesh(entry, e, None, mesh, &mut memo);
                let slot_map = material_slots(mesh, &mut slots, textures, set, &mut out.stats);
                let mut block = new_block();
                for wp in &posed {
                    update_aabb(&mut block, wp.pos);
                }
                block.vertices = posed;
                for (fi, f) in mesh.faces.iter().enumerate() {
                    let mat = mesh.face_materials.get(fi).copied().unwrap_or(0) as usize;
                    block.faces.push(*f);
                    block
                        .face_materials
                        .push(slot_map.get(mat).copied().unwrap_or(slot_map[0]));
                }
                out.stats.triangles += block.faces.len();
                out.extra.push(block);
            }
            let block_count = out.extra.len() - block_start;
            if block_count > 0 {
                out.stats.skinned_instances += 1;
                out.skinned.push(SkinnedRef { entity_idx, entry_idx: ei, block_start, block_count });
            }
            continue;
        }

        let mut block = new_block();
        for mesh in valid_meshes(entry) {
            if !block.faces.is_empty() && block.vertices.len() + mesh.vertices.len() > 60_000 {
                out.stats.triangles += block.faces.len();
                out.extra.push(block);
                block = new_block();
            }
            let slot_map = material_slots(mesh, &mut slots, textures, set, &mut out.stats);
            let base = block.vertices.len() as u16;
            let bone = entry.bone(mesh.parent_bone);
            for v in &mesh.vertices {
                let local = bone.map(|b| b.transform_point(v.pos)).unwrap_or(v.pos);
                let rp = mat_vec(&rot, world_to_inst(local));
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
                update_aabb(&mut block, wp);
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
            out.stats.triangles += block.faces.len();
            out.extra.push(block);
        }
    }
    out.stats.entities = inst.entities.len();
    out.mdl = Some(mdl);
    out.inst = Some(inst);
    out
}

/// Animated actor added to an `EntityScene` (e.g. the player model from
/// `global/<model>_pc.mdl`): its blocks live in `scene.extra[block_start..]`
/// and are posed by `update_actor`, outside the `skinned` list.
pub struct ActorRig {
    pub mdl: Mdl,
    pub entry_idx: usize,
    pub entity: Entity,
    pub block_start: usize,
    pub block_count: usize,
}

/// Camera-convention yaw (0 = +Z, positive towards +X) to INST rotation.
/// The player and hunter models face local +X, so the equivalent Z-up angle
/// is yaw - 90 deg.
pub fn yaw_quat_inst(yaw: f32) -> [f32; 4] {
    let h = (yaw - std::f32::consts::FRAC_PI_2) * 0.5;
    [0.0, 0.0, h.sin(), h.cos()]
}

/// Set an entity world position and facing angle (radians, camera convention).
pub fn set_entity_pose(e: &mut Entity, pos_world: [f32; 3], yaw: f32) {
    e.pos = world_to_inst(pos_world);
    e.quat = yaw_quat_inst(yaw);
}

/// Load `global/<model>_pc.mdl` + `.tex`, add its skinned blocks to
/// `scene.extra` at `pos_world` with facing angle `yaw` (radians) and return
/// the rig used to re-pose it. Models are looked up by lower-case file name.
#[allow(clippy::too_many_arguments)]
pub fn load_actor(
    scene: &mut EntityScene,
    game_root: &Path,
    model: &str,
    textures: &mut WorldTextures,
    set: &mut TextureSet,
    pos_world: [f32; 3],
    yaw: f32,
) -> Option<ActorRig> {
    let base = model.to_ascii_lowercase();
    let mdl_path = game_root.join("global").join(format!("{base}_pc.mdl"));
    let raw = std::fs::read(&mdl_path).ok()?;
    let mdl = Mdl::parse(&raw).ok()?;
    if mdl.entries.is_empty() {
        return None;
    }
    let tex_path = game_root.join("global").join(format!("{base}_pc.tex"));
    if tex_path.is_file() {
        if let Err(e) = set.add_archive(&tex_path) {
            eprintln!("warning: {}: {e}", tex_path.display());
        }
    }
    let entry_idx = mdl.entries.iter().position(|e| e.has_skin()).unwrap_or(0);
    let entity = Entity {
        class_name: model.to_string(),
        resource: format!("pplayer({})", model.to_ascii_lowercase()),
        pos: world_to_inst(pos_world),
        quat: yaw_quat_inst(yaw),
        inst_name: "Player_Inst".to_string(),
        props: Vec::new(),
    };
    let block_start = scene.extra.len();
    let mut slots = HashMap::new();
    let mut memo = HashMap::new();
    let entry = &mdl.entries[entry_idx];
    for mesh in valid_meshes(entry) {
        let posed = pose_mesh(entry, &entity, None, mesh, &mut memo);
        let slot_map = material_slots(mesh, &mut slots, textures, set, &mut scene.stats);
        let mut block = new_block();
        for wp in &posed {
            update_aabb(&mut block, wp.pos);
        }
        block.vertices = posed;
        for (fi, f) in mesh.faces.iter().enumerate() {
            let mat = mesh.face_materials.get(fi).copied().unwrap_or(0) as usize;
            block.faces.push(*f);
            block.face_materials.push(slot_map.get(mat).copied().unwrap_or(slot_map[0]));
        }
        scene.stats.triangles += block.faces.len();
        scene.extra.push(block);
    }
    let block_count = scene.extra.len() - block_start;
    if block_count == 0 {
        return None;
    }
    Some(ActorRig { mdl, entry_idx, entity, block_start, block_count })
}

/// Re-pose the actor blocks with `clip` at `time` seconds (or bind pose).
pub fn update_actor(scene: &mut EntityScene, rig: &mut ActorRig, clip: Option<&IfpClip>, time: f32) {
    let Some(entry) = rig.mdl.entries.get(rig.entry_idx) else { return };
    let mut memo = HashMap::new();
    let mut bi = rig.block_start;
    for mesh in valid_meshes(entry) {
        let posed = pose_mesh(entry, &rig.entity, clip.map(|c| (c, time)), mesh, &mut memo);
        if let Some(block) = scene.extra.get_mut(bi) {
            for (dst, src) in block.vertices.iter_mut().zip(posed.iter()) {
                dst.pos = src.pos;
                dst.normal = src.normal;
            }
        }
        bi += 1;
    }
}

/// Set the actor world position and facing angle (radians, camera yaw convention).
pub fn set_actor_pose(rig: &mut ActorRig, pos_world: [f32; 3], yaw: f32) {
    rig.entity.pos = world_to_inst(pos_world);
    rig.entity.quat = yaw_quat_inst(yaw);
}

/// Re-pose one skinned entity (`skinned_idx` into `scene.skinned`) with
/// `clip` at `time` seconds, or the bind pose when `clip` is None. Used to
/// give each hunter its own animation state.
pub fn update_skinned(scene: &mut EntityScene, skinned_idx: usize, clip: Option<(&IfpClip, f32)>) -> bool {
    let EntityScene { extra, skinned, mdl, inst, .. } = scene;
    let Some(sref) = skinned.get(skinned_idx).copied() else { return false };
    let (Some(mdl), Some(inst)) = (mdl.as_ref(), inst.as_ref()) else { return false };
    let Some(entry) = mdl.entries.get(sref.entry_idx) else { return false };
    let Some(e) = inst.entities.get(sref.entity_idx) else { return false };
    let mut memo = HashMap::new();
    let mut bi = sref.block_start;
    for mesh in valid_meshes(entry) {
        let posed = pose_mesh(entry, e, clip, mesh, &mut memo);
        if let Some(block) = extra.get_mut(bi) {
            for (dst, src) in block.vertices.iter_mut().zip(posed.iter()) {
                dst.pos = src.pos;
                dst.normal = src.normal;
            }
        }
        bi += 1;
    }
    true
}

/// Re-pose every skinned entity with `clip` at `time` seconds. Returns the
/// number of updated entities.
pub fn update_animation(scene: &mut EntityScene, clip: &IfpClip, time: f32) -> usize {
    let EntityScene { extra, skinned, mdl, inst, .. } = scene;
    let (Some(mdl), Some(inst)) = (mdl.as_ref(), inst.as_ref()) else { return 0 };
    let mut updated = 0usize;
    for sref in skinned.iter() {
        let Some(entry) = mdl.entries.get(sref.entry_idx) else { continue };
        let Some(e) = inst.entities.get(sref.entity_idx) else { continue };
        let mut memo = HashMap::new();
        let mut bi = sref.block_start;
        for mesh in valid_meshes(entry) {
            let posed = pose_mesh(entry, e, Some((clip, time)), mesh, &mut memo);
            if let Some(block) = extra.get_mut(bi) {
                for (dst, src) in block.vertices.iter_mut().zip(posed.iter()) {
                    dst.pos = src.pos;
                    dst.normal = src.normal;
                }
            }
            bi += 1;
        }
        updated += 1;
    }
    updated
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
        let s = (std::f32::consts::FRAC_PI_4).sin();
        let m = quat_matrix([0.0, 0.0, s, s]);
        let r = mat_vec(&m, [1.0, 0.0, 0.0]);
        assert!((r[0]).abs() < 1e-5);
        assert!((r[1] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn matrix_helpers_apply_translation_and_rotation() {
        let s = (std::f32::consts::FRAC_PI_4).sin();
        let m = mat_from_quat_trans([0.0, 0.0, s, s], [10.0, 0.0, 0.0]);
        let p = mat_point(&m, [1.0, 0.0, 0.0]);
        assert!((p[0] - 10.0).abs() < 1e-4 && (p[1] - 1.0).abs() < 1e-4);
        let i = mat_identity();
        let mi = mat_mul(&m, &i);
        for k in 0..16 {
            assert!((mi[k] - m[k]).abs() < 1e-5);
        }
        // Hierarchy: parent translate (5,0,0), child translate (0,0,2) => (5,0,2).
        let parent = mat_from_quat_trans([0.0, 0.0, 0.0, 1.0], [5.0, 0.0, 0.0]);
        let child = mat_from_quat_trans([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 2.0]);
        let w = mat_mul(&parent, &child);
        let q = mat_point(&w, [0.0, 0.0, 0.0]);
        assert!((q[0] - 5.0).abs() < 1e-5 && (q[2] - 2.0).abs() < 1e-5);
    }

    #[test]
    fn retail_a01_animation_poses_skinned_character() {
        let bsp = Path::new("Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp");
        let Ok(raw) = std::fs::read(bsp) else { return };
        let Ok(world) = crate::world::World::parse(&raw) else { return };
        let mut set = TextureSet::new();
        let _ = set.add_archive(&Path::new("Manhunt2/levels/A01_Escape_Asylum/modelspc.tex"));
        let mut textures = crate::raster::load_world_textures(&world, &set);
        let mut scene = build_entities(bsp, &mut textures, &mut set);
        assert!(
            scene.stats.skinned_instances >= 20,
            "skinned instances {}", scene.stats.skinned_instances
        );
        let ifp = load_ifp(bsp).expect("A01 allanims_pc.ifp");
        let clip = IfpClip::from_ifp(&ifp, "BAT_IDLELOOP_IDLE_ANIM").expect("idle clip");
        let inst = scene.inst.as_ref().unwrap();
        let sref = *scene
            .skinned
            .iter()
            .find(|s| inst.entities[s.entity_idx].class_name.eq_ignore_ascii_case("leo_bodA"))
            .expect("leo_bodA is skinned");
        let bind: Vec<[f32; 3]> = scene.extra[sref.block_start].vertices.iter().map(|v| v.pos).collect();
        let posed_entities = update_animation(&mut scene, &clip, 0.8);
        assert!(posed_entities >= 20);
        let mut moved = 0usize;
        let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for (i, v) in scene.extra[sref.block_start].vertices.iter().enumerate() {
            assert!(v.pos.iter().all(|x| x.is_finite()), "non-finite vertex");
            let d = (v.pos[0] - bind[i][0]).abs() + (v.pos[1] - bind[i][1]).abs() + (v.pos[2] - bind[i][2]).abs();
            if d > 0.05 {
                moved += 1;
            }
            for k in 0..3 {
                min[k] = min[k].min(v.pos[k]);
                max[k] = max[k].max(v.pos[k]);
            }
        }
        assert!(moved > 100, "only {moved} vertices moved from the bind pose");
        let height = max[1] - min[1];
        assert!((1.0..=2.6).contains(&height), "posed height {height:.2} min {min:?} max {max:?}");
        assert!(max[0] - min[0] < 3.0 && max[2] - min[2] < 3.0, "posed too wide: {min:?} {max:?}");
        let mid: Vec<[f32; 3]> = scene.extra[sref.block_start].vertices.iter().map(|v| v.pos).collect();
        update_animation(&mut scene, &clip, 2.0);
        let diff = scene.extra[sref.block_start]
            .vertices
            .iter()
            .zip(mid.iter())
            .map(|(v, p)| (v.pos[0] - p[0]).abs() + (v.pos[1] - p[1]).abs() + (v.pos[2] - p[2]).abs())
            .fold(0.0f32, f32::max);
        assert!(diff > 0.01, "idle clip does not animate ({diff})");
    }

    #[test]
    fn retail_a01_skin_table_matches_hierarchy() {
        let path = "Manhunt2/levels/A01_Escape_Asylum/modelspc.mdl";
        let Ok(raw) = std::fs::read(path) else { return };
        let mdl = Mdl::parse(&raw).expect("A01 modelspc.mdl");
        let ei = mdl.find_entry_by_root_bone("asy_bodA").expect("asy_bodA entry");
        let entry = &mdl.entries[ei];
        assert_eq!(entry.root_bone_name(), "asy_bodA");
        assert_eq!(entry.bones.len(), 37);
        assert_eq!(entry.anim_bones.len(), 37);
        assert_eq!(entry.anim_bones[0].anim_id, 0xFFFF);
        assert_eq!(entry.anim_bones[1].anim_id, 1000);
        assert_eq!(entry.skin_order, entry.anim_bones.iter().map(|a| a.bone_offset).collect::<Vec<_>>());
        assert!(entry.has_skin());
        // Palette bone 2 is the pelvis (weights are concentrated there/torso).
        assert_eq!(entry.bone(entry.skin_order[2]).unwrap().name, "Bip01_Pelvis");
    }
}
