//! PE32 analysis of the original `Manhunt2.exe` (build 0x4992F67C).
//!
//! Provides the sections, import table and a first-pass function inventory
//! (MSVC frame prologues and direct `call` targets inside `.text`) that the
//! recompilation uses to track coverage.

use crate::binio::{cstr, u16le, u32le};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub dll: String,
    pub functions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PeInfo {
    pub machine: u16,
    pub timestamp: u32,
    pub entry_point_rva: u32,
    pub image_base: u32,
    pub is_pe32: bool,
    pub sections: Vec<Section>,
    pub imports: Vec<Import>,
}

#[derive(Debug, Clone)]
pub struct FunctionScan {
    pub text_section: String,
    pub text_size: usize,
    pub prologue_hits: usize,
    pub call_targets: usize,
    pub estimated_functions: usize,
}

fn rva_to_offset_in(sections: &[Section], rva: u32) -> Option<usize> {
    for s in sections {
        let end = s.virtual_address.saturating_add(s.virtual_size.max(s.raw_size));
        if rva >= s.virtual_address && rva < end {
            let delta = rva - s.virtual_address;
            if delta < s.raw_size {
                return Some((s.raw_offset + delta) as usize);
            }
        }
    }
    None
}

impl PeInfo {
    pub fn parse(data: &[u8]) -> Result<PeInfo, String> {
        if data.len() < 0x40 || &data[0..2] != b"MZ" {
            return Err("not an MZ executable".into());
        }
        let pe_off = u32le(data, 0x3C).ok_or("truncated DOS header")? as usize;
        if data.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
            return Err("missing PE signature".into());
        }
        let machine = u16le(data, pe_off + 4).ok_or("truncated COFF header")?;
        let nsec = u16le(data, pe_off + 6).ok_or("truncated COFF header")? as usize;
        let timestamp = u32le(data, pe_off + 8).unwrap_or(0);
        let opt_size = u16le(data, pe_off + 20).ok_or("truncated COFF header")? as usize;
        let opt = pe_off + 24;
        let magic = u16le(data, opt).ok_or("truncated optional header")?;
        let is_pe32 = magic == 0x10B;
        if !is_pe32 && magic != 0x20B {
            return Err(format!("unknown optional header magic 0x{magic:X}"));
        }
        let entry_point_rva = u32le(data, opt + 16).ok_or("truncated optional header")?;
        let (image_base, nrva_off, dirs_off) = if is_pe32 {
            (u32le(data, opt + 28).unwrap_or(0), opt + 92, opt + 96)
        } else {
            (u32le(data, opt + 24).unwrap_or(0), opt + 108, opt + 112)
        };
        let nrva = u32le(data, nrva_off).unwrap_or(0) as usize;

        let sec_table = opt + opt_size;
        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let o = sec_table + i * 40;
            let raw = data.get(o..o + 40).ok_or("truncated section table")?;
            sections.push(Section {
                name: cstr(raw, 0, 8),
                virtual_size: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                virtual_address: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
                raw_size: u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]),
                raw_offset: u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]),
                characteristics: u32::from_le_bytes([raw[36], raw[37], raw[38], raw[39]]),
            });
        }

        let mut imports = Vec::new();
        if nrva > 1 {
            let imp_rva = u32le(data, dirs_off + 8).unwrap_or(0);
            if imp_rva != 0 {
                let mut off = rva_to_offset_in(&sections, imp_rva)
                    .ok_or("import directory RVA is not mapped")?;
                for _ in 0..1024 {
                    let Some(desc) = data.get(off..off + 20) else { break };
                    let ilt = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
                    let name_rva = u32::from_le_bytes([desc[12], desc[13], desc[14], desc[15]]);
                    let iat = u32::from_le_bytes([desc[16], desc[17], desc[18], desc[19]]);
                    if name_rva == 0 {
                        break;
                    }
                    let Some(name_off) = rva_to_offset_in(&sections, name_rva) else {
                        break;
                    };
                    let dll = cstr(data, name_off, 256);
                    let mut functions = Vec::new();
                    let thunk_rva = if ilt != 0 { ilt } else { iat };
                    if let Some(mut toff) = rva_to_offset_in(&sections, thunk_rva) {
                        for _ in 0..4096 {
                            if is_pe32 {
                                let Some(entry) = u32le(data, toff) else { break };
                                if entry == 0 {
                                    break;
                                }
                                if entry & 0x8000_0000 != 0 {
                                    functions.push(format!("#{}", entry & 0xFFFF));
                                } else if let Some(no) = rva_to_offset_in(&sections, entry) {
                                    functions.push(cstr(data, no + 2, 256));
                                }
                                toff += 4;
                            } else {
                                let Some(raw) = data.get(toff..toff + 8) else { break };
                                let mut arr = [0u8; 8];
                                arr.copy_from_slice(raw);
                                let entry = u64::from_le_bytes(arr);
                                if entry == 0 {
                                    break;
                                }
                                if entry & 0x8000_0000_0000_0000 != 0 {
                                    functions.push(format!("#{}", entry & 0xFFFF));
                                } else if let Some(no) =
                                    rva_to_offset_in(&sections, entry as u32)
                                {
                                    functions.push(cstr(data, no + 2, 256));
                                }
                                toff += 8;
                            }
                        }
                    }
                    imports.push(Import { dll, functions });
                    off += 20;
                }
            }
        }

        Ok(PeInfo {
            machine,
            timestamp,
            entry_point_rva,
            image_base,
            is_pe32,
            sections,
            imports,
        })
    }

    pub fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        rva_to_offset_in(&self.sections, rva)
    }

    pub fn import_function_count(&self) -> usize {
        self.imports.iter().map(|i| i.functions.len()).sum()
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name.eq_ignore_ascii_case(name))
    }

    pub fn machine_name(&self) -> &'static str {
        match self.machine {
            0x14C => "x86",
            0x8664 => "x86-64",
            0xAA64 => "arm64",
            _ => "unknown",
        }
    }

    /// PE timestamp as `YYYY-MM-DD HH:MM:SS UTC`.
    pub fn timestamp_string(&self) -> String {
        let secs = self.timestamp as i64;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if month <= 2 { y + 1 } else { y };
        format!("{year:04}-{month:02}-{d:02} {h:02}:{m:02}:{s:02} UTC")
    }

    /// First-pass function inventory from `.text`:
    /// - count `push ebp; mov ebp, esp` prologues;
    /// - collect direct `call rel32` targets that fall inside `.text`;
    /// - report the union as an estimate of function starts.
    pub fn scan_functions(&self, data: &[u8]) -> Option<FunctionScan> {
        let sec = self.section(".text")?;
        let start = sec.raw_offset as usize;
        let end = start.checked_add(sec.raw_size as usize)?;
        let text = data.get(start..end)?;
        let va_start = sec.virtual_address;

        let mut functions: BTreeSet<u32> = BTreeSet::new();
        let mut prologue_hits = 0usize;
        let mut i = 0usize;
        while i + 3 <= text.len() {
            if text[i] == 0x55 && text[i + 1] == 0x8B && text[i + 2] == 0xEC {
                prologue_hits += 1;
                functions.insert(va_start.wrapping_add(i as u32));
            }
            i += 1;
        }

        let mut call_targets = 0usize;
        let mut i = 0usize;
        while i + 5 <= text.len() {
            if text[i] == 0xE8 {
                let rel = i32::from_le_bytes([text[i + 1], text[i + 2], text[i + 3], text[i + 4]]);
                let next = va_start.wrapping_add((i + 5) as u32);
                let target = next.wrapping_add(rel as u32);
                if target >= va_start && target < va_start.wrapping_add(sec.raw_size) {
                    call_targets += 1;
                    functions.insert(target);
                }
            }
            i += 1;
        }

        Some(FunctionScan {
            text_section: sec.name.clone(),
            text_size: text.len(),
            prologue_hits,
            call_targets,
            estimated_functions: functions.len(),
        })
    }
}
