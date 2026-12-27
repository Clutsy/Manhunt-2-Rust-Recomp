//! `mh2play` — from-scratch Manhunt 2 runtime (world, entities, walk physics,
//! skinning/animation, HUD, level menu, sound).
//!
//! No original executable or DLL is used: the tool reads the game data
//! (DLRW world, TCDT textures, INST entities, PMLC models, IFP animation,
//! FSB sound banks, GLG mission setup) with the Rust parsers and renders it
//! with its own software rasterizer, in its own Win32 window.

use manhunt2_recomp::anim::IfpClip;
use manhunt2_recomp::audio::{self, SoundBank};
use manhunt2_recomp::grf::GrfFile;
use manhunt2_recomp::hud;
use manhunt2_recomp::mission;
use manhunt2_recomp::physics::{Collider, MoveInput, Player, EYE_HEIGHT};
use manhunt2_recomp::png;
use manhunt2_recomp::raster::{
    self, load_world_textures, Camera, Frame, TextureSet, WorldTextures,
};
use manhunt2_recomp::scene::{self, ActorRig, EntityScene};
use manhunt2_recomp::world::World;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

const DEFAULT_ANIM: &str = "BAT_IDLELOOP_IDLE_ANIM";

fn usage() -> &'static str {
    "mh2play — Manhunt 2 Rust runtime (world + entities + walk + animation)

USAGE:
  mh2play info <scene.bsp> [--tex <extra.tex>]... [--no-entities]
  mh2play shot <scene.bsp> <out.png> [--tex <extra.tex>]... [--no-entities]
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH] [--anim NAME] [--time S] [--no-anim] [--hud]
               [--actor]  (adds the global player model, bind pose)
  mh2play probe <scene.bsp> [--tex <extra.tex>]... [--y Y] [--grid N] [--yaws N]
  mh2play walk <scene.bsp> [--seconds S] [--yaw deg] [--run] [--tex <extra.tex>]...
  mh2play play <scene.bsp> [--tex <extra.tex>]... [--no-entities]
               [--cam x,y,z,yaw,pitch] [--pos x,y,z] [--yaw deg] [--pitch deg]
               [--fov deg] [--size WxH] [--frames N] [--fly] [--no-anim] [--no-hud]
               [--third-person] [--mute]
  mh2play snd <file.fsb> <index|name> [--loop] [--seconds S]
               play a sample through the software mixer (WinMM waveOut)
  mh2play menu [--size WxH] [--frames N] [--png out.png]
               level select from the global level list (original TEX layers)
  mh2play levels [game_dir]              print the ordered level list + mission setup

The texture archive defaults to <scene>.tex next to the BSP file; entities are
loaded from entity_pc.inst + modelspc.mdl + modelspc.tex, animation from
allanims_pc.ifp, mission setup from resource1.glg.
play (walking mode) controls: W/A/S/D move, arrow keys look, Space jump,
Shift run, Esc quit. With --fly: Space/Ctrl up-down, Shift fast.
Game logic in play: E opens/closes the nearest door, F hits the nearest hunter
(a weakened hunter is executed), F5/F9 save/load to %TEMP%/mh2_recomp_save.txt,
triggers advance the GXT objective, hunters chase and attack, HP bar and
objective/subtitles on the HUD. --third-person shows the global player model.
Sound: a software mixer (WinMM waveOut) mixes level music (looped 14-channel
STREAMS.fsb), speech, doors, execution and footsteps with volume and pan.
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
        "snd" => cmd_snd(&args[1..]),
        "menu" => cmd_menu(&args[1..]),
        "levels" => cmd_levels(&args[1..]),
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
    anim: Option<String>,
    time: f32,
    fly: bool,
    no_entities: bool,
    no_anim: bool,
    no_hud: bool,
    hud: bool,
    run: bool,
    actor: bool,
    third_person: bool,
    first_person: bool,
    mute: bool,
    auto: bool,
    png: Option<String>,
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
            "--anim" => {
                o.anim = Some(need(i, "--anim")?.clone());
                i += 1;
            }
            "--time" => {
                o.time = need(i, "--time")?.parse().map_err(|_| "bad --time")?;
                i += 1;
            }
            "--fly" => o.fly = true,
            "--no-entities" => o.no_entities = true,
            "--no-anim" => o.no_anim = true,
            "--no-hud" => o.no_hud = true,
            "--hud" => o.hud = true,
            "--run" => o.run = true,
            "--actor" => o.actor = true,
            "--third-person" => o.third_person = true,
            "--first-person" => o.first_person = true,
            "--mute" => o.mute = true,
            "--auto-test" => o.auto = true,
            "--png" => {
                o.png = Some(need(i, "--png")?.clone());
                i += 1;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    Ok(o)
}

struct Built {
    world: World,
    textures: WorldTextures,
    scene: EntityScene,
    archives: usize,
    set: TextureSet,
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
    let mut escene = if o.no_entities {
        EntityScene {
            extra: Vec::new(),
            stats: scene::SceneStats::default(),
            mdl: None,
            inst: None,
            skinned: Vec::new(),
        }
    } else {
        scene::build_entities(Path::new(bsp), &mut textures, &mut set)
    };
    let mut clip_used: Option<IfpClip> = None;
    if let Some(name) = &o.anim {
        if !o.no_anim {
            match scene::load_ifp(Path::new(bsp)).and_then(|ifp| IfpClip::from_ifp(&ifp, name)) {
                Some(clip) => {
                    let n = scene::update_animation(&mut escene, &clip, o.time);
                    eprintln!(
                        "animation {:?}: {:.2}s, {} skinned entities posed at t={:.2}",
                        clip.name, clip.duration, n, o.time
                    );
                    clip_used = Some(clip);
                }
                None => eprintln!("warning: animation {name:?} not found in allanims_pc.ifp"),
            }
        }
    }
    if o.actor && !o.no_entities {
        if let Some(dir) = Path::new(bsp).parent() {
            if let Some(pm) = mission::load_level_setup(dir).and_then(|s| s.player_model) {
                let root = audio::game_root_from_bsp(Path::new(bsp)).unwrap_or(Path::new("Manhunt2"));
                let spawn = scene::player_spawn(Path::new(bsp)).unwrap_or([0.0; 3]);
                let pos = o.pos.clone().map(|p| [p[0], p[1], p[2]]).unwrap_or(spawn);
                let yaw = o.yaw.map(|d| d.to_radians()).unwrap_or(0.0);
                match scene::load_actor(&mut escene, root, &pm, &mut textures, &mut set, pos, yaw) {
                    Some(mut rig) => {
                        eprintln!(
                            "actor: player model {pm:?} -> {} blocks at ({:.2},{:.2},{:.2}) yaw {:.0}",
                            rig.block_count, pos[0], pos[1], pos[2], yaw.to_degrees()
                        );
                        if let Some(clip) = &clip_used {
                            scene::update_actor(&mut escene, &mut rig, Some(clip), o.time);
                        }
                    }
                    None => eprintln!("warning: player model {pm:?} not found in global/"),
                }
            }
        }
    }
    let archives = set.archive_count();
    Ok(Built { world, textures, scene: escene, archives, set })
}

fn level_title(bsp: &str) -> String {
    Path::new(bsp)
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("MANHUNT 2")
        .to_string()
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
        raster::ground_height(&b.world), y, candidates.len(), grid, grid, yaws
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
        b.world.bounds_min[0], b.world.bounds_min[1], b.world.bounds_min[2],
        b.world.bounds_max[0], b.world.bounds_max[1], b.world.bounds_max[2]
    );
    println!("world materials: {}", b.world.materials.len());
    println!(
        "geometry: {} blocks, {} vertices, {} triangles, rejected signature candidates {}",
        b.world.blocks.len(), b.world.vertex_count(), b.world.triangle_count(), b.world.rejected_candidates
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
        b.textures.found, b.world.materials.len(), b.archives
    );
    if !b.textures.missing.is_empty() {
        println!("missing textures: {}", b.textures.missing.join(", "));
    }
    if let Some(dir) = Path::new(bsp).parent() {
        if let Some(setup) = mission::load_level_setup(dir) {
            println!(
                "mission: player model {:?}, far clip {:?}, fog {:?} start {:?}, weather {:?}",
                setup.player_model, setup.far_clip, setup.fog_colour, setup.fog_start, setup.startup_weather
            );
        }
    }
    if b.scene.stats.has_inst {
        let st = &b.scene.stats;
        println!(
            "entities: {} chunks, {} matched models ({} skinned, {} blocks, {} extra triangles), model textures {}/{} resolved{}",
            st.entities, st.instances, st.skinned_instances, b.scene.extra.len(), st.triangles,
            st.model_textures_found, st.model_textures_found + st.model_textures_missing,
            if st.has_mdl { "" } else { " [modelspc.mdl missing]" }
        );
        if !st.missing_models.is_empty() {
            let list: Vec<&str> = st.missing_models.iter().take(14).map(|s| s.as_str()).collect();
            println!(
                "          classes without model ({}): {}{}",
                st.missing_models.len(), list.join(", "),
                if st.missing_models.len() > 14 { ", ..." } else { "" }
            );
        }
        if let Some(spawn) = scene::player_spawn(Path::new(bsp)) {
            let col = Collider::from_world(&b.world);
            println!(
                "player spawn: world ({:.2}, {:.2}, {:.2}), floor below: {:?}, collider triangles: {}",
                spawn[0], spawn[1], spawn[2],
                col.floor_below(spawn[0], spawn[2], spawn[1] + 0.6, 6.0), col.triangle_count()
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
    let mut frame = raster::render_scene(&b.world, &b.scene.extra, &b.textures, &cam, w, h);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if opts.hud {
        let title = level_title(bsp).to_uppercase();
        let lines = [
            format!("POS {:.1} {:.1} {:.1}", cam.pos[0], cam.pos[1], cam.pos[2]),
            format!("ENTITY BLOCKS {}  TRIS {}", b.scene.extra.len(), b.scene.stats.triangles),
        ];
        let scale = if w >= 640 { 2 } else { 1 };
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        hud::draw_panel(&mut frame, &title, &refs, scale);
    }
    let coverage = raster::frame_coverage(&frame);
    png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
    println!(
        "wrote {out} ({w}x{h}) in {ms:.0} ms | camera pos=({:.2},{:.2},{:.2}) yaw={:.0} pitch={:.0} fov={:.0} | coverage {:.0}% | {} tris, textures {}/{} via {} archive(s), entities {} blocks / {} tris",
        cam.pos[0], cam.pos[1], cam.pos[2], cam.yaw.to_degrees(), cam.pitch.to_degrees(), cam.fov_y_deg,
        coverage * 100.0, b.world.triangle_count(), b.textures.found, b.world.materials.len(),
        b.archives, b.scene.extra.len(), b.scene.stats.triangles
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
        None => ([auto.pos[0], auto.pos[1] - EYE_HEIGHT, auto.pos[2]], "auto camera"),
    };
    println!(
        "collider: {} triangles; spawn from {source}: feet=({:.2},{:.2},{:.2})",
        col.triangle_count(), feet[0], feet[1], feet[2]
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
        seconds, yaw.to_degrees(), (dx * dx + dz * dz).sqrt(), dx, dz, min_y, max_y, p.grounded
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
        apex - base_y, p.pos[1], p.grounded
    );
    Ok(())
}

struct Door {
    pos: [f32; 3],
    open: bool,
}

const ANIM_IDLE: u8 = 0;
const ANIM_WALK: u8 = 1;
const ANIM_ATTACK: u8 = 2;
const ANIM_HIT: u8 = 3;
const ANIM_DEAD: u8 = 4;

struct Enemy {
    inst_idx: usize,
    skinned_idx: usize,
    pos: [f32; 3],
    yaw: f32,
    hp: i32,
    alive: bool,
    cd: f32,
    anim: u8,
    anim_start: f32,
    path: Vec<usize>,
    path_idx: usize,
    path_t: f32,
}

fn dist_xz(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dz = a[2] - b[2];
    (dx * dx + dz * dz).sqrt()
}

fn parse3(s: &str) -> Option<[f32; 3]> {
    let p: Vec<f32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if p.len() == 3 {
        Some([p[0], p[1], p[2]])
    } else {
        None
    }
}

fn play_level(bsp: &str, opts: &Opts, title_override: Option<&str>) -> Result<(), String> {
    let mut b = build_scene(bsp, opts)?;
    let (w, h) = opts.size.unwrap_or((800, 450));
    let mut cam = make_camera(&b.world, &b.textures, opts);
    #[cfg(not(windows))]
    {
        let _ = (&b, &cam, w, h, opts.frames, title_override);
        Err("play/menu need Windows (use `shot` to render a PNG or `walk` to test physics)".into())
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
        let title = match title_override {
            Some(t) => format!("Manhunt 2 Rust Recomp — {t}"),
            None => "Manhunt 2 Rust Recomp — first-person walk".to_string(),
        };
        let mut window = Window::new(&title, w, h)?;
        println!(
            "world: {} blocks, {} triangles, textures {}/{}; entities: {} chunks, {} instances ({} skinned), {} blocks, {} triangles",
            b.world.blocks.len(), b.world.triangle_count(), b.textures.found, b.world.materials.len(),
            b.scene.stats.entities, b.scene.stats.instances, b.scene.stats.skinned_instances,
            b.scene.extra.len(), b.scene.stats.triangles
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

        // Animation clip: default idle loop unless --no-anim / --anim given.
        let ifp = if opts.no_anim || opts.no_entities { None } else { scene::load_ifp(Path::new(bsp)) };
        let want_anim = opts.anim.clone().unwrap_or_else(|| DEFAULT_ANIM.to_string());
        let clip: Option<IfpClip> = if opts.no_anim {
            None
        } else {
            ifp.as_ref().and_then(|f| IfpClip::from_ifp(f, &want_anim))
        };
        if let Some(c) = &clip {
            println!("animation: {} ({:.2}s, {} tracks)", c.name, c.duration, c.tracks.len());
        }
        let walk_clip: Option<IfpClip> = if opts.no_anim {
            None
        } else {
            ifp.as_ref().and_then(|f| IfpClip::from_ifp(f, "BAT_MOVE_WALK_FORWARDS_AWARE_TWOHANDED_ANIM"))
        };
        if let Some(c) = &walk_clip {
            println!("walk animation: {} ({:.2}s)", c.name, c.duration);
        }
        // Hunter state clips: walk while chasing, attack in reach, hit reaction,
        // and a fall-death clip frozen on its last frame.
        let attack_clip: Option<IfpClip> = if opts.no_anim || opts.no_entities {
            None
        } else {
            ifp.as_ref().and_then(|f| IfpClip::from_ifp(f, "BAT_PUNCH_L_FROMBLOCK"))
        };
        let hit_clip: Option<IfpClip> = if opts.no_anim || opts.no_entities {
            None
        } else {
            ifp.as_ref().and_then(|f| IfpClip::from_ifp(f, "HIT_FRONT_A"))
        };
        let death_clip: Option<IfpClip> = if opts.no_anim || opts.no_entities {
            None
        } else {
            ifp.as_ref().and_then(|f| IfpClip::from_ifp(f, "BAT_FALL_DIE_DAMAGE_FWD_ANIM"))
        };
        println!(
            "hunter clips: attack={} hit={} death={}",
            attack_clip.as_ref().map(|c| format!("{} ({:.2}s)", c.name, c.duration)).unwrap_or_else(|| "off".into()),
            hit_clip.is_some(),
            death_clip.as_ref().map(|c| format!("{} ({:.2}s)", c.name, c.duration)).unwrap_or_else(|| "off".into()),
        );

        // Footstep sound bank: <game_root>/audio/PC/SFX/foot.fsb
        let sound = manhunt2_recomp::audio::game_root_from_bsp(Path::new(bsp))
            .and_then(|root| SoundBank::load(&root.join("audio/PC/SFX/foot.fsb")).ok());
        let mut step_samples: Vec<usize> = Vec::new();
        if let Some(bank) = &sound {
            for s in &bank.bank.samples {
                if s.name.to_ascii_lowercase().contains("concrete_walk") {
                    step_samples.push(s.index);
                }
            }
            if step_samples.is_empty() {
                for s in &bank.bank.samples {
                    if s.name.to_ascii_lowercase().contains("walk") {
                        step_samples.push(s.index);
                    }
                }
            }
            if step_samples.is_empty() && !bank.bank.samples.is_empty() {
                step_samples.push(0);
            }
        }

        // ---- mission logic, audio, HUD data ----
        let level_dir = Path::new(bsp).parent().unwrap_or(Path::new("."));
        let level_folder = level_dir.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let level_code: String = level_folder.chars().take(3).collect::<String>().to_ascii_uppercase();
        let setup = mission::load_level_setup(level_dir);
        let game_root = audio::game_root_from_bsp(Path::new(bsp)).unwrap_or(Path::new("Manhunt2"));
        let goal_texts: Vec<String> = mission::goals(level_dir, &level_folder)
            .into_iter()
            .filter(|(k, _)| !k.ends_with("_PC"))
            .map(|(_, v)| v)
            .filter(|v| !v.is_empty())
            .collect();
        let mut music: Option<SoundBank> = None;
        let mut speech: Option<SoundBank> = None;
        let door_bank: Option<SoundBank> = if opts.mute { None } else { SoundBank::load(&game_root.join("audio/PC/SFX/doors.fsb")).ok() };
        let exec_bank: Option<SoundBank> = if opts.mute { None } else { SoundBank::load(&game_root.join("audio/PC/SFX/execute.fsb")).ok() };
        if !opts.mute {
            if let Ok(rd) = std::fs::read_dir(game_root.join("audio/PC/Music")) {
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if name.to_ascii_uppercase().starts_with(&level_code) {
                        let p = ent.path().join("STREAMS.fsb");
                        if p.is_file() {
                            music = SoundBank::load(&p).ok();
                        }
                    }
                }
            }
            let sp = game_root.join("audio/PC/Speech").join(format!("{level_folder}.fsb"));
            if sp.is_file() {
                speech = SoundBank::load(&sp).ok();
            }
        }
        let mut music_ok = false;
        if let Some(m) = &music {
            if m.sample_count() > 0 {
                music_ok = m.play_loop_vol(0, 0.35);
            }
        }
        let mut doors: Vec<Door> = Vec::new();
        let mut triggers: Vec<[f32; 3]> = Vec::new();
        let mut save_points: Vec<[f32; 3]> = Vec::new();
        let mut pickups: Vec<[f32; 3]> = Vec::new();
        let mut enemies: Vec<Enemy> = Vec::new();
        if let Some(inst) = b.scene.inst.as_ref() {
            for (i, e) in inst.entities.iter().enumerate() {
                let inn = e.inst_name.to_ascii_lowercase();
                let cn = e.class_name.to_ascii_lowercase();
                if inn.contains("door") {
                    doors.push(Door { pos: e.world_pos(), open: false });
                } else if cn.contains("save") || inn.contains("save") {
                    // Save points use class `Gen_Save_Point` with instance type `Trigger_Inst`.
                    save_points.push(e.world_pos());
                } else if inn.contains("trigger") || cn == "trigger" {
                    triggers.push(e.world_pos());
                } else if cn.contains("syringe") {
                    pickups.push(e.world_pos());
                } else if (inn.contains("hunter") || inn.contains("leader")) && b.scene.skinned.iter().any(|s| s.entity_idx == i) {
                    let skinned_idx = b.scene.skinned.iter().position(|s| s.entity_idx == i).unwrap_or(0);
                    enemies.push(Enemy {
                        inst_idx: i,
                        skinned_idx,
                        pos: e.world_pos(),
                        yaw: 0.0,
                        hp: 60,
                        alive: true,
                        cd: 0.0,
                        anim: ANIM_IDLE,
                        anim_start: 0.0,
                        path: Vec::new(),
                        path_idx: 0,
                        path_t: 0.0,
                    });
                }
            }
        }
        let ai_graph: Option<GrfFile> = std::fs::read(level_dir.join("mapai_pc.grf"))
            .ok()
            .and_then(|raw| GrfFile::parse(&raw).ok());
        if let Some(g) = &ai_graph {
            println!(
                "ai graph: {} nodes, {} links, {} named paths, {} zones",
                g.nodes.len(), g.link_count(), g.paths.len(), g.zones.len()
            );
        }
        let initial_spawn = player.as_ref().map(|p| p.pos).unwrap_or([cam.pos[0], cam.pos[1] - EYE_HEIGHT, cam.pos[2]]);
        if opts.auto {
            // Test harness: bring the first door and two hunters next to the spawn
            // so the E / F / AI paths can be exercised without real key presses.
            if let Some(d) = doors.first_mut() {
                d.pos = [initial_spawn[0] + 0.8, initial_spawn[1], initial_spawn[2]];
            }
            if let Some(t) = triggers.first_mut() {
                *t = [initial_spawn[0] + 0.4, initial_spawn[1], initial_spawn[2]];
            }
            let mut moved = Vec::new();
            for (k, en) in enemies.iter_mut().take(2).enumerate() {
                en.pos = [initial_spawn[0] + 1.0 + k as f32 * 0.3, initial_spawn[1], initial_spawn[2] + 0.5];
                moved.push((en.inst_idx, en.pos));
            }
            if let Some(inst) = b.scene.inst.as_mut() {
                for (idx, wp) in moved {
                    if let Some(e) = inst.entities.get_mut(idx) {
                        e.pos = scene::world_to_inst(wp);
                    }
                }
            }
        }
        let mut actor: Option<ActorRig> = None;
        if !opts.no_entities && player.is_some() {
            if let Some(pm) = setup.as_ref().and_then(|s| s.player_model.clone()) {
                match scene::load_actor(&mut b.scene, game_root, &pm, &mut b.textures, &mut b.set, initial_spawn, cam.yaw) {
                    Some(rig) => {
                        let tris: usize = rig.mdl.entries[rig.entry_idx].meshes.iter().map(|m| m.faces.len()).sum();
                        println!("player model: {} -> global/{}_pc.mdl ({} blocks, {} tris)", pm, pm.to_ascii_lowercase(), rig.block_count, tris);
                        actor = Some(rig);
                    }
                    None => eprintln!("warning: player model {pm:?} not found in global/"),
                }
            } else {
                eprintln!("warning: no player model in resource1.glg");
            }
        }
        let mut gui_set = TextureSet::new();
        let _ = gui_set.add_archive(&game_root.join("global/pictures/gui_pc.tex"));
        let hs_bar = gui_set.texture("hs_bar");
        let hs_barfill = gui_set.texture("hs_barfill");
        println!(
            "logic: {} goals (GXT), {} doors, {} triggers, {} save points, {} pickups, {} hunters with model",
            goal_texts.len(), doors.len(), triggers.len(), save_points.len(), pickups.len(), enemies.len()
        );
        println!(
            "audio: music={} speech={} doors={} execute={} (music loop {})",
            music.is_some(), speech.is_some(), door_bank.is_some(), exec_bank.is_some(), if music_ok { "TRUE" } else { "FALSE" }
        );
        println!("hud: gui_pc.tex hs_bar={} hs_barfill={}", hs_bar.is_some(), hs_barfill.is_some());

        let level_name = title_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| level_title(bsp))
            .to_uppercase();
        let mut hp = 100i32;
        let mut goal_idx = 0usize;
        let mut goal_hit = vec![false; triggers.len()];
        let mut notice = String::new();
        let mut notice_until = 0.0f32;
        let mut prev_keys = (false, false, false, false);
        let mut enemy_hit_t = 0.0f32;
        let mut moving_actor = false;
        let mut auto_prev_notice = String::new();
        let tmp_save = std::env::temp_dir().join("mh2_recomp_save.txt");
        let _ = &save_points;
        let max_frames = opts.frames;
        let start = Instant::now();
        let mut last = start;
        let mut frames = 0u32;
        let mut render_ms = 0.0f64;
        let mut step_i = 0usize;
        let mut step_dist = 0.0f32;
        loop {
            if !window.pump() {
                break;
            }
            let now = Instant::now();
            let dt = (now - last).as_secs_f32().clamp(0.0001, 0.1);
            last = now;
            let elapsed = start.elapsed().as_secs_f32();
            let fr = frames;
            let auto = opts.auto;
            let kd = move |vk: i32, fr: u32| -> bool {
                if win32::key_down(vk) {
                    return true;
                }
                if !auto {
                    return false;
                }
                match vk {
                    0x57 => fr >= 4 && fr < 60,
                    0x45 => fr == 6,
                    0x46 => fr == 60 || fr == 80 || fr == 100,
                    0x74 => fr == 130,
                    0x78 => fr == 160,
                    _ => false,
                }
            };
            let fast = kd(0x10, fr);
            let key = |vk| if kd(vk, fr) { 1.0f32 } else { 0.0f32 };
            let turn = 90.0f32.to_radians() * dt * if fast { 2.5 } else { 1.0 };
            if kd(0x25, fr) {
                cam.yaw -= turn;
            }
            if kd(0x27, fr) {
                cam.yaw += turn;
            }
            if kd(0x26, fr) {
                cam.pitch = (cam.pitch + turn).clamp(-1.4, 1.4);
            }
            if kd(0x28, fr) {
                cam.pitch = (cam.pitch - turn).clamp(-1.4, 1.4);
            }
            if let Some(p) = player.as_mut() {
                let input = MoveInput {
                    forward: key(0x57) - key(0x53),
                    right: key(0x44) - key(0x41),
                    jump: kd(0x20, fr),
                    run: fast,
                };
                if input.jump && p.grounded {
                    if let (Some(bank), Some(&idx)) = (&sound, step_samples.first()) {
                        bank.play_vol(idx, 0.5, 0.0);
                    }
                }
                let before = p.pos;
                let mut left = dt;
                while left > 1e-5 {
                    let s = left.min(1.0 / 60.0);
                    p.step(&col, cam.yaw, &input, s);
                    left -= s;
                }
                // Closed doors block the player: push out of a 0.55 m cylinder.
                for d in doors.iter() {
                    if d.open {
                        continue;
                    }
                    let ddx = p.pos[0] - d.pos[0];
                    let ddz = p.pos[2] - d.pos[2];
                    let dd = (ddx * ddx + ddz * ddz).sqrt();
                    if dd < 0.55 {
                        let (ux, uz) = if dd > 1e-4 { (ddx / dd, ddz / dd) } else { (1.0, 0.0) };
                        p.pos[0] = d.pos[0] + ux * 0.55;
                        p.pos[2] = d.pos[2] + uz * 0.55;
                    }
                }
                // Pickups (syringes): heal 25 HP once when touched.
                let mut pi = 0usize;
                while pi < pickups.len() {
                    if dist_xz(pickups[pi], p.pos) < 1.2 {
                        pickups.remove(pi);
                        hp = (hp + 25).min(100);
                        notice = "SYRINGE USED (+25 HP)".to_string();
                        notice_until = elapsed + 2.0;
                    } else {
                        pi += 1;
                    }
                }
                let moved = ((p.pos[0] - before[0]).powi(2) + (p.pos[2] - before[2]).powi(2)).sqrt();
                moving_actor = moved > 0.002;
                if p.grounded {
                    step_dist += moved;
                    if step_dist > 1.7 && !step_samples.is_empty() {
                        step_dist = 0.0;
                        if let Some(bank) = &sound {
                            bank.play_vol(step_samples[step_i % step_samples.len()], 0.45, 0.0);
                            step_i += 1;
                        }
                    }
                }
                // objectives: trigger zones advance the GXT goal list
                for (ti, t) in triggers.iter().enumerate() {
                    if !goal_hit[ti] && dist_xz(*t, p.pos) < 2.5 {
                        goal_hit[ti] = true;
                        if goal_idx + 1 < goal_texts.len() {
                            goal_idx += 1;
                        }
                        notice = format!("CHECKPOINT: {}", goal_texts.get(goal_idx).map(|s| s.as_str()).unwrap_or("GOAL UPDATED"));
                        notice_until = elapsed + 3.5;
                        if let Some(sp) = &speech {
                            let n = sp.sample_count();
                            if n > 0 {
                                sp.play_vol(goal_idx % n, 1.0, 0.0);
                            }
                        }
                    }
                }
                let e_down = kd(0x45, fr);
                let f_down = kd(0x46, fr);
                let f5_down = kd(0x74, fr);
                let f9_down = kd(0x78, fr);
                if e_down && !prev_keys.0 {
                    let mut best: Option<usize> = None;
                    let mut bd = 2.8f32;
                    for (di, d) in doors.iter().enumerate() {
                        let dd = dist_xz(d.pos, p.pos);
                        if dd < bd {
                            bd = dd;
                            best = Some(di);
                        }
                    }
                    if let Some(di) = best {
                        doors[di].open = !doors[di].open;
                        if let Some(bank) = &door_bank {
                            let di = bank.find_contains("open").unwrap_or(0);
                            bank.play_vol(di, 0.8, 0.0);
                        }
                        notice = format!("DOOR {}", if doors[di].open { "OPENED" } else { "CLOSED" });
                    } else {
                        notice = "NO DOOR NEARBY".to_string();
                    }
                    notice_until = elapsed + 2.0;
                }
                if f_down && !prev_keys.1 {
                    let mut best: Option<usize> = None;
                    let mut bd = 2.4f32;
                    for (ei, en) in enemies.iter().enumerate() {
                        if en.alive {
                            let dd = dist_xz(en.pos, p.pos);
                            if dd < bd {
                                bd = dd;
                                best = Some(ei);
                            }
                        }
                    }
                    if let Some(ei) = best {
                        if enemies[ei].hp <= 30 {
                            enemies[ei].hp = 0;
                            enemies[ei].alive = false;
                            enemies[ei].anim = ANIM_DEAD;
                            enemies[ei].anim_start = elapsed;
                            hp = (hp + 25).min(100);
                            if let Some(bank) = &exec_bank {
                                bank.play_vol(0, 1.0, 0.0);
                            }
                            notice = "EXECUTION!".to_string();
                        } else {
                            enemies[ei].hp -= 34;
                            enemies[ei].anim = ANIM_HIT;
                            enemies[ei].anim_start = elapsed;
                            if enemies[ei].hp <= 0 {
                                enemies[ei].alive = false;
                                enemies[ei].anim = ANIM_DEAD;
                                notice = "HUNTER DOWN".to_string();
                            } else {
                                notice = format!("HIT (HUNTER HP {})", enemies[ei].hp);
                            }
                        }
                        notice_until = elapsed + 2.5;
                    }
                }
                if f5_down && !prev_keys.2 {
                    let text = format!(
                        "{bsp}\n{:.3} {:.3} {:.3}\n{:.4}\n{hp}\n{goal_idx}\n",
                        p.pos[0], p.pos[1], p.pos[2], cam.yaw
                    );
                    match std::fs::write(&tmp_save, text) {
                        Ok(_) => {
                            notice = "GAME SAVED".to_string();
                        }
                        Err(e) => {
                            notice = format!("SAVE FAILED: {e}");
                        }
                    }
                    notice_until = elapsed + 2.0;
                }
                if f9_down && !prev_keys.3 {
                    match std::fs::read_to_string(&tmp_save) {
                        Ok(t) => {
                            let lines: Vec<&str> = t.lines().collect();
                            if lines.first().copied() == Some(bsp) && lines.len() >= 5 {
                                if let (Some(pos), Some(yaw), Some(h), Some(g)) = (
                                    parse3(lines[1]),
                                    lines[2].parse::<f32>().ok(),
                                    lines[3].parse::<i32>().ok(),
                                    lines[4].parse::<usize>().ok(),
                                ) {
                                    p.pos = pos;
                                    cam.yaw = yaw;
                                    hp = h.clamp(1, 100);
                                    goal_idx = g.min(goal_texts.len().saturating_sub(1));
                                    notice = "GAME LOADED".to_string();
                                } else {
                                    notice = "SAVE CORRUPT".to_string();
                                }
                            } else {
                                notice = "NO SAVE FOR THIS LEVEL".to_string();
                            }
                        }
                        Err(_) => {
                            notice = "NO SAVE FILE".to_string();
                        }
                    }
                    notice_until = elapsed + 2.0;
                }
                prev_keys = (e_down, f_down, f5_down, f9_down);

                // Hunter AI: chase the player within 20 m (GRF navigation graph
                // waypoints when far, straight line when close), attack within
                // 1.25 m. Each hunter has its own animation state.
                if enemy_hit_t > 0.0 {
                    enemy_hit_t -= dt;
                }
                let mut dmg = 0i32;
                for ei in 0..enemies.len() {
                    if !enemies[ei].alive {
                        continue;
                    }
                    let idx = enemies[ei].inst_idx;
                    let cur = b
                        .scene
                        .inst
                        .as_ref()
                        .and_then(|inst| inst.entities.get(idx))
                        .map(|e| e.world_pos())
                        .unwrap_or(enemies[ei].pos);
                    let dx = p.pos[0] - cur[0];
                    let dz = p.pos[2] - cur[2];
                    let d = (dx * dx + dz * dz).sqrt();
                    let en = &mut enemies[ei];
                    if en.anim == ANIM_ATTACK && elapsed - en.anim_start > 0.65 {
                        en.anim = ANIM_IDLE;
                    }
                    if en.anim == ANIM_HIT && elapsed - en.anim_start > 0.6 {
                        en.anim = ANIM_IDLE;
                    }
                    if d >= 20.0 {
                        if en.anim == ANIM_WALK {
                            en.anim = ANIM_IDLE;
                        }
                        en.cd -= dt;
                        continue;
                    }
                    if d > 1.25 {
                        let mut goal = [p.pos[0], cur[1], p.pos[2]];
                        if d >= 3.5 {
                            if let Some(g) = &ai_graph {
                                en.path_t -= dt;
                                if en.path_t <= 0.0 {
                                    en.path_t = 0.7;
                                    en.path = match (g.nearest_node(cur), g.nearest_node(p.pos)) {
                                        (Some(a), Some(b)) => g.find_path(a, b).unwrap_or_default(),
                                        _ => Vec::new(),
                                    };
                                    en.path_idx = 0;
                                }
                                while en.path_idx + 1 < en.path.len() {
                                    let n = &g.nodes[en.path[en.path_idx]];
                                    let wd = ((n.pos[0] - cur[0]).powi(2) + (n.pos[2] - cur[2]).powi(2)).sqrt();
                                    if wd < 0.8 {
                                        en.path_idx += 1;
                                    } else {
                                        break;
                                    }
                                }
                                if let Some(&ni) = en.path.get(en.path_idx) {
                                    let n = &g.nodes[ni];
                                    let wd = ((n.pos[0] - cur[0]).powi(2) + (n.pos[2] - cur[2]).powi(2)).sqrt();
                                    let last = en.path_idx + 1 == en.path.len();
                                    if !(last && d < wd) && wd > 0.4 {
                                        goal = [n.pos[0], cur[1], n.pos[2]];
                                    }
                                }
                            }
                        }
                        let gx = goal[0] - cur[0];
                        let gz = goal[2] - cur[2];
                        let gd = (gx * gx + gz * gz).sqrt();
                        if gd > 0.02 {
                            let step = (1.8 * dt).min(gd);
                            let nx = cur[0] + gx / gd * step;
                            let nz = cur[2] + gz / gd * step;
                            en.pos = [nx, cur[1], nz];
                            en.yaw = gx.atan2(gz);
                            if en.anim != ANIM_WALK {
                                en.anim = ANIM_WALK;
                                en.anim_start = elapsed;
                            }
                            if let Some(inst) = b.scene.inst.as_mut() {
                                if let Some(e) = inst.entities.get_mut(idx) {
                                    scene::set_entity_pose(e, [nx, cur[1], nz], en.yaw);
                                }
                            }
                        }
                    } else {
                        en.yaw = dx.atan2(dz);
                        if en.anim == ANIM_WALK {
                            en.anim = ANIM_IDLE;
                        }
                        if let Some(inst) = b.scene.inst.as_mut() {
                            if let Some(e) = inst.entities.get_mut(idx) {
                                scene::set_entity_pose(e, cur, en.yaw);
                            }
                        }
                        if en.cd <= 0.0 && enemy_hit_t <= 0.0 {
                            en.cd = 1.3;
                            en.anim = ANIM_ATTACK;
                            en.anim_start = elapsed;
                            enemy_hit_t = 0.9;
                            dmg += 8;
                            notice = "HUNTER ATTACK!".to_string();
                            notice_until = elapsed + 1.5;
                        }
                    }
                    en.cd -= dt;
                }
                if dmg > 0 {
                    hp -= dmg;
                    if hp <= 0 {
                        hp = 100;
                        p.pos = initial_spawn;
                        p.vy = 0.0;
                        notice = "YOU DIED - RESPAWN AT START".to_string();
                        notice_until = elapsed + 3.0;
                    }
                }
            } else {
                let speed = if fast { 28.0 } else { 6.0 } * dt;
                let (right, up, forward) = cam.basis();
                let move_keys = [
                    (0x57, forward, 1.0f32),
                    (0x53, forward, -1.0),
                    (0x41, right, -1.0),
                    (0x44, right, 1.0),
                    (0x20, up, 1.0),
                    (0x11, up, -1.0),
                ];
                for (vk, axis, sign) in move_keys {
                    if kd(vk, fr) {
                        let step = sign * speed;
                        for k in 0..3 {
                            cam.pos[k] += axis[k] * step;
                        }
                    }
                }
            }
            if let Some(p) = &player {
                if opts.first_person {
                    cam.pos = p.eye_pos();
                } else {
                    let fy = [cam.yaw.sin(), 0.0, cam.yaw.cos()];
                    cam.pos = [p.pos[0] - fy[0] * 3.2, p.pos[1] + 1.9, p.pos[2] - fy[2] * 3.2];
                }
            }
            // Per-entity posing: each hunter uses its own state clip, all other
            // skinned entities keep the level idle loop.
            {
                let enemy_skinned: Vec<usize> = enemies.iter().map(|e| e.skinned_idx).collect();
                if let Some(c) = &clip {
                    for si in 0..b.scene.skinned.len() {
                        if !enemy_skinned.contains(&si) {
                            scene::update_skinned(&mut b.scene, si, Some((c, elapsed)));
                        }
                    }
                }
                for ei in 0..enemies.len() {
                    let en = &enemies[ei];
                    let pose: Option<(&IfpClip, f32)> = match en.anim {
                        ANIM_WALK => walk_clip.as_ref().map(|c| (c, elapsed - en.anim_start)),
                        ANIM_ATTACK => attack_clip
                            .as_ref()
                            .or(hit_clip.as_ref())
                            .map(|c| (c, (elapsed - en.anim_start).min(c.duration))),
                        ANIM_HIT => hit_clip.as_ref().map(|c| (c, (elapsed - en.anim_start).min(c.duration))),
                        ANIM_DEAD => death_clip.as_ref().map(|c| (c, (elapsed - en.anim_start).min(c.duration))),
                        _ => clip.as_ref().map(|c| (c, elapsed)),
                    };
                    if let Some((c, t)) = pose {
                        scene::update_skinned(&mut b.scene, en.skinned_idx, Some((c, t)));
                    }
                }
            }
            if let (Some(rig), Some(p)) = (actor.as_mut(), player.as_ref()) {
                scene::set_actor_pose(rig, p.pos, cam.yaw);
                let use_walk = moving_actor && walk_clip.is_some();
                scene::update_actor(&mut b.scene, rig, if use_walk { walk_clip.as_ref() } else { clip.as_ref() }, elapsed);
            }
            if opts.auto && notice != auto_prev_notice {
                println!("[auto] frame {fr}: {notice} (hp {hp}, goal {}) [doors_open {}]", goal_idx + 1, doors.iter().filter(|d| d.open).count());
                auto_prev_notice = notice.clone();
            }
            let t0 = Instant::now();
            let mut frame = raster::render_scene(&b.world, &b.scene.extra, &b.textures, &cam, w, h);
            render_ms += t0.elapsed().as_secs_f64() * 1000.0;
            if !opts.no_hud {
                let hs = if w >= 640 { 2 } else { 1 };
                let pos_line = match &player {
                    Some(p) => format!("POS {:.1} {:.1} {:.1}  HP {}  GROUNDED {}", p.pos[0], p.pos[1], p.pos[2], hp, if p.grounded { "YES" } else { "NO" }),
                    None => format!("POS {:.1} {:.1} {:.1}  FLY", cam.pos[0], cam.pos[1], cam.pos[2]),
                };
                let alive = enemies.iter().filter(|e| e.alive).count();
                let logic_line = format!(
                    "GOAL {}/{}  HUNTERS {}/{}  DOORS {}/{}  TRIGGERS {}/{}",
                    (goal_idx + 1).min(goal_texts.len().max(1)), goal_texts.len(),
                    alive, enemies.len(),
                    doors.iter().filter(|d| d.open).count(), doors.len(),
                    goal_hit.iter().filter(|x| **x).count(), triggers.len()
                );
                let anim_line = match &clip {
                    Some(c) => format!("ANIM {} {:.1}S", truncate(&c.name, 22), elapsed % c.duration),
                    None => "ANIM OFF".to_string(),
                };
                let helpers = [pos_line.as_str(), logic_line.as_str(), anim_line.as_str()];
                hud::draw_panel(&mut frame, &level_name, &helpers, hs);
                hud::draw_hp_bar(&mut frame, 8, h as i32 - 96 - 36, 24, 96, hp as f32 / 100.0, hs_bar.as_ref(), hs_barfill.as_ref());
                let obj = match goal_texts.get(goal_idx) {
                    Some(g) => format!("GOAL: {}", g),
                    None => "GOAL: FREE ROAM".to_string(),
                };
                let oy = h as i32 - 7 * hs - 6 - 12 * hs;
                hud::draw_text_shadow(&mut frame, 40, oy, hs, &truncate(&obj, 46), [255, 225, 120]);
                if elapsed < notice_until && !notice.is_empty() {
                    let nw = hud::text_width(&notice, hs);
                    let nx = ((w as i32 - nw) / 2).max(40);
                    hud::draw_text_shadow(&mut frame, nx, oy - 12 * hs, hs, &truncate(&notice, 50), [255, 255, 255]);
                }
                let help = "WASD MOVE  ARROWS LOOK  E DOOR  F ATTACK/EXECUTE  F5 SAVE  F9 LOAD  SHIFT RUN  ESC QUIT";
                let help_scale = if w >= 1000 { hs } else { 1 };
                let hy = h as i32 - 7 * help_scale - 6;
                hud::draw_text_shadow(&mut frame, 6, hy, help_scale, help, [200, 200, 200]);
            }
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
        let alive_end = enemies.iter().filter(|e| e.alive).count();
        println!(
            "logic end: hp={hp} goal={} doors_open={} triggers_hit={} hunters_alive={}/{} last_notice={:?} save_file={}",
            goal_idx + 1, doors.iter().filter(|d| d.open).count(), goal_hit.iter().filter(|x| **x).count(),
            alive_end, enemies.len(), notice, tmp_save.is_file()
        );
        if let Some(p) = &player {
            println!(
                "player end: feet=({:.2},{:.2},{:.2}) grounded={}",
                p.pos[0], p.pos[1], p.pos[2], p.grounded
            );
        }
        println!(
            "presented {frames} frames in {total:.2} s ({avg:.1} ms render per frame at {w}x{h})"
        );
        audio::stop_all();
        manhunt2_recomp::mixer::shutdown();
        Ok(())
    }
}

fn cmd_snd(args: &[String]) -> Result<(), String> {
    let fsb = args.first().ok_or("missing file.fsb")?;
    let which = args.get(1).ok_or("missing sample index or name")?;
    let mut loop_play = false;
    let mut seconds = 0.0f32;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--loop" => loop_play = true,
            "--seconds" => {
                seconds = args.get(i + 1).ok_or("--seconds needs a value")?.parse().map_err(|_| "bad --seconds")?;
                i += 1;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    let bank = SoundBank::load(Path::new(fsb))?;
    let idx = match which.parse::<usize>() {
        Ok(n) if n < bank.sample_count() => n,
        _ => bank.find_contains(which).ok_or_else(|| format!("{fsb}: no sample matches {which:?}"))?,
    };
    let s = &bank.bank.samples[idx];
    println!(
        "sample {idx}: {} ({}, {} Hz, {} ch, {} samples = {:.2}s)",
        s.name, s.codec(), s.freq, s.channels, s.samples, s.samples as f64 / s.freq.max(1) as f64
    );
    let ok = if loop_play { bank.play_loop(idx) } else { bank.play(idx) };
    println!("mixer voice started -> {}", if ok { "TRUE" } else { "FALSE" });
    if seconds > 0.0 {
        std::thread::sleep(std::time::Duration::from_secs_f32(seconds));
        println!("active voices after {seconds:.1}s: {}", manhunt2_recomp::mixer::active_voices());
        audio::stop_all();
        println!("stopped after {seconds:.1}s");
    }
    manhunt2_recomp::mixer::shutdown();
    Ok(())
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn cmd_play(args: &[String]) -> Result<(), String> {
    let bsp = args.first().ok_or("missing scene.bsp")?;
    let opts = parse_opts(&args[1..])?;
    play_level(bsp, &opts, None)
}

fn cmd_levels(args: &[String]) -> Result<(), String> {
    let root = args.first().map(|s| s.as_str()).unwrap_or("Manhunt2");
    let levels = mission::level_list(Path::new(root))?;
    for (i, lv) in levels.iter().enumerate() {
        let dir = Path::new(root).join("levels").join(lv);
        let setup = mission::load_level_setup(&dir);
        let has_bsp = dir.join("scene1_pc.bsp").is_file();
        match setup {
            Some(s) => println!(
                "{:2}. {:<22} bsp={} model={:<20} far_clip={:?} weather={:?}",
                i + 1, lv, if has_bsp { "yes" } else { "no " },
                s.player_model.unwrap_or_default(), s.far_clip, s.startup_weather.unwrap_or_default()
            ),
            None => println!("{:2}. {:<22} bsp={}", i + 1, lv, if has_bsp { "yes" } else { "no " }),
        }
    }
    Ok(())
}

/// Draw one level-select frame: original `FE_mainmenu_layer03` background
/// art (aspect-fill, darkened), `FE_MH2_logo` title, level icons `a00..a19`
/// from `gui_pc.tex`, list with the selected row highlighted.
fn draw_menu_screen(
    frame: &mut Frame,
    levels: &[String],
    sel: usize,
    icons: &[Option<manhunt2_recomp::raster::Texture>],
    bg: Option<&manhunt2_recomp::raster::Texture>,
    logo: Option<&manhunt2_recomp::raster::Texture>,
) {
    let (w, h) = (frame.width as i32, frame.height as i32);
    for px in frame.rgba.chunks_exact_mut(4) {
        px[0] = 8;
        px[1] = 8;
        px[2] = 10;
        px[3] = 255;
    }
    if let Some(bg) = bg {
        let bga = bg.width as f32 / bg.height.max(1) as f32;
        let scr = w as f32 / h.max(1) as f32;
        let (dw, dh) = if scr > bga {
            (w, (w as f32 / bga) as i32)
        } else {
            ((h as f32 * bga) as i32, h)
        };
        hud::draw_image(frame, (w - dw) / 2, (h - dh) / 2, dw, dh, bg, 1);
    }
    // Darken the art so the list stays readable.
    for px in frame.rgba.chunks_exact_mut(4) {
        px[0] = (px[0] as u32 * 3 / 5) as u8;
        px[1] = (px[1] as u32 * 3 / 5) as u8;
        px[2] = (px[2] as u32 * 3 / 5) as u8;
    }
    let hs = if w >= 640 { 2 } else { 1 };
    if let Some(logo) = logo {
        let lw = (w * 26 / 100).max(180);
        let lh = lw * logo.height as i32 / logo.width.max(1) as i32;
        hud::draw_image(frame, (w - lw) / 2, 8, lw, lh, logo, 1);
    }
    let top = (16 + 16 * hs + 10).max(8 + 14 * hs);
    hud::draw_text_shadow(frame, 20, top, hs, "SELECT LEVEL", [235, 220, 120]);
    let list_top = top + 13 * hs;
    let row_h = 10 * hs + 2;
    let visible = ((h - list_top - 8 * hs - 12) / row_h).max(3) as usize;
    let start_row = if sel >= visible { sel + 1 - visible } else { 0 };
    for (row, lv) in levels.iter().enumerate().skip(start_row).take(visible) {
        let y = list_top + (row - start_row) as i32 * row_h;
        if row == sel {
            hud::fill_rect(frame, 16, y - 2, w - 32, row_h - 2, [64, 54, 22]);
        }
        if let Some(Some(tex)) = icons.get(row) {
            hud::draw_image(frame, 22, y - hs, 10 * hs, 10 * hs, tex, 1);
        }
        let label = format!("{:2} {}", row + 1, lv);
        hud::draw_text_shadow(
            frame,
            24 + 12 * hs,
            y,
            hs,
            &label,
            if row == sel { [255, 240, 150] } else { [225, 225, 225] },
        );
    }
    let help = "W/S OR ARROWS SELECT   ENTER PLAY   ESC QUIT";
    hud::draw_text_shadow(frame, 20, h - 8 * hs - 12, hs, help, [190, 190, 190]);
}

fn cmd_menu(args: &[String]) -> Result<(), String> {
    let opts = parse_opts(args)?;
    let root = Path::new("Manhunt2");
    let levels = mission::level_list(root)?;
    let (w, h) = opts.size.unwrap_or((800, 450));
    let mut gui_set = TextureSet::new();
    let _ = gui_set.add_archive(Path::new("Manhunt2/global/pictures/gui_pc.tex"));
    let icons: Vec<Option<manhunt2_recomp::raster::Texture>> =
        (0..levels.len()).map(|i| gui_set.texture(&format!("a{i:02}"))).collect();
    let bg = gui_set.texture("FE_mainmenu_layer03");
    let logo = gui_set.texture("FE_MH2_logo");
    if let Some(out) = &opts.png {
        let mut frame = Frame { width: w, height: h, rgba: vec![0u8; (w * h * 4) as usize] };
        draw_menu_screen(&mut frame, &levels, 0, &icons, bg.as_ref(), logo.as_ref());
        png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
        println!(
            "wrote {out} ({w}x{h}) | menu textures: background={} logo={} icons={}/{}",
            bg.is_some(), logo.is_some(), icons.iter().filter(|i| i.is_some()).count(), levels.len()
        );
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let _ = (levels, w, h, icons, bg, logo);
        Err("menu needs Windows (use --png to render a frame)".into())
    }
    #[cfg(windows)]
    {
        use manhunt2_recomp::win32::{self, Window};
        let mut window = Window::new("Manhunt 2 Rust Recomp — select level", w, h)?;
        let mut sel = 0usize;
        let mut prev = (false, false, false); // up, down, enter
        let mut want_play: Option<String> = None;
        let mut menu_frames = 0u32;
        loop {
            if !window.pump() {
                break;
            }
            let up = win32::key_down(0x26) || win32::key_down(0x57);
            let down = win32::key_down(0x28) || win32::key_down(0x53);
            let enter = win32::key_down(0x0D);
            if up && !prev.0 && sel > 0 {
                sel -= 1;
            }
            if down && !prev.1 && sel + 1 < levels.len() {
                sel += 1;
            }
            if enter && !prev.2 {
                want_play = Some(levels[sel].clone());
            }
            prev = (up, down, enter);
            if want_play.is_some() {
                break;
            }
            let mut frame = Frame {
                width: w,
                height: h,
                rgba: vec![0u8; (w * h * 4) as usize],
            };
            draw_menu_screen(&mut frame, &levels, sel, &icons, bg.as_ref(), logo.as_ref());
            window.present(&frame.rgba);
            menu_frames += 1;
            if let Some(max) = opts.frames {
                if menu_frames >= max {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        drop(window);
        if let Some(level) = want_play {
            let bsp = root.join("levels").join(&level).join("scene1_pc.bsp");
            if !bsp.is_file() {
                return Err(format!("missing {}", bsp.display()));
            }
            let bsp_text = bsp.to_string_lossy().to_string();
            return play_level(&bsp_text, &opts, Some(&level));
        }
        Ok(())
    }
}
