//! Leeds container primitives: the `Z2HM` packed wrapper and the header shared
//! by `PMLC` (models), `TCDT` (textures), `DLRW` (world/BSP) and `ANCT` payloads.

use crate::binio::u32le;
use crate::zlib;

/// Upper bound on decoded sizes, matching the 512 MiB safety limit used by
/// community tools for the 32-bit engine resource loader.
pub const MAX_DECODED: usize = 512 * 1024 * 1024;

pub const Z2HM_MAGIC: [u8; 4] = *b"Z2HM";

#[derive(Debug, Clone)]
pub struct Unwrapped {
    pub data: Vec<u8>,
    pub packed: bool,
    pub declared_size: usize,
}

/// Decode the `Z2HM` wrapper: `"Z2HM"`, `u32` unpacked size, zlib stream.
/// Plain (unpacked) data is returned unchanged, like `File_Open` (0x0053BD00)
/// does: any file that does not start with `Z2HM` is treated as a plain file.
pub fn unwrap_z2hm(raw: &[u8]) -> Result<Unwrapped, String> {
    if raw.len() >= 4 && raw[..4] == Z2HM_MAGIC {
        if raw.len() < 8 {
            return Err("Z2HM header truncated".into());
        }
        let declared = u32le(raw, 4).unwrap() as usize;
        if declared == 0 || declared > MAX_DECODED {
            return Err(format!("Z2HM declared size {declared} out of range"));
        }
        let data = zlib::zlib_decompress(&raw[8..], declared)
            .map_err(|e| format!("Z2HM inflate failed: {e}"))?;
        if data.len() != declared {
            return Err(format!(
                "Z2HM size mismatch: declared {declared}, decoded {}",
                data.len()
            ));
        }
        Ok(Unwrapped { data, packed: true, declared_size: declared })
    } else {
        Ok(Unwrapped { data: raw.to_vec(), packed: false, declared_size: raw.len() })
    }
}

/// First 24 bytes shared by the Leeds resource containers:
/// `magic, version, file_size, table_offset, table_offset2, table_count`.
#[derive(Debug, Clone, Copy)]
pub struct LeedsHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub file_size: u32,
    pub table_offset: u32,
    pub table_offset2: u32,
    pub table_count: u32,
}

impl LeedsHeader {
    pub fn magic_str(&self) -> String {
        crate::binio::tag_str(self.magic)
    }
}

pub fn parse_leeds_header(data: &[u8], expected_magic: &[u8; 4]) -> Result<LeedsHeader, String> {
    if data.len() < 0x18 {
        return Err(format!("container header truncated ({} bytes)", data.len()));
    }
    let magic = [data[0], data[1], data[2], data[3]];
    if &magic != expected_magic {
        return Err(format!(
            "bad magic {:?}, expected {:?}",
            crate::binio::tag_str(magic),
            crate::binio::tag_str(*expected_magic)
        ));
    }
    let version = u32le(data, 4).unwrap_or(0);
    if version != 1 {
        return Err(format!("unsupported container version {version}"));
    }
    let file_size = u32le(data, 8).unwrap_or(0);
    let table_offset = u32le(data, 0x0C).unwrap_or(0);
    let table_offset2 = u32le(data, 0x10).unwrap_or(0);
    let table_count = u32le(data, 0x14).unwrap_or(0);
    Ok(LeedsHeader { magic, version, file_size, table_offset, table_offset2, table_count })
}

/// Read a table of `count` little-endian `u32` values at `offset`.
pub fn read_u32_table(data: &[u8], offset: usize, count: usize, what: &str) -> Result<Vec<u32>, String> {
    let bytes = count
        .checked_mul(4)
        .ok_or_else(|| format!("{what}: table size overflow"))?;
    let slice = crate::binio::slice(data, offset, bytes, what)?;
    let mut out = Vec::with_capacity(count);
    for chunk in slice.chunks_exact(4) {
        out.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}
