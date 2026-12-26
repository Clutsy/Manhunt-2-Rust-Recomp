//! Little-endian binary helpers shared by every format parser.

/// Windows-1252 characters for bytes 0x80..=0x9F.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Decode bytes as Windows-1252 (the single-byte encoding used by the PC data).
pub fn decode_cp1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else if b < 0xA0 {
                CP1252_HIGH[(b - 0x80) as usize]
            } else {
                b as char
            }
        })
        .collect()
}

pub fn u16le(d: &[u8], o: usize) -> Option<u16> {
    let b = d.get(o..o.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

pub fn i16le(d: &[u8], o: usize) -> Option<i16> {
    u16le(d, o).map(|v| v as i16)
}

pub fn u32le(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn i32le(d: &[u8], o: usize) -> Option<i32> {
    u32le(d, o).map(|v| v as i32)
}

pub fn f32le(d: &[u8], o: usize) -> Option<f32> {
    u32le(d, o).map(f32::from_bits)
}

/// Slice `len` bytes at `offset`, with a readable error.
pub fn slice<'a>(d: &'a [u8], offset: usize, len: usize, what: &str) -> Result<&'a [u8], String> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| format!("{what}: offset overflow"))?;
    d.get(offset..end)
        .ok_or_else(|| format!("{what}: range 0x{offset:X}..0x{end:X} outside {} bytes", d.len()))
}

/// Read a NUL-terminated string starting at `offset`, at most `max` bytes.
pub fn cstr(d: &[u8], offset: usize, max: usize) -> String {
    let end_limit = offset.saturating_add(max).min(d.len());
    let Some(slice) = d.get(offset.min(d.len())..end_limit) else {
        return String::new();
    };
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    decode_cp1252(&slice[..end])
}

/// Four-character tag at `offset`.
pub fn tag(d: &[u8], o: usize) -> Option<[u8; 4]> {
    let b = d.get(o..o + 4)?;
    Some([b[0], b[1], b[2], b[3]])
}

/// Console-friendly tag string.
pub fn tag_str(t: [u8; 4]) -> String {
    t.iter().map(|&b| if b.is_ascii_graphic() { b as char } else { '.' }).collect()
}

/// Read `n` little-endian f32 values.
pub fn f32s(d: &[u8], o: usize, n: usize) -> Option<Vec<f32>> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(f32le(d, o + i * 4)?);
    }
    Some(out)
}
