//! In-game sound playback: FSB banks decoded to PCM and played through the
//! software mixer (`crate::mixer`), which mixes music, speech and effects
//! with volume, stereo pan and loop through WinMM `waveOut`. No original
//! DLLs or FMOD code are used.

use crate::fsb::FsbBank;
use crate::mixer;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct SoundBank {
    raw: Vec<u8>,
    pub bank: FsbBank,
    /// Decoded mono PCM per sample index (cached).
    cache: Mutex<Vec<(usize, Arc<Vec<i16>>)>>,
}

/// Stop every mixer voice (music, speech, effects).
pub fn stop_all() {
    mixer::stop_all();
}

impl SoundBank {
    pub fn load(path: &Path) -> Result<SoundBank, String> {
        let raw = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let bank = FsbBank::parse(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(SoundBank { raw, bank, cache: Mutex::new(Vec::new()) })
    }

    pub fn sample_count(&self) -> usize {
        self.bank.samples.len()
    }

    /// Find a sample index whose name contains `needle` (case-insensitive).
    pub fn find_contains(&self, needle: &str) -> Option<usize> {
        let n = needle.to_ascii_lowercase();
        self.bank.samples.iter().position(|s| s.name.to_ascii_lowercase().contains(&n))
    }

    /// Decoded mono PCM of a sample (cached). Multi-channel samples are
    /// mixed down to mono.
    pub fn pcm(&self, index: usize) -> Option<Arc<Vec<i16>>> {
        let mut cache = self.cache.lock().ok()?;
        if let Some((_, p)) = cache.iter().find(|(i, _)| *i == index) {
            return Some(p.clone());
        }
        let pcm = self.bank.decode(&self.raw, index).ok()?;
        let arc = Arc::new(pcm);
        cache.push((index, arc.clone()));
        Some(arc)
    }

    fn start(&self, index: usize, loop_: bool, volume: f32, pan: f32) -> bool {
        let Some(pcm) = self.pcm(index) else { return false };
        let freq = self.bank.samples.get(index).map(|s| s.freq.max(1) as u32).unwrap_or(44100);
        mixer::play(pcm, freq, loop_, volume, pan)
    }

    /// Play a sample once (Windows only; no-op elsewhere).
    pub fn play(&self, index: usize) -> bool {
        self.start(index, false, 1.0, 0.0)
    }

    /// Play a sample once with volume (0..1+) and stereo pan (-1..1).
    pub fn play_vol(&self, index: usize, volume: f32, pan: f32) -> bool {
        self.start(index, false, volume, pan)
    }

    /// Play a sample in a loop until `stop_all()`.
    pub fn play_loop(&self, index: usize) -> bool {
        self.start(index, true, 1.0, 0.0)
    }

    /// Looping playback with volume (used for level music).
    pub fn play_loop_vol(&self, index: usize, volume: f32) -> bool {
        self.start(index, true, volume, 0.0)
    }

    /// Decoded mono length in samples.
    pub fn pcm_len(&self, index: usize) -> Option<usize> {
        self.pcm(index).map(|p| p.len())
    }
}

/// Find the game data root (`Manhunt2`) starting from a BSP path:
/// `<root>/levels/<level>/scene1_pc.bsp` -> `<root>`.
pub fn game_root_from_bsp(bsp: &Path) -> Option<&Path> {
    bsp.parent()?.parent()?.parent()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_footstep_bank_when_present() {
        let root = Path::new("Manhunt2");
        let path = root.join("audio/PC/SFX/foot.fsb");
        if !path.is_file() {
            return;
        }
        let bank = SoundBank::load(&path).expect("load foot.fsb");
        assert_eq!(bank.sample_count(), 83);
        let idx = bank.find_contains("CARPET_WALK_LEFT_01").expect("sample");
        assert!(bank.pcm(idx).is_some());
        assert!(bank.pcm_len(idx).unwrap_or(0) > 100);
        assert_eq!(game_root_from_bsp(Path::new("Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp")), Some(Path::new("Manhunt2")));
    }

    #[test]
    fn level_music_bank_decodes_to_mono() {
        let path = Path::new("Manhunt2/audio/PC/Music/A01_Esca/STREAMS.fsb");
        if !path.is_file() {
            return;
        }
        let bank = SoundBank::load(path).expect("load STREAMS.fsb");
        assert_eq!(bank.bank.samples[0].channels, 14);
        let pcm = bank.pcm(0).expect("decode music");
        assert_eq!(pcm.len(), bank.bank.samples[0].samples as usize);
        let peak = pcm.iter().map(|v| (*v as i32).abs()).max().unwrap_or(0);
        assert!(peak > 1000, "music peak {peak}");
    }
}
