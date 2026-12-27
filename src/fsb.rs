//! FMOD sound banks (`FSB3` and `FSB4`): full bank parser, IMA ADPCM decoder
//! and PCM WAV writer.
//!
//! Layout (verified on retail banks): header `0x18` bytes for FSB3 and `0x30`
//! bytes for FSB4 (version, flags, padding, 16-byte hash), then `numSamples`
//! sample headers (80 bytes each: `u16 size, char name[30], u32 samples,
//! u32 data_size, u32 loop_start, u32 loop_end, u32 mode, i32 freq, u16 vol,
//! i16 pan, u16 priority, u16 channels, f32 min/max distance, ...`), then the
//! data section at `header_size + sample_headers_size`.
//!
//! Codec is stored in the sample `mode` field: bit `0x00400000` = IMA ADPCM.
//! FMOD IMA ADPCM data is made of 36-byte blocks for 64 mono samples: a 4-byte
//! header (`i16 predictor, u8 step_index, u8 reserved`) and 32 nibble bytes
//! (low nibble first).

use crate::binio::decode_cp1252;

#[derive(Debug, Clone)]
pub struct FsbInfo {
    /// `FSB3` or `FSB4`.
    pub magic: String,
    /// First six u32 words after the tag.
    pub header_words: [u32; 6],
    pub sample_names: Vec<String>,
}

/// Header scan used by `verify`: magic, first words and readable sample names.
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

pub const MODE_IMA_ADPCM: u32 = 0x0040_0000;

#[derive(Debug, Clone)]
pub struct FsbSample {
    pub index: usize,
    pub name: String,
    pub samples: u32,
    pub data_size: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub mode: u32,
    pub freq: i32,
    pub volume: u16,
    pub pan: i16,
    pub priority: u16,
    pub channels: u16,
    pub data_offset: usize,
}

impl FsbSample {
    pub fn codec(&self) -> &'static str {
        if self.mode & MODE_IMA_ADPCM != 0 {
            "IMA ADPCM"
        } else if self.mode & 0x10 != 0 {
            "PCM16"
        } else if self.mode & 0x8 != 0 {
            "PCM8"
        } else {
            "unknown"
        }
    }
}

#[derive(Debug, Clone)]
pub struct FsbBank {
    pub magic: String,
    pub version: u32,
    pub flags: u32,
    pub header_size: usize,
    pub sample_headers_size: u32,
    pub data_start: usize,
    pub samples: Vec<FsbSample>,
}

fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}
fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl FsbBank {
    pub fn parse(raw: &[u8]) -> Result<FsbBank, String> {
        if raw.len() < 0x18 {
            return Err("FSB header truncated".into());
        }
        let (magic, header_size) = match &raw[0..4] {
            b"FSB3" => ("FSB3", 0x18usize),
            b"FSB4" => ("FSB4", 0x30usize),
            _ => return Err("not an FSB3/FSB4 bank".into()),
        };
        if raw.len() < header_size {
            return Err(format!("{magic} header truncated"));
        }
        let count = rd_u32(raw, 4).ok_or("truncated FSB count")? as usize;
        let hdr_size = rd_u32(raw, 8).ok_or("truncated FSB header size")?;
        let data_size = rd_u32(raw, 12).ok_or("truncated FSB data size")? as usize;
        let version = rd_u32(raw, 0x10).unwrap_or(0);
        let flags = rd_u32(raw, 0x14).unwrap_or(0);
        if count == 0 || count > 200_000 {
            return Err(format!("unreasonable FSB sample count {count}"));
        }
        let data_start = header_size
            .checked_add(hdr_size as usize)
            .ok_or("FSB data start overflow")?;
        if data_start > raw.len() {
            return Err(format!("FSB data start 0x{data_start:X} outside file"));
        }
        // FSB3 "basic headers" (flags bit 0x2): sample 0 keeps a full 0x50-byte
        // header (format + name), every other sample has an 8-byte entry
        // {u32 samples, u32 data_size} and inherits mode/frequency/channels.
        // Some banks pad the header table with one extra 8-byte entry.
        let basic_headers = magic == "FSB3" && flags & 0x2 != 0;
        let mut samples = Vec::with_capacity(count.min(4096));
        let mut pos = header_size;
        let mut data_off = data_start;
        let mut shared: (u32, i32, u16, i16, u16, u16) = (0, 44100, 255, 128, 128, 1);
        for index in 0..count {
            let (sample, advance) = if basic_headers && index > 0 {
                if pos + 8 > raw.len() {
                    return Err(format!("FSB basic header {index} truncated at 0x{pos:X}"));
                }
                let samples_n = rd_u32(raw, pos).unwrap_or(0);
                let sample_size = rd_u32(raw, pos + 4).unwrap_or(0);
                let (mode, freq, volume, pan, priority, channels) = shared;
                (
                    FsbSample {
                        index,
                        name: format!("sample_{index:04}"),
                        samples: samples_n,
                        data_size: sample_size,
                        loop_start: 0,
                        loop_end: samples_n.saturating_sub(1),
                        mode,
                        freq,
                        volume,
                        pan,
                        priority,
                        channels,
                        data_offset: data_off,
                    },
                    8usize,
                )
            } else {
                if pos + 0x50 > raw.len() {
                    return Err(format!("FSB sample header {index} truncated at 0x{pos:X}"));
                }
                let size = rd_u16(raw, pos).unwrap_or(0) as usize;
                if size < 0x50 {
                    return Err(format!("FSB sample header {index} too short ({size})"));
                }
                let name_raw = &raw[pos + 2..pos + 32];
                let name_len = name_raw.iter().position(|&b| b == 0).unwrap_or(30);
                let name = decode_cp1252(&name_raw[..name_len]);
                let samples_n = rd_u32(raw, pos + 0x20).unwrap_or(0);
                let sample_size = rd_u32(raw, pos + 0x24).unwrap_or(0);
                let loop_start = rd_u32(raw, pos + 0x28).unwrap_or(0);
                let loop_end = rd_u32(raw, pos + 0x2C).unwrap_or(0);
                let mode = rd_u32(raw, pos + 0x30).unwrap_or(0);
                let freq = rd_u32(raw, pos + 0x34).unwrap_or(0) as i32;
                let volume = rd_u16(raw, pos + 0x38).unwrap_or(255);
                let pan = rd_u16(raw, pos + 0x3A).unwrap_or(128) as i16;
                let priority = rd_u16(raw, pos + 0x3C).unwrap_or(128);
                let channels = rd_u16(raw, pos + 0x3E).unwrap_or(1);
                if basic_headers && index == 0 {
                    shared = (mode, freq, volume, pan, priority, channels);
                }
                (
                    FsbSample {
                        index,
                        name,
                        samples: samples_n,
                        data_size: sample_size,
                        loop_start,
                        loop_end,
                        mode,
                        freq,
                        volume,
                        pan,
                        priority,
                        channels,
                        data_offset: data_off,
                    },
                    size,
                )
            };
            data_off = data_off
                .checked_add(sample.data_size as usize)
                .ok_or("FSB data offset overflow")?;
            pos = pos
                .checked_add(advance)
                .ok_or("FSB sample header offset overflow")?;
            samples.push(sample);
        }
        if data_start + data_size > raw.len() {
            return Err(format!(
                "FSB data section 0x{data_start:X}+0x{data_size:X} outside {} bytes",
                raw.len()
            ));
        }
        Ok(FsbBank {
            magic: magic.to_string(),
            version,
            flags,
            header_size,
            sample_headers_size: hdr_size,
            data_start,
            samples,
        })
    }

    pub fn find(&self, selector: &str) -> Option<usize> {
        if let Ok(i) = selector.parse::<usize>() {
            if i < self.samples.len() {
                return Some(i);
            }
        }
        let want = selector.to_ascii_lowercase();
        let want_wav = format!("{want}.wav");
        self.samples
            .iter()
            .position(|s| {
                let n = s.name.to_ascii_lowercase();
                n == want || n == want_wav || n.starts_with(&want)
            })
            .or_else(|| self.samples.iter().position(|s| s.name.to_ascii_lowercase().contains(&want)))
    }

    /// Decode sample `index` into one PCM vector per channel. IMA ADPCM
    /// multi-channel data is stored in 64-sample block groups: block
    /// `b * channels + c` (36 bytes) belongs to channel `c`. The level music
    /// (`STREAMS.fsb`) uses 14 channels in this layout.
    pub fn decode_channels(&self, raw: &[u8], index: usize) -> Result<Vec<Vec<i16>>, String> {
        let s = self.samples.get(index).ok_or("FSB sample index out of range")?;
        let end = s
            .data_offset
            .checked_add(s.data_size as usize)
            .ok_or("FSB sample data overflow")?;
        let data = raw
            .get(s.data_offset..end)
            .ok_or_else(|| format!("FSB sample {} data outside file", s.name))?;
        let total = s.samples as usize;
        let ch = s.channels.max(1) as usize;
        if s.mode & MODE_IMA_ADPCM != 0 {
            let blocks = ((total + 63) / 64).min(data.len() / (36 * ch));
            let mut out: Vec<Vec<i16>> = (0..ch).map(|_| Vec::with_capacity(blocks * 64)).collect();
            for b in 0..blocks {
                for (c, dst) in out.iter_mut().enumerate() {
                    let off = (b * ch + c) * 36;
                    decode_ima_block(&data[off..off + 36], dst);
                }
            }
            for v in out.iter_mut() {
                v.truncate(total);
            }
            Ok(out)
        } else if s.mode & 0x10 != 0 {
            let mut out: Vec<Vec<i16>> = (0..ch).map(|_| Vec::with_capacity(total)).collect();
            for i in 0..total {
                for (c, dst) in out.iter_mut().enumerate() {
                    let o = (i * ch + c) * 2;
                    if o + 2 <= data.len() {
                        dst.push(i16::from_le_bytes([data[o], data[o + 1]]));
                    }
                }
            }
            Ok(out)
        } else if s.mode & 0x8 != 0 {
            let mut out: Vec<Vec<i16>> = (0..ch).map(|_| Vec::with_capacity(total)).collect();
            for i in 0..total {
                for (c, dst) in out.iter_mut().enumerate() {
                    let o = i * ch + c;
                    if o < data.len() {
                        dst.push(((data[o] as i16) - 128) << 8);
                    }
                }
            }
            Ok(out)
        } else {
            Err(format!("unsupported FSB codec (mode 0x{:X})", s.mode))
        }
    }

    /// Decode sample `index` to signed 16-bit mono PCM (multi-channel samples
    /// are averaged down to mono).
    pub fn decode(&self, raw: &[u8], index: usize) -> Result<Vec<i16>, String> {
        let mut chans = self.decode_channels(raw, index)?;
        if chans.len() == 1 {
            return Ok(chans.pop().unwrap());
        }
        let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
        let mut out = vec![0i16; n];
        for (i, o) in out.iter_mut().enumerate() {
            let mut sum = 0i64;
            for c in &chans {
                sum += c[i] as i64;
            }
            *o = (sum / chans.len() as i64) as i16;
        }
        Ok(out)
    }

    /// Decode a sample and wrap it as a PCM16 WAV file image.
    pub fn wav(&self, raw: &[u8], index: usize) -> Result<Vec<u8>, String> {
        let s = &self.samples[index];
        let pcm = self.decode(raw, index)?;
        Ok(wav_from_pcm(&pcm, s.freq.max(1) as u32, s.channels.max(1) as u16))
    }
}

/// Standard IMA ADPCM step table.
const STEP_TABLE: &[i32] = &[
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408,
    449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
    2272, 2499, 2749, 3024, 3309, 3621, 3961, 4333, 4740, 5185, 5670, 6202, 6784, 7420, 8116,
    8877, 9709, 10618, 11613, 12702, 13892, 15190, 16615, 18172, 19876, 21740, 23779, 26007,
    28446, 31112, 34026, 37213, 40703, 44513, 48684, 53255, 58257, 63728, 69722, 76292, 83480,
    91347, 99951, 109372, 119685, 130950, 143303, 156826, 171624, 187816, 205494, 224857, 246052,
    269212, 294555, 322327, 352694, 385893, 422170, 462130, 505574, 553266, 605270, 662210, 724620,
    792828, 867648, 949415, 1038845, 1136712, 1243830, 1361118, 1489320, 1629620, 1783693,
    1929447, 2088175, 2259746, 2445665, 2646163, 2863120, 3097932, 3352152, 3627288, 3924842,
    4247040, 4595266, 4971361, 5380300, 5822620,
];

const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Decode one 36-byte FMOD IMA ADPCM block (header + 32 nibble bytes) into 64 samples.
fn decode_ima_block(blk: &[u8], out: &mut Vec<i16>) {
    let mut pred = i16::from_le_bytes([blk[0], blk[1]]) as i32;
    let mut idx = (blk[2] as usize).min(88);
    for &byte in &blk[4..36] {
        for nib in [byte & 0x0f, byte >> 4] {
            let step = STEP_TABLE[idx];
            let mut diff = step >> 3;
            if nib & 1 != 0 {
                diff += step >> 2;
            }
            if nib & 2 != 0 {
                diff += step >> 1;
            }
            if nib & 4 != 0 {
                diff += step;
            }
            if nib & 8 != 0 {
                pred -= diff;
            } else {
                pred += diff;
            }
            pred = pred.clamp(-32768, 32767);
            idx = (idx as i32 + INDEX_TABLE[nib as usize]).clamp(0, 88) as usize;
            out.push(pred as i16);
        }
    }
}

/// Decode FMOD IMA ADPCM (36-byte blocks -> 64 samples each).
pub fn decode_ima(data: &[u8], total_samples: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(total_samples + 64);
    let blocks = (total_samples + 63) / 64;
    for b in 0..blocks {
        let off = b * 36;
        if off + 36 > data.len() {
            break;
        }
        decode_ima_block(&data[off..off + 36], &mut out);
    }
    out.truncate(total_samples);
    out
}

/// Build a RIFF/WAVE PCM16 file image.
pub fn wav_from_pcm(pcm: &[i16], freq: u32, channels: u16) -> Vec<u8> {
    let channels = channels.max(1);
    let data_len = (pcm.len() * 2) as u32;
    let byte_rate = freq * channels as u32 * 2;
    let block_align = channels * 2;
    let mut w = Vec::with_capacity(44 + pcm.len() * 2);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&channels.to_le_bytes());
    w.extend_from_slice(&freq.to_le_bytes());
    w.extend_from_slice(&byte_rate.to_le_bytes());
    w.extend_from_slice(&block_align.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_valid() {
        let pcm = [0i16, 100, -100, 32767, -32768];
        let w = wav_from_pcm(&pcm, 22050, 1);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes([w[4], w[5], w[6], w[7]]) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]) as usize, pcm.len() * 2);
    }

    #[test]
    fn ima_block_decodes_64_samples() {
        // Header: predictor 0, step index 0; one nibble 0x7 gives small positive steps.
        let mut data = vec![0u8; 36];
        data[0..2].copy_from_slice(&0i16.to_le_bytes());
        data[2] = 0;
        data[4] = 0x07;
        let out = decode_ima(&data, 64);
        assert_eq!(out.len(), 64);
        assert!(out[0] > 0 && out[1] > out[0], "first samples {out:?}");
    }

    #[test]
    fn parses_and_decodes_retail_banks_when_present() {
        for (path, need) in [
            ("Manhunt2/audio/PC/SFX/foot.fsb", "CARPET_WALK_LEFT_01"),
            ("Manhunt2/audio/PC/SFX/doors.fsb", "openbit1"),
        ] {
            let Ok(raw) = std::fs::read(path) else { continue };
            let bank = FsbBank::parse(&raw).expect("parse bank");
            assert!(bank.samples.len() > 10);
            let idx = bank.find(need).unwrap_or_else(|| panic!("sample {need} in {path}"));
            let s = &bank.samples[idx];
            assert_eq!(s.codec(), "IMA ADPCM");
            let pcm = bank.decode(&raw, idx).expect("decode");
            assert_eq!(pcm.len(), s.samples as usize);
            assert!(pcm.iter().any(|&v| v != 0), "decoded silence");
            let wav = bank.wav(&raw, idx).expect("wav");
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(wav.len(), 44 + pcm.len() * 2);
        }
    }

    #[test]
    fn decodes_multichannel_level_music() {
        let path = "Manhunt2/audio/PC/Music/A01_Esca/STREAMS.fsb";
        let Ok(raw) = std::fs::read(path) else { return };
        let bank = FsbBank::parse(&raw).expect("parse STREAMS.fsb");
        assert_eq!(bank.samples.len(), 1);
        let s = &bank.samples[0];
        assert_eq!(s.channels, 14, "music channel count");
        assert_eq!(s.codec(), "IMA ADPCM");
        let chans = bank.decode_channels(&raw, 0).expect("decode channels");
        assert_eq!(chans.len(), 14);
        for (c, ch) in chans.iter().enumerate() {
            assert_eq!(ch.len(), s.samples as usize, "channel {c} length");
        }
        let peak = chans[0].iter().map(|v| (*v as i32).abs()).max().unwrap_or(0);
        assert!(peak > 1000, "channel 0 peak {peak}");
        let mono = bank.decode(&raw, 0).expect("decode mono");
        assert_eq!(mono.len(), s.samples as usize);
    }
}
