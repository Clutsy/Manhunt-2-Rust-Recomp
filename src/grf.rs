//! `mapai_pc.grf`: AI navigation graph of a level.
//!
//! Layout (verified on A01, 1,093 nodes):
//! - header: `GNIA`, u32 version (1), u32 node count, u32 (unused).
//! - node records, one per declared node:
//!   `label` C string padded to 4 bytes with `'p'`, u32 kind, 4 floats
//!   (world x, y-up height, z, weight 0.5), `name` C string padded with `'p'`,
//!   u32 a, u32 b, then the link list.
//!   When `a == 0, b == 0`: u32 link count, then that many 12-byte links
//!   `{u32 destination node index, u32 cost, u32 flags}`.
//!   When `a == 0, b == 1` (10 multi-floor nodes in A01): two extra u32
//!   (count, height band), then links until the padding zeros.
//!   Every node ends with two or three zero u32 words.
//! - u32 path count, then paths: `name` C string padded with `'p'`, u32 node
//!   count, that many u32 node indices.
//! - zone names (C strings padded with `'p'`) up to the end of the file.
//!
//! Node coordinates are Y-up world coordinates (same frame as DLRW), so the
//! links can drive hunter navigation directly.

use crate::binio::decode_cp1252;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrfLink {
    pub to: u32,
    pub cost: u32,
    pub flags: u32,
}

#[derive(Debug, Clone)]
pub struct GrfNode {
    pub label: String,
    pub kind: u32,
    pub pos: [f32; 3],
    pub weight: f32,
    pub name: String,
    pub links: Vec<GrfLink>,
    /// Extra header words of `b == 1` nodes (count, height band), else `[0, 0]`.
    pub extra: [u32; 2],
}

#[derive(Debug, Clone)]
pub struct GrfPath {
    pub name: String,
    pub nodes: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct GrfFile {
    pub version: u32,
    pub declared_nodes: u32,
    pub nodes: Vec<GrfNode>,
    pub paths: Vec<GrfPath>,
    pub zones: Vec<String>,
    /// Named graph points and zone names (e.g. `HUNTERHOME`, `MELEENODE`).
    pub names: Vec<String>,
}

fn u32le(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn f32le(d: &[u8], o: usize) -> Option<f32> {
    d.get(o..o + 4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Read a C string padded to a 4-byte boundary with `'p'` (0x70).
fn rd_name(d: &[u8], pos: usize, max: usize) -> Option<(String, usize)> {
    let mut p = pos;
    while p < d.len() && p - pos < max && d[p] != 0 {
        p += 1;
    }
    if p >= d.len() || d[p] != 0 {
        return None;
    }
    let name = decode_cp1252(&d[pos..p]);
    p += 1;
    while p % 4 != 0 {
        if p >= d.len() || d[p] != b'p' {
            return None;
        }
        p += 1;
    }
    Some((name, p))
}

struct NodeHead {
    label: String,
    kind: u32,
    pos: [f32; 3],
    weight: f32,
    name: String,
    /// Offset of the `a, b` words after the second name.
    p2: usize,
    a: u32,
    b: u32,
}

/// Parse everything up to the link block: label, kind, position, name, a, b.
fn parse_head(d: &[u8], pos: usize) -> Option<NodeHead> {
    let (label, p1) = rd_name(d, pos, 12)?;
    if label.is_empty() || label.len() > 8 || !label.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    if p1 + 20 > d.len() {
        return None;
    }
    let kind = u32le(d, p1)?;
    let x = f32le(d, p1 + 4)?;
    let y = f32le(d, p1 + 8)?;
    let z = f32le(d, p1 + 12)?;
    let w4 = f32le(d, p1 + 16)?;
    if ![x, y, z].iter().all(|v| v.is_finite() && v.abs() < 1e5) {
        return None;
    }
    if !(w4 == 0.0 || w4 == 0.5 || w4 == 1.0 || w4 == 2.0) {
        return None;
    }
    let (name, p2) = rd_name(d, p1 + 20, 48)?;
    let a = u32le(d, p2)?;
    let b = u32le(d, p2 + 4)?;
    if a > 1 || b > 1 || (a == 1 && b == 1) {
        return None;
    }
    Some(NodeHead { label, kind, pos: [x, y, z], weight: w4, name, p2, a, b })
}

/// Collect link triples `{u32 to, u32 cost, u32 flags}` from a raw region.
fn scan_links(d: &[u8], start: usize, end: usize, declared: u32) -> Vec<GrfLink> {
    let mut links = Vec::new();
    let mut q = start;
    while q + 12 <= end && links.len() < 300 {
        let (x, y, z) = (u32le(d, q).unwrap_or(u32::MAX), u32le(d, q + 4).unwrap_or(u32::MAX), u32le(d, q + 8).unwrap_or(u32::MAX));
        if x < declared && y <= 16 && z <= 16 && !(x == 0 && y == 0 && z == 0) {
            links.push(GrfLink { to: x, cost: y, flags: z });
            q += 12;
        } else {
            q += 4;
        }
    }
    links
}

/// Parse the tail after the last node: u32 path count, paths (name, count,
/// node indices), u32 zone count, zone names. Succeeds only when the tail
/// consumes the whole rest of the file (zero padding allowed at the end).
fn parse_tail(raw: &[u8], start: usize) -> Option<(Vec<GrfPath>, Vec<String>)> {
    let mut pos = start;
    let path_count = u32le(raw, pos)? as usize;
    pos += 4;
    if path_count > 4096 {
        return None;
    }
    let mut paths = Vec::with_capacity(path_count);
    for _ in 0..path_count {
        let (name, p) = rd_name(raw, pos, 48)?;
        let cnt = u32le(raw, p)? as usize;
        if cnt > 100_000 || p + 4 + cnt * 4 > raw.len() {
            return None;
        }
        let mut nodes = Vec::with_capacity(cnt);
        for k in 0..cnt {
            nodes.push(u32le(raw, p + 4 + k * 4)?);
        }
        paths.push(GrfPath { name, nodes });
        pos = p + 4 + cnt * 4;
    }
    let zone_count = u32le(raw, pos)? as usize;
    pos += 4;
    if zone_count > 4096 {
        return None;
    }
    let mut zones = Vec::with_capacity(zone_count);
    for _ in 0..zone_count {
        let (name, p) = rd_name(raw, pos, 48)?;
        if !name.is_empty() {
            zones.push(name);
        }
        pos = p;
    }
    if raw[pos..].iter().all(|&b| b == 0) {
        Some((paths, zones))
    } else {
        None
    }
}

impl GrfFile {
    pub fn parse(raw: &[u8]) -> Result<GrfFile, String> {
        if raw.len() < 16 || &raw[0..4] != b"GNIA" {
            return Err("missing GNIA header".into());
        }
        let version = u32le(raw, 4).unwrap_or(0);
        let declared_nodes = u32le(raw, 8).unwrap_or(0);
        if declared_nodes == 0 || declared_nodes > 1_000_000 {
            return Err(format!("unreasonable GRF node count {declared_nodes}"));
        }
        let declared = declared_nodes as usize;
        let mut file = GrfFile { version, declared_nodes, ..Default::default() };
        let mut pos = 12usize;
        while file.nodes.len() < declared {
            let head = parse_head(raw, pos)
                .ok_or_else(|| format!("GRF node {} at 0x{pos:X} not decoded", file.nodes.len()))?;
            let mut node = GrfNode {
                label: head.label.clone(),
                kind: head.kind,
                pos: head.pos,
                weight: head.weight,
                name: head.name.clone(),
                links: Vec::new(),
                extra: [0, 0],
            };
            let is_last = file.nodes.len() + 1 == declared;
            if head.b == 0 {
                let cnt = u32le(raw, head.p2 + 8).ok_or("truncated GRF link count")? as usize;
                if cnt > 200 {
                    return Err(format!("GRF node {} has {cnt} links", file.nodes.len()));
                }
                let q = head.p2 + 12 + cnt * 12;
                if q > raw.len() {
                    return Err(format!("GRF node {} link list outside file", file.nodes.len()));
                }
                // The count is exact: read every 12-byte link record as-is.
                for k in 0..cnt {
                    let o = head.p2 + 12 + k * 12;
                    node.links.push(GrfLink {
                        to: u32le(raw, o).unwrap_or(0),
                        cost: u32le(raw, o + 4).unwrap_or(0),
                        flags: u32le(raw, o + 8).unwrap_or(0),
                    });
                }
                file.nodes.push(node);
                if is_last {
                    pos = q;
                    break;
                }
                // Node padding: 2 or 3 (rarely more) zero words before the next node.
                let mut next = None;
                for k in 2..=6usize {
                    let c = q + 4 * k;
                    if c < raw.len() && parse_head(raw, c).is_some() {
                        next = Some(c);
                        break;
                    }
                }
                pos = next.ok_or_else(|| format!("GRF node {} at 0x{pos:X} has no successor", file.nodes.len() - 1))?;
            } else {
                // b == 1 nodes (multi-floor / portal nodes): two extra u32 then
                // a link list without a reliable count. Find the next node
                // header and collect links from the raw region before it.
                let w1 = u32le(raw, head.p2 + 8).unwrap_or(0);
                let w2 = u32le(raw, head.p2 + 12).unwrap_or(0);
                node.extra = [w1, w2];
                let mut c = head.p2 + 16;
                let mut next = None;
                while c + 16 <= raw.len() {
                    if parse_head(raw, c).is_some() {
                        next = Some(c);
                        break;
                    }
                    c += 4;
                }
                let end = next.unwrap_or(raw.len());
                node.links = scan_links(raw, head.p2 + 16, end, declared_nodes);
                file.nodes.push(node);
                match next {
                    Some(c) if !is_last => pos = c,
                    Some(c) => {
                        pos = c;
                        break;
                    }
                    None if is_last => {
                        pos = end;
                        break;
                    }
                    None => return Err(format!("GRF node {} at 0x{pos:X} has no successor", file.nodes.len() - 1)),
                }
            }
        }
        if file.nodes.len() != declared {
            return Err(format!("declared {declared} GRF nodes, decoded {}", file.nodes.len()));
        }
        // The last node ends with 2..6 zero padding words before the tail
        // (u32 path count, paths, u32 zone count, zone names). Try each
        // candidate start and keep the one that consumes the rest of the file.
        let mut tail_ok = false;
        for k in 0..=8usize {
            let c = pos + 4 * k;
            if c <= raw.len() {
                if let Some((paths, zones)) = parse_tail(raw, c) {
                    file.paths = paths;
                    file.zones = zones;
                    tail_ok = true;
                    break;
                }
            }
        }
        if !tail_ok {
            return Err(format!("GRF tail (paths/zones) at 0x{pos:X} not decoded"));
        }
        file.names = file.nodes.iter().filter(|n| !n.name.is_empty()).map(|n| n.name.clone()).collect();
        for z in &file.zones {
            if !file.names.iter().any(|n| n == z) {
                file.names.push(z.clone());
            }
        }
        Ok(file)
    }

    pub fn link_count(&self) -> usize {
        self.nodes.iter().map(|n| n.links.len()).sum()
    }

    /// Closest node to a world point (XZ distance, slight penalty for height).
    pub fn nearest_node(&self, p: [f32; 3]) -> Option<usize> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let dx = n.pos[0] - p[0];
                let dz = n.pos[2] - p[2];
                let dy = n.pos[1] - p[1];
                (i, dx * dx + dz * dz + 0.25 * dy * dy)
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
    }

    /// Shortest path (breadth-first over the node links, treated as
    /// undirected) from `from` to `to`, inclusive. Returns `None` when the
    /// target is in another connected component.
    pub fn find_path(&self, from: usize, to: usize) -> Option<Vec<usize>> {
        let n = self.nodes.len();
        if from >= n || to >= n {
            return None;
        }
        if from == to {
            return Some(vec![from]);
        }
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, node) in self.nodes.iter().enumerate() {
            for l in &node.links {
                let t = l.to as usize;
                if t < n {
                    adj[i].push(t);
                    adj[t].push(i);
                }
            }
        }
        let mut prev = vec![usize::MAX; n];
        let mut queue = VecDeque::new();
        prev[from] = from;
        queue.push_back(from);
        while let Some(cur) = queue.pop_front() {
            for &t in &adj[cur] {
                if prev[t] == usize::MAX {
                    prev[t] = cur;
                    if t == to {
                        let mut path = vec![to];
                        let mut c = cur;
                        while c != from {
                            path.push(c);
                            c = prev[c];
                        }
                        path.push(from);
                        path.reverse();
                        return Some(path);
                    }
                    queue.push_back(t);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retail_a01_ai_graph() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/mapai_pc.grf") else { return };
        let grf = GrfFile::parse(&raw).expect("A01 grf");
        assert_eq!(grf.version, 1);
        assert_eq!(grf.declared_nodes, 1093);
        assert_eq!(grf.nodes.len(), 1093);
        assert!(grf.names.iter().any(|n| n == "HUNTERHOME"), "names {:?}", &grf.names[..grf.names.len().min(10)]);
        assert!(grf.names.len() >= 50, "names {}", grf.names.len());
        assert!(grf.link_count() > 1000, "links {}", grf.link_count());
        let home = grf.nodes.iter().position(|n| n.name == "HUNTERHOME").expect("HUNTERHOME node");
        assert!(grf.nodes[home].links.len() >= 2, "HUNTERHOME links");
        assert!(grf.nodes[home].pos[1].is_finite());
        // The player spawn (-44.77, 0, 9.30) has a graph node within a few metres.
        let start = grf.nearest_node([-44.77, 0.0, 9.30]).expect("nearest node");
        let d = {
            let p = grf.nodes[start].pos;
            ((p[0] + 44.77).powi(2) + (p[2] - 9.30).powi(2)).sqrt()
        };
        assert!(d < 3.0, "nearest node to spawn is {d:.2} m away");
        assert!(!grf.paths.is_empty(), "named paths");
        assert!(!grf.zones.is_empty(), "zone names");
    }

    #[test]
    fn parses_every_retail_grf_file() {
        let Ok(rd) = std::fs::read_dir("Manhunt2/levels") else { return };
        let mut files = 0usize;
        for ent in rd.flatten() {
            let p = ent.path().join("mapai_pc.grf");
            let Ok(raw) = std::fs::read(&p) else { continue };
            let grf = GrfFile::parse(&raw).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            assert_eq!(grf.nodes.len(), grf.declared_nodes as usize, "{}", p.display());
            files += 1;
        }
        assert!(files >= 16, "GRF files {files}");
    }

    #[test]
    fn finds_a_path_between_graph_nodes() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/mapai_pc.grf") else { return };
        let grf = GrfFile::parse(&raw).expect("A01 grf");
        let start = grf.nearest_node([-44.77, 0.0, 9.30]).expect("start node");
        let mut found = 0usize;
        for target in 0..grf.nodes.len() {
            if grf.find_path(start, target).is_some() {
                found += 1;
            }
        }
        assert!(found > 850, "reachable nodes {found}/{}", grf.nodes.len());
    }
}
