//! Manhunt 2 PC model container `PMLC` (optionally Z2HM packed).
//!
//! The container is a Leeds resource:
//! - header `0x28` bytes: magic, version, file size, table offset (x2), table
//!   count, 0, 0, first entry node, last entry node;
//! - an index/relocation table of `u32` offsets at the end of the file;
//! - a linked list of 16-byte entry nodes `(next, previous, body, name)`;
//! - each entry body (`0x1C` bytes) gives the root bone, a skin palette index
//!   and the object-info list bounds;
//! - bones are 192-byte records (name at +0x18, local 4x4 at +0x40, world 4x4
//!   at +0x80), linked by sibling/parent/root/child/animation pointers;
//! - object-info records (28 bytes) point at mesh objects;
//! - each mesh object has a 180-byte header, material-ID records (44 bytes),
//!   triangle indices (`u16 x 3`) and interleaved vertices (24..60 bytes).
//!
//! All offsets are file-relative after Z2HM unpacking.

use crate::binio::{cstr, f32le, u16le, u32le};
use crate::container::{parse_leeds_header, read_u32_table, unwrap_z2hm};
use std::collections::{HashMap, HashSet};

pub const OBJECT_HEADER_SIZE: usize = 0xB4; // 180
pub const MATERIAL_ID_SIZE: usize = 44; // 0x2C
pub const MATERIAL_RECORD_SIZE: usize = 12;
pub const BONE_RECORD_SIZE: usize = 192; // 0xC0
pub const OBJECT_INFO_SIZE: usize = 28; // 0x1C
pub const GEOMETRY_SIGNATURE: u32 = 0x0045_D454;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertexFormat {
    PosNormalColor,
    PosNormalColorUv1,
    PosNormalColorUv1Uv2,
    PosNormalSkinColorUv1,
    PosNormalSkinColorUv1Uv2,
}

impl VertexFormat {
    /// Map the `vertex_element_type` field (object header +0x90) to a layout
    /// and its documented minimum stride.
    pub fn from_element_type(vet: u32) -> Option<(Self, usize)> {
        match vet {
            0x52 => Some((VertexFormat::PosNormalColor, 24)),
            0x152 => Some((VertexFormat::PosNormalColorUv1, 32)),
            0x252 => Some((VertexFormat::PosNormalColorUv1Uv2, 40)),
            0x115E => Some((VertexFormat::PosNormalSkinColorUv1, 52)),
            0x125E => Some((VertexFormat::PosNormalSkinColorUv1Uv2, 60)),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            VertexFormat::PosNormalColor => "pos_normal_color",
            VertexFormat::PosNormalColorUv1 => "pos_normal_color_uv1",
            VertexFormat::PosNormalColorUv1Uv2 => "pos_normal_color_uv1_uv2",
            VertexFormat::PosNormalSkinColorUv1 => "pos_skin_normal_color_uv1",
            VertexFormat::PosNormalSkinColorUv1Uv2 => "pos_skin_normal_color_uv1_uv2",
        }
    }

    pub fn has_skin(self) -> bool {
        matches!(
            self,
            VertexFormat::PosNormalSkinColorUv1 | VertexFormat::PosNormalSkinColorUv1Uv2
        )
    }

    pub fn uv_layers(self) -> usize {
        match self {
            VertexFormat::PosNormalColor => 0,
            VertexFormat::PosNormalColorUv1 | VertexFormat::PosNormalSkinColorUv1 => 1,
            VertexFormat::PosNormalColorUv1Uv2 | VertexFormat::PosNormalSkinColorUv1Uv2 => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Bone {
    pub offset: usize,
    pub dispatch: u32,
    pub sibling: u32,
    pub parent: u32,
    pub root: u32,
    pub child: u32,
    pub anim_index: u32,
    pub name: String,
    /// Stored 4x4 (column-major: translation in elements 12..14).
    pub local: [f32; 16],
    pub world: [f32; 16],
}

impl Bone {
    /// Transform a local point with the stored world matrix (column-major).
    pub fn transform_point(&self, p: [f32; 3]) -> [f32; 3] {
        let m = &self.world;
        [
            m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
            m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
            m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        ]
    }

    pub fn transform_normal(&self, n: [f32; 3]) -> [f32; 3] {
        let m = &self.world;
        let v = [
            m[0] * n[0] + m[4] * n[1] + m[8] * n[2],
            m[1] * n[0] + m[5] * n[1] + m[9] * n[2],
            m[2] * n[0] + m[6] * n[1] + m[10] * n[2],
        ];
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if len > 1e-6 {
            [v[0] / len, v[1] / len, v[2] / len]
        } else {
            [0.0, 0.0, 1.0]
        }
    }
}

#[derive(Debug, Clone)]
pub struct Material {
    pub texture: String,
    pub loaded: u8,
    pub rgba: [u8; 4],
}

#[derive(Debug, Clone)]
pub struct MaterialId {
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub num_face_indices: u16,
    pub material_id: u16,
    pub start_face_index: u16,
    pub unknown: u16,
}

#[derive(Debug, Clone)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// RGBA order (file stores B,G,R,A).
    pub color: [u8; 4],
    pub uv: [[f32; 2]; 2],
    pub uv_count: u8,
    pub bone_indices: [u8; 4],
    pub bone_weights: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub objinfo_offset: usize,
    pub object_offset: usize,
    pub parent_bone: u32,
    pub vertex_element_type: u32,
    pub vertex_format: VertexFormat,
    pub vertex_stride: u32,
    pub header_size: usize,
    pub material_ids: Vec<MaterialId>,
    pub faces: Vec<[u16; 3]>,
    /// Material slot (index into `materials`) for each face in `faces`.
    pub face_materials: Vec<u16>,
    pub vertices: Vec<Vertex>,
    pub materials: Vec<Material>,
    pub invalid_face_indices: usize,
    pub invalid_vertices: usize,
}

/// Record of the animation-id table (`u16 id, u16 flags, u32 bone`).
#[derive(Debug, Clone, Copy)]
pub struct AnimBone {
    pub anim_id: u16,
    pub flags: u16,
    pub bone_offset: u32,
}

#[derive(Debug, Clone)]
pub struct MdlEntry {
    pub index_offset: usize,
    pub body_offset: usize,
    pub root_bone: u32,
    pub skin_palette_index: u32,
    pub empty: bool,
    pub bones: Vec<Bone>,
    pub meshes: Vec<Mesh>,
    /// Bone offsets of the skin palette, in vertex-index order (DFS order of
    /// the bone hierarchy; equals the animation-id table order when present).
    pub skin_order: Vec<u32>,
    /// Animation-id table: maps IFP track `bone_id` values to bones.
    pub anim_bones: Vec<AnimBone>,
}

impl MdlEntry {
    pub fn bone(&self, offset: u32) -> Option<&Bone> {
        self.bones.iter().find(|b| b.offset == offset as usize)
    }

    /// True when the entry has skinned meshes and a bone table usable for skinning.
    pub fn has_skin(&self) -> bool {
        !self.anim_bones.is_empty() && self.meshes.iter().any(|m| m.vertex_format.has_skin())
    }

    /// Look up the animation id of a bone (0 when the bone is not animated).
    pub fn anim_id_of(&self, bone_offset: u32) -> Option<u16> {
        self.anim_bones.iter().find(|a| a.bone_offset == bone_offset).map(|a| a.anim_id)
    }

    /// Name of the entry's root bone (matches the INST class names, e.g.
    /// `asy_bodB` or `EST_Garage_Button_(S)`).
    pub fn root_bone_name(&self) -> &str {
        self.bone(self.root_bone).map(|b| b.name.as_str()).unwrap_or("")
    }

    pub fn vertex_count(&self) -> usize {
        self.meshes.iter().map(|m| m.vertices.len()).sum()
    }

    pub fn triangle_count(&self) -> usize {
        self.meshes.iter().map(|m| m.faces.len()).sum()
    }
}

#[derive(Debug)]
pub struct Mdl {
    pub packed: bool,
    pub file_size: u32,
    pub table_offset: u32,
    pub reloc: Vec<u32>,
    pub first_entry: u32,
    pub last_entry: u32,
    pub entries: Vec<MdlEntry>,
}

impl Mdl {
    pub fn bone_count(&self) -> usize {
        self.entries.iter().map(|e| e.bones.len()).sum()
    }

    pub fn mesh_count(&self) -> usize {
        self.entries.iter().map(|e| e.meshes.len()).sum()
    }

    pub fn vertex_count(&self) -> usize {
        self.entries.iter().map(|e| e.vertex_count()).sum()
    }

    pub fn triangle_count(&self) -> usize {
        self.entries.iter().map(|e| e.triangle_count()).sum()
    }

    /// Find the first model entry whose root bone has this name.
    pub fn find_entry_by_root_bone(&self, name: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.root_bone_name().eq_ignore_ascii_case(name))
    }
}

fn read_u32_array16(data: &[u8], offset: usize) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = f32le(data, offset + i * 4).unwrap_or(0.0);
    }
    out
}

fn read_bone(data: &[u8], offset: usize) -> Result<Bone, String> {
    let block = data
        .get(offset..offset + BONE_RECORD_SIZE)
        .ok_or_else(|| format!("bone 0x{offset:X} outside file"))?;
    let field = |o: usize| u32::from_le_bytes([block[o], block[o + 1], block[o + 2], block[o + 3]]);
    Ok(Bone {
        offset,
        dispatch: field(0),
        sibling: field(4),
        parent: field(8),
        root: field(12),
        child: field(16),
        anim_index: field(20),
        name: cstr(block, 24, 40),
        local: read_u32_array16(block, 64),
        world: read_u32_array16(block, 128),
    })
}

fn read_bones(data: &[u8], root: u32) -> Vec<Bone> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = Vec::new();
    if root != 0 {
        stack.push(root);
    }
    while let Some(offset) = stack.pop() {
        if offset == 0 || !seen.insert(offset) {
            continue;
        }
        let off = offset as usize;
        if off < 0x28 || off + BONE_RECORD_SIZE > data.len() {
            continue;
        }
        if let Ok(bone) = read_bone(data, off) {
            if bone.child != 0 {
                stack.push(bone.child);
            }
            if bone.sibling != 0 {
                stack.push(bone.sibling);
            }
            out.push(bone);
        }
    }
    out.sort_by_key(|b| b.offset);
    out
}

#[derive(Debug, Clone)]
struct ObjInfo {
    offset: usize,
    parent_bone: u32,
    object_data: u32,
    object_type: u32,
}

/// DFS order of the bone hierarchy (child first, then siblings).
fn compute_skin_order(bones: &[Bone], root: u32) -> Vec<u32> {
    fn walk(offset: u32, bones: &[Bone], out: &mut Vec<u32>, seen: &mut HashSet<u32>) {
        if offset == 0 || !seen.insert(offset) {
            return;
        }
        let Some(b) = bones.iter().find(|b| b.offset == offset as usize) else { return };
        out.push(offset);
        walk(b.child, bones, out, seen);
        walk(b.sibling, bones, out, seen);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    walk(root, bones, &mut out, &mut seen);
    out
}

/// Read the animation-id table pointed to by entry body word at +0x28:
/// consecutive records `u16 anim_id, u16 flags, u32 bone_offset` whose bone
/// offsets all belong to the entry skeleton.
fn read_anim_bones(data: &[u8], body_offset: usize, bones: &[Bone]) -> Vec<AnimBone> {
    if body_offset + 0x2C > data.len() {
        return Vec::new();
    }
    let Some(ptr) = u32le(data, body_offset + 0x28) else { return Vec::new() };
    let mut out = Vec::new();
    let mut p = ptr as usize;
    while out.len() < 1024 && p + 8 <= data.len() {
        let Some(id) = u16le(data, p) else { break };
        let Some(flags) = u16le(data, p + 2) else { break };
        let Some(bone) = u32le(data, p + 4) else { break };
        if !bones.iter().any(|b| b.offset == bone as usize) {
            break;
        }
        out.push(AnimBone { anim_id: id, flags, bone_offset: bone });
        p += 8;
    }
    if out.len() < 2 {
        Vec::new()
    } else {
        out
    }
}

fn score_objinfo_chain(data: &[u8], first: u32, last: u32) -> i32 {
    if first == 0 && last == 0 {
        return 1;
    }
    let mut current = first as usize;
    let mut seen = HashSet::new();
    let mut count = 0i32;
    let mut score = 0i32;
    loop {
        if current < 0x40 || current + OBJECT_INFO_SIZE > data.len() || !seen.insert(current) {
            break;
        }
        let next = u32le(data, current).unwrap();
        let prev = u32le(data, current + 4).unwrap();
        let parent_bone = u32le(data, current + 8).unwrap();
        let object_data = u32le(data, current + 12).unwrap();
        if prev == 0 || (prev as usize >= 0x40 && (prev as usize) < data.len()) {
            score += 1;
        }
        if parent_bone == 0
            || (parent_bone as usize >= 0x40 && (parent_bone as usize) + 24 <= data.len())
        {
            score += 2;
        }
        let od = object_data as usize;
        if od >= 0x40 && od + OBJECT_HEADER_SIZE <= data.len() {
            score += 3;
            if u32le(data, od + 0x20) == Some(GEOMETRY_SIGNATURE) {
                score += 20;
            } else {
                score -= 20;
            }
        } else {
            score -= 100;
        }
        count += 1;
        if current == last as usize {
            score += 10;
            break;
        }
        if next == 0 || next == current as u32 {
            break;
        }
        current = next as usize;
    }
    score + count.min(16) * 2
}

fn read_objinfos(data: &[u8], first: u32, last: u32) -> Vec<ObjInfo> {
    let mut out = Vec::new();
    if first == 0 {
        return out;
    }
    let mut current = first as usize;
    let mut seen = HashSet::new();
    loop {
        if current < 0x40 || current + OBJECT_INFO_SIZE > data.len() || !seen.insert(current) {
            break;
        }
        let next = u32le(data, current).unwrap();
        let info = ObjInfo {
            offset: current,
            parent_bone: u32le(data, current + 8).unwrap(),
            object_data: u32le(data, current + 12).unwrap(),
            object_type: u32le(data, current + 24).unwrap(),
        };
        let done = current == last as usize;
        out.push(info);
        if done || next == 0 || next == current as u32 || out.len() >= 4096 {
            break;
        }
        current = next as usize;
    }
    out
}

fn parse_mesh(data: &[u8], info: &ObjInfo) -> Result<Mesh, String> {
    let object_offset = info.object_data as usize;
    let header = data
        .get(object_offset..object_offset + OBJECT_HEADER_SIZE)
        .ok_or_else(|| format!("object header 0x{object_offset:X} outside file"))?;
    let field = |o: usize| {
        u32::from_le_bytes([header[o], header[o + 1], header[o + 2], header[o + 3]]) as usize
    };
    let material_offset = field(0x00);
    let num_materials = field(0x04);
    let num_material_ids = field(0x2C);
    let num_face_indices = field(0x30);
    let num_vertices = field(0x50);
    let vertex_stride = field(0x60);
    let vertex_element_type = field(0x90) as u32;

    let (vertex_format, min_stride) =
        VertexFormat::from_element_type(vertex_element_type).ok_or_else(|| {
            format!("object 0x{object_offset:X}: unknown vertex element type 0x{vertex_element_type:X}")
        })?;
    if vertex_stride < min_stride || vertex_stride > 512 {
        return Err(format!(
            "object 0x{object_offset:X}: bad vertex stride {vertex_stride} for type 0x{vertex_element_type:X}"
        ));
    }
    if num_face_indices % 3 != 0 {
        return Err(format!(
            "object 0x{object_offset:X}: face index count {num_face_indices} is not a multiple of 3"
        ));
    }
    if num_material_ids > 65536 || num_vertices > 10_000_000 || num_materials > 4096 {
        return Err(format!("object 0x{object_offset:X}: unreasonable counts"));
    }

    let tris = num_face_indices / 3;
    let mat_ids_start = object_offset + OBJECT_HEADER_SIZE;
    let face_start = mat_ids_start
        .checked_add(num_material_ids * MATERIAL_ID_SIZE)
        .ok_or("material id range overflow")?;
    let vertex_start = face_start.checked_add(tris * 6).ok_or("face range overflow")?;
    let vertex_end = vertex_start
        .checked_add(num_vertices * vertex_stride)
        .ok_or("vertex range overflow")?;
    if vertex_end > data.len() {
        return Err(format!(
            "object 0x{object_offset:X}: vertex data end 0x{vertex_end:X} outside {} bytes",
            data.len()
        ));
    }

    let mut material_ids = Vec::with_capacity(num_material_ids);
    for i in 0..num_material_ids {
        let o = mat_ids_start + i * MATERIAL_ID_SIZE;
        let rec = data
            .get(o..o + MATERIAL_ID_SIZE)
            .ok_or("material ID record outside file")?;
        let rf = |k: usize| f32::from_le_bytes([rec[k], rec[k + 1], rec[k + 2], rec[k + 3]]);
        let ru = |k: usize| u16::from_le_bytes([rec[k], rec[k + 1]]);
        material_ids.push(MaterialId {
            bounds_min: [rf(0), rf(4), rf(8)],
            bounds_max: [rf(12), rf(16), rf(20)],
            num_face_indices: ru(24),
            material_id: ru(26),
            start_face_index: ru(28),
            unknown: ru(30),
        });
    }

    let mut faces = Vec::with_capacity(tris);
    let mut face_materials = Vec::with_capacity(tris);
    let mut invalid_face_indices = 0usize;
    for f in 0..tris {
        let o = face_start + f * 6;
        let a = u16le(data, o).unwrap_or(0) as usize;
        let b = u16le(data, o + 2).unwrap_or(0) as usize;
        let c = u16le(data, o + 4).unwrap_or(0) as usize;
        if a >= num_vertices || b >= num_vertices || c >= num_vertices {
            invalid_face_indices += 1;
            continue;
        }
        let mut material = 0u16;
        for mid in &material_ids {
            let start_face = mid.start_face_index as usize / 3;
            let face_count = mid.num_face_indices as usize / 3;
            if f >= start_face && f < start_face + face_count {
                material = mid.material_id;
                break;
            }
        }
        faces.push([a as u16, b as u16, c as u16]);
        face_materials.push(material);
    }

    let skinned = vertex_format.has_skin();
    let normal_offset = if skinned { 0x20 } else { 0x0C };
    let color_offset = if skinned { 0x28 } else { 0x14 };
    let uv_offsets = if skinned { [0x2Cusize, 0x34] } else { [0x18usize, 0x20] };
    let uv_count = vertex_format.uv_layers();

    let mut vertices = Vec::with_capacity(num_vertices);
    let mut invalid_vertices = 0usize;
    for v in 0..num_vertices {
        let row = &data[vertex_start + v * vertex_stride..vertex_start + (v + 1) * vertex_stride];
        let vf = |o: usize| f32::from_le_bytes([row[o], row[o + 1], row[o + 2], row[o + 3]]);
        let pos = [vf(0), vf(4), vf(8)];
        let pos_ok = pos.iter().all(|x| x.is_finite() && x.abs() < 100_000.0);
        if !pos_ok {
            invalid_vertices += 1;
        }
        let i16_at = |o: usize| i16::from_le_bytes([row[o], row[o + 1]]) as f32 / 32768.0;
        let normal = [i16_at(normal_offset), i16_at(normal_offset + 2), i16_at(normal_offset + 4)];
        let color = [
            row[color_offset + 2],
            row[color_offset + 1],
            row[color_offset],
            row[color_offset + 3],
        ];
        let mut uv = [[0.0f32; 2]; 2];
        for (layer, &uo) in uv_offsets.iter().enumerate().take(uv_count) {
            let u = vf(uo);
            let v_coord = vf(uo + 4);
            uv[layer] = if u.is_finite() && v_coord.is_finite() { [u, v_coord] } else { [0.0, 0.0] };
        }
        let mut bone_indices = [0u8; 4];
        let mut bone_weights = [0.0f32; 4];
        if skinned {
            for i in 0..4 {
                let weight = vf(0x0C + i * 4);
                bone_weights[i] = if weight.is_finite() && weight > 0.0 { weight } else { 0.0 };
                bone_indices[i] = row[0x1C + i];
            }
        }
        vertices.push(Vertex {
            pos: if pos_ok { pos } else { [0.0, 0.0, 0.0] },
            normal,
            color,
            uv,
            uv_count: uv_count as u8,
            bone_indices,
            bone_weights,
        });
    }

    let mut materials = Vec::new();
    if material_offset != 0 && num_materials > 0 {
        let end = material_offset
            .checked_add(num_materials * MATERIAL_RECORD_SIZE)
            .ok_or("material table overflow")?;
        if end <= data.len() {
            for i in 0..num_materials {
                let o = material_offset + i * MATERIAL_RECORD_SIZE;
                let texture_offset = u32le(data, o).unwrap_or(0) as usize;
                let loaded = data[o + 4];
                let rgba = [data[o + 5], data[o + 6], data[o + 7], data[o + 8]];
                let texture = if texture_offset >= 0x28 && texture_offset < data.len() {
                    cstr(data, texture_offset, 256)
                } else {
                    String::new()
                };
                materials.push(Material { texture, loaded, rgba });
            }
        }
    }

    Ok(Mesh {
        objinfo_offset: info.offset,
        object_offset,
        parent_bone: info.parent_bone,
        vertex_element_type,
        vertex_format,
        vertex_stride: vertex_stride as u32,
        header_size: OBJECT_HEADER_SIZE,
        material_ids,
        faces,
        face_materials,
        vertices,
        materials,
        invalid_face_indices,
        invalid_vertices,
    })
}

impl Mdl {
    pub fn parse(raw: &[u8]) -> Result<Mdl, String> {
        let unwrapped = unwrap_z2hm(raw)?;
        let packed = unwrapped.packed;
        let data = unwrapped.data;
        if data.len() < 0x28 {
            return Err("PMLC header truncated".into());
        }
        let header = parse_leeds_header(&data, b"PMLC")?;
        let first_entry = u32le(&data, 0x20).ok_or("truncated PMLC header")?;
        let last_entry = u32le(&data, 0x24).ok_or("truncated PMLC header")?;
        let reloc = read_u32_table(
            &data,
            header.table_offset as usize,
            header.table_count as usize,
            "PMLC index table",
        )?;
        if let Some(bad) = reloc.iter().find(|&&o| o as usize >= data.len()) {
            return Err(format!("PMLC index table entry 0x{bad:X} outside file"));
        }

        let mut entries = Vec::new();
        let mut current = first_entry;
        let mut seen = HashSet::new();
        while current != 0 && entries.len() < 4096 {
            if !seen.insert(current) {
                return Err(format!("PMLC entry list loops at 0x{current:X}"));
            }
            let cur = current as usize;
            if cur < 0x28 || cur + 16 > data.len() {
                return Err(format!("PMLC entry node 0x{cur:X} outside file"));
            }
            let next = u32le(&data, cur).unwrap();
            let body = u32le(&data, cur + 8).unwrap();
            let body_offset = body as usize;
            if body < 0x28 || body_offset + 0x1C > data.len() {
                return Err(format!("PMLC entry body 0x{body:X} outside file"));
            }
            let eff = |o: usize| u32le(&data, body_offset + o).unwrap_or(0);
            let root_bone = eff(0);
            let skin_palette_index = eff(8);
            let bones = read_bones(&data, root_bone);
            let anim_bones = read_anim_bones(&data, body_offset, &bones);
            let mut skin_order = compute_skin_order(&bones, root_bone);
            if !anim_bones.is_empty() {
                skin_order = anim_bones.iter().map(|a| a.bone_offset).collect();
            }

            let sentinel = body + 20;
            let cand_a = (eff(0x14), eff(0x18));
            let cand_b = (eff(0x10), eff(0x14));
            let (first_obj, last_obj, empty) = if cand_a.0 == sentinel && cand_a.1 == sentinel {
                (0, 0, true)
            } else {
                let score_a = score_objinfo_chain(&data, cand_a.0, cand_a.1);
                let score_b = score_objinfo_chain(&data, cand_b.0, cand_b.1);
                let ((f, l), best) = if score_a >= score_b {
                    (cand_a, score_a)
                } else {
                    (cand_b, score_b)
                };
                (f, l, best < 10)
            };

            let mut meshes = Vec::new();
            if !empty {
                for info in read_objinfos(&data, first_obj, last_obj) {
                    let mesh = parse_mesh(&data, &info)
                        .map_err(|e| format!("entry node 0x{cur:X}: {e}"))?;
                    meshes.push(mesh);
                }
            }

            entries.push(MdlEntry {
                index_offset: cur,
                body_offset,
                root_bone,
                skin_palette_index,
                empty,
                bones,
                meshes,
                skin_order,
                anim_bones,
            });

            if current == last_entry || next == 0 || next == current {
                break;
            }
            current = next;
        }
        if entries.is_empty() {
            return Err("PMLC contains no model entries".into());
        }

        // Some character entries have no animation-id table of their own (for
        // example `leo_bodA`, `asy_bodB`). The id of a bone only depends on its
        // name (Bip01=1000, Bip01_Pelvis=1045, ...), so fill the missing tables
        // from entries that do have one, in DFS skin-palette order.
        let mut name_ids: HashMap<String, u16> = HashMap::new();
        for e in &entries {
            for a in &e.anim_bones {
                if a.anim_id == 0xFFFF {
                    continue;
                }
                if let Some(b) = e.bones.iter().find(|b| b.offset == a.bone_offset as usize) {
                    let key = b.name.to_ascii_lowercase();
                    if !key.is_empty() {
                        name_ids.entry(key).or_insert(a.anim_id);
                    }
                }
            }
        }
        for e in entries.iter_mut() {
            if !e.anim_bones.is_empty() || name_ids.is_empty() {
                continue;
            }
            if !e.meshes.iter().any(|m| m.vertex_format.has_skin()) {
                continue;
            }
            let mut table = Vec::with_capacity(e.skin_order.len());
            let mut matched = 0usize;
            for (i, off) in e.skin_order.iter().enumerate() {
                let Some(b) = e.bones.iter().find(|b| b.offset == *off as usize) else { continue };
                let id = if i == 0 {
                    0xFFFF
                } else {
                    match name_ids.get(&b.name.to_ascii_lowercase()) {
                        Some(&id) => {
                            matched += 1;
                            id
                        }
                        None => 0xFFFF,
                    }
                };
                table.push(AnimBone { anim_id: id, flags: 0, bone_offset: *off });
            }
            if table.len() >= 3 && matched * 2 >= table.len() {
                e.anim_bones = table;
            }
        }

        Ok(Mdl {
            packed,
            file_size: header.file_size,
            table_offset: header.table_offset,
            reloc,
            first_entry,
            last_entry,
            entries,
        })
    }

    /// Export the selected entries as Wavefront OBJ text. Unskinned parts are
    /// placed with their parent bone's stored world matrix (rigid parts);
    /// `apply_parent_bones = false` keeps raw local positions.
    pub fn export_obj(&self, entry_indices: &[usize], apply_parent_bones: bool) -> String {
        let mut out = String::new();
        out.push_str("# Manhunt 2 model exported by manhunt2-recomp\n");
        let mut base = 1usize;
        for &ei in entry_indices {
            let Some(entry) = self.entries.get(ei) else { continue };
            for (mi, mesh) in entry.meshes.iter().enumerate() {
                out.push_str(&format!(
                    "# entry {} mesh {} object_bone=0x{:X} verts={} tris={} type=0x{:X} stride={}\n",
                    ei,
                    mi,
                    mesh.parent_bone,
                    mesh.vertices.len(),
                    mesh.faces.len(),
                    mesh.vertex_element_type,
                    mesh.vertex_stride
                ));
                out.push_str(&format!("o entry{}_mesh{}\n", ei, mi));
                let bone = entry.bone(mesh.parent_bone);
                for v in &mesh.vertices {
                    let p = if apply_parent_bones {
                        bone.map(|b| b.transform_point(v.pos)).unwrap_or(v.pos)
                    } else {
                        v.pos
                    };
                    out.push_str(&format!("v {:.6} {:.6} {:.6}\n", p[0], p[1], p[2]));
                    out.push_str(&format!(
                        "vt {:.6} {:.6}\n",
                        v.uv[0][0],
                        1.0 - v.uv[0][1]
                    ));
                    let n = if apply_parent_bones {
                        bone.map(|b| b.transform_normal(v.normal)).unwrap_or(v.normal)
                    } else {
                        v.normal
                    };
                    out.push_str(&format!("vn {:.6} {:.6} {:.6}\n", n[0], n[1], n[2]));
                }
                let mut last_material: Option<usize> = None;
                for (fi, face) in mesh.faces.iter().enumerate() {
                    let mat = mesh.face_materials.get(fi).copied().unwrap_or(0) as usize;
                    if last_material != Some(mat) {
                        let tex = mesh
                            .materials
                            .get(mat)
                            .map(|m| m.texture.as_str())
                            .unwrap_or("none");
                        out.push_str(&format!("usemtl mesh{}_mat{}_{}\n", mi, mat, tex));
                        last_material = Some(mat);
                    }
                    let a = base + face[0] as usize;
                    let b = base + face[1] as usize;
                    let c = base + face[2] as usize;
                    out.push_str(&format!(
                        "f {}/{}/{} {}/{}/{} {}/{}/{}\n",
                        a, a, a, b, b, b, c, c, c
                    ));
                }
                base += mesh.vertices.len();
            }
        }
        out
    }
}

