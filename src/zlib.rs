//! Pure-Rust zlib/DEFLATE (RFC 1950/1951) decoder, Adler-32, CRC-32 and a
//! stored-block zlib writer used by the PNG encoder.
//!
//! The original game links zlib 1.1.4 statically for its `Z2HM` packed files.
//! This module replaces it with an independent implementation so the recomp
//! needs no third-party crates.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZlibError {
    UnexpectedEof,
    BadHeader,
    BadBlockType,
    BadHuffman,
    BadCode,
    BadDistance,
    BadLength,
    TooLarge,
    AdlerMismatch,
}

impl fmt::Display for ZlibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            ZlibError::UnexpectedEof => "unexpected end of stream",
            ZlibError::BadHeader => "bad zlib header",
            ZlibError::BadBlockType => "bad deflate block type",
            ZlibError::BadHuffman => "bad huffman table",
            ZlibError::BadCode => "bad huffman code",
            ZlibError::BadDistance => "bad match distance",
            ZlibError::BadLength => "stored block length mismatch",
            ZlibError::TooLarge => "output larger than the allowed size",
            ZlibError::AdlerMismatch => "adler-32 checksum mismatch",
        };
        f.write_str(text)
    }
}

impl std::error::Error for ZlibError {}

pub fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, buf: 0, bits: 0 }
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, ZlibError> {
        if n == 0 {
            return Ok(0);
        }
        while self.bits < n {
            let byte = *self.data.get(self.pos).ok_or(ZlibError::UnexpectedEof)? as u64;
            self.pos += 1;
            self.buf |= byte << self.bits;
            self.bits += 8;
        }
        let value = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.bits -= n;
        Ok(value)
    }

    fn align_to_byte(&mut self) {
        let drop = self.bits % 8;
        self.buf >>= drop;
        self.bits -= drop;
    }

    fn read_aligned_byte(&mut self) -> Result<u8, ZlibError> {
        if self.bits >= 8 {
            let b = (self.buf & 0xFF) as u8;
            self.buf >>= 8;
            self.bits -= 8;
            Ok(b)
        } else {
            let b = *self.data.get(self.pos).ok_or(ZlibError::UnexpectedEof)?;
            self.pos += 1;
            Ok(b)
        }
    }

    /// Byte offset from the start of the input after `align_to_byte`.
    fn byte_position(&self) -> usize {
        self.pos - (self.bits / 8) as usize
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, ZlibError> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize > 15 {
                return Err(ZlibError::BadHuffman);
            }
            counts[len as usize] += 1;
        }
        counts[0] = 0;

        // Reject over-subscribed code sets.
        let mut left: i32 = 1;
        for len in 1..=15 {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return Err(ZlibError::BadHuffman);
            }
        }

        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let o = offsets[len as usize] as usize;
                if o < symbols.len() {
                    symbols[o] = symbol as u16;
                }
                offsets[len as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, ZlibError> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=15 {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let at = (index + (code - first)) as usize;
                return self.symbols.get(at).copied().ok_or(ZlibError::BadCode);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(ZlibError::BadCode)
    }
}

fn fixed_tables() -> (Huffman, Huffman) {
    let mut lit = [0u8; 288];
    for item in lit.iter_mut().take(144) {
        *item = 8;
    }
    for item in lit.iter_mut().take(256).skip(144) {
        *item = 9;
    }
    for item in lit.iter_mut().take(280).skip(256) {
        *item = 7;
    }
    for item in lit.iter_mut().take(288).skip(280) {
        *item = 8;
    }
    let dist = [5u8; 32];
    (Huffman::new(&lit).expect("fixed literals"), Huffman::new(&dist).expect("fixed distances"))
}

const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn read_dynamic_tables(br: &mut BitReader) -> Result<(Huffman, Huffman), ZlibError> {
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err(ZlibError::BadHuffman);
    }
    let mut cl_lengths = [0u8; 19];
    for &index in CL_ORDER.iter().take(hclen) {
        cl_lengths[index] = br.read_bits(3)? as u8;
    }
    let cl = Huffman::new(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths = vec![0u8; total];
    let mut i = 0usize;
    while i < total {
        let symbol = cl.decode(br)?;
        match symbol {
            0..=15 => {
                lengths[i] = symbol as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err(ZlibError::BadHuffman);
                }
                let prev = lengths[i - 1];
                let repeat = br.read_bits(2)? as usize + 3;
                if i + repeat > total {
                    return Err(ZlibError::BadHuffman);
                }
                for _ in 0..repeat {
                    lengths[i] = prev;
                    i += 1;
                }
            }
            17 => {
                let repeat = br.read_bits(3)? as usize + 3;
                if i + repeat > total {
                    return Err(ZlibError::BadHuffman);
                }
                i += repeat;
            }
            18 => {
                let repeat = br.read_bits(7)? as usize + 11;
                if i + repeat > total {
                    return Err(ZlibError::BadHuffman);
                }
                i += repeat;
            }
            _ => return Err(ZlibError::BadHuffman),
        }
    }

    let lit = Huffman::new(&lengths[..hlit])?;
    let dist = Huffman::new(&lengths[hlit..])?;
    Ok((lit, dist))
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate_codes(
    br: &mut BitReader,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), ZlibError> {
    loop {
        let symbol = lit.decode(br)?;
        if symbol < 256 {
            if out.len() >= max_out {
                return Err(ZlibError::TooLarge);
            }
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Ok(());
        } else {
            let index = (symbol - 257) as usize;
            if index >= LEN_BASE.len() {
                return Err(ZlibError::BadCode);
            }
            let len = LEN_BASE[index] as usize
                + br.read_bits(LEN_EXTRA[index] as u32)? as usize;
            let dindex = dist.decode(br)? as usize;
            if dindex >= DIST_BASE.len() {
                return Err(ZlibError::BadDistance);
            }
            let distance = DIST_BASE[dindex] as usize
                + br.read_bits(DIST_EXTRA[dindex] as u32)? as usize;
            if distance == 0 || distance > out.len() {
                return Err(ZlibError::BadDistance);
            }
            if out.len() + len > max_out {
                return Err(ZlibError::TooLarge);
            }
            for _ in 0..len {
                let byte = out[out.len() - distance];
                out.push(byte);
            }
        }
    }
}

fn inflate_stream(src: &[u8], max_out: usize) -> Result<(Vec<u8>, usize), ZlibError> {
    let mut br = BitReader::new(src);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_to_byte();
                let lo = br.read_aligned_byte()? as u16;
                let hi = br.read_aligned_byte()? as u16;
                let len = lo | (hi << 8);
                let lo2 = br.read_aligned_byte()? as u16;
                let hi2 = br.read_aligned_byte()? as u16;
                let nlen = lo2 | (hi2 << 8);
                if len != !nlen {
                    return Err(ZlibError::BadLength);
                }
                if out.len() + len as usize > max_out {
                    return Err(ZlibError::TooLarge);
                }
                for _ in 0..len {
                    out.push(br.read_aligned_byte()?);
                }
            }
            1 => {
                let (lit, dist) = fixed_tables();
                inflate_codes(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            2 => {
                let (lit, dist) = read_dynamic_tables(&mut br)?;
                inflate_codes(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            _ => return Err(ZlibError::BadBlockType),
        }
        if bfinal != 0 {
            break;
        }
    }
    br.align_to_byte();
    Ok((out, br.byte_position()))
}

/// Decompress a zlib stream (2-byte header, DEFLATE data, Adler-32 trailer).
pub fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, ZlibError> {
    if data.len() < 6 {
        return Err(ZlibError::BadHeader);
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0F != 8 || (cmf >> 4) > 7 {
        return Err(ZlibError::BadHeader);
    }
    if (((cmf as u16) << 8) | flg as u16) % 31 != 0 {
        return Err(ZlibError::BadHeader);
    }
    if flg & 0x20 != 0 {
        return Err(ZlibError::BadHeader); // preset dictionary not supported
    }
    let (out, consumed) = inflate_stream(&data[2..], max_out)?;
    let trailer = 2 + consumed;
    let trailer_bytes = data.get(trailer..trailer + 4).ok_or(ZlibError::UnexpectedEof)?;
    let expected = u32::from_be_bytes([trailer_bytes[0], trailer_bytes[1], trailer_bytes[2], trailer_bytes[3]]);
    if adler32(&out) != expected {
        return Err(ZlibError::AdlerMismatch);
    }
    Ok(out)
}

/// Wrap `data` in a valid zlib stream using only stored (uncompressed) DEFLATE
/// blocks. Used by the PNG writer; no compression is attempted.
pub fn zlib_compress_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.push(0x78);
    out.push(0x01);
    let mut offset = 0usize;
    loop {
        let remaining = data.len() - offset;
        let chunk = remaining.min(65535);
        let last = offset + chunk >= data.len();
        out.push(if last { 1 } else { 0 });
        let len = chunk as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + chunk]);
        offset += chunk;
        if last {
            break;
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adler_and_crc_vectors() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E60398);
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    #[test]
    fn stored_roundtrip() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i * 7 + 3) as u8).collect();
        let comp = zlib_compress_stored(&data);
        let back = zlib_decompress(&comp, data.len() + 1).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn bad_header_rejected() {
        assert_eq!(zlib_decompress(&[0, 0, 0, 0, 0, 0], 10), Err(ZlibError::BadHeader));
    }
}
