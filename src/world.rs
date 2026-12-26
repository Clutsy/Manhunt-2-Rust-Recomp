//! `DLRW` world decoder: header, global materials and render geometry blocks.
//!
//! On PC the DLRW container holds:
//! - header at 0x00 (magic, version, file size, relocation table, ...);
//! - world bounds: `f32[3]` minimum at 0x30 and `f32[3]` maximum at 0x40;
//! - global material table: pointer at 0x50, count at 0x54; records of 12
//!   bytes `(name ptr, colour, flags)` referencing C strings;
//! - render geometry blocks. Each block uses the same object header as the MDL
//!   meshes: signature `0x0045D454` at header+0x20, size at +0x24, material-ID
//!   count at +0x2C, face-index count at +0x30, vertex count at +0x50, vertex
//!   stride at +0x60, vertex element type at +0x90. Then come 44-byte
//!   material-ID ranges, `u16 x 3` face indices and interleaved vertices
//!   (type 0x252 = 40 bytes in every shipped scene).
//!
//! The geometry is located by scanning for the geometry signature and
//! validating the declared size against the computed payload size. This is
//! exact for all 2,050 blocks in the retail data.

use crate::binio::{cstr, f32le, i16le, u16le, u32le};
use crate::container::{parse_leeds_header, read_u32_table, unwrap_z2hm};
use crate::mdl::VertexFormat;

pub const GEOMETRY_SIGNATURE: u32 = 0x0045_D454;
const OBJECT_HEADER_SIZE: usize = 0xB4;
const MATERIAL_ID_SIZE: usize = 44;
/// Bytes from the signature to the end of the header (`0xB4 - 0x20`).
const HEADER_AFTER_SIGNATURE: usize = 0x94;

#[derive(Debug, Clone)]
pub struct WorldMaterial {
    pub name: String,
    /// RGBA decoded from the stored colour bytes.
    pub rgba: [u8; 4],
    pub flags: u32,
}

#[derive(Debug, Clone)]
pub struct WorldVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// RGBA (file stores B,G,R,A).
    pub color: [u8; 4],
    pub uv: [f32; 2],
}

#[derive(Debug, Clone, Copy)]
pub struct MaterialRange {
    pub material: u16,
    pub start_face: u16,
    pub face_count: u16,
}

#[derive(Debug, Clone)]
pub struct WorldBlock {
    /// Offset of the object header (signature is at `offset + 0x20`).
    pub offset: usize,
    pub size: u32,
    pub vertex_element_type: u32,
    pub vertex_stride: u32,
    pub material_ids: Vec<MaterialRange>,
    pub vertices: Vec<WorldVertex>,
    pub faces: Vec<[u16; 3]>,
    /// Global material index (into `World::materials`) for each face.
    pub face_materials: Vec<u16>,
    pub invalid_vertices: usize,
    pub invalid_face_indices: usize,
}

#[derive(Debug, Clone)]
pub struct World {
    pub packed: bool,
    pub file_size: u32,
    pub decoded_size: usize,
    pub reloc_count: usize,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub materials: Vec<WorldMaterial>,
    pub blocks: Vec<WorldBlock>,
    /// Signature matches rejected by validation (0 in the retail data).
    pub rejected_candidates: usize,
}

impl World {
    pub fn vertex_count(&self) -> usize {
        self.blocks.iter().map(|b| b.vertices.len()).sum()
    }

    pub fn triangle_count(&self) -> usize {
        self.blocks.iter().map(|b| b.faces.len()).sum()
    }

    pub fn bounds_center(&self) -> [f32; 3] {
        [
            (self.bounds_min[0] + self.bounds_max[0]) * 0.5,
            (self.bounds_min[1] + self.bounds_max[1]) * 0.5,
            (self.bounds_min[2] + self.bounds_max[2]) * 0.5,
        ]
    }

    pub fn material(&self, index: usize) -> Option<&WorldMaterial> {
        self.materials.get(index)
    }

    pub fn parse(raw: &[u8]) -> Result<World, String> {
        let unwrapped = unwrap_z2hm(raw)?;
        let packed = unwrapped.packed;
        let data = unwrapped.data;
        let header = parse_leeds_header(&data, b"DLRW")?;
        if header.file_size as usize > data.len() {
            return Err(format!(
                "DLRW declared size {} is larger than decoded data {}",
                header.file_size,
                data.len()
            ));
        }
        let reloc = read_u32_table(
            &data,
            header.table_offset as usize,
            header.table_count as usize,
            "DLRW relocation table",
        )?;
        if !reloc.iter().all(|&o| (o as usize) < data.len()) {
            return Err("DLRW relocation entry outside file".into());
        }
        let mut bounds_min = [0.0f32; 3];
        let mut bounds_max = [0.0f32; 3];
        for i in 0..3 {
            bounds_min[i] = f32le(&data, 0x30 + i * 4).ok_or("truncated DLRW header")?;
            bounds_max[i] = f32le(&data, 0x40 + i * 4).ok_or("truncated DLRW header")?;
        }

        let mut materials = Vec::new();
        let mat_offset = u32le(&data, 0x50).ok_or("truncated DLRW header")? as usize;
        let mat_count = u32le(&data, 0x54).ok_or("truncated DLRW header")? as usize;
        if mat_count > 65_536 {
            return Err(format!("unreasonable DLRW material count {mat_count}"));
        }
        if mat_offset != 0 && mat_count > 0 {
            let mat_end = mat_offset
                .checked_add(mat_count * 12)
                .ok_or("DLRW material table overflow")?;
            if mat_end > data.len() {
                return Err("DLRW material table outside file".into());
            }
            for i in 0..mat_count {
                let o = mat_offset + i * 12;
                let name_ptr = u32le(&data, o).unwrap() as usize;
                let colour = u32le(&data, o + 4).unwrap().to_le_bytes();
                let flags = u32le(&data, o + 8).unwrap();
                let name = if name_ptr < data.len() {
                    cstr(&data, name_ptr, 256)
                } else {
                    String::new()
                };
                materials.push(WorldMaterial {
                    name,
                    rgba: [colour[1], colour[2], colour[3], if colour[0] != 0 { colour[0] } else { 255 }],
                    flags,
                });
            }
        }

        let signature = GEOMETRY_SIGNATURE.to_le_bytes();
        let mut blocks = Vec::new();
        let mut rejected_candidates = 0usize;
        let mut pos = 0x40usize;
        while pos + OBJECT_HEADER_SIZE <= data.len() {
            if data[pos..pos + 4] == signature {
                match parse_block(&data, pos) {
                    Ok(block) => {
                        let advance = block.size as usize;
                        blocks.push(block);
                        // Geometry sizes are not always 4-byte multiples; keep the
                        // scan aligned to u32 boundaries.
                        pos = (pos + advance.max(0x20) + 3) & !3;
                        continue;
                    }
                    Err(_) => rejected_candidates += 1,
                }
            }
            pos += 4;
        }

        Ok(World {
            packed,
            file_size: header.file_size,
            decoded_size: data.len(),
            reloc_count: reloc.len(),
            bounds_min,
            bounds_max,
            materials,
            blocks,
            rejected_candidates,
        })
    }
}

fn decode_vertex(row: &[u8], format: VertexFormat) -> WorldVertex {
    let vf = |o: usize| f32::from_le_bytes([row[o], row[o + 1], row[o + 2], row[o + 3]]);
    let mut pos = [vf(0), vf(4), vf(8)];
    if !pos.iter().all(|x| x.is_finite() && x.abs() < 1_000_000.0) {
        pos = [0.0; 3];
    }
    let skinned = format.has_skin();
    let normal_offset = if skinned { 0x20 } else { 0x0C };
    let color_offset = if skinned { 0x28 } else { 0x14 };
    let uv_offset = if skinned { 0x2C } else { 0x18 };
    let normal = [
        i16le(row, normal_offset).unwrap_or(0) as f32 / 32768.0,
        i16le(row, normal_offset + 2).unwrap_or(0) as f32 / 32768.0,
        i16le(row, normal_offset + 4).unwrap_or(0) as f32 / 32768.0,
    ];
    let color = [
        row[color_offset + 2],
        row[color_offset + 1],
        row[color_offset],
        row[color_offset + 3],
    ];
    let uv = if format.uv_layers() >= 1 {
        let u = vf(uv_offset);
        let v = vf(uv_offset + 4);
        if u.is_finite() && v.is_finite() {
            [u, v]
        } else {
            [0.0, 0.0]
        }
    } else {
        [0.0, 0.0]
    };
    WorldVertex { pos, normal, color, uv }
}

fn parse_block(data: &[u8], sig_offset: usize) -> Result<WorldBlock, String> {
    if sig_offset < 0x20 {
        return Err("signature too early".into());
    }
    let base = sig_offset - 0x20;
    let header = data
        .get(base..base + OBJECT_HEADER_SIZE)
        .ok_or("geometry header outside file")?;
    let field = |o: usize| {
        u32::from_le_bytes([header[o], header[o + 1], header[o + 2], header[o + 3]]) as usize
    };
    if field(0x20) as u32 != GEOMETRY_SIGNATURE {
        return Err("no geometry signature".into());
    }
    let size = field(0x24) as u32;
    let num_material_ids = field(0x2C);
    let num_face_indices = field(0x30);
    let num_vertices = field(0x50);
    let vertex_stride = field(0x60);
    let vertex_element_type = field(0x90) as u32;
    let (format, min_stride) = VertexFormat::from_element_type(vertex_element_type)
        .ok_or_else(|| format!("unknown vertex element type 0x{vertex_element_type:X}"))?;
    if vertex_stride < min_stride || vertex_stride > 512 {
        return Err(format!("bad vertex stride {vertex_stride}"));
    }
    if num_face_indices % 3 != 0 {
        return Err(format!("face index count {num_face_indices} is not a multiple of 3"));
    }
    if num_material_ids > 65_536 || num_vertices > 5_000_000 {
        return Err("unreasonable geometry counts".into());
    }
    let triangles = num_face_indices / 3;
    let expected = HEADER_AFTER_SIGNATURE
        .checked_add(num_material_ids * MATERIAL_ID_SIZE)
        .and_then(|v| v.checked_add(triangles * 6))
        .and_then(|v| v.checked_add(num_vertices * vertex_stride))
        .ok_or("geometry size overflow")?;
    if expected != size as usize {
        return Err(format!(
            "geometry block at 0x{sig_offset:X}: declared size {size} != computed {expected}"
        ));
    }
    let end = sig_offset.checked_add(size as usize).ok_or("geometry end overflow")?;
    if end > data.len() {
        return Err(format!("geometry block at 0x{sig_offset:X} ends outside file"));
    }

    let mat_start = base + OBJECT_HEADER_SIZE;
    let face_start = mat_start + num_material_ids * MATERIAL_ID_SIZE;
    let vertex_start = face_start + triangles * 6;

    let mut material_ids = Vec::with_capacity(num_material_ids);
    for i in 0..num_material_ids {
        let o = mat_start + i * 44;
        let face_count = u16le(data, o + 24).unwrap() / 3;
        let material = u16le(data, o + 26).unwrap();
        let start_face = u16le(data, o + 28).unwrap() / 3;
        material_ids.push(MaterialRange { material, start_face, face_count });
    }

    let mut faces = Vec::with_capacity(triangles);
    let mut face_materials = Vec::with_capacity(triangles);
    let mut invalid_face_indices = 0usize;
    for f in 0..triangles {
        let o = face_start + f * 6;
        let a = u16le(data, o).unwrap_or(0) as usize;
        let b = u16le(data, o + 2).unwrap_or(0) as usize;
        let c = u16le(data, o + 4).unwrap_or(0) as usize;
        if a >= num_vertices || b >= num_vertices || c >= num_vertices {
            invalid_face_indices += 1;
            continue;
        }
        let mut material = 0u16;
        for r in &material_ids {
            let start = r.start_face as usize;
            if f >= start && f < start + r.face_count as usize {
                material = r.material;
                break;
            }
        }
        faces.push([a as u16, b as u16, c as u16]);
        face_materials.push(material);
    }

    let mut vertices = Vec::with_capacity(num_vertices);
    let mut invalid_vertices = 0usize;
    for v in 0..num_vertices {
        let row = &data[vertex_start + v * vertex_stride..vertex_start + (v + 1) * vertex_stride];
        let decoded = decode_vertex(row, format);
        if decoded.pos == [0.0, 0.0, 0.0] && row[..12].iter().any(|&b| b != 0) {
            invalid_vertices += 1;
        }
        vertices.push(decoded);
    }

    Ok(WorldBlock {
        offset: base,
        size,
        vertex_element_type,
        vertex_stride: vertex_stride as u32,
        material_ids,
        vertices,
        faces,
        face_materials,
        invalid_vertices,
        invalid_face_indices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_world_vertex_0x252() {
        // 40-byte vertex: pos 3f, normal 3xi16, colour BGRA, uv0 2f, uv1 2f.
        let mut row = vec![0u8; 40];
        row[0..4].copy_from_slice(&(-42.913f32).to_le_bytes());
        row[4..8].copy_from_slice(&0.0f32.to_le_bytes());
        row[8..12].copy_from_slice(&11.996f32.to_le_bytes());
        row[0x0C..0x0E].copy_from_slice(&(-6889i16).to_le_bytes());
        row[0x0E..0x10].copy_from_slice(&31854i16.to_le_bytes());
        row[0x10..0x12].copy_from_slice(&3401i16.to_le_bytes());
        row[0x14..0x18].copy_from_slice(&[0x1d, 0x22, 0x23, 0xff]); // B,G,R,A
        row[0x18..0x1C].copy_from_slice(&(-3.612f32).to_le_bytes());
        row[0x1C..0x20].copy_from_slice(&(-0.044f32).to_le_bytes());
        let v = decode_vertex(&row, VertexFormat::PosNormalColorUv1Uv2);
        assert!((v.pos[0] + 42.913).abs() < 1e-4);
        assert_eq!(v.pos[1], 0.0);
        assert!((v.pos[2] - 11.996).abs() < 1e-4);
        assert!((v.normal[0] + 6889.0 / 32768.0).abs() < 1e-4);
        assert_eq!(v.color, [0x23, 0x22, 0x1d, 0xff]);
        assert!((v.uv[0] + 3.612).abs() < 1e-4);
        assert!((v.uv[1] + 0.044).abs() < 1e-4);
    }

    #[test]
    fn rejects_non_dlrw_input() {
        assert!(World::parse(b"not a world").is_err());
    }
}
