//! FMOD sound banks (`FSB3` and `FSB4`): header fields and a sample-name scan.
//!
//! The sound payload is compressed with FMOD codecs and is not decoded yet.
//! This module identifies the bank and lists the readable sample names in the
//! header area (for example `pc_jump.wav`, `pc_stream.wav`); the audio
//! reimplementation is a dedicated roadmap phase.

use crate::binio::decode_cp1252;

#[derive(Debug, Clone)]
pub struct FsbInfo {
    /// `FSB3` or `FSB4`.
    pub magic: String,
    /// First six u32 words after the tag.
    pub header_words: [u32; 6],
    pub sample_names: Vec<String>,
}

pub fn scan(data: &[u8]) -> Result<FsbInfo, String> {
    if data.len() < 28 {
        return Err("FSB header truncated".into());
    }
    let magic = match &data[0..4] {
        b"FSB3" => "FSB3",
        b"FSB4" => "FSB4",
        _ => return Err("not an FSB3/FSB4 bank".into()),
    };
    let mut header_words = [0u32; 6];
    for (i, word) in header_words.iter_mut().enumerate() {
        let o = 4 + i * 4;
        *word = u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    }
    let scan_len = data.len().min(4 * 1024 * 1024);
    let mut names = Vec::new();
    let mut i = 0usize;
    while i + 4 <= scan_len {
        if data[i].is_ascii_graphic() {
            let start = i;
            let mut j = i;
            while j < scan_len && (data[j].is_ascii_graphic() || data[j] == b' ') {
                j += 1;
            }
            if j > start && j - start <= 120 && j < scan_len && data[j] == 0 {
                let text = &data[start..j];
                let lower: Vec<u8> = text.iter().map(|b| b.to_ascii_lowercase()).collect();
                if lower.ends_with(b".wav") || lower.ends_with(b".ogg") || lower.ends_with(b".mp3") {
                    names.push(decode_cp1252(text));
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    names.sort();
    names.dedup();
    Ok(FsbInfo { magic: magic.to_string(), header_words, sample_names: names })
}
