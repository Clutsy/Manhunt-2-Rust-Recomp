//! `.glg` packed text scripts: `Z2HM` wrapper plus text decoding.
//!
//! `File_Open` (0x0053BD00) accepts plain text where a `.glg` is expected, so
//! callers always go through `unwrap_z2hm` first. Unpacked text is either
//! Windows-1252/ASCII or UTF-16LE with a BOM (for example the virtual keyboard
//! layout script).

use crate::binio::decode_cp1252;
use crate::container::unwrap_z2hm;
use std::path::Path;

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Decode script text: UTF-16LE (BOM or zero-heavy heuristic) or Windows-1252.
pub fn decode_text(data: &[u8]) -> String {
    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xFE {
        return decode_utf16le(&data[2..]);
    }
    if data.len() >= 2 && data[0] == 0xFE && data[1] == 0xFF {
        let units: Vec<u16> = data[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if data.len() >= 8 {
        let pairs = data.len() / 2;
        let zero_high = data[1..pairs * 2].iter().step_by(2).filter(|&&b| b == 0).count();
        if zero_high * 3 >= pairs {
            return decode_utf16le(data);
        }
    }
    decode_cp1252(data)
}

/// Read a `.glg` (packed or plain) and return its text and whether it was packed.
pub fn load_text(path: &Path) -> Result<(String, bool), String> {
    let raw = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let unwrapped = unwrap_z2hm(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((decode_text(&unwrapped.data), unwrapped.packed))
}

/// Decode raw bytes of a `.glg` (packed or plain) to text.
pub fn text_from_raw(raw: &[u8]) -> Result<(String, bool), String> {
    let unwrapped = unwrap_z2hm(raw)?;
    Ok((decode_text(&unwrapped.data), unwrapped.packed))
}
