//! Compiled mission scripts (`.mls`): `Z2HM` wrapper around an `MHLS` file.
//!
//! The file holds a sequence of `MHSC` script chunks (u32 size each). Inside
//! every chunk: `SCPT` function table (u32 size, 72-byte entries: name[64],
//! u32 parameter size in bytes, u32 byte offset into `CODE`), `NAME` script
//! name, `ENTT` entity table, `CODE` 32-bit VM instruction stream, `DATA`
//! string pool, `SMEM`/`DMEM` memory sizes, `STAB` symbol table (locals with
//! name, offset, size, type) and `DBUG` (original script source under `SRCE`,
//! per-word source line map under `LINE`). The bytecode VM is not executed
//! here: this module decodes the container, the script/function names with
//! their code offsets, the code bytes, the source text, the string pool, the
//! symbols and the mission strings (goals, triggers, hunters, level states).

use crate::container::unwrap_z2hm;

#[derive(Debug, Clone)]
pub struct MlsFunction {
    pub name: String,
    /// Size in bytes of the function's parameter block (SCPT entry +64).
    pub params_size: u32,
    /// Byte offset of the function's code inside the script `CODE` chunk.
    pub code_offset: u32,
}

/// One `STAB` entry: a script/header variable or parameter.
#[derive(Debug, Clone)]
pub struct MlsSymbol {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    /// 0 integer, 1 level_var boolean, 2 real, 3 boolean, 4 level_var integer,
    /// 5 string, 6 vec3d, 7 game_var integer, 8 state (other values unknown).
    pub vtype: u32,
    /// Byte offsets in `CODE` where the symbol is used.
    pub occurrences: Vec<u32>,
}

impl MlsSymbol {
    pub fn type_name(&self) -> &'static str {
        match self.vtype {
            0 => "integer",
            1 => "level_var boolean",
            2 => "real",
            3 => "boolean",
            4 => "level_var integer",
            5 => "string",
            6 => "vec3d",
            7 => "game_var integer",
            8 => "state",
            _ => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MlsScript {
    pub name: String,
    pub functions: Vec<String>,
    pub funcs: Vec<MlsFunction>,
    pub code_size: usize,
    pub data_size: usize,
    /// Raw `CODE` chunk (32-bit little-endian VM instruction stream).
    pub code: Vec<u8>,
    /// Raw `DATA` chunk (string pool bytes addressed by header data pointers).
    pub data: Vec<u8>,
    /// Raw `SMEM` chunk (script local memory sizes).
    pub smem: Vec<u8>,
    /// Raw `DMEM` chunk (header memory initial bytes).
    pub dmem: Vec<u8>,
    /// Original script source text from the `DBUG`/`SRCE` chunk, when present.
    pub source: Option<String>,
    /// Source line (0-based) for each 32-bit code word (`DBUG`/`LINE`).
    pub line_map: Vec<u32>,
    /// Strings of the `DATA` pool in file order (NUL terminated, `0xDA` padded).
    pub strings: Vec<String>,
    /// `STAB` symbols (locals, parameters).
    pub symbols: Vec<MlsSymbol>,
    /// Entity name from `ENTT`.
    pub entity: String,
}

#[derive(Debug, Clone, Default)]
pub struct MlsFile {
    pub version: u16,
    pub scripts: Vec<MlsScript>,
    pub goals: Vec<String>,
    pub triggers: Vec<String>,
    pub hunters: Vec<String>,
    pub states: Vec<String>,
    pub strings: usize,
}

fn u16le(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32le(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn cstr_at(d: &[u8], o: usize, max: usize) -> String {
    let end = (o + max).min(d.len());
    let slice = &d[o.min(d.len())..end];
    let len = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    crate::binio::decode_cp1252(&slice[..len])
}

fn is_ascii_printable(b: u8) -> bool {
    (0x20..0x7f).contains(&b)
}

/// Strings of a Manhunt 2 `DATA` chunk: printable run, NUL terminator, then at
/// least one `0xDA` filler byte (constant bytes at the start of the chunk are
/// followed by zeros and are skipped).
fn data_strings(body: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        if !is_ascii_printable(body[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < body.len() && is_ascii_printable(body[i]) {
            i += 1;
        }
        let ok = i < body.len()
            && body[i] == 0
            && (i + 1 == body.len() || body[i + 1] == 0xDA);
        if ok {
            out.push(crate::binio::decode_cp1252(&body[start..i]));
        }
    }
    out
}

fn parse_dbug(body: &[u8], script: &mut MlsScript) {
    let mut q = 0usize;
    while q + 8 <= body.len() {
        let tag = &body[q..q + 4];
        let sz = u32le(body, q + 4).unwrap_or(0) as usize;
        let s = q + 8;
        let e = s.saturating_add(sz).min(body.len());
        match tag {
            b"SRCE" => {
                let text = crate::binio::decode_cp1252(&body[s..e]);
                let t = text.trim_end_matches('\0').to_string();
                if !t.is_empty() {
                    script.source = Some(t);
                }
            }
            b"LINE" => {
                let mut m = Vec::with_capacity(sz / 4);
                let mut k = s;
                while k + 4 <= e {
                    m.push(u32le(body, k).unwrap_or(0));
                    k += 4;
                }
                script.line_map = m;
            }
            _ => {}
        }
        if s + sz > body.len() {
            break;
        }
        q = s + sz;
    }
}

fn parse_stab(body: &[u8], script: &mut MlsScript) {
    let mut q = 0usize;
    while q + 52 <= body.len() {
        let name = cstr_at(body, q, 32);
        let p = q + 32;
        let offset = u32le(body, p).unwrap_or(0);
        let size = u32le(body, p + 4).unwrap_or(0);
        let vtype = u32le(body, p + 12).unwrap_or(0);
        let count = u32le(body, p + 16).unwrap_or(0) as usize;
        q = p + 20;
        if count > 4096 || q + count * 4 > body.len() {
            break;
        }
        let mut occurrences = Vec::with_capacity(count);
        for _ in 0..count {
            occurrences.push(u32le(body, q).unwrap_or(0));
            q += 4;
        }
        if !name.is_empty() {
            script.symbols.push(MlsSymbol { name, offset, size, vtype, occurrences });
        }
    }
}

/// Extract printable strings (3..=64 chars) from a byte region.
fn extract_strings(data: &[u8], out: &mut Vec<String>) {
    let mut start = None;
    for i in 0..=data.len() {
        let ok = i < data.len() && is_ascii_printable(data[i]);
        match (ok, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let len = i - s;
                if len >= 3 && len <= 64 {
                    out.push(crate::binio::decode_cp1252(&data[s..i]));
                }
                start = None;
            }
            _ => {}
        }
    }
}

impl MlsFile {
    pub fn parse(raw: &[u8]) -> Result<MlsFile, String> {
        let unwrapped = unwrap_z2hm(raw)?;
        let d = unwrapped.data;
        if d.len() < 12 || &d[0..4] != b"MHLS" {
            return Err("missing MHLS header".into());
        }
        let version = u16le(&d, 4).unwrap_or(0);
        let mut file = MlsFile { version, ..Default::default() };
        let mut pos = 8usize;
        while pos + 8 <= d.len() {
            if &d[pos..pos + 4] != b"MHSC" {
                return Err(format!("expected MHSC at 0x{pos:X}"));
            }
            let size = u32le(&d, pos + 4).unwrap_or(0) as usize;
            let end = pos.checked_add(8).and_then(|p| p.checked_add(size)).ok_or("MHSC size overflow")?;
            if end > d.len() {
                return Err(format!("MHSC chunk at 0x{pos:X} outside file"));
            }
            let chunk = &d[pos + 8..end];
            let mut script = MlsScript {
                name: String::new(),
                functions: Vec::new(),
                funcs: Vec::new(),
                code_size: 0,
                data_size: 0,
                code: Vec::new(),
                data: Vec::new(),
                smem: Vec::new(),
                dmem: Vec::new(),
                source: None,
                line_map: Vec::new(),
                strings: Vec::new(),
                symbols: Vec::new(),
                entity: String::new(),
            };
            let mut p = 0usize;
            let mut all_strings: Vec<String> = Vec::new();
            while p + 8 <= chunk.len() {
                let tag = &chunk[p..p + 4];
                let csize = u32le(chunk, p + 4).unwrap_or(0) as usize;
                let body_start = p + 8;
                let body_end = body_start.saturating_add(csize).min(chunk.len());
                let body = &chunk[body_start..body_end];
                match tag {
                    b"SCPT" => {
                        let mut q = 0usize;
                        while q + 72 <= body.len() {
                            let name = cstr_at(body, q, 64);
                            if !name.is_empty() {
                                script.functions.push(name.clone());
                                script.funcs.push(MlsFunction {
                                    name,
                                    params_size: u32le(body, q + 64).unwrap_or(0),
                                    code_offset: u32le(body, q + 68).unwrap_or(0),
                                });
                            }
                            q += 72;
                        }
                    }
                    b"NAME" => {
                        script.name = cstr_at(body, 0, body.len());
                    }
                    b"CODE" => {
                        script.code_size = csize;
                        script.code = body.to_vec();
                    }
                    b"DATA" => {
                        script.data_size = csize;
                        script.data = body.to_vec();
                        extract_strings(body, &mut all_strings);
                        script.strings = data_strings(body);
                    }
                    b"SMEM" => {
                        script.smem = body.to_vec();
                    }
                    b"DMEM" => {
                        script.dmem = body.to_vec();
                    }
                    b"ENTT" => {
                        if body.len() > 4 {
                            script.entity = cstr_at(body, 4, body.len() - 4);
                        }
                    }
                    b"STAB" => parse_stab(body, &mut script),
                    b"DBUG" => parse_dbug(body, &mut script),
                    _ => {}
                }
                if body_start + csize > chunk.len() {
                    break;
                }
                p = body_start + csize;
            }
            for s in &all_strings {
                file.strings += 1;
                let t = s.trim();
                if t.starts_with("GOAL") && t.len() <= 12 && t[4..].chars().all(|c| c.is_ascii_alphanumeric()) {
                    if !file.goals.iter().any(|g| g == t) {
                        file.goals.push(t.to_string());
                    }
                } else if t.to_ascii_lowercase().starts_with("trigger") && t.len() <= 48 {
                    if !file.triggers.iter().any(|g| g == t) {
                        file.triggers.push(t.to_string());
                    }
                } else if t.ends_with("(hunter)") || t.ends_with("(leader)") {
                    if !file.hunters.iter().any(|g| g == t) {
                        file.hunters.push(t.to_string());
                    }
                } else if let Some(st) = t.strip_prefix("Switching to state:") {
                    let st = st.trim().to_string();
                    if !st.is_empty() && !file.states.iter().any(|g| *g == st) {
                        file.states.push(st);
                    }
                }
            }
            file.scripts.push(script);
            pos = end;
        }
        if file.scripts.is_empty() {
            return Err("MHLS has no MHSC script chunks".into());
        }
        Ok(file)
    }

    pub fn function_count(&self) -> usize {
        self.scripts.iter().map(|s| s.functions.len()).sum()
    }
}

impl MlsScript {
    /// Function entry by name (e.g. `oncreate` inside `levelscript`).
    pub fn function(&self, name: &str) -> Option<&MlsFunction> {
        self.funcs.iter().find(|f| f.name == name)
    }

    /// True when the decoded code bytes cover every function's start offset.
    pub fn code_offsets_in_range(&self) -> bool {
        self.funcs.iter().all(|f| f.code_offset as usize <= self.code.len())
    }

    /// Number of 32-bit words in the `CODE` chunk.
    pub fn word_count(&self) -> usize {
        self.code.len() / 4
    }

    /// Source line (0-based) of a code byte offset, when the line map exists.
    pub fn line_at(&self, byte_offset: usize) -> Option<u32> {
        self.line_map.get(byte_offset / 4).copied()
    }

    /// Symbol whose offset matches (locals/parameters declared in `STAB`).
    pub fn symbol_at(&self, offset: u32) -> Option<&MlsSymbol> {
        self.symbols.iter().find(|s| s.offset == offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_retail_a01_mission_scripts() {
        let path = Path::new("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls");
        let Ok(raw) = std::fs::read(path) else { return };
        let mls = MlsFile::parse(&raw).expect("A01 mls");
        assert_eq!(mls.version, 3);
        assert!(mls.scripts.len() >= 40, "scripts {}", mls.scripts.len());
        let level = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        assert!(level.functions.contains(&"oncreate".to_string()));
        assert!(level.functions.contains(&"onlevelstateswitch".to_string()));
        assert!(mls.scripts.iter().any(|s| s.functions.contains(&"onentertrigger".to_string())));
        assert!(mls.scripts.iter().any(|s| s.name == "pickmanscript"));
        assert!(!mls.goals.is_empty() && mls.goals.iter().any(|g| g == "GOAL1"));
        assert!(!mls.triggers.is_empty());
        assert!(!mls.hunters.is_empty());
        assert!(mls.states.iter().any(|s| s == "StartOfLevel"), "states {:?}", mls.states);
        // SCPT entries: name[64], u32 parameter block size, u32 code offset.
        let oncreate = level.function("oncreate").expect("oncreate entry");
        assert_eq!(oncreate.params_size, 0);
        assert_eq!(oncreate.code_offset, 5108);
        let roundabout = level.function("roundabout").expect("roundabout entry");
        assert_eq!((roundabout.params_size, roundabout.code_offset), (104, 9960));
        assert_eq!(level.code.len(), level.code_size);
        assert!(level.code.len() > 50_000);
        assert!(level.code_offsets_in_range(), "function offset outside CODE");
        assert!(mls.scripts.iter().all(|s| s.code.len() == s.code_size && s.code_offsets_in_range()));
    }

    #[test]
    fn decodes_debug_source_lines_strings_and_symbols() {
        let path = Path::new("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls");
        let Ok(raw) = std::fs::read(path) else { return };
        let mls = MlsFile::parse(&raw).expect("A01 mls");
        let with_source = mls.scripts.iter().filter(|s| s.source.is_some()).count();
        assert!(with_source >= 40, "scripts with source {with_source}/{} ", mls.scripts.len());
        let loon = mls.scripts.iter().find(|s| s.name == "loonstart3").expect("loonstart3 script");
        let src = loon.source.as_deref().expect("loonstart3 source");
        assert!(src.contains("scriptmain LoonStart3"), "source head: {:?}", &src[..src.len().min(60)]);
        assert!(src.contains("GetEntityName(this)"));
        // One line-map entry per 32-bit code word.
        assert_eq!(loon.line_map.len(), loon.word_count(), "line map words");
        // me : string[30] lives at offset 0x50.
        let me = loon.symbols.iter().find(|s| s.name == "me").expect("symbol me");
        assert_eq!((me.offset, me.size, me.type_name()), (0x50, 30, "string"));
        assert!(loon.symbols.iter().all(|s| s.name != "me" || s.offset == 0x50));
        // DATA strings in file order include the literals used by the script.
        assert!(loon.strings.iter().any(|s| s == " : Init"), "strings {:?}", loon.strings);
        assert!(loon.strings.iter().any(|s| s == "leader(leader)"), "strings {:?}", loon.strings);
        assert!(loon.strings.iter().any(|s| s == "subMeleeTut"), "strings {:?}", loon.strings);
        assert_eq!(loon.entity.to_ascii_lowercase(), "startloon03(hunter)");
        // Line of the `me := GetEntityName(this);` statement (0-based line 10).
        assert_eq!(loon.line_at(0), Some(0));
        assert!(loon.line_map.contains(&10));
    }
}
