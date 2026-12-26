//! `mh2recomp` command line tool.

use manhunt2_recomp::{bsp, fsb, glg, gxt, ifp, mdl, pe, png, recomp, scan, script, tex};
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

fn usage() -> &'static str {
    "mh2recomp — Manhunt 2 Rust recompilation toolkit

USAGE:
  mh2recomp scan <game_dir>            inventory by extension and Z2HM packing
  mh2recomp verify <game_dir>          parse every asset and report the totals
  mh2recomp glg <file.glg> [--limit N] unpack and print a text script
  mh2recomp script <file.glg>          parse a text script (RECORD blocks, LEVEL list)
  mh2recomp gxt <file.gxt> [--grep S]  list text-table entries
  mh2recomp tex <file.tex> list        list textures
  mh2recomp tex <file.tex> extract <out_dir>        write embedded .dds files
  mh2recomp tex <file.tex> png <name|index> <out.png>  decode DXT to PNG
  mh2recomp mdl <file.mdl> info        models, bones, meshes, materials
  mh2recomp mdl <file.mdl> obj <out.obj> [entry_index] [--raw]
  mh2recomp ifp <file.ifp>             list animations and tracks
  mh2recomp bsp <file.bsp>             DLRW container report
  mh2recomp fsb <file.fsb>             FSB3/FSB4 bank header and sample names
  mh2recomp exe <Manhunt2.exe> [--imports]  PE sections, imports, function inventory
  mh2recomp recomp                     progress of the Rust recompilation
"
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    }
    let result = match args[0].as_str() {
        "scan" => cmd_scan(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "glg" => cmd_glg(&args[1..]),
        "script" => cmd_script(&args[1..]),
        "gxt" => cmd_gxt(&args[1..]),
        "tex" => cmd_tex(&args[1..]),
        "mdl" => cmd_mdl(&args[1..]),
        "ifp" => cmd_ifp(&args[1..]),
        "bsp" => cmd_bsp(&args[1..]),
        "fsb" => cmd_fsb(&args[1..]),
        "exe" => cmd_exe(&args[1..]),
        "recomp" => cmd_recomp(),
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n\n{}", usage())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn arg<'a>(args: &'a [String], i: usize, what: &str) -> Result<&'a str, String> {
    args.get(i).map(|s| s.as_str()).ok_or_else(|| format!("missing argument: {what}"))
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("read {path}: {e}"))
}

fn cmd_scan(args: &[String]) -> Result<(), String> {
    let dir = arg(args, 0, "game_dir")?;
    let inv = scan::inventory(Path::new(dir))?;
    println!("files: {}, Z2HM packed: {}", inv.total_files, inv.packed_z2hm);
    println!("{:<10} {:>12} {:>12}", "ext", "plain", "Z2HM");
    let exts: std::collections::BTreeSet<String> =
        inv.by_extension.keys().map(|(e, _)| e.clone()).collect();
    for ext in exts {
        let plain = inv.by_extension.get(&(ext.clone(), 0)).copied().unwrap_or(0);
        let packed = inv.by_extension.get(&(ext.clone(), 1)).copied().unwrap_or(0);
        println!("{:<10} {:>12} {:>12}", if ext.is_empty() { "(none)" } else { &ext }, plain, packed);
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let dir = arg(args, 0, "game_dir")?;
    let report = scan::verify_game(Path::new(dir))?;
    for line in &report.lines {
        println!("{line}");
    }
    if report.failures.is_empty() {
        println!("\nVERIFY OK: all recognised assets parsed without errors");
        Ok(())
    } else {
        println!("\n{} failure(s):", report.failures.len());
        for failure in report.failures.iter().take(40) {
            println!("  - {failure}");
        }
        if report.failures.len() > 40 {
            println!("  ... and {} more", report.failures.len() - 40);
        }
        Err(format!("{} asset check(s) failed", report.failures.len()))
    }
}

fn cmd_glg(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.glg")?;
    let limit = args
        .windows(2)
        .find(|w| w[0] == "--limit")
        .and_then(|w| w[1].parse::<usize>().ok());
    let (text, packed) = glg::load_text(Path::new(path))?;
    eprintln!("{path}: packed={packed} chars={}", text.chars().count());
    match limit {
        Some(n) => print!("{}", text.chars().take(n).collect::<String>()),
        None => print!("{text}"),
    }
    Ok(())
}

fn cmd_script(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.glg")?;
    let (text, _) = glg::load_text(Path::new(path))?;
    let s = script::parse(&text)?;
    println!("commands: {}", s.commands.len());
    for c in s.commands.iter().take(30) {
        println!("  {} {}", c.keyword, c.args.join(" "));
    }
    if s.commands.len() > 30 {
        println!("  ... {} more", s.commands.len() - 30);
    }
    println!("records: {}", s.records.len());
    for r in &s.records {
        println!("  RECORD {} ({} entries)", r.name, r.entries.len());
        for (k, v) in r.entries.iter().take(8) {
            println!("    {k} {}", v.join(" "));
        }
        if r.entries.len() > 8 {
            println!("    ... {} more", r.entries.len() - 8);
        }
    }
    if !s.level_list().is_empty() {
        println!("levels: {}", s.level_list().join(", "));
    }
    Ok(())
}

fn cmd_gxt(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.gxt")?;
    let grep = args.windows(2).find(|w| w[0] == "--grep").map(|w| w[1].to_lowercase());
    let gxt = gxt::Gxt::parse(&read(path)?)?;
    println!("{path}: {} entries", gxt.entries.len());
    let mut shown = 0usize;
    for e in &gxt.entries {
        if let Some(needle) = &grep {
            if !e.name.to_lowercase().contains(needle) && !e.text.to_lowercase().contains(needle) {
                continue;
            }
        }
        println!("{:<16} {:>5}ms  {}", e.name, e.duration_ms, e.text.replace('\n', "\\n"));
        shown += 1;
        if shown >= 200 {
            println!("... (stopped at 200 matches)");
            break;
        }
    }
    Ok(())
}

fn cmd_tex(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.tex")?;
    let sub = arg(args, 1, "list|extract|png")?;
    let archive = tex::TexArchive::parse(&read(path)?)?;
    match sub {
        "list" => {
            println!(
                "{path}: packed={} textures={} index_count={} first=0x{:X} last=0x{:X}",
                archive.packed,
                archive.textures.len(),
                archive.index_count,
                archive.first_texture,
                archive.last_texture
            );
            for t in &archive.textures {
                println!(
                    "[{:3}] {:<32} {:>4}x{:<4} {:<4} mips={:<2} alpha={} dds={}B @0x{:X}",
                    t.index,
                    t.name,
                    t.width,
                    t.height,
                    t.format_str(),
                    t.mipmaps,
                    t.alpha_flag,
                    t.data_size,
                    t.header_offset
                );
            }
            Ok(())
        }
        "extract" => {
            let out_dir = arg(args, 2, "out_dir")?;
            std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {out_dir}: {e}"))?;
            let mut written = 0usize;
            for (i, t) in archive.textures.iter().enumerate() {
                let dds = archive.dds(i)?;
                let safe: String = t
                    .name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
                    .collect();
                let out = Path::new(out_dir).join(format!("{safe}.dds"));
                std::fs::write(&out, dds).map_err(|e| format!("write {}: {e}", out.display()))?;
                written += 1;
            }
            println!("wrote {written} DDS files to {out_dir}");
            Ok(())
        }
        "png" => {
            let selector = arg(args, 2, "name|index")?;
            let out = arg(args, 3, "out.png")?;
            let index = match selector.parse::<usize>() {
                Ok(i) if i < archive.textures.len() => i,
                _ => archive
                    .find(selector)
                    .ok_or_else(|| format!("texture {selector:?} not found in {path}"))?,
            };
            let img = archive.decode_rgba(index)?;
            png::write_rgba_file(Path::new(out), img.width, img.height, &img.rgba)?;
            println!(
                "texture {:?} -> {out} ({}x{}, RGBA)",
                archive.textures[index].name, img.width, img.height
            );
            Ok(())
        }
        other => Err(format!("unknown tex subcommand {other:?} (use list|extract|png)")),
    }
}

fn cmd_mdl(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.mdl")?;
    let sub = arg(args, 1, "info|obj")?;
    let model = mdl::Mdl::parse(&read(path)?)?;
    match sub {
        "info" => {
            println!(
                "{path}: packed={} size={} reloc={} entries={} bones={} meshes={} vertices={} triangles={}",
                model.packed,
                model.file_size,
                model.reloc.len(),
                model.entries.len(),
                model.bone_count(),
                model.mesh_count(),
                model.vertex_count(),
                model.triangle_count()
            );
            for (ei, entry) in model.entries.iter().enumerate() {
                println!(
                    "entry[{ei}] node=0x{:X} body=0x{:X} root_bone=0x{:X} bones={} meshes={} verts={} tris={}{}",
                    entry.index_offset,
                    entry.body_offset,
                    entry.root_bone,
                    entry.bones.len(),
                    entry.meshes.len(),
                    entry.vertex_count(),
                    entry.triangle_count(),
                    if entry.empty { " (empty)" } else { "" }
                );
                for (mi, mesh) in entry.meshes.iter().enumerate() {
                    let parent = entry.bone(mesh.parent_bone).map(|b| b.name.as_str()).unwrap_or("?");
                    let textures: Vec<&str> =
                        mesh.materials.iter().map(|m| m.texture.as_str()).collect();
                    println!(
                        "  mesh[{mi}] obj=0x{:X} bone={parent:?} verts={} faces={} type=0x{:X} stride={} mats=[{}] invalid_verts={} invalid_faces={}",
                        mesh.object_offset,
                        mesh.vertices.len(),
                        mesh.faces.len(),
                        mesh.vertex_element_type,
                        mesh.vertex_stride,
                        textures.join(", "),
                        mesh.invalid_vertices,
                        mesh.invalid_face_indices
                    );
                }
            }
            Ok(())
        }
        "obj" => {
            let out = arg(args, 2, "out.obj")?;
            let raw = args.iter().any(|a| a == "--raw");
            let entry_filter: Option<usize> = args
                .get(3)
                .and_then(|s| if s.starts_with("--") { None } else { s.parse().ok() });
            let indices: Vec<usize> = match entry_filter {
                Some(i) if i < model.entries.len() => vec![i],
                Some(i) => return Err(format!("entry index {i} out of range")),
                None => (0..model.entries.len()).collect(),
            };
            let text = model.export_obj(&indices, !raw);
            std::fs::write(out, text).map_err(|e| format!("write {out}: {e}"))?;
            println!(
                "wrote {out}: entries={} vertices={} triangles={} parent_bones={}",
                indices.len(),
                indices.iter().map(|&i| model.entries[i].vertex_count()).sum::<usize>(),
                indices.iter().map(|&i| model.entries[i].triangle_count()).sum::<usize>(),
                if raw { "raw" } else { "applied" }
            );
            Ok(())
        }
        other => Err(format!("unknown mdl subcommand {other:?} (use info|obj)")),
    }
}

fn cmd_ifp(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.ifp")?;
    let lib = ifp::IfpFile::parse(&read(path)?)?;
    println!(
        "{path}: packed={} blocks={} animations={} decoded={} trailing={}",
        lib.packed,
        lib.block_count,
        lib.animations.len(),
        lib.decoded_size,
        lib.trailing_bytes
    );
    for a in &lib.animations {
        let frames: usize = a.tracks.iter().map(|t| t.frames.len()).sum();
        println!(
            "[{:3}] {:<36} block={:<18} tracks={:<3} frames={:<5} dur={:.3}s chunk={} match={}",
            a.index,
            a.name,
            a.block,
            a.tracks.len(),
            frames,
            a.duration(),
            a.chunk_size,
            a.chunk_size_matches
        );
    }
    Ok(())
}

fn cmd_bsp(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.bsp")?;
    let world = bsp::BspFile::parse(&read(path)?)?;
    println!(
        "{path}: magic={} version={} packed={} file_size={} relocations={} all_in_file={} sorted={} size_matches={}",
        world.header.magic_str(),
        world.header.version,
        world.packed,
        world.header.file_size,
        world.reloc.len(),
        world.reloc_all_in_file,
        world.reloc_sorted,
        world.declared_size_matches
    );
    println!(
        "extra={:?} anchor={:?} (world geometry decode pending)",
        world.extra, world.anchor
    );
    Ok(())
}

fn cmd_fsb(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "file.fsb")?;
    let file = std::fs::File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    let mut head = Vec::new();
    file.take(4 * 1024 * 1024)
        .read_to_end(&mut head)
        .map_err(|e| format!("read {path}: {e}"))?;
    let info = fsb::scan(&head)?;
    println!(
        "{path}: {} header words={:?} sample names={}",
        info.magic,
        info.header_words,
        info.sample_names.len()
    );
    for name in &info.sample_names {
        println!("  {name}");
    }
    Ok(())
}

fn cmd_exe(args: &[String]) -> Result<(), String> {
    let path = arg(args, 0, "Manhunt2.exe")?;
    let data = read(path)?;
    let info = pe::PeInfo::parse(&data)?;
    let show_imports = args.iter().any(|a| a == "--imports");
    println!(
        "{path}: PE{} {} build {} entry=0x{:X} image_base=0x{:X}",
        if info.is_pe32 { "32" } else { "32+" },
        info.machine_name(),
        info.timestamp_string(),
        info.entry_point_rva,
        info.image_base
    );
    for s in &info.sections {
        println!(
            "  section {:<8} va=0x{:08X} vsize=0x{:X} raw=0x{:X}+0x{:X}",
            s.name, s.virtual_address, s.virtual_size, s.raw_offset, s.raw_size
        );
    }
    for imp in &info.imports {
        if show_imports {
            println!("  {} ({} functions)", imp.dll, imp.functions.len());
            for f in &imp.functions {
                println!("    {f}");
            }
        } else {
            println!("  import {}: {} functions", imp.dll, imp.functions.len());
        }
    }
    if let Some(scan) = info.scan_functions(&data) {
        println!(
            "  {} ({} bytes): {} frame prologues, {} call targets, ~{} estimated function starts (inventory reference: {})",
            scan.text_section,
            scan.text_size,
            scan.prologue_hits,
            scan.call_targets,
            scan.estimated_functions,
            recomp::ORIGINAL_GAME_FUNCTIONS
        );
    }
    Ok(())
}

fn cmd_recomp() -> Result<(), String> {
    println!("Rust recompilation progress (Manhunt 2 PC build 0x4992F67C)\n");
    println!("{:<10} {:<24} {:>6}  {:<44} {}", "address", "function", "bytes", "status", "Rust implementation");
    for f in recomp::RECOMPILED {
        println!(
            "0x{:08X} {:<24} {:>6}  {:<44} {}",
            f.address, f.name, f.size, f.status, f.native
        );
    }
    let count = recomp::RECOMPILED.len() as u32;
    let bytes = recomp::recompiled_bytes();
    let total = recomp::ORIGINAL_GAME_FUNCTIONS;
    println!(
        "\n{count} / {total} functions ({:.3}% by count), {bytes} code bytes ported",
        100.0 * count as f64 / total as f64
    );
    println!("Asset layer: GLG/text scripts, GXT, TEX (DDS/DXT), MDL (PMLC), IFP (ANCT), DLRW world geometry, INST entities, FSB headers: implemented");
    println!("Runtime (mh2play): software renderer + Win32 window/input, entities from modelspc.mdl placed in the world, first-person walk physics (collider from world triangles); reads only the game data files (no original exe or DLLs)");
    println!("Next phases: animation playback, doors/triggers/game logic, audio (FSB), video (Bink), UI, remaining executable functions");
    Ok(())
}
