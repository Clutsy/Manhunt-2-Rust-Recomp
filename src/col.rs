//! `collisions_pc.col`: per-class collision meshes in local space.
//!
//! Layout (validated on A01): `u32` entry count, then entries. Each entry
//! starts with a C string class name padded to 4 bytes with `'p'` (0x70),
//! followed by a bounding sphere (4 floats: centre xyz + radius), 40 bytes of
//! header fields, `u32` vertex count and `vertex count` x 3 floats of local
//! collision vertices. After the vertices: `u32` face count, then `face count`
//! triangles of 3 x `u32` vertex indices.
//!
//! Some entries use another header layout (character capsules such as `hunter`
//! and `player`, state volumes such as `crouch`/`climb`, a few props): their
//! vertex count is not at +0x34, so they keep no vertices or faces and only
//! their raw byte length is recorded (65/100 standard entries in A01).

#[derive(Debug, Clone)]
pub struct ColEntry {
    pub name: String,
    pub centre: [f32; 3],
    pub radius: f32,
    pub vertices: Vec<[f32; 3]>,
    pub faces: Vec<[u32; 3]>,
    pub raw_len: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ColFile {
    pub declared_entries: usize,
    pub entries: Vec<ColEntry>,
}

fn u32le(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn f32le(d: &[u8], o: usize) -> Option<f32> {
    d.get(o..o + 4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'(' | b')' | b' ')
}

/// Check whether a valid entry name starts at `off`; returns `(name, aligned_end)`.
fn probe_name(d: &[u8], off: usize) -> Option<(String, usize)> {
    if off > 4 && name_char(d[off - 1]) {
        return None;
    }
    let first = *d.get(off)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut len = 0usize;
    while off + len < d.len() && len <= 48 {
        let b = d[off + len];
        if b == 0 {
            break;
        }
        if !name_char(b) {
            return None;
        }
        len += 1;
    }
    if len < 3 || off + len >= d.len() || d[off + len] != 0 {
        return None;
    }
    let end = off + len + 1;
    let aligned = (end + 3) & !3;
    if aligned > d.len() {
        return None;
    }
    if aligned != end && !d[end..aligned].iter().all(|&b| b == b'p') {
        return None;
    }
    Some((crate::binio::decode_cp1252(&d[off..off + len]), aligned))
}

impl ColFile {
    pub fn parse(raw: &[u8]) -> Result<ColFile, String> {
        if raw.len() < 8 {
            return Err("COL header truncated".into());
        }
        let count = u32le(raw, 0).unwrap_or(0) as usize;
        if count == 0 || count > 100_000 {
            return Err(format!("unreasonable COL entry count {count}"));
        }
        // Entry starts: valid class name (padded with 'p') + finite bounding sphere.
        let mut starts: Vec<(usize, String, usize)> = Vec::new();
        let mut i = 4usize;
        while i + 24 < raw.len() {
            if let Some((name, aligned)) = probe_name(raw, i) {
                let centre = [
                    f32le(raw, aligned).unwrap_or(f32::NAN),
                    f32le(raw, aligned + 4).unwrap_or(f32::NAN),
                    f32le(raw, aligned + 8).unwrap_or(f32::NAN),
                ];
                let radius = f32le(raw, aligned + 12).unwrap_or(f32::NAN);
                let ok = centre.iter().all(|v| v.is_finite() && v.abs() < 10_000.0)
                    && radius.is_finite()
                    && (0.0..10_000.0).contains(&radius);
                if ok {
                    starts.push((i, name, aligned));
                }
            }
            i += 1;
        }
        let mut entries = Vec::with_capacity(starts.len());
        for (idx, (off, name, aligned)) in starts.iter().enumerate() {
            let off = *off;
            let aligned = *aligned;
            let next = starts.get(idx + 1).map(|s| s.0).unwrap_or(raw.len());
            let centre = [
                f32le(raw, aligned).unwrap_or(0.0),
                f32le(raw, aligned + 4).unwrap_or(0.0),
                f32le(raw, aligned + 8).unwrap_or(0.0),
            ];
            let radius = f32le(raw, aligned + 12).unwrap_or(0.0);
            let vstart = aligned + 0x38;
            let vcount = u32le(raw, aligned + 0x34).unwrap_or(0) as usize;
            let mut vertices = Vec::new();
            let mut faces: Vec<[u32; 3]> = Vec::new();
            if vcount > 0 && vcount <= 4096 && vstart + vcount * 12 <= next {
                for k in 0..vcount {
                    let o = vstart + k * 12;
                    vertices.push([
                        f32le(raw, o).unwrap_or(0.0),
                        f32le(raw, o + 4).unwrap_or(0.0),
                        f32le(raw, o + 8).unwrap_or(0.0),
                    ]);
                }
                let fstart = vstart + vcount * 12;
                if fstart + 4 <= next {
                    let fc = u32le(raw, fstart).unwrap_or(0) as usize;
                    if fc > 0 && fc <= 65_536 && fstart + 4 + fc * 12 <= next {
                        let mut tris = Vec::with_capacity(fc);
                        let mut valid = true;
                        for k in 0..fc {
                            let o = fstart + 4 + k * 12;
                            let tri = [
                                u32le(raw, o).unwrap_or(u32::MAX),
                                u32le(raw, o + 4).unwrap_or(u32::MAX),
                                u32le(raw, o + 8).unwrap_or(u32::MAX),
                            ];
                            if tri.iter().any(|&i| i as usize >= vcount) {
                                valid = false;
                                break;
                            }
                            tris.push(tri);
                        }
                        if valid {
                            faces = tris;
                        }
                    }
                }
            }
            entries.push(ColEntry { name: name.clone(), centre, radius, vertices, faces, raw_len: next.saturating_sub(off) });
        }
        if entries.is_empty() {
            return Err("no COL entries decoded".into());
        }
        Ok(ColFile { declared_entries: count, entries })
    }

    pub fn vertex_count(&self) -> usize {
        self.entries.iter().map(|e| e.vertices.len()).sum()
    }

    pub fn face_count(&self) -> usize {
        self.entries.iter().map(|e| e.faces.len()).sum()
    }

    /// Number of entries that decoded vertices (standard header layout).
    pub fn mesh_entries(&self) -> usize {
        self.entries.iter().filter(|e| !e.vertices.is_empty()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retail_a01_collisions() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/collisions_pc.col") else { return };
        let col = ColFile::parse(&raw).expect("A01 col");
        assert_eq!(col.declared_entries, 100);
        assert_eq!(col.entries.len(), col.declared_entries, "all entries found");
        let first = &col.entries[0];
        assert_eq!(first.name, "A01_BurntPile");
        assert!((first.radius - 0.6896).abs() < 0.01, "radius {}", first.radius);
        assert_eq!(first.vertices.len(), 8, "first entry vertices");
        assert_eq!(first.faces.len(), 12, "first entry faces");
        let elevator = col.entries.iter().find(|e| e.name == "A01_dead_elevator").expect("dead elevator");
        assert_eq!(elevator.vertices.len(), 46);
        assert_eq!(elevator.faces.len(), 69);
        assert!(elevator.faces.iter().all(|f| f.iter().all(|&i| (i as usize) < 46)));
        assert!(col.entries.iter().any(|e| e.name.eq_ignore_ascii_case("asylum_cell_col")));
        assert!(col.entries.iter().any(|e| e.name == "hunter"));
        assert_eq!(col.vertex_count(), 606, "A01 collision vertices");
        assert_eq!(col.face_count(), 938, "A01 collision faces");
        assert_eq!(col.mesh_entries(), 50, "A01 entries with vertices");
    }
}
