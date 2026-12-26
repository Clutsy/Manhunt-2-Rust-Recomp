//! `DLRW` world/BSP container (PC, Z2HM packed).
//!
//! The PC files use the same relocatable Leeds container header as `PMLC`:
//! `DLRW`, version 1, file size, relocation table offset (x2), relocation
//! count, 0, 0. The relocation table lists the file offsets of pointer fields
//! (all 32-bit, already file-relative in the shipped files).
//!
//! This module validates the container completely and exposes the header. The
//! geometry/render blocks inside the world need their own decoder step and are
//! reported as pending in the roadmap.

use crate::binio::{f32le, u32le};
use crate::container::{parse_leeds_header, read_u32_table, unwrap_z2hm, LeedsHeader};

#[derive(Debug)]
pub struct BspFile {
    pub packed: bool,
    pub header: LeedsHeader,
    pub reloc: Vec<u32>,
    pub reloc_all_in_file: bool,
    pub reloc_sorted: bool,
    pub declared_size_matches: bool,
    /// Fields at 0x20..0x40 of the unpacked header.
    pub extra: [u32; 8],
    /// First float4 after the header (world anchor/bounds candidate).
    pub anchor: [f32; 4],
}

impl BspFile {
    pub fn parse(raw: &[u8]) -> Result<BspFile, String> {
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
        let reloc_all_in_file = reloc.iter().all(|&o| (o as usize) < data.len());
        let reloc_sorted = reloc.windows(2).all(|w| w[0] <= w[1]);
        let mut extra = [0u32; 8];
        for (i, slot) in extra.iter_mut().enumerate() {
            *slot = u32le(&data, 0x20 + i * 4).unwrap_or(0);
        }
        let mut anchor = [0.0f32; 4];
        for (i, slot) in anchor.iter_mut().enumerate() {
            *slot = f32le(&data, 0x40 + i * 4).unwrap_or(0.0);
        }
        Ok(BspFile {
            packed,
            header,
            reloc,
            reloc_all_in_file,
            reloc_sorted,
            declared_size_matches: header.file_size as usize == data.len(),
            extra,
            anchor,
        })
    }
}
