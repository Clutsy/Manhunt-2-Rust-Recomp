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
        self.entry(name).map(|e| e.text.as_str())
    }

    /// Case-insensitive lookup of a full entry (text and display duration).
    pub fn entry(&self, name: &str) -> Option<&GxtEntry> {
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// PC text lookup for keys used by the scripts. The PC tables keep the
    /// generic key (`H_RADR1`) and PC-specific overrides with a `_PC` suffix
    /// (`MOVE1_PC`, `H_SAVE_PC`, `NEX1_PC`, ...); overrides win. Subtitle
    /// lines use the alternate-take key `<id>_A` (`LEO35` -> `LEO35_A`), and
    /// an id ending in a take letter (`LEO16A`) also tries `<base>_A`.
    pub fn get_pc(&self, name: &str) -> Option<&GxtEntry> {
        let mut cands = Vec::new();
        // Scripts built for a console ask keys with that platform suffix
        // (`ADVTUT_WII` in A14); the PC table stores `<key>_PC`.
        let upper = name.to_ascii_uppercase();
        for suf in ["_WII", "_PS2", "_PSP", "_XBOX", "_PC"] {
            if upper.ends_with(suf) && name.len() > suf.len() {
                let base = &name[..name.len() - suf.len()];
                cands.push(format!("{base}_PC"));
                cands.push(base.to_string());
            }
        }
        cands.extend([
            format!("{name}_PC"),
            name.to_string(),
            format!("{name}_A_PC"),
            format!("{name}_A"),
        ]);
        let bytes = name.as_bytes();
        if bytes.len() > 2 && bytes[bytes.len() - 1].is_ascii_alphabetic() {
            if let Ok(s) = std::str::from_utf8(&bytes[..bytes.len() - 1]) {
                cands.push(format!("{s}_A"));
            }
        }
        for c in &cands {
            if let Some(e) = self.entry(c) {
                return Some(e);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pc_overrides_and_subtitle_takes_resolve() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.gxt") else { return };
        let g = Gxt::parse(&raw).expect("A01 gxt");
        let r = g.get_pc("H_RADR1").expect("H_RADR1");
        assert_eq!(r.duration_ms, 10240);
        assert!(r.text.starts_with("The radar shows you"));
        // PC-only override keys.
        let save = g.get_pc("H_SAVE").expect("H_SAVE -> H_SAVE_PC");
        assert_eq!(save.name, "H_SAVE_PC");
        assert_eq!(save.duration_ms, 1856);
        let move1 = g.get_pc("MOVE1").expect("MOVE1 -> MOVE1_PC");
        assert_eq!(move1.name, "MOVE1_PC");
        assert_eq!(g.get_pc("MTG5").map(|e| e.name.as_str()), Some("MTG5_PC"));
        assert_eq!(g.get_pc("NEX1").map(|e| e.name.as_str()), Some("NEX1_PC"));
        // PC override wins when both keys exist.
        assert_eq!(g.get_pc("H_RUN").map(|e| e.name.as_str()), Some("H_RUN_PC"));
        // Subtitles: alternate take `_A`, and take-letter id `LEO16A` -> `LEO16_A`.
        assert_eq!(g.get_pc("LEO35").map(|e| e.name.as_str()), Some("LEO35_A"));
        assert_eq!(g.get_pc("LEO16A").map(|e| e.name.as_str()), Some("LEO16_A"));
        assert!(g.get_pc("NO_SUCH_TAG").is_none());
    }

    #[test]
    fn console_suffix_key_resolves_to_pc_override() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A14_SugarFactory/A14_SugarFactory.gxt") else { return };
        let g = Gxt::parse(&raw).expect("A14 gxt");
        // The A14 script calls DisplayGameText('ADVTUT_WII'); only the PC
        // table entry ADVTUT_PC exists.
        let e = g.get_pc("ADVTUT_WII").expect("ADVTUT_WII -> ADVTUT_PC");
        assert_eq!(e.name, "ADVTUT_PC");
        assert!(g.get_pc("ADVTUT").is_some());
    }
}
