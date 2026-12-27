//! Dataset inventory and end-to-end verification against a real game folder.

use crate::container::Z2HM_MAGIC;
use crate::{bik, bsp, col, fsb, glg, grf, gxt, ifp, inst, mdl, mls, pe, script, tex, world};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

pub fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Debug, Default)]
pub struct Inventory {
    pub total_files: usize,
    pub by_extension: BTreeMap<(String, usize), usize>,
    pub packed_z2hm: usize,
}

/// Count files per extension and how many start with the `Z2HM` wrapper.
pub fn inventory(root: &Path) -> Result<Inventory, String> {
    let files = walk_files(root);
    if files.is_empty() {
        return Err(format!("no files under {}", root.display()));
    }
    let mut inv = Inventory { total_files: files.len(), ..Default::default() };
    for path in &files {
        let ext = extension(path);
        let mut head = [0u8; 4];
        let mut n = 0usize;
        if let Ok(mut f) = std::fs::File::open(path) {
            n = f.read(&mut head).unwrap_or(0);
        }
        let packed = n == 4 && head == Z2HM_MAGIC;
        if packed {
            inv.packed_z2hm += 1;
        }
        *inv.by_extension.entry((ext, if packed { 1 } else { 0 })).or_insert(0) += 1;
    }
    Ok(inv)
}

#[derive(Debug, Default)]
pub struct VerifyReport {
    pub lines: Vec<String>,
    pub failures: Vec<String>,
    pub error_count: usize,
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))
}

/// Parse every recognised asset in the folder and report what succeeded.
pub fn verify_game(root: &Path) -> Result<VerifyReport, String> {
    let files = walk_files(root);
    if files.is_empty() {
        return Err(format!("no files under {}", root.display()));
    }
    let mut report = VerifyReport::default();

    // ---- GLG (packed text scripts) -------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut packed = 0usize;
        let mut scripts_ok = 0usize;
        let mut scripts_bad = 0usize;
        let mut records = 0usize;
        let mut levels: Vec<String> = Vec::new();
        let mut level_order: Option<i32> = None;
        for path in files.iter().filter(|p| extension(p) == "glg") {
            total += 1;
            match glg::load_text(path) {
                Ok((text, was_packed)) => {
                    ok += 1;
                    if was_packed {
                        packed += 1;
                    }
                    match script::parse(&text) {
                        Ok(s) => {
                            scripts_ok += 1;
                            records += s.records.len();
                            let script_levels = s.level_list();
                            if !script_levels.is_empty() {
                                levels = script_levels;
                                level_order = s.enable_level_order();
                            }
                        }
                        Err(e) => {
                            scripts_bad += 1;
                            report.failures.push(format!("GLG {}: {e}", path.display()));
                        }
                    }
                }
                Err(e) => report.failures.push(format!("GLG {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "GLG   : {ok}/{total} decoded ({packed} Z2HM), scripts {scripts_ok}/{total} parsed ({records} RECORD blocks, {scripts_bad} errors)"
        ));
        if !levels.is_empty() {
            report.lines.push(format!(
                "        level menu: ENABLE_LEVEL_ORDER={} levels={} [{}]",
                level_order.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                levels.len(),
                levels.join(", ")
            ));
        }
    }

    // ---- GXT (text tables) ---------------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut entries = 0usize;
        for path in files.iter().filter(|p| extension(p) == "gxt") {
            total += 1;
            match read_file(path).and_then(|raw| gxt::Gxt::parse(&raw)) {
                Ok(g) => {
                    ok += 1;
                    entries += g.entries.len();
                }
                Err(e) => report.failures.push(format!("GXT {}: {e}", path.display())),
            }
        }
        report.lines.push(format!("GXT   : {ok}/{total} parsed, {entries} text entries"));
    }

    // ---- TEX (TCDT archives + embedded DDS) ----------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut textures = 0usize;
        let mut formats: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut packed = 0usize;
        for path in files.iter().filter(|p| extension(p) == "tex") {
            total += 1;
            match read_file(path).and_then(|raw| tex::TexArchive::parse(&raw)) {
                Ok(archive) => {
                    ok += 1;
                    if archive.packed {
                        packed += 1;
                    }
                    textures += archive.textures.len();
                    for t in &archive.textures {
                        *formats.entry(t.format_str()).or_insert(0) += 1;
                    }
                }
                Err(e) => report.failures.push(format!("TEX {}: {e}", path.display())),
            }
        }
        let fmt_text: Vec<String> = formats.iter().map(|(k, v)| format!("{k}={v}")).collect();
        report.lines.push(format!(
            "TEX   : {ok}/{total} archives ({packed} Z2HM), {textures} DDS textures [{}]",
            fmt_text.join(", ")
        ));
    }

    // ---- MDL (PMLC models) ---------------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut packed = 0usize;
        let mut entries = 0usize;
        let mut bones = 0usize;
        let mut meshes = 0usize;
        let mut vertices = 0usize;
        let mut triangles = 0usize;
        for path in files.iter().filter(|p| extension(p) == "mdl") {
            total += 1;
            match read_file(path).and_then(|raw| mdl::Mdl::parse(&raw)) {
                Ok(m) => {
                    ok += 1;
                    if m.packed {
                        packed += 1;
                    }
                    entries += m.entries.len();
                    bones += m.bone_count();
                    meshes += m.mesh_count();
                    vertices += m.vertex_count();
                    triangles += m.triangle_count();
                }
                Err(e) => report.failures.push(format!("MDL {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "MDL   : {ok}/{total} models ({packed} Z2HM), {entries} entries, {bones} bones, {meshes} meshes, {vertices} vertices, {triangles} triangles"
        ));
    }

    // ---- INST (entity placement chunks) --------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut entities = 0usize;
        let mut properties = 0usize;
        let mut classes = std::collections::BTreeSet::new();
        let mut insts = std::collections::BTreeSet::new();
        for path in files.iter().filter(|p| {
            extension(p) == "inst"
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("entity_pc.inst"))
                    .unwrap_or(false)
        }) {
            total += 1;
            match read_file(path).and_then(|raw| inst::InstFile::parse(&raw)) {
                Ok(f) => {
                    ok += 1;
                    entities += f.entities.len();
                    for e in &f.entities {
                        properties += e.props.len();
                        classes.insert(e.class_name.clone());
                        insts.insert(e.inst_name.clone());
                    }
                }
                Err(e) => report.failures.push(format!("INST {}: {e}", path.display())),
            }
        }
        if total > 0 {
            report.lines.push(format!(
                "INST  : {ok}/{total} entity_pc.inst files, {entities} placed entities, {properties} properties, {} classes, {} instance types",
                classes.len(),
                insts.len()
            ));
        }
    }

    // ---- IFP (ANCT animation libraries) --------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut animations = 0usize;
        let mut tracks = 0usize;
        let mut frames = 0usize;
        let mut mismatch = 0usize;
        let mut trailing = 0usize;
        for path in files.iter().filter(|p| extension(p) == "ifp") {
            total += 1;
            match read_file(path).and_then(|raw| ifp::IfpFile::parse(&raw)) {
                Ok(f) => {
                    ok += 1;
                    animations += f.animations.len();
                    for a in &f.animations {
                        tracks += a.tracks.len();
                        frames += a.tracks.iter().map(|t| t.frames.len()).sum::<usize>();
                        if !a.chunk_size_matches {
                            mismatch += 1;
                        }
                    }
                    if f.trailing_bytes != 0 {
                        trailing += 1;
                    }
                }
                Err(e) => report.failures.push(format!("IFP {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "IFP   : {ok}/{total} libraries, {animations} animations, {tracks} tracks, {frames} frames, chunk-size mismatches={mismatch}, files with trailing bytes={trailing}"
        ));
    }

    // ---- BSP (DLRW containers) -----------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut relocs = 0usize;
        let mut bad_reloc_files = 0usize;
        let mut size_mismatch = 0usize;
        let mut unsorted = 0usize;
        let mut packed = 0usize;
        let mut geom_ok = 0usize;
        let mut geom_blocks = 0usize;
        let mut geom_vertices = 0usize;
        let mut geom_triangles = 0usize;
        let mut geom_rejected = 0usize;
        for path in files.iter().filter(|p| extension(p) == "bsp") {
            total += 1;
            let raw = match read_file(path) {
                Ok(raw) => raw,
                Err(e) => {
                    report.failures.push(format!("BSP {}: {e}", path.display()));
                    continue;
                }
            };
            match bsp::BspFile::parse(&raw) {
                Ok(b) => {
                    ok += 1;
                    relocs += b.reloc.len();
                    if b.packed {
                        packed += 1;
                    }
                    if !b.reloc_all_in_file {
                        bad_reloc_files += 1;
                        report.failures
                            .push(format!("BSP {}: relocation entries outside file", path.display()));
                    }
                    if !b.declared_size_matches {
                        size_mismatch += 1;
                    }
                    if !b.reloc_sorted {
                        unsorted += 1;
                    }
                    match world::World::parse(&raw) {
                        Ok(w) => {
                            geom_ok += 1;
                            geom_blocks += w.blocks.len();
                            geom_vertices += w.vertex_count();
                            geom_triangles += w.triangle_count();
                            geom_rejected += w.rejected_candidates;
                        }
                        Err(e) => {
                            report.failures.push(format!("WORLD {}: {e}", path.display()))
                        }
                    }
                }
                Err(e) => report.failures.push(format!("BSP {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "BSP   : {ok}/{total} DLRW containers ({packed} Z2HM), {relocs} relocations, invalid-reloc files={bad_reloc_files}, size-mismatch files={size_mismatch}, unsorted tables={unsorted}"
        ));
        report.lines.push(format!(
            "        world geometry: {geom_ok}/{ok} worlds decoded, {geom_blocks} blocks, {geom_vertices} vertices, {geom_triangles} triangles, rejected candidates={geom_rejected}"
        ));
    }

    // ---- FSB (FMOD sound banks: full parse, sample 0 decoded) ----------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut samples = 0usize;
        let mut ima = 0usize;
        let mut other = 0usize;
        let mut decoded = 0usize;
        let mut pcm_samples = 0usize;
        for path in files.iter().filter(|p| extension(p) == "fsb") {
            total += 1;
            match read_file(path) {
                Ok(raw) => match fsb::FsbBank::parse(&raw) {
                    Ok(bank) => {
                        ok += 1;
                        samples += bank.samples.len();
                        for s in &bank.samples {
                            if s.mode & fsb::MODE_IMA_ADPCM != 0 {
                                ima += 1;
                            } else {
                                other += 1;
                            }
                        }
                        // Decode the first sample of every bank to prove the codec path.
                        match bank.decode(&raw, 0) {
                            Ok(pcm) => {
                                decoded += 1;
                                pcm_samples += pcm.len();
                            }
                            Err(e) => report.failures.push(format!(
                                "FSB {} sample 0 ({}): {e}",
                                path.display(), bank.samples.first().map(|s| s.name.as_str()).unwrap_or("")
                            )),
                        }
                    }
                    Err(e) => report.failures.push(format!("FSB {}: {e}", path.display())),
                },
                Err(e) => report.failures.push(format!("FSB {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "FSB   : {ok}/{total} FSB3/FSB4 banks parsed, {samples} samples ({ima} IMA ADPCM, {other} other/pcm), {decoded} first samples decoded to {pcm_samples} PCM samples"
        ));
    }

    // ---- MLS (compiled mission scripts) --------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut scripts = 0usize;
        let mut functions = 0usize;
        let mut goals = 0usize;
        let mut states = 0usize;
        let mut with_source = 0usize;
        for path in files.iter().filter(|p| extension(p) == "mls") {
            total += 1;
            match read_file(path).and_then(|raw| mls::MlsFile::parse(&raw)) {
                Ok(m) => {
                    ok += 1;
                    scripts += m.scripts.len();
                    functions += m.function_count();
                    goals += m.goals.len();
                    states += m.states.len();
                    if m.scripts.iter().any(|s| s.source.is_some()) {
                        with_source += 1;
                    }
                }
                Err(e) => report.failures.push(format!("MLS {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "MLS   : {ok}/{total} mission script files, {scripts} script chunks, {functions} functions, {goals} GOAL* strings, {states} state names, {with_source}/{total} files with original source text (bytecode disassembler, VM not executed)"
        ));
    }

    // ---- COL (collision class entries) ---------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut entries = 0usize;
        let mut declared = 0usize;
        let mut vertices = 0usize;
        let mut faces = 0usize;
        let mut meshes = 0usize;
        for path in files.iter().filter(|p| extension(p) == "col") {
            total += 1;
            match read_file(path).and_then(|raw| col::ColFile::parse(&raw)) {
                Ok(c) => {
                    ok += 1;
                    entries += c.entries.len();
                    declared += c.declared_entries;
                    vertices += c.vertex_count();
                    faces += c.face_count();
                    meshes += c.mesh_entries();
                }
                Err(e) => report.failures.push(format!("COL {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "COL   : {ok}/{total} collision files, {entries} class entries decoded (declared {declared}), {vertices} local vertices and {faces} triangles from {meshes} mesh entries (other entries use another header layout)"
        ));
    }

    // ---- GRF (AI navigation graph) -------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut nodes = 0usize;
        let mut names = 0usize;
        let mut links = 0usize;
        let mut paths = 0usize;
        let mut zones = 0usize;
        for path in files.iter().filter(|p| extension(p) == "grf") {
            total += 1;
            match read_file(path).and_then(|raw| grf::GrfFile::parse(&raw)) {
                Ok(g) => {
                    ok += 1;
                    nodes += g.nodes.len();
                    names += g.names.len();
                    links += g.link_count();
                    paths += g.paths.len();
                    zones += g.zones.len();
                }
                Err(e) => report.failures.push(format!("GRF {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "GRF   : {ok}/{total} AI graphs, {nodes} nodes with positions, {links} links, {paths} named paths, {zones} zones, {names} named points/zones"
        ));
    }

    // ---- BIK (Bink video headers) --------------------------------------
    {
        let mut total = 0usize;
        let mut ok = 0usize;
        let mut frames = 0u64;
        let mut seconds = 0.0f64;
        for path in files.iter().filter(|p| extension(p) == "bik") {
            total += 1;
            let res = (|| -> Result<bik::BikInfo, String> {
                use std::io::Read;
                let mut f = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
                let mut buf = [0u8; 64];
                let n = f.read(&mut buf).map_err(|e| format!("read: {e}"))?;
                bik::BikInfo::parse(&buf[..n])
            })();
            match res {
                Ok(info) => {
                    ok += 1;
                    frames += info.frames as u64;
                    seconds += info.seconds() as f64;
                }
                Err(e) => report.failures.push(format!("BIK {}: {e}", path.display())),
            }
        }
        report.lines.push(format!(
            "BIK   : {ok}/{total} Bink headers parsed, {frames} frames ({seconds:.0} s total); video/audio codec not decoded"
        ));
    }

    // ---- Original executable -------------------------------------------
    {
        let exe = files
            .iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.eq_ignore_ascii_case("Manhunt2.exe")).unwrap_or(false));
        match exe {
            Some(path) => match read_file(path).and_then(|raw| {
                let info = pe::PeInfo::parse(&raw)?;
                let scan = info.scan_functions(&raw);
                Ok((info, scan))
            }) {
                Ok((info, scan)) => {
                    let dlls = info.imports.len();
                    let funcs = info.import_function_count();
                    report.lines.push(format!(
                        "EXE   : PE32 {} build {}, {} sections, {} imports in {} DLLs",
                        info.machine_name(),
                        info.timestamp_string(),
                        info.sections.len(),
                        funcs,
                        dlls
                    ));
                    if let Some(s) = scan {
                        report.lines.push(format!(
                            "        .text {} bytes: {} frame prologues, {} direct call targets -> ~{} function starts (reference inventory: 16,234)"
                            , s.text_size, s.prologue_hits, s.call_targets, s.estimated_functions
                        ));
                    }
                }
                Err(e) => report.failures.push(format!("EXE {}: {e}", path.display())),
            },
            None => report.lines.push("EXE   : Manhunt2.exe not found in this folder".to_string()),
        }
    }

    report.error_count = report.failures.len();
    Ok(report)
}
