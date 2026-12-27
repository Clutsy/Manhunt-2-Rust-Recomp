//! Level sound-effect map: `audio/PC/SFX/<short>.ini` (event names),
//! `<short>.fev` (FEV1 project: event -> sound definition -> wave files) and
//! `<short>.fsb` (sample headers with wave basenames).
//!
//! `PlayAudioOneShotFromEntity(entity, 'LEVEL', 'HANG', ...)` and
//! `PlayAudioLoopedFromEntity(... 'LEVEL', 'WATERDRIP' ...)` name events from
//! the level `.ini`; they are not speech voices in `Scripted.fsb`.
//!
//! FEV1 layout used here (verified on retail A01/A02 banks):
//! - every string is `u32 len` (including the NUL), bytes, NUL.
//! - the project lists events (name tokens before the first `.wav` path); the
//!   event data starts right after its name and holds `sound_def_index << 16`
//!   (plus flag bit 0) at a fixed offset of 136 bytes.
//! - the sound definitions follow (after the `sfx` group token): a name, then
//!   its wave paths `levels/<level>/<file>.wav`; wave basenames match the FSB
//!   sample header names (case-insensitive).

use std::collections::HashMap;
use std::path::Path;

use crate::audio::SoundBank;
use crate::binio::decode_cp1252;
use crate::fsb::FsbBank;

/// Offset of the sound-definition reference inside an FEV1 event record.
const EVENT_DEF_OFFSET: usize = 136;

#[derive(Debug, Clone)]
pub struct SfxMap {
    pub label: String,
    /// Upper-case event name -> FSB sample indices of its sound definition.
    events: HashMap<String, Vec<usize>>,
    bank: SoundBank,
    counter: u32,
}

struct Token {
    offset: usize,
    len: usize,
    text: String,
}

fn tokens(data: &[u8]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 5 <= data.len() {
        let len = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        if (1..=120).contains(&len) && i + 4 + len <= data.len() {
            let raw = &data[i + 4..i + 4 + len - 1];
            if data[i + 4 + len - 1] == 0 && raw.iter().all(|&c| (32..127).contains(&c)) {
                out.push(Token { offset: i, len, text: decode_cp1252(raw) });
                i += 4 + len;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Event names from the `.ini` (`RECORD <name>` body: `EVENT  index, flag`).
fn ini_events(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("RECORD") || line == "END" || line.starts_with("NUM_SOUNDS") {
            continue;
        }
        let mut it = line.split_whitespace();
        let Some(name) = it.next() else { continue };
        let Some(rest) = it.next() else { continue };
        if rest.ends_with(',') && rest[..rest.len() - 1].chars().all(|c| c.is_ascii_digit()) {
            out.push(name.to_string());
        }
    }
    out
}

impl SfxMap {
    /// Load `<root>/audio/PC/SFX/<first 8 chars of level_folder>.{ini,fev,fsb}`.
    pub fn load(root: &Path, level_folder: &str) -> Option<SfxMap> {
        let short: String = level_folder.chars().take(8).collect();
        let dir = root.join("audio/PC/SFX");
        let ini_raw = std::fs::read(dir.join(format!("{short}.ini"))).ok()?;
        let fev = std::fs::read(dir.join(format!("{short}.fev"))).ok()?;
        let fsb_raw = std::fs::read(dir.join(format!("{short}.fsb"))).ok()?;
        let fsb = FsbBank::parse(&fsb_raw).ok()?;
        let bank = SoundBank::load(&dir.join(format!("{short}.fsb"))).ok()?;
        let map = SfxMap::from_bytes(&short, &decode_cp1252(&ini_raw), &fev, &fsb, bank);
        if map.events.is_empty() { None } else { Some(map) }
    }

    fn from_bytes(label: &str, ini: &str, fev: &[u8], fsb: &FsbBank, bank: SoundBank) -> SfxMap {
        let toks = tokens(fev);
        let mut events = HashMap::new();
        let Some(first_wave) = toks.iter().position(|t| t.text.to_ascii_lowercase().ends_with(".wav")) else {
            return SfxMap { label: label.to_string(), events, bank, counter: 0 };
        };
        // Sound definitions: walk tokens after the `sfx` group token that
        // precedes the first wave path. A new definition starts right after
        // the group token or after a wave's bank path (`sfx/<bank>`).
        let mut def_start = first_wave;
        while def_start > 0 && toks[def_start - 1].text != "sfx" {
            def_start -= 1;
        }
        let mut defs: Vec<Vec<String>> = Vec::new();
        let mut after_bank = false;
        for t in &toks[def_start..] {
            let low = t.text.to_ascii_lowercase();
            if low.ends_with(".wav") {
                if let Some(cur) = defs.last_mut() {
                    if let Some(base) = t.text.rsplit('/').next() {
                        cur.push(base.to_string());
                    }
                }
                after_bank = false;
            } else if low.starts_with("sfx/") {
                after_bank = true;
            } else if t.text.is_empty() || low.starts_with("param") {
                continue;
            } else if defs.is_empty() || after_bank {
                defs.push(Vec::new());
                after_bank = false;
            }
        }
        let name_to_sample: HashMap<String, usize> = fsb
            .samples
            .iter()
            .map(|s| (s.name.trim().to_ascii_lowercase(), s.index))
            .collect();
        for ev in ini_events(ini) {
            let Some(tok) = toks[..first_wave].iter().find(|t| t.text == ev) else { continue };
            let off = tok.offset + 4 + tok.len + EVENT_DEF_OFFSET;
            let Some(bytes) = fev.get(off..off + 4) else { continue };
            let v = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let def = (v >> 16) as usize;
            let Some(waves) = defs.get(def) else { continue };
            let mut samples = Vec::new();
            for w in waves {
                if let Some(&idx) = name_to_sample.get(&w.to_ascii_lowercase()) {
                    if !samples.contains(&idx) {
                        samples.push(idx);
                    }
                }
            }
            if !samples.is_empty() {
                events.insert(ev.to_ascii_uppercase(), samples);
            }
        }
        SfxMap { label: label.to_string(), events, bank, counter: 0 }
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn has_event(&self, name: &str) -> bool {
        self.events.contains_key(&name.to_ascii_uppercase())
    }

    /// Sample indices of an event's sound definition (random variants).
    pub fn samples_for(&self, name: &str) -> Option<&[usize]> {
        self.events.get(&name.to_ascii_uppercase()).map(|v| v.as_slice())
    }

    /// Play an event; random definitions rotate through their variants.
    pub fn play(&mut self, name: &str, volume: f32, pan: f32) -> Option<(usize, bool)> {
        let list = self.events.get(&name.to_ascii_uppercase())?.clone();
        self.counter = self.counter.wrapping_add(1);
        let idx = list[(self.counter as usize) % list.len()];
        let played = self.bank.play_vol(idx, volume, pan);
        Some((idx, played))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a01_events_resolve_to_level_sfx_samples() {
        let root = Path::new("Manhunt2");
        let Some(map) = SfxMap::load(root, "A01_Escape_Asylum") else { return };
        assert_eq!(map.event_count(), 16);
        assert_eq!(map.samples_for("WATERDRIP"), Some(&[2usize, 3, 4, 5, 6, 7, 8][..]));
        assert_eq!(map.samples_for("HANG"), Some(&[16usize, 17, 18, 19][..]));
        assert_eq!(map.samples_for("INMATE1"), Some(&[12usize][..]));
        assert_eq!(map.samples_for("ELEVATORSTOP"), Some(&[9usize][..]));
        assert_eq!(map.samples_for("SPARKS"), Some(&[23usize][..]));
        assert!(map.samples_for("LEO35").is_none());
    }

    #[test]
    fn a02_events_resolve_to_level_sfx_samples() {
        let root = Path::new("Manhunt2");
        let Some(map) = SfxMap::load(root, "A02_The_Old_House") else { return };
        assert_eq!(map.event_count(), 21);
        assert_eq!(map.samples_for("PADLOCK"), Some(&[6usize][..]));
        assert_eq!(map.samples_for("TOILET"), Some(&[28usize][..]));
        assert_eq!(map.samples_for("STATIC2"), Some(&[26usize][..]));
        assert_eq!(map.samples_for("FLOOR1"), Some(&[4usize][..]));
        // CREAK1..4 share the heavycreak_RANDOM definition.
        let creak = map.samples_for("CREAK1").expect("CREAK1");
        assert_eq!(creak.len(), 5);
        assert_eq!(map.samples_for("CREAK4"), Some(creak));
    }
}
