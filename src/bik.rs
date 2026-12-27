//! Bink Video (`.bik`) container header parser.
//!
//! The pixel codec is proprietary and is not decoded here. The header gives
//! the file size, frame count, largest frame, frame size and frame rate, which
//! is enough to list and verify the intro/outro movies.

#[derive(Debug, Clone)]
pub struct BikInfo {
    pub magic: String,
    pub declared_size: u32,
    pub frames: u32,
    pub largest_frame: u32,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
}

fn u32le(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl BikInfo {
    pub fn parse(raw: &[u8]) -> Result<BikInfo, String> {
        if raw.len() < 0x2c {
            return Err("Bink header truncated".into());
        }
        let magic = String::from_utf8_lossy(&raw[0..4]).to_string();
        let known = matches!(&raw[0..4], b"BIKi" | b"BIKh" | b"BIKb" | b"BIKf" | b"BIKk" | b"KB2a" | b"KB2f" | b"KB2h" | b"KB2i" | b"KB2k");
        if !known {
            return Err(format!("not a Bink file (magic {magic:?})"));
        }
        let declared_size = u32le(raw, 4).unwrap_or(0);
        let frames = u32le(raw, 8).unwrap_or(0);
        let largest_frame = u32le(raw, 12).unwrap_or(0);
        let width = u32le(raw, 0x14).unwrap_or(0);
        let height = u32le(raw, 0x18).unwrap_or(0);
        let fps_num = u32le(raw, 0x1c).unwrap_or(0);
        let fps_den = u32le(raw, 0x20).unwrap_or(1);
        if width == 0 || width > 8192 || height == 0 || height > 8192 {
            return Err(format!("unreasonable Bink frame size {width}x{height}"));
        }
        if frames == 0 && largest_frame == 0 {
            return Err("Bink header has no frames".into());
        }
        Ok(BikInfo {
            magic,
            declared_size,
            frames,
            largest_frame,
            width,
            height,
            fps_num,
            fps_den: fps_den.max(1),
        })
    }

    pub fn fps(&self) -> f32 {
        self.fps_num as f32 / self.fps_den.max(1) as f32
    }

    pub fn seconds(&self) -> f32 {
        self.frames as f32 / self.fps().max(0.001)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retail_intro_movie() {
        let Ok(raw) = std::fs::read("Manhunt2/movies/A01_Escape_Asylum_I.bik") else { return };
        let info = BikInfo::parse(&raw).expect("A01 intro");
        assert_eq!(info.magic, "BIKi");
        assert_eq!((info.width, info.height), (640, 480));
        assert_eq!(info.frames, 3327);
        assert!((info.fps() - 29.97).abs() < 0.01, "fps {}", info.fps());
        assert!(info.declared_size as usize <= raw.len());
    }
}
