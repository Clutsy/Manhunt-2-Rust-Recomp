//! GXT text tables (`TKEY` / `TDAT` blocks, UTF-16LE strings).
//!
//! Layout on PC:
//! - `TKEY`: tag, u32 block size; entries of 20 bytes:
//!   `u32 tdat_offset, char name[12], u32 display_duration_ms`.
//! - `TDAT`: tag, u32 block size, then NUL-terminated UTF-16LE strings; the
//!   `tdat_offset` of a TKEY entry is relative to the start of the string data.

use crate::binio::{decode_cp1252, u32le};

#[derive(Debug, Clone)]
pub struct GxtEntry {
    pub name: String,
    pub text: String,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Gxt {
    pub entries: Vec<GxtEntry>,
}

fn read_utf16z(data: &[u8], offset: usize) -> Option<String> {
    if offset >= data.len() {
        return None;
    }
    let mut units = Vec::new();
    let mut p = offset;
    loop {
        let lo = *data.get(p)? as u16;
        let hi = *data.get(p + 1)? as u16;
        let unit = lo | (hi << 8);
        if unit == 0 {
            break;
        }
        units.push(unit);
        p += 2;
        if units.len() > 16384 {
            break;
        }
    }
    Some(String::from_utf16_lossy(&units))
}

impl Gxt {
    pub fn parse(data: &[u8]) -> Result<Gxt, String> {
        if data.len() < 8 || &data[0..4] != b"TKEY" {
            return Err("missing TKEY block".into());
        }
        let tkey_size = u32le(data, 4).ok_or("truncated TKEY size")? as usize;
        if tkey_size % 20 != 0 {
            return Err(format!("TKEY size {tkey_size} is not a multiple of 20"));
        }
        let tdat_header = 8usize.checked_add(tkey_size).ok_or("TKEY size overflow")?;
        if data.len() == 8 && tkey_size == 0 {
            // Empty table: several subtitle files are an 8-byte TKEY with no TDAT.
            return Ok(Gxt { entries: Vec::new() });
        }
        if tdat_header + 8 > data.len() {
            return Err("TDAT header outside file".into());
        }
        if &data[tdat_header..tdat_header + 4] != b"TDAT" {
            return Err("missing TDAT block".into());
        }
        let tdat_size = u32le(data, tdat_header + 4).ok_or("truncated TDAT size")? as usize;
        let tdat_start = tdat_header + 8;
        let tdat_end = tdat_start.checked_add(tdat_size).ok_or("TDAT size overflow")?;
        let tdat = data.get(tdat_start..tdat_end).ok_or("TDAT data outside file")?;

        let count = tkey_size / 20;
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let o = 8 + i * 20;
            let offset = u32le(data, o).ok_or("truncated TKEY entry")? as usize;
            let raw_name = &data[o + 4..o + 16];
            let name = decode_cp1252(raw_name)
                .split('\0')
                .next()
                .unwrap_or("")
                .to_string();
            let duration_ms = u32le(data, o + 16).unwrap_or(0);
            let text = read_utf16z(tdat, offset)
                .ok_or_else(|| format!("entry {i} ({name:?}): string offset {offset} outside TDAT"))?;
            entries.push(GxtEntry { name, text, duration_ms });
        }
        Ok(Gxt { entries })
    }

    /// Case-insensitive lookup of a text key (the game folds keys itself).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .map(|e| e.text.as_str())
    }
}
