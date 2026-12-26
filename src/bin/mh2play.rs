//! `mh2play` — from-scratch Manhunt 2 runtime (world, entities, walking).
//!
//! No original executable or DLL is used: the tool reads the game data
//! (DLRW world, TCDT textures, INST entities, PMLC models) with the Rust
//! parsers and renders it with its own software rasterizer, optionally in its
//! own Win32 window.

use manhunt2_recomp::physics::{Collider, MoveInput, Player, EYE_HEIGHT};
use manhunt2_recomp::png;
use manhunt2_recomp::raster::{
    self, load_world_textures, Camera, ExtraBlock, TextureSet, WorldTextures,
};
use manhunt2_recomp::scene;
use manhunt2_recomp::world::World;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

fn usage() -> &'static str {
    "mh2play — Manhunt 2 Rust runtime (world + entities)

USAGE:
  mh2play info <scene.bsp> [--tex <extra.tex>]... [--no-entities]
  mh2play shot <scene.bsp> <out.png> [--tex <extra.tex>]... [--no-entities]
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH]
  mh2play probe <scene.bsp> [--tex <extra.tex>]... [--y Y] [--grid N] [--yaws N]
  mh2play walk <scene.bsp> [--seconds S] [--yaw deg] [--run] [--tex <extra.tex>]...
  mh2play play <scene.bsp> [--tex <extra.tex>]... [--no-entities]
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH] [--frames N] [--fly]

The texture archive defaults to <scene>.tex next to the BSP file; entities are
loaded from entity_pc.inst + modelspc.mdl + modelspc.tex in the same folder.
play (walking mode) controls: W/A/S/D move, mouse-free look with arrow keys,
Space jump, Shift run, Esc quit. With --fly: Space/Ctrl up-down, Shift fast.
walk runs the same physics headless and prints the path (test command).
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
        "walk" => cmd_walk(&args[1..]),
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
    seconds: Option<f32>,
    fly: bool,
    no_entities: bool,
    run: bool,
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
            "--seconds" => {
                o.seconds = Some(need(i, "--seconds")?.parse().map_err(|_| "bad --seconds")?);
                i += 1;
            }
            "--fly" => o.fly = true,
            "--no-entities" => o.no_entities = true,
            "--run" => o.run = true,
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    Ok(o)
}

struct Built {
    world: World,
    textures: WorldTextures,
    extra: Vec<ExtraBlock>,
    stats: scene::SceneStats,
    archives: usize,
}

fn build_scene(bsp: &str, o: &Opts) -> Result<Built, String> {
    let raw = std::fs::read(bsp).map_err(|e| format!("read {bsp}: {e}"))?;
    let world = World::parse(&raw).map_err(|e| format!("{bsp}: {e}"))?;
    let mut set = TextureSet::new();
    let default_tex = Path::new(bsp).with_extension("tex");
    if default_tex.is_file() {
        if let Err(e) = set.add_archive(&default_tex) {
            eprintln!("warning: texture archive skipped: {e}");
        }
    }
    for path in &o.tex {
        if let Err(e) = set.add_archive(Path::new(path)) {
            eprintln!("warning: texture archive skipped: {e}");
        }
    }
    let mut textures = load_world_textures(&world, &set);
    let (extra, stats) = if o.no_entities {
        (Vec::new(), scene::SceneStats::default())
    } else {
        scene::add_entities(Path::new(bsp), &mut textures, &mut set)
    };
    let archives = set.archive_count();
    Ok(Built { world, textures, extra, stats, archives })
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
    let b = build_scene(bsp, &opts)?;
    let y = opts.y.unwrap_or_else(|| raster::ground_height(&b.world) + 1.6);
    let grid = opts.grid.unwrap_or(8);
    let yaws = opts.yaws.unwrap_or(8);
    let candidates = raster::probe_cameras(&b.world, &b.textures, y, grid, yaws, 64, 36, true);
    println!(
        "ground height: {:.2}, eye height: {:.2}, {} candidates ({}x{} grid, {} yaws)",
        raster::ground_height(&b.world),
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
    let b = build_scene(bsp, &opts)?;
    println!(
        "{bsp}: packed={} decoded={} bytes relocations={}",
        b.world.packed, b.world.decoded_size, b.world.reloc_count
    );
    println!(
        "bounds: min [{:.2}, {:.2}, {:.2}] max [{:.2}, {:.2}, {:.2}]",
        b.world.bounds_min[0],
        b.world.bounds_min[1],
        b.world.bounds_min[2],
        b.world.bounds_max[0],
        b.world.bounds_max[1],
        b.world.bounds_max[2]
    );
    println!("world materials: {}", b.world.materials.len());
    println!(
        "geometry: {} blocks, {} vertices, {} triangles, rejected signature candidates {}",
        b.world.blocks.len(),
        b.world.vertex_count(),
        b.world.triangle_count(),
        b.world.rejected_candidates
    );
    if let Some(first) = b.world.blocks.first() {
        let types: std::collections::BTreeSet<u32> =
            b.world.blocks.iter().map(|x| x.vertex_element_type).collect();
        println!(
            "vertex format: 0x{:X} stride {} (types in file: {:?})",
            first.vertex_element_type, first.vertex_stride, types
        );
    }
    println!(
        "textures: {}/{} materials resolved via {} archive(s)",
        b.textures.found,
        b.world.materials.len(),
        b.archives
    );
    if !b.textures.missing.is_empty() {
        println!("missing textures: {}", b.textures.missing.join(", "));
    }
    if b.stats.has_inst {
        println!(
            "entities: {} chunks, {} matched models ({} extra blocks, {} extra triangles), model textures {}/{} resolved{}",
            b.stats.entities,
            b.stats.instances,
            b.extra.len(),
            b.stats.triangles,
            b.stats.model_textures_found,
            b.stats.model_textures_found + b.stats.model_textures_missing,
            if b.stats.has_mdl { "" } else { " [modelspc.mdl missing]" }
        );
        if !b.stats.missing_models.is_empty() {
            let list: Vec<&str> =
                b.stats.missing_models.iter().take(12).map(|s| s.as_str()).collect();
            println!(
                "          classes without model ({}): {}{}",
                b.stats.missing_models.len(),
                list.join(", "),
                if b.stats.missing_models.len() > 12 { ", ..." } else { "" }
            );
        }
        if let Some(spawn) = scene::player_spawn(Path::new(bsp)) {
            let col = Collider::from_world(&b.world);
            println!(
                "player spawn: world ({:.2}, {:.2}, {:.2}), floor below: {:?}, collider triangles: {}",
                spawn[0],
                spawn[1],
                spawn[2],
                col.floor_below(spawn[0], spawn[2], spawn[1] + 0.6, 6.0),
                col.triangle_count()
            );
        }
    }
    Ok(())
}

fn cmd_shot(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let out = args.get(1).ok_or("missing out.png")?;
    let opts = parse_opts(&args[2..])?;
    let b = build_scene(bsp, &opts)?;
    let (w, h) = opts.size.unwrap_or((1280, 720));
    let cam = make_camera(&b.world, &b.textures, &opts);
    let t0 = Instant::now();
    let frame = raster::render_scene(&b.world, &b.extra, &b.textures, &cam, w, h);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let coverage = raster::frame_coverage(&frame);
    png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
    println!(
        "wrote {out} ({w}x{h}) in {ms:.0} ms | camera pos=({:.2},{:.2},{:.2}) yaw={:.0} pitch={:.0} fov={:.0} | coverage {:.0}% | {} tris, textures {}/{} via {} archive(s), entities {} blocks / {} tris",
        cam.pos[0], cam.pos[1], cam.pos[2],
        cam.yaw.to_degrees(), cam.pitch.to_degrees(), cam.fov_y_deg,
        coverage * 100.0,
        b.world.triangle_count(), b.textures.found, b.world.materials.len(), b.archives,
        b.extra.len(), b.stats.triangles
    );
    Ok(())
}

fn cmd_walk(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    let b = build_scene(bsp, &opts)?;
    let col = Collider::from_world(&b.world);
    let spawn = scene::player_spawn(Path::new(bsp));
    let auto = raster::auto_camera(&b.world, &b.textures);
    let (feet, source) = match spawn {
        Some(p) => (p, "player entity"),
        None => (
            [auto.pos[0], auto.pos[1] - EYE_HEIGHT, auto.pos[2]],
            "auto camera",
        ),
    };
    println!(
        "collider: {} triangles; spawn from {source}: feet=({:.2},{:.2},{:.2})",
        col.triangle_count(),
        feet[0],
        feet[1],
        feet[2]
    );
    println!(
        "floor under spawn: {:?}",
        col.floor_below(feet[0], feet[2], feet[1] + 0.6, 6.0)
    );
    let mut p = Player::new(feet);
    let yaw = opts.yaw.map(|d| d.to_radians()).unwrap_or(auto.yaw);
    let idle = MoveInput::default();
    let dt = 1.0 / 60.0;
    for _ in 0..60 {
        p.step(&col, yaw, &idle, dt);
    }
    println!(
        "settled: feet=({:.2},{:.2},{:.2}) grounded={} vy={:.2}",
        p.pos[0], p.pos[1], p.pos[2], p.grounded, p.vy
    );
    let seconds = opts.seconds.unwrap_or(2.0);
    let input = MoveInput { forward: 1.0, right: 0.0, jump: false, run: opts.run };
    let steps = ((seconds / dt).round() as usize).max(1);
    let (start, mut min_y, mut max_y) = (p.pos, p.pos[1], p.pos[1]);
    let mut next_report = 0.5f32;
    for i in 1..=steps {
        p.step(&col, yaw, &input, dt);
        min_y = min_y.min(p.pos[1]);
        max_y = max_y.max(p.pos[1]);
        let t = i as f32 * dt;
        if t + 1e-3 >= next_report {
            println!(
                "  t={:.1}s pos=({:.2},{:.2},{:.2}) grounded={}",
                t, p.pos[0], p.pos[1], p.pos[2], p.grounded
            );
            next_report += 0.5;
        }
    }
    let dx = p.pos[0] - start[0];
    let dz = p.pos[2] - start[2];
    println!(
        "walk {:.1}s yaw={:.0}: moved {:.2} (dx={:.2}, dz={:.2}), y range [{:.2}, {:.2}], grounded={}",
        seconds,
        yaw.to_degrees(),
        (dx * dx + dz * dz).sqrt(),
        dx,
        dz,
        min_y,
        max_y,
        p.grounded
    );
    let base_y = p.pos[1];
    p.step(&col, yaw, &MoveInput { jump: true, ..Default::default() }, dt);
    let mut apex = p.pos[1];
    for _ in 0..180 {
        p.step(&col, yaw, &idle, dt);
        apex = apex.max(p.pos[1]);
    }
    println!(
        "jump: apex +{:.2} above ground, landed at y={:.2} grounded={}",
        apex - base_y,
        p.pos[1],
        p.grounded
    );
    Ok(())
}

fn cmd_play(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    let b = build_scene(bsp, &opts)?;
    let (w, h) = opts.size.unwrap_or((800, 450));
    let mut cam = make_camera(&b.world, &b.textures, &opts);
    #[cfg(not(windows))]
    {
        let _ = (&b, &cam, w, h, opts.frames);
        Err("play mode needs Windows (use `shot` to render a PNG or `walk` to test physics)".into())
    }
    #[cfg(windows)]
    {
        use manhunt2_recomp::win32::{self, Window};
        let col = Collider::from_world(&b.world);
        let mut player: Option<Player> = if opts.fly {
            None
        } else {
            let feet = if let Some(p) = opts.pos.as_ref() {
                [p[0], p[1], p[2]]
            } else if let Some(c) = opts.cam.as_ref() {
                [c[0], c[1] - EYE_HEIGHT, c[2]]
            } else {
                scene::player_spawn(Path::new(bsp))
                    .unwrap_or([cam.pos[0], cam.pos[1] - EYE_HEIGHT, cam.pos[2]])
            };
            let mut p = Player::new(feet);
            let idle = MoveInput::default();
            let yaw = cam.yaw;
            for _ in 0..45 {
                p.step(&col, yaw, &idle, 1.0 / 60.0);
            }
            cam.pos = p.eye_pos();
            Some(p)
        };
        let title = if player.is_some() {
            "Manhunt 2 Rust Recomp — first-person walk"
        } else {
            "Manhunt 2 Rust Recomp — fly camera"
        };
        let mut window = Window::new(title, w, h)?;
        println!(
            "world: {} blocks, {} triangles, textures {}/{}; entities: {} chunks, {} instances drawn ({} blocks, {} triangles)",
            b.world.blocks.len(),
            b.world.triangle_count(),
            b.textures.found,
            b.world.materials.len(),
            b.stats.entities,
            b.stats.instances,
            b.extra.len(),
            b.stats.triangles
        );
        if let Some(p) = &player {
            println!(
                "player: feet=({:.2},{:.2},{:.2}) grounded={} collider={} triangles",
                p.pos[0], p.pos[1], p.pos[2], p.grounded, col.triangle_count()
            );
            println!("controls: W/A/S/D move, arrows look, Space jump, Shift run, Esc quit");
        } else {
            println!("controls: W/A/S/D move, Space/Ctrl up-down, arrows look, Shift fast, Esc quit");
        }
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
            let dt = (now - last).as_secs_f32().clamp(0.0001, 0.1);
            last = now;
            let fast = win32::key_down(0x10); // Shift
            let key = |vk| if win32::key_down(vk) { 1.0f32 } else { 0.0f32 };
            let turn = 90.0f32.to_radians() * dt * if fast { 2.5 } else { 1.0 };
            if win32::key_down(0x25) {
                cam.yaw -= turn; // Left
            }
            if win32::key_down(0x27) {
                cam.yaw += turn; // Right
            }
            if win32::key_down(0x26) {
                cam.pitch = (cam.pitch + turn).clamp(-1.4, 1.4); // Up
            }
            if win32::key_down(0x28) {
                cam.pitch = (cam.pitch - turn).clamp(-1.4, 1.4); // Down
            }
            if let Some(p) = player.as_mut() {
                let input = MoveInput {
                    forward: key(0x57) - key(0x53), // W - S
                    right: key(0x44) - key(0x41),   // D - A
                    jump: win32::key_down(0x20),    // Space
                    run: fast,
                };
                let mut left = dt;
                while left > 1e-5 {
                    let s = left.min(1.0 / 60.0);
                    p.step(&col, cam.yaw, &input, s);
                    left -= s;
                }
                cam.pos = p.eye_pos();
            } else {
                let speed = if fast { 28.0 } else { 6.0 } * dt;
                let (right, up, forward) = cam.basis();
                let move_keys = [
                    (0x57, forward, 1.0f32), // W
                    (0x53, forward, -1.0),   // S
                    (0x41, right, -1.0),     // A
                    (0x44, right, 1.0),      // D
                    (0x20, up, 1.0),         // Space
                    (0x11, up, -1.0),        // Ctrl
                ];
                for (vk, axis, sign) in move_keys {
                    if win32::key_down(vk) {
                        let step = sign * speed;
                        for k in 0..3 {
                            cam.pos[k] += axis[k] * step;
                        }
                    }
                }
            }
            let t0 = Instant::now();
            let frame = raster::render_scene(&b.world, &b.extra, &b.textures, &cam, w, h);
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
        if let Some(p) = &player {
            println!(
                "player end: feet=({:.2},{:.2},{:.2}) grounded={}",
                p.pos[0], p.pos[1], p.pos[2], p.grounded
            );
        }
        println!(
            "presented {frames} frames in {total:.2} s ({avg:.1} ms render per frame at {w}x{h})"
        );
        Ok(())
    }
}
