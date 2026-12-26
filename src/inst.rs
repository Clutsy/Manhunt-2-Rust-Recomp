//! `entity_pc.inst` entity placement files.
//!
//! The file is a container: `u32` chunk count, `count` chunk sizes (`u32`),
//! then the chunks concatenated (the sizes sum exactly to the remaining
//! bytes). Each chunk describes one placed entity:
//! - C string class name (matches the root bone name of a model entry);
//! - C string resource name;
//! - padding to a 4-byte boundary with `'p'` (0x70) bytes;
//! - `f32[3]` position and `f32[4]` rotation quaternion (x, y, z, w) in a
//!   Z-up frame;
//! - C string instance type (e.g. `Base_Inst`, `Door_Inst`, `Hunter_Inst`);
//! - padding to 4 bytes;
//! - 12-byte property records: `u32` name hash, 4-byte type tag
//!   (`int\0`, `flo\0`, `boo\0`, `str\0`) and the value. `int`/`flo`/`boo`
//!   store 4 bytes; `str` stores a C string padded to 4 bytes.

use crate::binio::{decode_cp1252, f32le, i32le, u32le};

#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    Int(i32),
    Float(f32),
    Bool(bool),
    Str(String),
}

#[derive(Debug, Clone)]
pub struct Property {
    pub id: u32,
    pub value: PropertyValue,
}

#[derive(Debug, Clone)]
pub struct Entity {
    /// Class / model name (chunk start), e.g. `asy_bodB`, `player`.
    pub class_name: String,
    /// Resource name, e.g. `pplayer(player)`.
    pub resource: String,
    /// Position in INST space: x, y, z-up.
    pub pos: [f32; 3],
    /// Rotation quaternion (x, y, z, w) in INST space.
    pub quat: [f32; 4],
    /// Instance type, e.g. `Base_Inst`, `Door_Inst`.
    pub inst_name: String,
    pub props: Vec<Property>,
}

impl Entity {
    /// Convert the INST position to the Y-up world frame used by DLRW.
    pub fn world_pos(&self) -> [f32; 3] {
        [self.pos[0], self.pos[2], -self.pos[1]]
    }
}

#[derive(Debug, Clone)]
pub struct InstFile {
    pub entities: Vec<Entity>,
}

fn align4(p: usize) -> usize {
    (p + 3) & !3
}

fn read_cstr(chunk: &[u8], pos: &mut usize, what: &str) -> Result<String, String> {
    let start = *pos;
    let rest = chunk
        .get(start..)
        .ok_or_else(|| format!("{what}: offset 0x{start:X} outside chunk"))?;
    let len = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| format!("{what}: unterminated string at 0x{start:X}"))?;
    *pos = start + len + 1;
    Ok(decode_cp1252(&chunk[start..start + len]))
}

fn parse_chunk(chunk: &[u8], index: usize) -> Result<Entity, String> {
    let mut p = 0usize;
    let class_name = read_cstr(chunk, &mut p, "class name")?;
    let resource = read_cstr(chunk, &mut p, "resource name")?;
    p = align4(p);
    if p + 12 + 16 > chunk.len() {
        return Err(format!("chunk {index}: header truncated at 0x{p:X}"));
    }
    let pos = [
        f32le(chunk, p).unwrap(),
        f32le(chunk, p + 4).unwrap(),
        f32le(chunk, p + 8).unwrap(),
    ];
    let quat = [
        f32le(chunk, p + 12).unwrap(),
        f32le(chunk, p + 16).unwrap(),
        f32le(chunk, p + 20).unwrap(),
        f32le(chunk, p + 24).unwrap(),
    ];
    if !pos.iter().all(|v| v.is_finite()) || !quat.iter().all(|v| v.is_finite()) {
        return Err(format!("chunk {index}: non-finite transform for {class_name:?}"));
    }
    p += 28;
    if p == chunk.len() {
        // Short chunks end right after the quaternion: no instance name, no
        // properties (e.g. `mirror`, `dead_staff` in A01).
        return Ok(Entity {
            class_name,
            resource,
            pos,
            quat,
            inst_name: String::new(),
            props: Vec::new(),
        });
    }
    let inst_name = read_cstr(chunk, &mut p, "instance name")?;
    p = align4(p);
    if p > chunk.len() {
        return Err(format!("chunk {index}: padding past chunk end"));
    }
    let mut props = Vec::new();
    while p < chunk.len() {
        if p + 8 > chunk.len() {
            return Err(format!("chunk {index}: truncated property at 0x{p:X}"));
        }
        let id = u32le(chunk, p).unwrap();
        let tag = &chunk[p + 4..p + 8];
        p += 8;
        let value = match tag {
            b"int\0" => {
                let v = i32le(chunk, p).ok_or_else(|| format!("chunk {index}: int value truncated"))?;
                p += 4;
                PropertyValue::Int(v)
            }
            b"flo\0" => {
                let v = f32le(chunk, p).ok_or_else(|| format!("chunk {index}: float value truncated"))?;
                p += 4;
                PropertyValue::Float(v)
            }
            b"boo\0" => {
                let v = u32le(chunk, p).ok_or_else(|| format!("chunk {index}: bool value truncated"))?;
                p += 4;
                PropertyValue::Bool(v != 0)
            }
            b"str\0" => {
                let s = read_cstr(chunk, &mut p, "string value")?;
                p = align4(p);
                if p > chunk.len() {
                    return Err(format!("chunk {index}: string padding past chunk end"));
                }
                PropertyValue::Str(s)
            }
            other => {
                return Err(format!(
                    "chunk {index}: unknown property type {:?}",
                    decode_cp1252(other)
                ))
            }
        };
        props.push(Property { id, value });
    }
    Ok(Entity { class_name, resource, pos, quat, inst_name, props })
}

impl InstFile {
    pub fn parse(raw: &[u8]) -> Result<InstFile, String> {
        let count = u32le(raw, 0).ok_or("INST: truncated chunk count")? as usize;
        if count == 0 || count > 200_000 {
            return Err(format!("INST: unreasonable chunk count {count}"));
        }
        let table_end = 4usize
            .checked_add(count * 4)
            .ok_or("INST: chunk table overflow")?;
        if table_end > raw.len() {
            return Err(format!(
                "INST: chunk table ({count} entries) ends outside {} bytes",
                raw.len()
            ));
        }
        let mut sizes = Vec::with_capacity(count);
        let mut total = 0usize;
        for i in 0..count {
            let size = u32le(raw, 4 + i * 4).unwrap() as usize;
            total = total.checked_add(size).ok_or("INST: size sum overflow")?;
            sizes.push(size);
        }
        if table_end + total != raw.len() {
            return Err(format!(
                "INST: chunk sizes sum to {total}, file has {} payload bytes",
                raw.len() - table_end
            ));
        }
        let mut entities = Vec::with_capacity(count);
        let mut offset = table_end;
        for (i, size) in sizes.into_iter().enumerate() {
            let chunk = &raw[offset..offset + size];
            offset += size;
            entities.push(parse_chunk(chunk, i)?);
        }
        Ok(InstFile { entities })
    }

    pub fn find_class(&self, class_name: &str) -> Option<&Entity> {
        self.entities
            .iter()
            .find(|e| e.class_name.eq_ignore_ascii_case(class_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    fn build_chunk() -> Vec<u8> {
        let mut c = Vec::new();
        put_str(&mut c, "prop");
        put_str(&mut c, "pprop01");
        while c.len() % 4 != 0 {
            c.push(0x70);
        }
        for v in [12.5f32, -3.0, 4.0] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        for v in [0.0f32, 0.0, 0.0, 1.0] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        put_str(&mut c, "Base_Inst");
        while c.len() % 4 != 0 {
            c.push(0x70);
        }
        // int
        c.extend_from_slice(&0x0028d4bcu32.to_le_bytes());
        c.extend_from_slice(b"int\0");
        c.extend_from_slice(&100i32.to_le_bytes());
        // float
        c.extend_from_slice(&0x00014dbfu32.to_le_bytes());
        c.extend_from_slice(b"flo\0");
        c.extend_from_slice(&1.5f32.to_le_bytes());
        // bool
        c.extend_from_slice(&0xd9b0bdecu32.to_le_bytes());
        c.extend_from_slice(b"boo\0");
        c.extend_from_slice(&1u32.to_le_bytes());
        // string ("hello" 6 bytes with NUL -> 2 padding bytes)
        c.extend_from_slice(&0xe9c7a64eu32.to_le_bytes());
        c.extend_from_slice(b"str\0");
        put_str(&mut c, "hello");
        while c.len() % 4 != 0 {
            c.push(0x70);
        }
        c
    }

    #[test]
    fn parses_entity_chunk_with_all_property_types() {
        let chunk = build_chunk();
        let mut file = Vec::new();
        file.extend_from_slice(&1u32.to_le_bytes());
        file.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        file.extend_from_slice(&chunk);
        let inst = InstFile::parse(&file).expect("parse");
        assert_eq!(inst.entities.len(), 1);
        let e = &inst.entities[0];
        assert_eq!(e.class_name, "prop");
        assert_eq!(e.resource, "pprop01");
        assert_eq!(e.pos, [12.5, -3.0, 4.0]);
        assert_eq!(e.quat, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(e.inst_name, "Base_Inst");
        assert_eq!(e.world_pos(), [12.5, 4.0, 3.0]);
        assert_eq!(e.props.len(), 4);
        assert_eq!(e.props[0].value, PropertyValue::Int(100));
        assert_eq!(e.props[1].value, PropertyValue::Float(1.5));
        assert_eq!(e.props[2].value, PropertyValue::Bool(true));
        assert_eq!(e.props[3].value, PropertyValue::Str("hello".into()));
    }

    #[test]
    fn rejects_bad_container() {
        assert!(InstFile::parse(b"").is_err());
        assert!(InstFile::parse(&[0, 0, 0, 0]).is_err());
        let mut bad = Vec::new();
        bad.extend_from_slice(&2u32.to_le_bytes());
        bad.extend_from_slice(&8u32.to_le_bytes());
        bad.extend_from_slice(&8u32.to_le_bytes());
        bad.extend_from_slice(&[0u8; 10]);
        assert!(InstFile::parse(&bad).is_err());
    }

    #[test]
    fn parses_retail_a01_when_present() {
        let path = "Manhunt2/levels/A01_Escape_Asylum/entity_pc.inst";
        let Ok(raw) = std::fs::read(path) else { return };
        let inst = InstFile::parse(&raw).expect("A01 entity_pc.inst");
        assert_eq!(inst.entities.len(), 629);
        let player = inst.find_class("player").expect("player entity");
        assert_eq!(player.inst_name, "Player_Inst");
        assert_eq!(player.props.len(), 4);
        let named = inst.entities.iter().filter(|e| !e.inst_name.is_empty()).count();
        assert!(named > 500, "only {named} named instances");
        assert!(inst.entities.iter().any(|e| e.inst_name == "Base_Inst"));
    }
}
