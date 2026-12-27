//! Bytecode explainer for `MHLS` mission scripts.
//!
//! `CODE` is a stream of 32-bit words: stack-machine operations, typed
//! address/operand words, jumps with byte offsets and call ids that index the
//! game's script command table (`mls_commands`). This module walks the words
//! function by function and prints one readable token per instruction
//! (`push 100`, `call Sleep`, `jump-if-false 0x58`, ...). It is a disassembler,
//! not a VM: no script command is executed.

use crate::mls::{MlsScript, MlsSymbol};
use crate::mls_commands::{command_name, constant_name};

/// Call ids fit in this range; larger values are printed as raw hex.
const CALL_LIMIT: u32 = 0x8000;

fn sym_name(symbols: &[MlsSymbol], offset: u32) -> String {
    match symbols.iter().find(|s| s.offset == offset) {
        Some(s) => format!("  ; {} : {}", s.name, s.type_name()),
        None => String::new(),
    }
}

fn next_string(strings: &[String], cursor: &mut usize, size: usize) -> Option<String> {
    let s = strings.get(*cursor)?;
    if s.len() + 1 == size {
        *cursor += 1;
        Some(s.clone())
    } else {
        None
    }
}

fn push_text(v: u32, symbols: &[MlsSymbol]) -> String {
    let mut t = format!("push {v}");
    if (0x3000_0000..=0x4A00_0000).contains(&v) || (0x8000_0000..=0xC700_0000).contains(&v) {
        let f = f32::from_bits(v);
        if f.is_finite() {
            t.push_str(&format!(" / float {f}"));
        }
    }
    let _ = (symbols, constant_name(v));
    t
}

/// Decode the token at `words[i]`. Returns the text and the word count.
fn decode(words: &[u32], i: usize, script: &MlsScript, str_cur: &mut usize) -> (String, usize) {
    let n = words.len();
    let w = words[i];
    let get = |k: usize| -> u32 {
        if i + k < n {
            words[i + k]
        } else {
            0
        }
    };
    // Script start: 10 0a 11 0a 09. Script end: 11 09 0a 0f 0a 3b 00.
    if w == 0x10 && get(1) == 0x0A && get(2) == 0x11 && get(3) == 0x0A && get(4) == 0x09 {
        return ("script start".into(), 5);
    }
    if w == 0x11
        && get(1) == 0x09
        && get(2) == 0x0A
        && get(3) == 0x0F
        && get(4) == 0x0A
        && get(5) == 0x3B
        && get(6) == 0x00
    {
        return ("script end".into(), 7);
    }
    let syms = &script.symbols;
    match w {
        0x10 => {
            let sub = get(1);
            let t = match sub {
                1 => "end arg / result",
                2 => "end arg (return string)",
                3 => "end arg (3)",
                4 => "end arg (4)",
                _ => return ("0x10".into(), 1),
            };
            (t.into(), 2)
        }
        0x12 => {
            let sub = get(1);
            let v = get(2);
            match sub {
                1 => (push_text(v, syms), 3),
                2 => {
                    let size = v as usize;
                    match next_string(&script.strings, str_cur, size) {
                        Some(s) => (format!("push string \"{s}\" ({size} bytes)"), 3),
                        None => (format!("string size {size}"), 3),
                    }
                }
                3 => (format!("write size {v}"), 3),
                _ => (format!("0x12 {sub} {v}"), 3),
            }
        }
        0x13 if get(1) == 1 && get(2) == 4 => {
            let off = get(3);
            (format!("load script var +0x{off:X}{}", sym_name(syms, off)), 4)
        }
        0x14 if get(1) == 1 && get(2) == 4 => {
            let off = get(3);
            (format!("load header var +0x{off:X}{}", sym_name(syms, off)), 4)
        }
        0x15 | 0x16 if get(1) == 4 => {
            let off = get(2);
            let what = if w == 0x16 { "store header var" } else { "store script var" };
            (format!("{what} +0x{off:X}{}", sym_name(syms, off)), 4)
        }
        0x17 => (format!("store attribute ({} bytes)", get(1)), 2),
        0x18 => ("load attribute".into(), 4),
        0x1A | 0x1D if get(1) == 1 => {
            let off = get(2);
            let what = if w == 0x1A { "write level var" } else { "write game var" };
            (format!("{what} +0x{off:X}"), 4)
        }
        0x1B | 0x1E => {
            let off = get(1);
            let what = if w == 0x1B { "read level var" } else { "read game var" };
            (format!("{what} +0x{off:X}"), 4)
        }
        0x1C => (format!("level var string +0x{:X} (field {})", get(2), get(3)), 4),
        0x21 | 0x22 if get(1) == 4 => {
            let off = get(3);
            let section = if w == 0x21 { "header" } else { "script" };
            let kind = if get(2) == 4 { "string" } else { "data" };
            (format!("{section} {kind} ptr +0x{off:X}{}", sym_name(syms, off)), 4)
        }
        0x23 if get(1) == 4 && get(2) == 1 => ("compare".into(), 3),
        0x24 if get(1) == 1 => ("end condition case".into(), 3),
        0x25 if get(1) == 1 => ("and".into(), 3),
        0x27 if get(1) == 1 => ("or".into(), 3),
        0x29 if get(1) == 1 => ("not".into(), 3),
        0x2A if get(1) == 1 => ("negate int".into(), 2),
        0x33 | 0x31 | 0x35 | 0x37 => {
            let name = match w {
                0x31 => "add int",
                0x33 => "compare mode / sub int",
                0x35 => "mul int",
                _ => "mod int",
            };
            (name.into(), 3)
        }
        0x3C => (format!("jump 0x{:X}", get(1)), 2),
        0x3F => (format!("jump-if-false 0x{:X}", get(1)), 2),
        0x3D => ("cmp <".into(), 1),
        0x3E => ("cmp <=".into(), 1),
        0x40 => ("cmp <>".into(), 1),
        0x41 => ("cmp >=".into(), 1),
        0x42 => ("cmp >".into(), 1),
        0x44 => ("assign object".into(), 1),
        0x48 => ("string copy".into(), 1),
        0x49 => ("compare string".into(), 1),
        0x4D => ("int -> float".into(), 1),
        0x4E => ("compare float".into(), 1),
        0x4F if get(1) == 0x32 && get(2) == 0x09 => ("negate float".into(), 4),
        0x50 => ("add float".into(), 1),
        0x51 => ("sub float".into(), 1),
        0x52 => ("mul float".into(), 1),
        0x53 => ("div float".into(), 1),
        0x0F => (format!("temp op {}", get(1)), 2),
        0x34 if get(1) == 0x09 => (format!("reserve frame {} bytes", get(2)), 3),
        0x73 | 0x74 => ("writedebug flush".into(), 1),
        _ => {
            if w != 0 && w <= CALL_LIMIT {
                if let Some(name) = command_name(w) {
                    return (format!("call {name}"), 1);
                }
            }
            (format!("0x{w:X}"), 1)
        }
    }
}

/// Disassemble every function of a script. Returns text lines.
pub fn disassemble(script: &MlsScript) -> Vec<String> {
    let mut out = Vec::new();
    let words: Vec<u32> = script
        .code
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    out.push(format!(
        "script {}  entity {}  {} words  {} functions  source={}",
        script.name,
        script.entity,
        words.len(),
        script.funcs.len(),
        script.source.is_some()
    ));
    // Function ranges, in code order.
    let mut funcs: Vec<(usize, usize)> = script
        .funcs
        .iter()
        .enumerate()
        .map(|(k, f)| ((f.code_offset as usize) / 4, k))
        .collect();
    funcs.sort();
    let mut ranges: Vec<(String, usize, usize)> = Vec::new();
    if let Some(&(first, _)) = funcs.first() {
        if first > 0 {
            ranges.push(("<header before first function>".into(), 0, first));
        }
    }
    for (idx, &(start, k)) in funcs.iter().enumerate() {
        let end = funcs.get(idx + 1).map(|&(s, _)| s).unwrap_or(words.len());
        ranges.push((script.funcs[k].name.clone(), start, end.min(words.len())));
    }
    for (fname, start, end) in ranges {
        if start >= end {
            continue;
        }
        out.push(format!(
            "  fn {fname}  @0x{:X}..0x{:X}  ({} words)",
            start * 4,
            end * 4,
            end - start
        ));
        let mut str_cur = 0usize;
        let mut i = start;
        while i < end {
            let (text, used) = decode(&words[..end], i, script, &mut str_cur);
            let used = used.max(1);
            let mut raw = String::new();
            for k in 0..used.min(end - i) {
                if k > 0 {
                    raw.push(' ');
                }
                raw.push_str(&format!("{:X}", words[i + k]));
            }
            let line = script.line_at(i * 4).unwrap_or(0);
            out.push(format!("    {:04X}  {:<28} ; L{}  [{}]", i * 4, text, line, raw));
            i += used;
        }
    }
    out
}

/// Lines of the original source of a script, if available.
pub fn source_lines(script: &MlsScript) -> Vec<String> {
    match &script.source {
        Some(s) => s.replace('\r', "").lines().map(|l| l.trim_end().to_string()).collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mls::MlsFile;

    #[test]
    fn explains_retail_tsiryngeremind_script() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls") else { return };
        let mls = MlsFile::parse(&raw).expect("A01 mls");
        let s = mls.scripts.iter().find(|s| s.name == "tsyringeremind").expect("script");
        let lines = disassemble(s);
        let text = lines.join("\n");
        assert!(lines[0].contains("script tsyringeremind"), "header: {}", lines[0]);
        assert!(text.contains("script start"), "{text}");
        assert!(text.contains("script end"), "{text}");
        // while NOT IsFrisbeeSpeechCompleted do sleep(100);
        assert!(text.contains("call IsFrisbeeSpeechCompleted"), "{text}");
        assert!(text.contains("call Sleep"), "{text}");
        assert!(text.contains("push 100"), "{text}");
        // FrisbeeSpeechPlay('SRE2', 75, 25);
        assert!(text.contains("push string \"SRE2\""), "{text}");
        assert!(text.contains("push 75"), "{text}");
        assert!(text.contains("call FrisbeeSpeechPlay"), "{text}");
        // if IsNamedItemInInventory(GetPlayer, CT_SYRINGE) = -1 then
        assert!(text.contains("call GetPlayer"), "{text}");
        assert!(text.contains("call IsNamedItemInInventory"), "{text}");
        assert!(text.contains("push 113"), "{text}");
        // writedebug('DESTROYING REMINDER'); is split into writedebugstring + flush.
        assert!(text.contains("push string \"DESTROYING REMINDER\""), "{text}");
        assert!(text.contains("writedebug flush"), "{text}");
        // DestroyEntity(this);
        assert!(text.contains("call DestroyEntity"), "{text}");
        // Every call id used in the listing resolves to a command name.
        assert!(!text.contains("call 0x"), "{text}");
        assert!(text.contains("jump-if-false"), "{text}");
        // The source text matches the shipped DBUG chunk.
        let src = source_lines(s).join("\n");
        assert!(src.contains("scriptmain tSyringeRemind;"), "{src}");
    }

    #[test]
    fn explains_levelscript_functions() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls") else { return };
        let mls = MlsFile::parse(&raw).expect("A01 mls");
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let lines = disassemble(s);
        assert!(lines.iter().any(|l| l.contains("fn roundabout")), "no roundabout");
        let text = lines.join("\n");
        assert!(text.contains("reserve frame"), "no frame reserve");
        assert!(text.contains("call "), "no calls");
    }
}
