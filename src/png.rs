//! Minimal PNG writer (8-bit RGBA, filter 0, stored DEFLATE blocks).

use crate::zlib;

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = zlib::crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode top-down RGBA8 pixels as a PNG file.
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width as usize) * (height as usize) * 4, "pixel buffer size");
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // depth 8, color type 6 (RGBA), no interlace
    chunk(&mut out, b"IHDR", &ihdr);

    let row_bytes = width as usize * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
    }
    chunk(&mut out, b"IDAT", &zlib::zlib_compress_stored(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

pub fn write_rgba_file(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let bytes = encode_rgba(width, height, rgba);
    std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}
