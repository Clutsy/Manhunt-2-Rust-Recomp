//! Scripted voice lookup: the per-level `.tag` files list the voice tags
//! (`LEO10_A`, `DAN6`, ...) with their duration; `Scripted.dir` holds one
//! CRC32 per sample of `Scripted.fsb` (basic-header bank with numbered
//! samples). The CRC of a tag is `crc32("scripted\\<level>\\<name>\\pc_stream.wav")`,
//! lower-case, where `<name>` is the tag name without the `_A` take suffix.
//! This maps a script speech id (`LEO10`) to the real `Scripted.fsb` sample.

use crate::zlib::crc32;
use std::collections::HashMap;
use std::path::Path;

/// One named tag record of a `.tag` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEntry {
    pub name: String,
    /// First extra field of the record (0, 5, 0x10, 0x15, ... in A01).
    pub flags: u32,
    /// Voice length in milliseconds.
    pub duration_ms: u32,
}

/// Parsed `.tag` file: `u32 count`, then `count` records
/// `[u32 hash, u32 size, payload]`. Named records have `size = 24` and payload
/// `[u32 type = 1, u32 name_len, name padded to 8 bytes, u32 flags, u32 ms]`.
#[derive(Debug, Clone, Default)]
pub struct TagTable {
    pub entries: Vec<TagEntry>,
}

impl TagTable {
    pub fn parse(raw: &[u8]) -> TagTable {
        let mut entries = Vec::new();
        if raw.len() < 4 {
            return TagTable { entries };
        }
        let mut o = 4usize;
        while o + 8 <= raw.len() {
            let sz = u32::from_le_bytes([raw[o + 4], raw[o + 5], raw[o + 6], raw[o + 7]]) as usize;
            if o + 8 + sz > raw.len() {
                break;
            }
            let pl = &raw[o + 8..o + 8 + sz];
            if sz == 24 {
                let ty = u32::from_le_bytes([pl[0], pl[1], pl[2], pl[3]]);
                let ln = u32::from_le_bytes([pl[4], pl[5], pl[6], pl[7]]) as usize;
                if ty == 1 && ln > 0 && ln <= 24 && 8 + ln <= pl.len() {
                    let name_bytes = &pl[8..8 + ln];
                    if name_bytes.iter().all(|b| b.is_ascii_graphic() || *b == b'_') {
                        let name = String::from_utf8_lossy(name_bytes).to_string();
                        let pad = (ln + 7) / 8 * 8;
                        let rest = 8 + pad;
                        if rest + 8 <= pl.len() {
                            let flags = u32::from_le_bytes([pl[rest], pl[rest + 1], pl[rest + 2], pl[rest + 3]]);
                            let duration_ms = u32::from_le_bytes([pl[rest + 4], pl[rest + 5], pl[rest + 6], pl[rest + 7]]);
                            entries.push(TagEntry { name, flags, duration_ms });
                        }
                    }
                }
            }
            o += 8 + sz;
        }
        TagTable { entries }
    }

    pub fn find(&self, name: &str) -> Option<&TagEntry> {
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }
}

/// Result of a tag lookup: sample index in `Scripted.fsb`, tag name, length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceHit {
    pub sample: usize,
    pub tag: String,
    pub duration_ms: u32,
}

/// Per-level voice map built from `Scripted/<level>.tag` and `Scripted.dir`.
#[derive(Debug, Clone, Default)]
pub struct VoiceMap {
    level: String,
    tags: TagTable,
    dir: HashMap<u32, usize>,
}

impl VoiceMap {
    /// Load `<root>/audio/PC/Scripted/<level_folder>.tag` and `Scripted.dir`.
    pub fn load(root: &Path, level_folder: &str) -> Option<VoiceMap> {
        let tag_raw = std::fs::read(root.join("audio/PC/Scripted").join(format!("{level_folder}.tag"))).ok()?;
        let dir_raw = std::fs::read(root.join("audio/PC/Scripted.dir")).ok()?;
        Some(VoiceMap::from_bytes(level_folder, &tag_raw, &dir_raw))
    }

    pub fn from_bytes(level_folder: &str, tag_raw: &[u8], dir_raw: &[u8]) -> VoiceMap {
        let mut dir = HashMap::new();
        for (i, c) in dir_raw.chunks_exact(4).enumerate() {
            let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            dir.entry(v).or_insert(i);
        }
        VoiceMap { level: level_folder.to_ascii_lowercase(), tags: TagTable::parse(tag_raw), dir }
    }

    /// Number of named tag records in the level `.tag` table.
    pub fn tag_count(&self) -> usize {
        self.tags.entries.len()
    }

    /// Number of distinct sample CRCs in `Scripted.dir`.
    pub fn dir_len(&self) -> usize {
        self.dir.len()
    }

    /// CRC32 of the canonical scripted sample path for a lower-case tag base.
    pub fn path_crc(&self, base: &str) -> u32 {
        crc32(format!("scripted\\{}\\{}\\pc_stream.wav", self.level, base).as_bytes())
    }

    /// Resolve a script speech id (`LEO10`) or tag (`LEO10_A`) through a named
    /// record of the level `.tag` table and its CRC in `Scripted.dir`.
    pub fn resolve_tag(&self, id: &str) -> Option<VoiceHit> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        let mut names: Vec<String> = vec![id.to_string()];
        if id.len() > 2 && id[id.len() - 2..].eq_ignore_ascii_case("_A") {
            names.push(id[..id.len() - 2].to_string());
        } else {
            names.push(format!("{id}_A"));
        }
        for n in &names {
            let Some(entry) = self.tags.find(n) else { continue };
            let lower = entry.name.to_ascii_lowercase();
            let mut variants: Vec<String> = vec![lower.clone()];
            if let Some(stripped) = lower.strip_suffix("_a") {
                variants.push(stripped.to_string());
            } else {
                variants.push(format!("{lower}_a"));
            }
            for v in variants {
                if let Some(&sample) = self.dir.get(&self.path_crc(&v)) {
                    return Some(VoiceHit { sample, tag: entry.name.clone(), duration_ms: entry.duration_ms });
                }
            }
        }
        None
    }

    /// Resolve a script speech id to its `Scripted.fsb` sample: named tag
    /// first, then the path named after the id itself.
    pub fn resolve(&self, id: &str) -> Option<VoiceHit> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        if let Some(hit) = self.resolve_tag(id) {
            return Some(hit);
        }
        // No tag record matched: the sample path is still named after the
        // speech id itself (`LEO16A` -> `scripted\<level>\leo16a\pc_stream.wav`,
        // sample 93 in A01, 1789 ms). The alternate tag `LE16A_A` has no CRC
        // of its own; the script id is the path base.
        let lower = id.to_ascii_lowercase();
        let mut direct: Vec<String> = vec![lower.clone()];
        if let Some(stripped) = lower.strip_suffix("_a") {
            direct.push(stripped.to_string());
        } else {
            direct.push(format!("{lower}_a"));
        }
        for v in direct {
            if let Some(&sample) = self.dir.get(&self.path_crc(&v)) {
                let entry = self.tags.find(id).or_else(|| self.tags.find(&format!("{id}_A")));
                return Some(VoiceHit {
                    sample,
                    tag: entry.map(|e| e.name.clone()).unwrap_or_else(|| id.to_string()),
                    duration_ms: entry.map(|e| e.duration_ms).unwrap_or(0),
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    #[test]
    fn parses_a01_voice_tags() {
        let Ok(raw) = std::fs::read("Manhunt2/audio/PC/Scripted/A01_Escape_Asylum.tag") else { return };
        let tags = TagTable::parse(&raw);
        assert_eq!(tags.entries.len(), 44);
        let leo10 = tags.find("LEO10_A").expect("LEO10_A tag");
        assert_eq!(leo10.duration_ms, 3712);
        let dan6 = tags.find("DAN6").expect("DAN6 tag");
        assert_eq!(dan6.duration_ms, 2098);
        let leo31 = tags.find("LEO31_a").expect("LEO31_A tag");
        assert_eq!(leo31.duration_ms, 1733);
        assert_eq!(leo31.flags, 0);
    }

    #[test]
    fn maps_script_voices_to_scripted_fsb_samples() {
        let root = Path::new("Manhunt2");
        let Some(map) = VoiceMap::load(root, "A01_Escape_Asylum") else { return };
        // (speech id, expected Scripted.fsb sample, tag, tag duration in ms)
        let cases = [
            ("LEO10", 87usize, "LEO10_A", 3712u32),
            ("DAN6", 34, "DAN6", 2098),
            ("LEO31", 104, "LEO31_A", 1733),
            ("LEO40", 113, "LEO40_A", 3813),
            ("LEO45", 115, "LEO45", 2555),
            ("BLOCK", 9, "BLOCK_A", 2944),
        ];
        for (id, sample, tag, ms) in cases {
            let hit = map.resolve(id).unwrap_or_else(|| panic!("{id} should resolve"));
            assert_eq!(hit.sample, sample, "{id} sample");
            assert_eq!(hit.tag, tag, "{id} tag");
            assert_eq!(hit.duration_ms, ms, "{id} duration");
        }
        // Explicit tag names resolve the same way as the bare speech ids.
        assert_eq!(map.resolve("LEO10_A").map(|h| h.sample), Some(87));
        assert_eq!(map.resolve("DAN6_A").map(|h| h.sample), Some(34));
        // Script id without a matching tag record: the path is the id itself.
        let alt = map.resolve("LEO16A").expect("LEO16A -> leo16a");
        assert_eq!(alt.sample, 93);
        assert_eq!(alt.tag, "LEO16A");
        // Tags present in the .tag but with no CRC in Scripted.dir and no
        // script request stay unresolved (no sample in any bank).
        for orphan in ["HTB1_A", "REZNIK1", "REZNIK2", "LE16A_A"] {
            assert!(map.resolve(orphan).is_none(), "{orphan} has no sample");
        }
        assert!(map.resolve("NO_SUCH_VOICE").is_none());
    }
}
