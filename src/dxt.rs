//! DDS header parsing and DXT1/DXT3/DXT5 (BC1/BC2/BC3) block decoding.
//! Manhunt 2 PC texture archives store each texture as an embedded DDS file.

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Top-down RGBA8, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DdsFormat {
    Dxt1,
    Dxt3,
    Dxt5,
    /// Uncompressed pixels described by the DDS pixel-format flags and masks
    /// (RGB(A), luminance/alpha). Used by the palette-ramp textures.
    Rgb,
}

#[derive(Debug, Clone, Copy)]
pub struct DdsHeader {
    pub width: u32,
    pub height: u32,
    pub mipmap_count: u32,
    pub format: DdsFormat,
    pub pixel_flags: u32,
    pub bit_count: u32,
    pub r_mask: u32,
    pub g_mask: u32,
    pub b_mask: u32,
    pub a_mask: u32,
}

pub fn parse_dds_header(dds: &[u8]) -> Result<DdsHeader, String> {
    if dds.len() < 128 {
        return Err(format!("DDS truncated: {} bytes", dds.len()));
    }
    if &dds[0..4] != b"DDS " {
        return Err("missing DDS signature".into());
    }
    let header_size = u32::from_le_bytes([dds[4], dds[5], dds[6], dds[7]]);
    if header_size != 124 {
        return Err(format!("bad DDS header size {header_size}"));
    }
    let height = u32::from_le_bytes([dds[12], dds[13], dds[14], dds[15]]);
    let width = u32::from_le_bytes([dds[16], dds[17], dds[18], dds[19]]);
    let mipmap_count = u32::from_le_bytes([dds[28], dds[29], dds[30], dds[31]]);
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!("bad DDS dimensions {width}x{height}"));
    }
    let word = |o: usize| u32::from_le_bytes([dds[o], dds[o + 1], dds[o + 2], dds[o + 3]]);
    let pixel_flags = word(0x50);
    let fourcc = &dds[0x54..0x58];
    let bit_count = word(0x58);
    let r_mask = word(0x5C);
    let g_mask = word(0x60);
    let b_mask = word(0x64);
    let a_mask = word(0x68);
    const DDPF_ALPHAPIXELS: u32 = 0x01;
    const DDPF_RGB: u32 = 0x40;
    const DDPF_LUMINANCE: u32 = 0x20000;
    let format = match fourcc {
        b"DXT1" => DdsFormat::Dxt1,
        b"DXT3" => DdsFormat::Dxt3,
        b"DXT5" => DdsFormat::Dxt5,
        _ => {
            let uncompressed = pixel_flags & (DDPF_RGB | DDPF_LUMINANCE | DDPF_ALPHAPIXELS) != 0
                && (8..=32).contains(&bit_count)
                && bit_count % 8 == 0;
            if uncompressed {
                DdsFormat::Rgb
            } else {
                return Err(format!(
                    "unsupported DDS fourcc {:?} (pixel flags 0x{pixel_flags:X}, {bit_count} bpp)",
                    String::from_utf8_lossy(fourcc)
                ));
            }
        }
    };
    Ok(DdsHeader {
        width,
        height,
        mipmap_count,
        format,
        pixel_flags,
        bit_count,
        r_mask,
        g_mask,
        b_mask,
        a_mask,
    })
}

fn expand_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    let v = ((value & mask) >> shift) as u64;
    ((v * 255 + max / 2) / max) as u8
}

/// Uncompressed DDS (top mip level), decoded through the pixel-format masks.
fn decode_rgb(dds: &[u8], header: &DdsHeader) -> Result<DecodedImage, String> {
    let width = header.width as usize;
    let height = header.height as usize;
    let bytes_per_pixel = (header.bit_count / 8) as usize;
    let needed = 128 + width * height * bytes_per_pixel;
    if dds.len() < needed {
        return Err(format!(
            "DDS payload too short: {} bytes, need {needed} for {width}x{height} RGB{} ",
            dds.len(),
            header.bit_count
        ));
    }
    let luminance = header.pixel_flags & 0x20000 != 0;
    let has_alpha = header.a_mask != 0;
    let payload = &dds[128..];
    let mut rgba = vec![0u8; width * height * 4];
    for i in 0..width * height {
        let mut value = 0u32;
        for byte in 0..bytes_per_pixel {
            value |= (payload[i * bytes_per_pixel + byte] as u32) << (8 * byte);
        }
        let alpha = if has_alpha { expand_channel(value, header.a_mask) } else { 255 };
        let (r, g, b) = if luminance {
            let l = expand_channel(value, header.r_mask);
            (l, l, l)
        } else {
            (
                expand_channel(value, header.r_mask),
                expand_channel(value, header.g_mask),
                expand_channel(value, header.b_mask),
            )
        };
        let o = i * 4;
        rgba[o] = r;
        rgba[o + 1] = g;
        rgba[o + 2] = b;
        rgba[o + 3] = alpha;
    }
    Ok(DecodedImage { width: header.width, height: header.height, rgba })
}

fn rgb565(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 0x1F) as u32;
    let g = ((c >> 5) & 0x3F) as u32;
    let b = (c & 0x1F) as u32;
    [
        ((r << 3) | (r >> 2)) as u8,
        ((g << 2) | (g >> 4)) as u8,
        ((b << 3) | (b >> 2)) as u8,
    ]
}

fn decode_color_block(block: &[u8], force_four_color: bool, pixels: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let rgb0 = rgb565(c0);
    let rgb1 = rgb565(c1);
    let four_color = force_four_color || c0 > c1;
    let mut palette = [[0u8; 4]; 4];
    palette[0] = [rgb0[0], rgb0[1], rgb0[2], 255];
    palette[1] = [rgb1[0], rgb1[1], rgb1[2], 255];
    if four_color {
        for ch in 0..3 {
            palette[2][ch] = ((2 * rgb0[ch] as u16 + rgb1[ch] as u16) / 3) as u8;
            palette[3][ch] = ((rgb0[ch] as u16 + 2 * rgb1[ch] as u16) / 3) as u8;
        }
        palette[2][3] = 255;
        palette[3][3] = 255;
    } else {
        for ch in 0..3 {
            palette[2][ch] = ((rgb0[ch] as u16 + rgb1[ch] as u16) / 2) as u8;
        }
        palette[2][3] = 255;
        palette[3] = [0, 0, 0, 0];
    }
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let code = ((indices >> (2 * i)) & 3) as usize;
        *pixel = palette[code];
    }
}

fn decode_dxt5_alpha(block: &[u8], pixels: &mut [[u8; 4]; 16]) {
    let a0 = block[0] as u16;
    let a1 = block[1] as u16;
    let mut table = [0u16; 8];
    table[0] = a0;
    table[1] = a1;
    if a0 > a1 {
        for i in 0..6 {
            table[2 + i] = (((6 - i as u16) * a0 + (1 + i as u16) * a1) / 7) as u16;
        }
    } else {
        table[2] = (4 * a0 + a1) / 5;
        table[3] = (3 * a0 + 2 * a1) / 5;
        table[4] = (2 * a0 + 3 * a1) / 5;
        table[5] = (a0 + 4 * a1) / 5;
        table[6] = 0;
        table[7] = 255;
    }
    let mut bits: u64 = 0;
    for i in 0..6 {
        bits |= (block[2 + i] as u64) << (8 * i);
    }
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let index = ((bits >> (3 * i)) & 7) as usize;
        pixel[3] = table[index] as u8;
    }
}

fn decode_dxt3_alpha(block: &[u8], pixels: &mut [[u8; 4]; 16]) {
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let byte = block[i / 2];
        let nibble = if i % 2 == 0 { byte & 0x0F } else { byte >> 4 };
        pixel[3] = nibble * 17;
    }
}

/// Decode the top mip level of a DDS file (DXT1/DXT3/DXT5) to RGBA8.
pub fn decode_dds(dds: &[u8]) -> Result<DecodedImage, String> {
    let header = parse_dds_header(dds)?;
    if header.format == DdsFormat::Rgb {
        return decode_rgb(dds, &header);
    }
    let width = header.width as usize;
    let height = header.height as usize;
    let blocks_x = (width + 3) / 4;
    let blocks_y = (height + 3) / 4;
    let block_bytes = match header.format {
        DdsFormat::Dxt1 => 8,
        DdsFormat::Dxt3 | DdsFormat::Dxt5 => 16,
        DdsFormat::Rgb => unreachable!(),
    };
    let needed = 128 + blocks_x * blocks_y * block_bytes;
    if dds.len() < needed {
        return Err(format!(
            "DDS payload too short: {} bytes, need {needed} for {}x{} {:?}",
            dds.len(),
            width,
            height,
            header.format
        ));
    }
    let mut rgba = vec![0u8; width * height * 4];
    let mut pixels = [[0u8; 4]; 16];
    let mut offset = 128usize;
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let block = &dds[offset..offset + block_bytes];
            offset += block_bytes;
            match header.format {
                DdsFormat::Dxt1 => decode_color_block(block, false, &mut pixels),
                DdsFormat::Dxt3 => {
                    decode_dxt3_alpha(block, &mut pixels);
                    decode_color_block(&block[8..16], true, &mut pixels);
                }
                DdsFormat::Dxt5 => {
                    decode_dxt5_alpha(block, &mut pixels);
                    decode_color_block(&block[8..16], true, &mut pixels);
                }
                DdsFormat::Rgb => unreachable!(),
            }
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width {
                        continue;
                    }
                    let src = pixels[py * 4 + px];
                    let dst = (y * width + x) * 4;
                    rgba[dst..dst + 4].copy_from_slice(&src);
                }
            }
        }
    }
    Ok(DecodedImage { width: header.width, height: header.height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb565_endpoints() {
        assert_eq!(rgb565(0xF800), [255, 0, 0]);
        assert_eq!(rgb565(0x07E0), [0, 255, 0]);
        assert_eq!(rgb565(0x001F), [0, 0, 255]);
        assert_eq!(rgb565(0xFFFF), [255, 255, 255]);
    }

    #[test]
    fn dxt1_solid_block() {
        // 4x4 texture, one block: c0 = red, c1 = red, all indices 0.
        let mut dds = vec![0u8; 128 + 8];
        dds[0..4].copy_from_slice(b"DDS ");
        dds[4..8].copy_from_slice(&124u32.to_le_bytes());
        dds[12..16].copy_from_slice(&4u32.to_le_bytes());
        dds[16..20].copy_from_slice(&4u32.to_le_bytes());
        dds[0x54..0x58].copy_from_slice(b"DXT1");
        dds[128..130].copy_from_slice(&0xF800u16.to_le_bytes());
        dds[130..132].copy_from_slice(&0xF800u16.to_le_bytes());
        let img = decode_dds(&dds).unwrap();
        assert_eq!(img.width, 4);
        assert_eq!(img.height, 4);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&img.rgba[60..64], &[255, 0, 0, 255]);
    }

    #[test]
    fn uncompressed_rgba8_block() {
        // 1x1 DDS without fourcc: 32-bit BGRA via masks.
        let mut dds = vec![0u8; 128 + 4];
        dds[0..4].copy_from_slice(b"DDS ");
        dds[4..8].copy_from_slice(&124u32.to_le_bytes());
        dds[12..16].copy_from_slice(&1u32.to_le_bytes());
        dds[16..20].copy_from_slice(&1u32.to_le_bytes());
        dds[0x50..0x54].copy_from_slice(&0x41u32.to_le_bytes()); // RGB | ALPHAPIXELS
        dds[0x58..0x5C].copy_from_slice(&32u32.to_le_bytes());
        dds[0x5C..0x60].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dds[0x60..0x64].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dds[0x64..0x68].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dds[0x68..0x6C].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        dds[128..132].copy_from_slice(&[0x33, 0x11, 0x22, 0x80]);
        let img = decode_dds(&dds).unwrap();
        assert_eq!(img.rgba, vec![0x22, 0x11, 0x33, 0x80]);
    }
}
