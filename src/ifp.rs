//! Manhunt 2 animation library `ANCT` (Z2HM packed on PC).
//!
//! Tagged records: `ANCT` -> `BLOC` (name) -> `ANPK` (count) -> `NAME` (name,
//! track count, chunk size, frame-times float) -> `SEQT` tracks (Manhunt 2;
//! `SEQU` is the Manhunt 1 tag) -> particle tail block.
//!
//! Track prefix: tag, `i16 bone_id`, `u8 frame_type`, `u16 frame_count`.
//! Frame types: 1 = int16 quaternion per frame; 2 = quaternion + int16 xyz
//! translation; 3 = one initial quaternion + translation per frame.
//! Quaternion components are `/4096.0`, translation `/2048.0`, tick times
//! `/2048.0` seconds.

use crate::binio::tag_str;
use crate::container::unwrap_z2hm;

#[derive(Debug, Clone)]
pub struct IfpFrame {
    pub time: f32,
    /// x, y, z, w
    pub rotation: [f32; 4],
    pub translation: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct IfpTrack {
    pub flag: [u8; 4],
    pub bone_id: i16,
    pub frame_type: u8,
    pub start_time: u16,
    pub frames: Vec<IfpFrame>,
    pub last_frame_time: Option<f32>,
}

impl IfpTrack {
    pub fn tag(&self) -> String {
        tag_str(self.flag)
    }

    pub fn duration(&self) -> f32 {
        let mut d = self.frames.last().map(|f| f.time).unwrap_or(0.0);
        if let Some(last) = self.last_frame_time {
            if last.is_finite() && last > d {
                d = last;
            }
        }
        d
    }
}

#[derive(Debug, Clone)]
pub struct IfpAnimation {
    pub index: usize,
    pub block: String,
    pub name: String,
    pub chunk_size: u32,
    pub chunk_size_matches: bool,
    pub frame_times_count: f32,
    pub tracks: Vec<IfpTrack>,
    pub particle_entry_count: u32,
}

impl IfpAnimation {
    pub fn duration(&self) -> f32 {
        self.tracks
            .iter()
            .map(|t| t.duration())
            .fold(0.0, f32::max)
    }
}

#[derive(Debug)]
pub struct IfpFile {
    pub packed: bool,
    pub block_count: usize,
    pub animations: Vec<IfpAnimation>,
    pub trailing_bytes: usize,
    pub decoded_size: usize,
}

struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| format!("{what}: size overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| format!("{what}: truncated at 0x{:X} (need {n} bytes)", self.pos))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self, what: &str) -> Result<u8, String> {
        Ok(self.take(1, what)?[0])
    }

    fn u16(&mut self, what: &str) -> Result<u16, String> {
        let b = self.take(2, what)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn i16(&mut self, what: &str) -> Result<i16, String> {
        self.u16(what).map(|v| v as i16)
    }

    fn u32(&mut self, what: &str) -> Result<u32, String> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f32(&mut self, what: &str) -> Result<f32, String> {
        self.u32(what).map(f32::from_bits)
    }

    fn fourcc(&mut self, what: &str) -> Result<[u8; 4], String> {
        let b = self.take(4, what)?;
        Ok([b[0], b[1], b[2], b[3]])
    }

    fn sized_name(&mut self, what: &str) -> Result<String, String> {
        let len = self.u32(what)? as usize;
        if len > (1 << 20) {
            return Err(format!("{what}: unreasonable length {len}"));
        }
        let bytes = self.take(len, what)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Ok(crate::binio::decode_cp1252(&bytes[..end]))
    }
}

fn normalize_quat(values: [i16; 4]) -> [f32; 4] {
    let mut q = [
        values[0] as f32 / 4096.0,
        values[1] as f32 / 4096.0,
        values[2] as f32 / 4096.0,
        values[3] as f32 / 4096.0,
    ];
    let mag = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !mag.is_finite() || mag <= 1e-6 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    for v in &mut q {
        *v /= mag;
    }
    q
}

fn read_track(cur: &mut Cur) -> Result<IfpTrack, String> {
    let flag = cur.fourcc("track tag")?;
    if &flag != b"SEQT" && &flag != b"SEQU" {
        return Err(format!(
            "expected SEQU/SEQT at 0x{:X}, got {:?}",
            cur.pos - 4,
            tag_str(flag)
        ));
    }
    let bone_id = cur.i16("bone id")?;
    let frame_type = cur.u8("frame type")?;
    let frame_count = cur.u16("frame count")? as usize;
    if !(1..=3).contains(&frame_type) {
        return Err(format!("unsupported frame type {frame_type} (bone {bone_id})"));
    }
    if frame_count > 1_000_000 {
        return Err(format!("unreasonable frame count {frame_count}"));
    }

    let start_pos = cur.pos;
    let start_time = cur.u16("start time")?;
    if frame_type < 3 && start_time == 0 {
        // A zero word is the first variable-time delta, not a start time.
        cur.pos = start_pos;
    }
    let mut initial_rotation = [0.0f32, 0.0, 0.0, 1.0];
    if frame_type > 2 {
        let raw = [
            cur.i16("initial quaternion")?,
            cur.i16("initial quaternion")?,
            cur.i16("initial quaternion")?,
            cur.i16("initial quaternion")?,
        ];
        initial_rotation = normalize_quat(raw);
    }

    let mut frames = Vec::with_capacity(frame_count);
    let mut accumulated_ticks: u32 = 0;
    for frame_index in 0..frame_count {
        let time = if start_time == 0 {
            if frame_type == 3 && frame_index == 0 {
                0.0f32
            } else {
                accumulated_ticks += cur.u16("frame delta")? as u32;
                accumulated_ticks as f32 / 2048.0
            }
        } else {
            start_time as f32 / 2048.0 - 1.0 / 30.0 + frame_index as f32 / 30.0
        };
        let rotation = if frame_type < 3 {
            let raw = [
                cur.i16("rotation")?,
                cur.i16("rotation")?,
                cur.i16("rotation")?,
                cur.i16("rotation")?,
            ];
            normalize_quat(raw)
        } else {
            initial_rotation
        };
        let translation = if frame_type > 1 {
            [
                cur.i16("translation")? as f32 / 2048.0,
                cur.i16("translation")? as f32 / 2048.0,
                cur.i16("translation")? as f32 / 2048.0,
            ]
        } else {
            [0.0, 0.0, 0.0]
        };
        frames.push(IfpFrame { time, rotation, translation });
    }

    let last_frame_time = if &flag == b"SEQT" {
        let value = cur.f32("last frame time")?;
        if !value.is_finite() {
            return Err(format!("non-finite end time for bone {bone_id}"));
        }
        Some(value)
    } else {
        None
    };

    Ok(IfpTrack { flag, bone_id, frame_type, start_time, frames, last_frame_time })
}

fn read_animation(cur: &mut Cur, index: usize, block: &str) -> Result<IfpAnimation, String> {
    let tag_pos = cur.pos;
    let tag = cur.fourcc("animation tag")?;
    if &tag != b"NAME" {
        return Err(format!(
            "expected NAME at 0x{:X}, got {:?}",
            tag_pos,
            tag_str(tag)
        ));
    }
    let name = cur.sized_name("animation name")?;
    let track_count = cur.u32("track count")? as usize;
    let chunk_size = cur.u32("chunk size")?;
    let frame_times_count = cur.f32("frame times count")?;
    if track_count > 100_000 {
        return Err(format!("unreasonable track count {track_count} in {name:?}"));
    }

    let tracks_start = cur.pos;
    let mut tracks = Vec::with_capacity(track_count.min(4096));
    for _ in 0..track_count {
        tracks.push(read_track(cur)?);
    }
    let tracks_end = cur.pos;
    let structural: usize = tracks
        .iter()
        .map(|t| 9 + if &t.flag == b"SEQT" { 4 } else { 0 })
        .sum();
    let measured_payload = (tracks_end - tracks_start).saturating_sub(structural);

    let _particle_header_size = cur.u32("particle header size")?;
    let _particle_unknown = cur.f32("particle unknown")?;
    let particle_entry_size = cur.u32("particle entry size")? as usize;
    let particle_entry_count = cur.u32("particle entry count")? as usize;
    if particle_entry_count > 1_000_000 {
        return Err(format!("unreasonable particle entry count {particle_entry_count}"));
    }
    let particle_bytes = particle_entry_size
        .checked_mul(particle_entry_count)
        .ok_or("particle block size overflow")?;
    if particle_bytes > 512 * 1024 * 1024 {
        return Err(format!("unreasonable particle block size {particle_bytes}"));
    }
    cur.take(particle_bytes, "particle entries")?;

    Ok(IfpAnimation {
        index,
        block: block.to_string(),
        name,
        chunk_size,
        chunk_size_matches: chunk_size as usize == measured_payload,
        frame_times_count,
        tracks,
        particle_entry_count: particle_entry_count as u32,
    })
}

impl IfpFile {
    pub fn parse(raw: &[u8]) -> Result<IfpFile, String> {
        let unwrapped = unwrap_z2hm(raw)?;
        let data = unwrapped.data;
        let mut cur = Cur::new(&data);
        let tag = cur.fourcc("ANCT tag")?;
        if &tag != b"ANCT" {
            return Err(format!("missing ANCT magic (got {:?})", tag_str(tag)));
        }
        let block_count = cur.u32("block count")? as usize;
        if block_count > 4096 {
            return Err(format!("unreasonable block count {block_count}"));
        }
        let mut animations = Vec::new();
        for _ in 0..block_count {
            let tag_pos = cur.pos;
            let tag = cur.fourcc("BLOC tag")?;
            if &tag != b"BLOC" {
                return Err(format!(
                    "expected BLOC at 0x{tag_pos:X}, got {:?}",
                    tag_str(tag)
                ));
            }
            let block_name = cur.sized_name("block name")?;
            let tag_pos = cur.pos;
            let tag = cur.fourcc("ANPK tag")?;
            if &tag != b"ANPK" {
                return Err(format!(
                    "expected ANPK at 0x{tag_pos:X}, got {:?}",
                    tag_str(tag)
                ));
            }
            let anim_count = cur.u32("animation count")? as usize;
            if anim_count > 100_000 {
                return Err(format!("unreasonable animation count {anim_count}"));
            }
            for _ in 0..anim_count {
                let index = animations.len();
                let anim = read_animation(&mut cur, index, &block_name)?;
                animations.push(anim);
            }
        }
        let trailing_bytes = data.len() - cur.pos;
        Ok(IfpFile {
            packed: unwrapped.packed,
            block_count,
            animations,
            trailing_bytes,
            decoded_size: data.len(),
        })
    }
}
