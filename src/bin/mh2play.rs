//! `mh2play` — from-scratch Manhunt 2 runtime (world viewer).
//!
//! No original executable or DLL is used: the tool reads the game data
//! (DLRW world, TCDT textures) with the Rust parsers and renders it with its
//! own software rasterizer, optionally in its own Win32 window.

use manhunt2_recomp::png;
use manhunt2_recomp::raster::{self, load_world_textures, Camera, TextureSet, WorldTextures};
use manhunt2_recomp::world::World;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

fn usage() -> &'static str {
    "mh2play — Manhunt 2 Rust runtime (world)

USAGE:
  mh2play info <scene.bsp> [--tex <extra.tex>]...
  mh2play shot <scene.bsp> <out.png> [--tex <extra.tex>]...
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH]
  mh2play probe <scene.bsp> [--tex <extra.tex>]... [--y Y] [--grid N] [--yaws N]
  mh2play play <scene.bsp> [--tex <extra.tex>]...
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH] [--frames N]

The texture archive defaults to <scene>.tex next to the BSP file.
play controls: W/A/S/D move, Space/Ctrl up-down, arrow keys look,
Shift = fast, Esc = quit.
"
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    }
    let result = match args[0].as_str() {
        "info" => cmd_info(&args[1..]),
        "probe" => cmd_probe(&args[1..]),
        "shot" => cmd_shot(&args[1..]),
        "play" => cmd_play(&args[1..]),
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

#[derive(Default)]
struct Opts {
    tex: Vec<String>,
    cam: Option<Vec<f32>>,
    pos: Option<Vec<f32>>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    fov: Option<f32>,
    size: Option<(u32, u32)>,
    frames: Option<u32>,
    y: Option<f32>,
    grid: Option<usize>,
    yaws: Option<usize>,
}

fn parse_floats(text: &str, count: usize, what: &str) -> Result<Vec<f32>, String> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() != count {
        return Err(format!("{what}: expected {count} comma-separated numbers"));
    }
    parts
        .iter()
        .map(|p| p.trim().parse::<f32>().map_err(|_| format!("{what}: bad number {p:?}")))
        .collect()
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0usize;
    while i < args.len() {
        let need = |i: usize, what: &str| -> Result<&String, String> {
            args.get(i + 1).ok_or_else(|| format!("{what} needs a value"))
        };
        match args[i].as_str() {
            "--tex" => {
                o.tex.push(need(i, "--tex")?.clone());
                i += 1;
            }
            "--cam" => {
                o.cam = Some(parse_floats(need(i, "--cam")?, 5, "--cam")?);
                i += 1;
            }
            "--pos" => {
                o.pos = Some(parse_floats(need(i, "--pos")?, 3, "--pos")?);
                i += 1;
            }
            "--yaw" => {
                o.yaw = Some(need(i, "--yaw")?.parse().map_err(|_| "bad --yaw")?);
                i += 1;
            }
            "--pitch" => {
                o.pitch = Some(need(i, "--pitch")?.parse().map_err(|_| "bad --pitch")?);
                i += 1;
            }
            "--fov" => {
                o.fov = Some(need(i, "--fov")?.parse().map_err(|_| "bad --fov")?);
                i += 1;
            }
            "--size" => {
                let text = need(i, "--size")?;
                let parts: Vec<&str> = text.split('x').collect();
                if parts.len() != 2 {
                    return Err("--size expects WxH".into());
                }
                let w: u32 = parts[0].parse().map_err(|_| "bad --size width")?;
                let h: u32 = parts[1].parse().map_err(|_| "bad --size height")?;
                if w == 0 || h == 0 || w > 8192 || h > 8192 {
                    return Err("--size out of range (1..8192)".into());
                }
                o.size = Some((w, h));
                i += 1;
            }
            "--frames" => {
                o.frames = Some(need(i, "--frames")?.parse().map_err(|_| "bad --frames")?);
                i += 1;
            }
            "--y" => {
                o.y = Some(need(i, "--y")?.parse().map_err(|_| "bad --y")?);
                i += 1;
            }
            "--grid" => {
                o.grid = Some(need(i, "--grid")?.parse().map_err(|_| "bad --grid")?);
                i += 1;
            }
            "--yaws" => {
                o.yaws = Some(need(i, "--yaws")?.parse().map_err(|_| "bad --yaws")?);
                i += 1;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    Ok(o)
}

fn build_world(
    bsp: &str,
    extra_tex: &[String],
) -> Result<(World, WorldTextures, usize), String> {
    let raw = std::fs::read(bsp).map_err(|e| format!("read {bsp}: {e}"))?;
    let world = World::parse(&raw).map_err(|e| format!("{bsp}: {e}"))?;
    let mut set = TextureSet::new();
    let default_tex = Path::new(bsp).with_extension("tex");
    if default_tex.is_file() {
        if let Err(e) = set.add_archive(&default_tex) {
            eprintln!("warning: texture archive skipped: {e}");
        }
    }
    for path in extra_tex {
        if let Err(e) = set.add_archive(Path::new(path)) {
            eprintln!("warning: texture archive skipped: {e}");
        }
    }
    let worlds_tex = load_world_textures(&world, &set);
    let archives = set.archive_count();
    Ok((world, worlds_tex, archives))
}

fn make_camera(world: &World, textures: &WorldTextures, o: &Opts) -> Camera {
    let (pos, yaw, pitch) = if let Some(c) = &o.cam {
        ([c[0], c[1], c[2]], c[3], c[4])
    } else if o.pos.is_some() || o.yaw.is_some() || o.pitch.is_some() {
        let center = world.bounds_center();
        let p = o
            .pos
            .clone()
            .unwrap_or_else(|| vec![center[0], raster::ground_height(world) + 1.6, center[2]]);
        ([p[0], p[1], p[2]], o.yaw.unwrap_or(0.0), o.pitch.unwrap_or(0.0))
    } else {
        let auto = raster::auto_camera(world, textures);
        (auto.pos, auto.yaw.to_degrees(), auto.pitch.to_degrees())
    };
    let mut cam = Camera::new(pos, yaw, pitch);
    if let Some(fov) = o.fov {
        cam.fov_y_deg = fov;
    }
    cam
}

fn cmd_probe(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    let (world, textures, _) = build_world(bsp, &opts.tex)?;
    let y = opts.y.unwrap_or_else(|| raster::ground_height(&world) + 1.6);
    let grid = opts.grid.unwrap_or(8);
    let yaws = opts.yaws.unwrap_or(8);
    let candidates = raster::probe_cameras(&world, &textures, y, grid, yaws, 64, 36, true);
    println!(
        "ground height: {:.2}, eye height: {:.2}, {} candidates ({}x{} grid, {} yaws)",
        raster::ground_height(&world),
        y,
        candidates.len(),
        grid,
        grid,
        yaws
    );
    for c in candidates.iter().take(12) {
        println!(
            "score {:.2} coverage {:.2}  --cam {:.2},{:.2},{:.2},{:.0},0",
            c.score, c.coverage, c.pos[0], c.pos[1], c.pos[2], c.yaw_deg
        );
    }
    Ok(())
}

fn cmd_info(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    let (world, textures, archives) = build_world(bsp, &opts.tex)?;
    println!(
        "{bsp}: packed={} decoded={} bytes relocations={}",
        world.packed, world.decoded_size, world.reloc_count
    );
    println!(
        "bounds: min [{:.2}, {:.2}, {:.2}] max [{:.2}, {:.2}, {:.2}]",
        world.bounds_min[0],
        world.bounds_min[1],
        world.bounds_min[2],
        world.bounds_max[0],
        world.bounds_max[1],
        world.bounds_max[2]
    );
    println!("world materials: {}", world.materials.len());
    println!(
        "geometry: {} blocks, {} vertices, {} triangles, rejected signature candidates {}",
        world.blocks.len(),
        world.vertex_count(),
        world.triangle_count(),
        world.rejected_candidates
    );
    if let Some(first) = world.blocks.first() {
        let types: std::collections::BTreeSet<u32> =
            world.blocks.iter().map(|b| b.vertex_element_type).collect();
        println!(
            "vertex format: 0x{:X} stride {} (types in file: {:?})",
            first.vertex_element_type, first.vertex_stride, types
        );
    }
    println!(
        "textures: {}/{} materials resolved via {} archive(s)",
        textures.found,
        world.materials.len(),
        archives
    );
    if !textures.missing.is_empty() {
        println!("missing textures: {}", textures.missing.join(", "));
    }
    Ok(())
}

fn cmd_shot(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let out = args.get(1).ok_or("missing out.png")?;
    let opts = parse_opts(&args[2..])?;
    let (world, textures, archives) = build_world(bsp, &opts.tex)?;
    let (w, h) = opts.size.unwrap_or((1280, 720));
    let cam = make_camera(&world, &textures, &opts);
    let t0 = Instant::now();
    let frame = raster::render_world(&world, &textures, &cam, w, h);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let coverage = raster::frame_coverage(&frame);
    png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
    println!(
        "wrote {out} ({w}x{h}) in {ms:.0} ms | camera pos=({:.2},{:.2},{:.2}) yaw={:.0} pitch={:.0} fov={:.0} | coverage {:.0}% | {} tris, textures {}/{} via {} archive(s)",
        cam.pos[0], cam.pos[1], cam.pos[2],
        cam.yaw.to_degrees(), cam.pitch.to_degrees(), cam.fov_y_deg,
        coverage * 100.0,
        world.triangle_count(), textures.found, world.materials.len(), archives
    );
    Ok(())
}

fn cmd_play(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    let (world, textures, _) = build_world(bsp, &opts.tex)?;
    let (w, h) = opts.size.unwrap_or((800, 450));
    let mut cam = make_camera(&world, &textures, &opts);
    let _ = &mut cam;
    #[cfg(not(windows))]
    {
        let _ = (&world, &textures, (&cam, w, h, opts.frames));
        Err("play mode needs Windows (use `shot` to render a PNG)".into())
    }
    #[cfg(windows)]
    {
        use manhunt2_recomp::win32::{self, Window};
        let mut window = Window::new("Manhunt 2 Rust Recomp — world viewer", w, h)?;
        println!(
            "world: {} blocks, {} vertices, {} triangles, textures {}/{}",
            world.blocks.len(),
            world.vertex_count(),
            world.triangle_count(),
            textures.found,
            world.materials.len()
        );
        println!("controls: W/A/S/D move, Space/Ctrl up-down, arrow keys look, Shift fast, Esc quit");
        let max_frames = opts.frames;
        let start = Instant::now();
        let mut last = start;
        let mut frames = 0u32;
        let mut render_ms = 0.0f64;
        loop {
            if !window.pump() {
                break;
            }
            let now = Instant::now();
            let dt = (now - last).as_secs_f32().min(0.1);
            last = now;
            let fast = win32::key_down(0x10); // Shift
            let speed = if fast { 28.0 } else { 6.0 } * dt;
            let turn = 80.0f32.to_radians() * dt * if fast { 2.5 } else { 1.0 };
            let (right, up, forward) = cam.basis();
            let move_keys = [
                (0x57, forward, 1.0f32),   // W
                (0x53, forward, -1.0),     // S
                (0x41, right, -1.0),       // A
                (0x44, right, 1.0),        // D
                (0x20, up, 1.0),           // Space
                (0x11, up, -1.0),          // Ctrl
            ];
            for (vk, axis, sign) in move_keys {
                if win32::key_down(vk) {
                    let step = sign * speed;
                    for k in 0..3 {
                        cam.pos[k] += axis[k] * step;
                    }
                }
            }
            if win32::key_down(0x25) {
                cam.yaw -= turn; // Left
            }
            if win32::key_down(0x27) {
                cam.yaw += turn; // Right
            }
            if win32::key_down(0x26) {
                cam.pitch = (cam.pitch + turn).clamp(-1.5, 1.5); // Up
            }
            if win32::key_down(0x28) {
                cam.pitch = (cam.pitch - turn).clamp(-1.5, 1.5); // Down
            }
            let t0 = Instant::now();
            let frame = raster::render_world(&world, &textures, &cam, w, h);
            render_ms += t0.elapsed().as_secs_f64() * 1000.0;
            window.present(&frame.rgba);
            frames += 1;
            if let Some(max) = max_frames {
                if frames >= max {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let total = start.elapsed().as_secs_f64();
        let avg = if frames > 0 { render_ms / frames as f64 } else { 0.0 };
        println!(
            "presented {frames} frames in {total:.2} s ({avg:.1} ms render per frame at {w}x{h})"
        );
        Ok(())
    }
}
