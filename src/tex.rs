//! `TCDT` texture archive (`global_pc.tex`, `modelspc.tex`, `sceneN_pc.tex`, ...).
//!
//! Header (48 bytes): `TCDT`, version 1, file size, index table offset (x2),
//! index count, 0, 0, texture count, first descriptor offset, last descriptor
//! offset, 0. Descriptors (`0x80` bytes apart) form a singly linked list:
//! +0x00 next, +0x04 previous, +0x08 name[32], +0x28 alpha flag,
//! +0x48 width, +0x4C height, +0x50 bpp, +0x54 pitch, +0x58 flags,
//! +0x5C mip count, +0x60 DDS offset, +0x64 palette offset, +0x68 DDS size.
//! Each payload is a complete DDS file (DXT1/DXT3/DXT5, or uncompressed
//! RGB(A) described by the pixel-format masks for the ramp textures).

use crate::binio::{cstr, u32le};
use crate::container::{parse_leeds_header, unwrap_z2hm, LeedsHeader};
use crate::dxt::{decode_dds, parse_dds_header, DecodedImage, DdsFormat};
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct TexDescriptor {
    pub index: usize,
    pub header_offset: usize,
    pub name: String,
    pub alpha_flag: u8,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub pitch: u32,
    pub flags: u16,
    pub mipmaps: u8,
    pub data_offset: u32,
    pub palette_offset: u32,
    pub data_size: u32,
    pub dds_width: u32,
    pub dds_height: u32,
    pub dds_format: DdsFormat,
}

impl TexDescriptor {
    pub fn format_str(&self) -> &'static str {
        match self.dds_format {
            DdsFormat::Dxt1 => "DXT1",
            DdsFormat::Dxt3 => "DXT3",
            DdsFormat::Dxt5 => "DXT5",
            DdsFormat::Rgb => "RGB",
        }
    }
}

#[derive(Debug)]
pub struct TexArchive {
    pub packed: bool,
    pub header: LeedsHeader,
    pub index_table_offset: u32,
    pub index_count: u32,
    pub declared_textures: u32,
    pub first_texture: u32,
    pub last_texture: u32,
    /// Decoded TCDT bytes (after Z2HM unpacking).
    pub data: Vec<u8>,
    pub textures: Vec<TexDescriptor>,
}

impl TexArchive {
    pub fn parse(raw: &[u8]) -> Result<TexArchive, String> {
        let unwrapped = unwrap_z2hm(raw)?;
        let packed = unwrapped.packed;
        let data = unwrapped.data;
        let header = parse_leeds_header(&data, b"TCDT")?;
        if data.len() < 0x30 {
            return Err("TCDT header truncated".into());
        }
        let declared_textures = u32le(&data, 0x20).ok_or("truncated TCDT header")?;
        let first_texture = u32le(&data, 0x24).ok_or("truncated TCDT header")?;
        let last_texture = u32le(&data, 0x28).ok_or("truncated TCDT header")?;
        if declared_textures as usize > 65536 {
            return Err(format!("unreasonable texture count {declared_textures}"));
        }
        let index_end = header.table_offset as usize + header.table_count as usize * 4;
        if index_end > data.len() {
            return Err("TCDT index table outside file".into());
        }

        let mut textures = Vec::with_capacity(declared_textures as usize);
        let mut visited = HashSet::new();
        let mut offset = first_texture as usize;

        for index in 0..declared_textures as usize {
            if offset == 0 || !visited.insert(offset) {
                break;
            }
            if offset < 0x30 || offset + 0x70 > data.len() {
                return Err(format!("texture descriptor {index} at 0x{offset:X} outside file"));
            }
            let next = u32le(&data, offset).unwrap();
            let mut name = cstr(&data, offset + 8, 32).trim().to_string();
            if name.is_empty() {
                name = format!("texture_{index:03}");
            }
            let alpha_flag = data[offset + 0x28];
            let width = u32le(&data, offset + 0x48).unwrap();
            let height = u32le(&data, offset + 0x4C).unwrap();
            let bpp = u32le(&data, offset + 0x50).unwrap();
            let pitch = u32le(&data, offset + 0x54).unwrap();
            let flags = u16::from_le_bytes([data[offset + 0x58], data[offset + 0x59]]);
            let mipmaps = data[offset + 0x5C];
            let data_offset = u32le(&data, offset + 0x60).unwrap();
            let palette_offset = u32le(&data, offset + 0x64).unwrap();
            let data_size = u32le(&data, offset + 0x68).unwrap();

            let start = data_offset as usize;
            let end = start
                .checked_add(data_size as usize)
                .ok_or_else(|| format!("texture {name:?}: DDS range overflow"))?;
            let dds = data
                .get(start..end)
                .ok_or_else(|| format!("texture {name:?}: DDS range 0x{start:X}..0x{end:X} outside file"))?;
            let dds_header = parse_dds_header(dds).map_err(|e| format!("texture {name:?}: {e}"))?;

            textures.push(TexDescriptor {
                index,
                header_offset: offset,
                name,
                alpha_flag,
                width,
                height,
                bpp,
                pitch,
                flags,
                mipmaps,
                data_offset,
                palette_offset,
                data_size,
                dds_width: dds_header.width,
                dds_height: dds_header.height,
                dds_format: dds_header.format,
            });

            if index + 1 >= declared_textures as usize {
                break;
            }
            if next == 0 || next == offset as u32 {
                break;
            }
            offset = next as usize;
        }

        if textures.len() != declared_textures as usize {
            return Err(format!(
                "declared {declared_textures} textures, parsed {}",
                textures.len()
            ));
        }

        Ok(TexArchive {
            packed,
            header,
            index_table_offset: header.table_offset,
            index_count: header.table_count,
            declared_textures,
            first_texture,
            last_texture,
            data,
            textures,
        })
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.textures
            .iter()
            .position(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// Embedded DDS file for texture `index`.
    pub fn dds(&self, index: usize) -> Result<&[u8], String> {
        let tex = self
            .textures
            .get(index)
            .ok_or_else(|| format!("texture index {index} out of range"))?;
        let start = tex.data_offset as usize;
        let end = start + tex.data_size as usize;
        self.data
            .get(start..end)
            .ok_or_else(|| format!("texture {:?}: DDS range outside file", tex.name))
    }

    /// Decode the top mip level of texture `index` to RGBA8.
    pub fn decode_rgba(&self, index: usize) -> Result<DecodedImage, String> {
        let tex = self
            .textures
            .get(index)
            .ok_or_else(|| format!("texture index {index} out of range"))?;
        decode_dds(self.dds(index)?).map_err(|e| format!("texture {:?}: {e}", tex.name))
    }
}
