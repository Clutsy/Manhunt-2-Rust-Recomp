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
use manhunt2_recomp::gxt::Gxt;
use manhunt2_recomp::hud;
use manhunt2_recomp::mission;
use manhunt2_recomp::mls::{MlsFile, MlsScript};
use manhunt2_recomp::mls_vm::{AiGoal, AiGoalKind, GameHost, ScriptEngine};
use manhunt2_recomp::physics::{Collider, MoveInput, Player, EYE_HEIGHT};
use manhunt2_recomp::png;
use manhunt2_recomp::raster::{
    self, load_world_textures, Camera, Frame, TextureSet, WorldTextures,
};
use manhunt2_recomp::scene::{self, ActorRig, EntityScene};
use manhunt2_recomp::sfxmap::SfxMap;
use manhunt2_recomp::votag::VoiceMap;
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
               [--third-person] [--mute] [--auto-test] [--auto-walk] [--png out.png]
               [--png-frame N] [--script-entity NAME]
               --auto-walk: like --auto-test but the two hunters start ~3 m away
               facing the player, so they walk to the player before attacking
               --png out.png [--png-frame N]: save a frame of the play loop
               --script-entity NAME: run that MLS script (by entity name) on
               trigger hits when no script matches the zone name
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
    /// Auto-test variant: hunters start farther away and walk to the player.
    auto_walk: bool,
    /// MLS script entity run on trigger hits when no script matches the zone name.
    script_entity: Option<String>,
    png: Option<String>,
    /// Frame number saved to `--png` in `play` (default: last frame).
    png_frame: Option<u32>,
    /// Difficulty returned to scripts by `GetDifficultyLevel` (1 = normal).
    difficulty: Option<i32>,
    /// Save `--png` on the first frame of a script cutscene camera.
    png_cutscene: bool,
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
            "--auto-walk" => {
                o.auto = true;
                o.auto_walk = true;
            }
            "--png-frame" => {
                o.png_frame = Some(need(i, "--png-frame")?.parse().map_err(|_| "bad --png-frame")?);
                i += 1;
            }
            "--difficulty" => {
                o.difficulty = Some(need(i, "--difficulty")?.parse().map_err(|_| "bad --difficulty")?);
                i += 1;
            }
            "--png-cutscene" => o.png_cutscene = true,
            "--script-entity" => {
                o.script_entity = Some(need(i, "--script-entity")?.clone());
                i += 1;
            }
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
    name: String,
    pos: [f32; 3],
    open: bool,
}

/// Apply the door states written by the mission scripts (`SetDoorState`) to the
/// play doors (matched by entity name).
fn sync_doors_from_vm(host: &GameHost, doors: &mut [Door]) {
    for d in doors.iter_mut() {
        if let Some(&st) = host.doors.get(&d.name.to_ascii_lowercase()) {
            d.open = st != 0;
        }
    }
}

const ANIM_IDLE: u8 = 0;
const ANIM_WALK: u8 = 1;
const ANIM_ATTACK: u8 = 2;
const ANIM_HIT: u8 = 3;
const ANIM_DEAD: u8 = 4;

struct Enemy {
    name: String,
    inst_idx: usize,
    skinned_idx: Option<usize>,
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
    /// AI state: alerted = chasing/attacking the player.
    alerted: bool,
    lost_t: f32,
    last_seen: [f32; 3],
    /// Seconds left of the search around the last seen point.
    search_t: f32,
    /// Script AI runtime: current mode ("idle", "patrol", "goto", "hunt",
    /// "search"), the script goal/path now driving the hunter, and the
    /// current node index on the script idle path.
    ai_mode: &'static str,
    ai_goal: String,
    patrol_i: usize,
    wait_t: f32,
}

fn dist_xz(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dz = a[2] - b[2];
    (dx * dx + dz * dz).sqrt()
}

/// Distance gain (1 at 0 m, 0.15 at 28 m or more) and stereo pan (-1 left,
/// +1 right) of a sound source relative to the listener and camera yaw.
/// Interpolate cutscene camera keys `(time s, pos)` at script time `t`.
fn interp_keys(keys: &[(f32, [f32; 3])], t: f32) -> [f32; 3] {
    let mut ks = keys.to_vec();
    ks.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if t <= ks[0].0 {
        return ks[0].1;
    }
    for w in ks.windows(2) {
        if t <= w[1].0 {
            let span = (w[1].0 - w[0].0).max(1e-4);
            let f = ((t - w[0].0) / span).clamp(0.0, 1.0);
            return [
                w[0].1[0] + (w[1].1[0] - w[0].1[0]) * f,
                w[0].1[1] + (w[1].1[1] - w[0].1[1]) * f,
                w[0].1[2] + (w[1].1[2] - w[0].1[2]) * f,
            ];
        }
    }
    ks[ks.len() - 1].1
}

/// GXT lookup for script texts (level table first, then global `game.gxt`).
/// Returns `(clean text, duration ms, key)`; `Gxt::get_pc` applies PC
/// overrides (`_PC`) and subtitle takes (`_A`).
fn gxt_lookup(level: Option<&Gxt>, global: Option<&Gxt>, id: &str) -> Option<(String, u32, String)> {
    for g in [level, global].into_iter().flatten() {
        if let Some(e) = g.get_pc(id) {
            return Some((mission::clean_game_text(&e.text), e.duration_ms, e.name.clone()));
        }
    }
    None
}

/// Register GXT display durations on the VM host for `IsGameTextDisplaying`:
/// exact keys plus the base key of `_PC` overrides (`MOVE1_PC` -> `MOVE1`).
fn register_gxt_durations(host: &mut GameHost, g: &Gxt) {
    for e in &g.entries {
        if e.duration_ms == 0 {
            continue;
        }
        let name = e.name.to_ascii_uppercase();
        let is_pc = name.ends_with("_PC");
        let dur = e.duration_ms as i64;
        if is_pc {
            let base = name[..name.len() - 3].to_string();
            host.gxt_durations.insert(name, dur);
            host.gxt_durations.insert(base, dur);
        } else {
            host.gxt_durations.entry(name).or_insert(dur);
        }
    }
}

/// Word wrap for HUD game text.
fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > max_chars {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Script-requested speech/subtitle (`PlayScriptAudioStream*`,
/// `FrisbeeSpeechPlay`) or level SFX event (`PlayAudioLoopedFromEntity`,
/// `PlayScriptAudioStreamAux`): voices play from `Scripted.fsb` (tag CRC),
/// SFX events from the level `SFX/<short>.fsb` bank, subtitles from GXT.
/// Unmapped ids log a warning and stay silent (no random speech bank sample).
fn play_script_speech(
    id: &str,
    origin: &str,
    sfx: &mut Option<SfxMap>,
    scripted: &Option<SoundBank>,
    voices: &Option<VoiceMap>,
    gxt: Option<&Gxt>,
    global: Option<&Gxt>,
    notice: &mut String,
    notice_until: &mut f32,
    elapsed: f32,
    verbose: bool,
) {
    let hit = gxt_lookup(gxt, global, id);
    let text = hit.as_ref().map(|(t, _, _)| t.clone());
    let shown = text.clone().unwrap_or_else(|| "(no GXT subtitle)".to_string());
    // 1. Named voice tag -> CRC32 in Scripted.dir -> sample in Scripted.fsb.
    // 2. Level SFX event (`LEVEL` bank): SFX/<short>.ini -> FEV -> FSB. A
    //    level event name can also collide with a `Scripted.dir` path
    //    (`HANG`), so the named tag is checked first and the SFX bank second.
    // 3. Speech id without a tag record: path named after the id itself
    //    (`LEO16A` -> `leo16a`, sample 93).
    let mut voice = voices.as_ref().and_then(|m| m.resolve_tag(id));
    if voice.is_none() {
        if let Some(map) = sfx.as_mut() {
            if let Some((idx, played)) = map.play(id, 1.0, 0.0) {
                if verbose {
                    println!("[audio] sfx {id} from {origin} -> SFX {} sample {idx} (played={played})", map.label);
                }
                return;
            }
        }
        voice = voices.as_ref().and_then(|m| m.resolve(id));
    }
    if let Some(v) = voice {
        match scripted {
            Some(bank) => {
                let n = bank.sample_count();
                if v.sample < n {
                    let played = bank.play_vol(v.sample, 1.0, 0.0);
                    if verbose {
                        println!(
                            "[audio] voice {id} from {origin} -> Scripted.fsb sample {n0}/{n} tag {tag} ({ms} ms) (played={played}): {shown}",
                            n0 = v.sample,
                            tag = v.tag,
                            ms = v.duration_ms
                        );
                    }
                }
            }
            None => {
                if verbose {
                    println!("[audio] voice {id} from {origin} -> tag {} sample {} (muted): {shown}", v.tag, v.sample);
                }
            }
        }
        // Only voice ids with a GXT entry have a subtitle; voice-only ids
        // (`BGCRSH`, `SEQ2`, `FLASH1`, ...) must not overwrite the HUD notice
        // with `ID: ID`.
        if let Some(t) = &text {
            *notice = format!("{}: {}", id, truncate(t, 48));
            *notice_until = elapsed + 3.0;
        }
        return;
    }
    // Not mapped: silent, keep the subtitle if the GXT has one.
    if verbose {
        println!("[audio] UNMAPPED {id} from {origin} (no Scripted tag, no SFX event): {shown}");
    }
    if let Some(t) = &text {
        *notice = format!("{}: {}", id, truncate(t, 48));
        *notice_until = elapsed + 3.0;
    }
}

fn spatial(cam_yaw: f32, listener: [f32; 3], src: [f32; 3]) -> (f32, f32) {
    let dx = src[0] - listener[0];
    let dz = src[2] - listener[2];
    let dist = (dx * dx + dz * dz).sqrt();
    let gain = (1.0 - dist / 28.0).clamp(0.15, 1.0);
    let rx = dx * cam_yaw.cos() - dz * cam_yaw.sin();
    let pan = (rx / dist.max(0.6)).clamp(-1.0, 1.0);
    (gain, pan)
}

fn parse3(s: &str) -> Option<[f32; 3]> {
    let p: Vec<f32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if p.len() == 3 {
        Some([p[0], p[1], p[2]])
    } else {
        None
    }
}

/// Identifiers of the level state enum (`tLevelState = ( A, B, ... );`) from
/// the shipped levelscript source; index = value of the `lLevelState` variable.
fn has_entry(s: &MlsScript, entry: &str) -> bool {
    s.funcs.iter().any(|f| f.name.eq_ignore_ascii_case(entry))
}

/// Find the OnEnterTrigger script of a trigger: the script whose entity has
/// the trigger name (A01), or a shared dispatcher script whose OnEnterTrigger
/// source names this trigger (A02: every trigger uses `genTrigger`).
/// `entity_scripts` is the `SetEntityScriptsFromEntity` map: dynamically
/// named triggers (A02 `TrigC1_(O)`) borrow the script of `Trig1_(O)`.
fn trigger_script_for(
    m: &MlsFile,
    name: &str,
    entity_scripts: &std::collections::HashMap<String, String>,
) -> Option<usize> {
    let mut cur = name.to_ascii_lowercase();
    for _ in 0..8 {
        if let Some(i) = trigger_script_direct(m, &cur) {
            return Some(i);
        }
        match entity_scripts.get(&cur) {
            Some(next) if next != &cur => cur = next.clone(),
            _ => break,
        }
    }
    None
}

fn trigger_script_direct(m: &MlsFile, name: &str) -> Option<usize> {
    if let Some(i) = m
        .scripts
        .iter()
        .position(|s| s.entity.eq_ignore_ascii_case(name) && has_entry(s, "onentertrigger"))
    {
        return Some(i);
    }
    let needle = format!("'{}'", name.to_ascii_lowercase());
    m.scripts.iter().position(|s| {
        has_entry(s, "onentertrigger")
            && s.source
                .as_deref()
                .map_or(false, |src| src.to_ascii_lowercase().contains(&needle))
    })
}

fn parse_level_state_enum(source: &str) -> Vec<String> {
    for line in source.lines() {
        let l = line.to_ascii_lowercase();
        if l.contains("tlevelstate") && l.contains("= (") {
            if let (Some(a), Some(b)) = (line.find('('), line.rfind(')')) {
                return line[a + 1..b]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
    }
    Vec::new()
}

/// Report levelscript state changes read from the shared level variable
/// (`lLevelState`); the camera state also adds camera evidence.
fn report_state(eng: &mut ScriptEngine, info: &Option<(u32, Vec<String>)>, last: &mut Option<u32>) {
    let Some((off, names)) = info else { return };
    let Some(v) = eng.level.get(off).copied() else { return };
    if *last == Some(v) {
        return;
    }
    *last = Some(v);
    let name = names.get(v as usize).cloned().unwrap_or_else(|| format!("state_{v}"));
    println!(
        "[state] lLevelState = {v} ({name}) goals={:?} evidence={} time={} ms",
        eng.host.goals, eng.host.evidence.len(), eng.host.time_ms
    );
    if name.eq_ignore_ascii_case("SpottedByCamera") && eng.host.add_evidence("camera", "triggerSecuCam") {
        println!("[score] evidence camera: triggerSecuCam (score {})", eng.host.score_points);
    }
}

/// Fire a hunter script event (`ondeath`, `ondamage`) when the play layer kills
/// a hunter; returns a short description for the log.
fn run_hunter_event(eng: &mut ScriptEngine, entity: &str, entry: &str) -> Option<String> {
    let si = eng.find_script(entity)?;
    if !eng.mls.scripts[si].funcs.iter().any(|f| f.name.eq_ignore_ascii_case(entry)) {
        return None;
    }
    eng.max_steps = 500_000;
    let out = eng.run_on(entity, entry).unwrap_or_default();
    let st = if out.finished { "finished" } else if out.waiting { "waiting" } else { "stopped" };
    Some(format!("{}::{} state={} steps={} calls={} error={:?}", entity, entry, st, out.steps, out.calls, out.error))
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
        let goal_pairs: Vec<(String, String)> = mission::goals(level_dir, &level_folder)
            .into_iter()
            .filter(|(k, _)| !k.ends_with("_PC"))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let goal_keys: Vec<String> = goal_pairs.iter().map(|(k, _)| k.to_ascii_uppercase()).collect();
        let goal_texts: Vec<String> = goal_pairs.into_iter().map(|(_, v)| v).collect();
        // GXT text tables: level subtitles/game texts and the global table
        // (`game.gxt`). `Gxt::get_pc` applies the PC overrides (`_PC`) and
        // the subtitle alternate takes (`_A`).
        let gxt: Option<Gxt> = std::fs::read(level_dir.join(format!("{level_folder}.gxt")))
            .ok()
            .and_then(|raw| Gxt::parse(&raw).ok());
        let global_gxt: Option<Gxt> = std::fs::read(game_root.join("global/game.gxt"))
            .ok()
            .and_then(|raw| Gxt::parse(&raw).ok());
        // Level sound effects: SFX/<short>.{ini,fev,fsb} maps LEVEL events
        // (`HANG`, `WATERDRIP`, `INMATE1`, ...) to samples of the level bank.
        let mut sfx_map: Option<SfxMap> = SfxMap::load(game_root, &level_folder);
        let mut music: Option<SoundBank> = None;
        let door_bank: Option<SoundBank> = if opts.mute { None } else { SoundBank::load(&game_root.join("audio/PC/SFX/doors.fsb")).ok() };
        let exec_bank: Option<SoundBank> = if opts.mute { None } else { SoundBank::load(&game_root.join("audio/PC/SFX/execute.fsb")).ok() };
        let weapons_bank: Option<SoundBank> = if opts.mute { None } else { SoundBank::load(&game_root.join("audio/PC/SFX/weapons.fsb")).ok() };
        let punch_idx = weapons_bank.as_ref().and_then(|b| {
            b.find_contains("punch 1")
                .or_else(|| b.find_contains("punch14"))
                .or_else(|| b.find_contains("punch"))
        });
        let hit_idx = weapons_bank.as_ref().and_then(|b| {
            b.find_contains("heavy_flesh_hit_1")
                .or_else(|| b.find_contains("flesh_hit"))
                .or_else(|| b.find_contains("punch_body"))
        });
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
        }
        // Real voice mapping: Scripted/<level>.tag + Scripted.dir CRC32 ->
        // sample index in Scripted.fsb (basic headers, numbered samples).
        let voices: Option<VoiceMap> = VoiceMap::load(game_root, &level_folder);
        let scripted_bank: Option<SoundBank> = if opts.mute {
            None
        } else {
            SoundBank::load(&game_root.join("audio/PC/Scripted.fsb")).ok()
        };
        if let Some(v) = &voices {
            println!(
                "audio voices: {} tags in {}.tag, Scripted.dir entries {}, Scripted.fsb loaded={}",
                v.tag_count(),
                level_folder,
                v.dir_len(),
                scripted_bank.is_some()
            );
        }
        let mut music_ok = false;
        if let Some(m) = &music {
            if m.sample_count() > 0 {
                music_ok = m.play_loop_vol(0, 0.35);
            }
        }
        let mut doors: Vec<Door> = Vec::new();
        let mut triggers: Vec<[f32; 3]> = Vec::new();
        let mut trigger_names: Vec<String> = Vec::new();
        let mut save_points: Vec<[f32; 3]> = Vec::new();
        let mut pickups: Vec<[f32; 3]> = Vec::new();
        let mut enemies: Vec<Enemy> = Vec::new();
        if let Some(inst) = b.scene.inst.as_ref() {
            for (i, e) in inst.entities.iter().enumerate() {
                let inn = e.inst_name.to_ascii_lowercase();
                let cn = e.class_name.to_ascii_lowercase();
                if inn.contains("door") {
                    doors.push(Door { name: e.inst_name.clone(), pos: e.world_pos(), open: false });
                } else if cn.contains("save") || inn.contains("save") {
                    // Save points use class `Gen_Save_Point` with instance type `Trigger_Inst`.
                    save_points.push(e.world_pos());
                } else if inn.contains("trigger") || cn == "trigger" {
                    triggers.push(e.world_pos());
                    trigger_names.push(e.inst_name.clone());
                } else if cn.contains("syringe") {
                    pickups.push(e.world_pos());
                } else if (inn.contains("hunter") || inn.contains("leader")) && !cn.starts_with("plr_") {
                    // Humanoid hunter/leader placement. Some levels (A02) ship
                    // non-skinned baked models (wat_bod*): they still belong to
                    // the AI/script layer, only Their visual pose is static.
                    let skinned_idx = b.scene.skinned.iter().position(|s| s.entity_idx == i);
                    enemies.push(Enemy {
                        name: e.inst_name.to_ascii_lowercase(),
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
                        alerted: false,
                        lost_t: 0.0,
                        last_seen: [0.0; 3],
                        search_t: 0.0,
                        ai_mode: "idle",
                        ai_goal: String::new(),
                        patrol_i: 0,
                        wait_t: 0.0,
                    });
                }
            }
        }
        let ai_graph: Option<GrfFile> = std::fs::read(level_dir.join("mapai_pc.grf"))
            .ok()
            .and_then(|raw| GrfFile::parse(&raw).ok());
        if let Some(g) = &ai_graph {
            println!(
                "ai graph: {} nodes, {} links, {} named paths, {} zones (patrol and goto come from the mission scripts)",
                g.nodes.len(), g.link_count(), g.paths.len(), g.zones.len()
            );
        }
        // Mission scripts (.mls): run the level OnCreate once on the play state
        // and map every trigger zone to its OnEnterTrigger script (by entity
        // name) so a trigger hit is handled by the script VM.
        let mls: Option<MlsFile> = std::fs::read(level_dir.join(format!("{level_folder}.mls")))
            .ok()
            .and_then(|raw| MlsFile::parse(&raw).ok());
        // Map scene hunter/leader instances to their script entity names. The
        // level entity table is the MLS header (`hunters`, 59 names in A01)
        // plus the script entities, the trigger table and the entity strings
        // in the script string pools. The INST resource is the entity name with
        // a `p` prefix (`pppStealthTut(hunter)` -> `StealthTut(hunter)`).
        let mut script_ent_names: Vec<String> = Vec::new();
        if let Some(m) = &mls {
            let mut add = |h: &str| {
                if !h.is_empty() && !script_ent_names.iter().any(|n| n.eq_ignore_ascii_case(h)) {
                    script_ent_names.push(h.to_string());
                }
            };
            for h in &m.hunters {
                add(h);
            }
            for h in &m.triggers {
                add(h);
            }
            for sc in &m.scripts {
                add(&sc.entity);
            }
            for sc in &m.scripts {
                for h in &sc.strings {
                    if h.ends_with("(hunter)") || h.ends_with("(leader)") || h.ends_with("(player)") {
                        add(h);
                    }
                }
            }
        }
        let mut named_enemies = 0usize;
        let mut unmatched: Vec<String> = Vec::new();
        if let Some(inst) = b.scene.inst.as_ref() {
            for en in enemies.iter_mut() {
                if let Some(e) = inst.entities.get(en.inst_idx) {
                    let res = e.resource.to_ascii_lowercase();
                    if let Some(n) = script_ent_names.iter().find(|n| {
                        let nl = n.to_ascii_lowercase();
                        res.len() > nl.len() && res.ends_with(&nl) && res[..res.len() - nl.len()].bytes().all(|c| c == b'p')
                    }) {
                        en.name = n.to_ascii_lowercase();
                        named_enemies += 1;
                    } else {
                        // No table entry: the name is the resource after the `p`
                        // prefix when that leaves a capitalised entity name
                        // (`pppTVGuard(hunter)` -> `TVGuard(hunter)`).
                        let tail_raw = e.resource.trim_start_matches('p');
                        let starts_upper = tail_raw.chars().next().map_or(false, |c| c.is_ascii_uppercase() || c.is_ascii_digit());
                        let tail = tail_raw.to_ascii_lowercase();
                        if starts_upper && (tail.ends_with("(hunter)") || tail.ends_with("(leader)")) {
                            en.name = tail;
                            named_enemies += 1;
                        } else {
                            unmatched.push(format!("{} ({})", e.resource, e.class_name));
                        }
                    }
                }
            }
        }
        println!("ai names: {named_enemies}/{} hunters matched to level entity names", enemies.len());
        if !unmatched.is_empty() {
            println!("ai unmatched hunters: {:?}", unmatched);
        }
        let mut trigger_scripts: Vec<Option<usize>> = vec![None; triggers.len()];
        let mut trigger_boxes: Vec<Option<([f32; 3], [f32; 3])>> = vec![None; triggers.len()];
        // Script engine: shared game state, level variables, level strings and
        // game variables; RunScript requests start real child instances.
        let mut engine: Option<ScriptEngine> = mls.as_ref().map(ScriptEngine::new);
        if let Some(eng) = engine.as_mut() {
            eng.host.difficulty = opts.difficulty.unwrap_or(1);
            // Real GXT display durations: global table first, level table wins.
            for g in [global_gxt.as_ref(), gxt.as_ref()].into_iter().flatten() {
                register_gxt_durations(&mut eng.host, g);
            }
            // Seed entity positions from the INST placements so
            // GetEntityPosition(entity) answers with real world coordinates
            // (elevator, buttons, props, hunters).
            if let Some(inst) = b.scene.inst.as_ref() {
                for e in inst.entities.iter() {
                    if !e.inst_name.is_empty() {
                        eng.host.positions.entry(e.inst_name.to_ascii_lowercase()).or_insert_with(|| e.world_pos());
                    }
                }
            }
        }
        let level_script_idx: Option<usize> = mls.as_ref().and_then(|m| {
            m.scripts
                .iter()
                .position(|s| s.name.to_ascii_lowercase().starts_with("levelscript") || s.entity.eq_ignore_ascii_case(&level_folder))
                .or_else(|| m.scripts.iter().position(|s| s.name.to_ascii_lowercase().contains("levelscript")))
        });
        let state_info: Option<(u32, Vec<String>)> = mls.as_ref().and_then(|m| {
            let ls = &m.scripts[level_script_idx?];
            let sym = ls
                .symbols
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case("llevelstate"))
                .or_else(|| ls.symbols.iter().find(|s| s.vtype == 8))?;
            let names = ls.source.as_deref().map(parse_level_state_enum).unwrap_or_default();
            Some((sym.offset, names))
        });
        let mut last_state: Option<u32> = None;
        let mut score_logged: Option<String> = None;
        let mut transition_pending: Option<String> = None;
        let mut box_seen: usize = 0;
        let mut sphere_seen: usize = 0;
        let mut cutscene_png_done = false;
        let mut cutscene_frames = 0u32;
        let mut tour_done: Vec<&'static str> = Vec::new();
        let mut tour_idx = 0usize;
        let mut vm_start_goal: Option<usize> = None;
        if let Some(m) = &mls {
            let escripts = engine
                .as_ref()
                .map(|e| e.host.entity_scripts.clone())
                .unwrap_or_default();
            for (ti, name) in trigger_names.iter().enumerate() {
                trigger_scripts[ti] = trigger_script_for(m, name, &escripts);
            }
            if let Some(want) = &opts.script_entity {
                let idx = m
                    .scripts
                    .iter()
                    .position(|s| s.entity.eq_ignore_ascii_case(want) && !s.funcs.is_empty());
                match idx {
                    Some(si) => {
                        for slot in trigger_scripts.iter_mut() {
                            if slot.is_none() {
                                *slot = Some(si);
                            }
                        }
                        println!("[vm] --script-entity {want}: applied to unmapped trigger zones");
                    }
                    None => eprintln!("warning: no script with entity {want:?}"),
                }
            }
            let mapped = trigger_scripts.iter().filter(|x| x.is_some()).count();
            let unmapped: Vec<&str> = trigger_names
                .iter()
                .enumerate()
                .filter(|(i, _)| trigger_scripts[*i].is_none())
                .map(|(_, n)| n.as_str())
                .collect();
            println!(
                "mls: {} script chunks, {mapped}/{} triggers mapped to OnEnterTrigger{}",
                m.scripts.len(),
                triggers.len(),
                if unmapped.is_empty() { String::new() } else { format!(" (no script: {})", unmapped.join(", ")) }
            );
            if let Some(li) = level_script_idx {
                let eng = engine.as_mut().expect("engine");
                eng.max_steps = 500_000;
                let lsel = m.scripts[li].entity.clone();
                let out = eng.run(&lsel, "oncreate").expect("levelscript oncreate");
                let state_name = if out.finished { "finished" } else if out.waiting { "waiting" } else { "stopped" };
                println!(
                    "vm: levelscript oncreate {state_name} in {} steps ({} commands, children={}, next_level={:?}, skipped_commands={}, error={:?})",
                    out.steps, out.calls,
                    eng.instances.iter().filter(|i| i.depth > 0).count(),
                    eng.host.next_level, eng.host.noops.len(), out.error
                );
                // StartOfLevel state switch (started by oncreate's RunScript) ran as a
                // child instance under the cooperative scheduler: the original script
                // sets the first goals, shows the tutorial text and starts the child
                // scripts of the state. Waiting children (blink loops, intro camera)
                // keep running on the engine ticks.
                if let Some(child) = eng
                    .instances
                    .iter()
                    .find(|i| i.depth == 1 && i.entry.eq_ignore_ascii_case("onlevelstateswitch"))
                {
                    let kids: Vec<String> = eng
                        .instances
                        .iter()
                        .filter(|i| i.depth == 2)
                        .map(|i| format!("{}::{}", i.entity, i.entry))
                        .collect();
                    println!(
                        "vm: levelscript onlevelstateswitch {} in {} steps ({} commands, children={:?}, goals={:?}, texts={}, speeches={}, time={} ms, skipped_commands={}, error={:?})",
                        child.state, child.outcome.steps, child.outcome.calls, kids, eng.host.goals,
                        eng.host.texts.len(), eng.host.speeches.len(), eng.host.time_ms,
                        eng.host.noops.len(), child.outcome.error
                    );
                }
                if let Some(g) = eng.host.goals.last() {
                    vm_start_goal = goal_keys.iter().position(|k| k == g);
                }
                if let Some((_, t)) = eng.host.texts.last() {
                    println!("vm: tutorial text from script: {t}");
                }
                if !eng.missing.is_empty() {
                    println!("vm: run requests without a script in this file: {:?}", eng.missing);
                }
            }
            // Merge the box triggers created by the level script (CreateBoxTrigger)
            // into the play trigger list and map them to their OnEnterTrigger scripts.
            let bt = engine.as_ref().map(|e| e.host.box_triggers.clone()).unwrap_or_default();
            let mut added_boxes = 0usize;
            for (name, mn, mx) in bt {
                let c = [(mn[0] + mx[0]) * 0.5, (mn[1] + mx[1]) * 0.5, (mn[2] + mx[2]) * 0.5];
                if let Some(k) = trigger_names.iter().position(|n| n.eq_ignore_ascii_case(&name)) {
                    triggers[k] = c;
                    trigger_boxes[k] = Some((mn, mx));
                } else {
                    trigger_names.push(name);
                    triggers.push(c);
                    trigger_boxes.push(Some((mn, mx)));
                    trigger_scripts.push(None);
                    added_boxes += 1;
                }
            }
            let st = engine.as_ref().map(|e| e.host.sphere_triggers.clone()).unwrap_or_default();
            let mut added_spheres = 0usize;
            for (name, c, r) in st {
                let mn = [c[0] - r, c[1] - r, c[2] - r];
                let mx = [c[0] + r, c[1] + r, c[2] + r];
                if let Some(k) = trigger_names.iter().position(|n| n.eq_ignore_ascii_case(&name)) {
                    triggers[k] = c;
                    trigger_boxes[k] = Some((mn, mx));
                } else {
                    trigger_names.push(name);
                    triggers.push(c);
                    trigger_boxes.push(Some((mn, mx)));
                    trigger_scripts.push(None);
                    added_spheres += 1;
                }
            }
            let escripts = engine
                .as_ref()
                .map(|e| e.host.entity_scripts.clone())
                .unwrap_or_default();
            for (ti, name) in trigger_names.iter().enumerate() {
                if trigger_boxes[ti].is_some() && trigger_scripts[ti].is_none() {
                    trigger_scripts[ti] = trigger_script_for(m, name, &escripts);
                }
            }
            println!(
                "mls: {added_boxes} box + {added_spheres} sphere triggers from script ({} total, {} with OnEnterTrigger script)",
                triggers.len(),
                trigger_scripts.iter().filter(|x| x.is_some()).count()
            );
            box_seen = engine.as_ref().map(|e| e.host.box_triggers.len()).unwrap_or(0);
            sphere_seen = engine.as_ref().map(|e| e.host.sphere_triggers.len()).unwrap_or(0);
            if let Some(eng) = engine.as_ref() {
                sync_doors_from_vm(&eng.host, &mut doors);
            }
            // Create the persistent instance of every trigger script object and
            // run its OnCreate once (sets `self` = GetEntityName(this), firstRun,
            // per-trigger variables). Shared dispatcher chunks get one instance
            // per trigger object.
            let mut trigger_keys: Vec<(usize, String)> = Vec::new();
            for (ti, si) in trigger_scripts.iter().enumerate() {
                if let Some(si) = *si {
                    // Keep the original trigger name case: `this` / GetEntityName
                    // returns it and scripts compare case-sensitive literals.
                    let name = trigger_names[ti].clone();
                    if !trigger_keys.iter().any(|(a, b)| *a == si && b.eq_ignore_ascii_case(&name)) {
                        trigger_keys.push((si, name));
                    }
                }
            }
            let trigger_sis: Vec<usize> = trigger_keys.iter().map(|(si, _)| *si).collect();
            for (si, tname) in &trigger_keys {
                let s = &m.scripts[*si];
                if has_entry(s, "oncreate") {
                    let eng = engine.as_mut().expect("engine");
                    eng.max_steps = 500_000;
                    let out = eng.run_trigger(&s.entity, "oncreate", tname);
                    if let Some(o) = out {
                        if !o.finished || o.error.is_some() {
                            println!("vm: {}::oncreate (trigger {}) stopped steps={} error={:?}", s.entity, tname, o.steps, o.error);
                        }
                    }
                }
            }
            // Every other entity script runs its OnCreate at level start too:
            // hunter/leader scripts register AI goals, subpacks and patrols.
            for (si, s) in m.scripts.iter().enumerate() {
                if Some(si) == level_script_idx || !has_entry(s, "oncreate") || trigger_sis.contains(&si) {
                    continue;
                }
                let eng = engine.as_mut().expect("engine");
                eng.max_steps = 500_000;
                let out = eng.run_on(&s.entity, "oncreate");
                if let Some(o) = out {
                    if o.error.is_some() {
                        println!("vm: {}::oncreate stopped steps={} error={:?}", s.entity, o.steps, o.error);
                    }
                }
            }
            println!("vm: {} trigger script instances created (OnCreate), {} entity scripts started", trigger_keys.len(), m.scripts.iter().enumerate().filter(|(si, s)| Some(*si) != level_script_idx && has_entry(s, "oncreate") && !trigger_sis.contains(si)).count());
            if let Some(eng) = engine.as_ref() {
                let members: usize = eng.host.ai_subpacks.values().map(|v| v.len()).sum();
                let hpatrol = enemies
                    .iter()
                    .filter(|e| eng.host.ai_patrol_for(&e.name).map_or(false, |p| !p.path.is_empty() || !p.home_node.is_empty()))
                    .count();
                let hgoal = enemies.iter().filter(|e| !eng.host.ai_goals_for(&e.name).is_empty()).count();
                println!(
                    "ai script: {} subpacks, {} members, {} goal definitions, {}/{} hunters with script goals, {} with script patrol/home",
                    eng.host.ai_subpacks.len(), members, eng.host.ai_goals.len(), hgoal, enemies.len(), hpatrol
                );
                if opts.auto {
                    for e in &enemies {
                        let gs = eng.host.ai_goals_for(&e.name);
                        let pat = eng.host.ai_patrol_for(&e.name).map(|p| p.path.clone()).unwrap_or_default();
                        if !gs.is_empty() || !pat.is_empty() {
                            println!(
                                "ai hunter {}: goals={:?} patrol='{}'",
                                e.name,
                                gs.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
                                pat
                            );
                        }
                    }
                }
            }
        }
        let mut sched_seen = 0usize;
        let mut err_seen: Vec<(String, String)> = Vec::new();
        if let Some(eng) = engine.as_ref() {
            for line in &eng.sched_log {
                println!("[vm] {line}");
            }
            sched_seen = eng.sched_log.len();
            for i in &eng.instances {
                if i.state == "error" {
                    println!("[vm] ERROR {}::{} steps={} error={:?}", i.entity, i.entry, i.outcome.steps, i.outcome.error);
                    err_seen.push((i.entity.clone(), i.entry.clone()));
                }
            }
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
                if opts.auto_walk {
                    en.pos = [initial_spawn[0] + 2.4 + k as f32 * 0.5, initial_spawn[1], initial_spawn[2] + 1.2];
                    en.yaw = (initial_spawn[0] - en.pos[0]).atan2(initial_spawn[2] - en.pos[2]);
                } else {
                    en.pos = [initial_spawn[0] + 1.0 + k as f32 * 0.3, initial_spawn[1], initial_spawn[2] + 0.5];
                }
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
            "audio: music={} sfx_events={} doors={} execute={} weapons={} (punch={} hit={}) (music loop {})",
            music.is_some(), sfx_map.as_ref().map_or(0, |m| m.event_count()), door_bank.is_some(), exec_bank.is_some(), weapons_bank.is_some(),
            punch_idx.is_some(), hit_idx.is_some(), if music_ok { "TRUE" } else { "FALSE" }
        );
        println!("hud: gui_pc.tex hs_bar={} hs_barfill={}", hs_bar.is_some(), hs_barfill.is_some());

        let level_name = title_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| level_title(bsp))
            .to_uppercase();
        let mut hp = 100i32;
        let mut goal_idx = vm_start_goal.unwrap_or(0);
        let mut goal_hit = vec![false; triggers.len()];
        let mut notice = String::new();
        let mut notice_until = 0.0f32;
        let mut gametext = String::new();
        let mut gametext_key = String::new();
        let mut gametext_until = 0.0f32;
        let mut texts_seen = 0usize;
        let mut text_kills_seen = 0u32;
        let mut prev_keys = (false, false, false, false);
        let mut enemy_hit_t = 0.0f32;
        let mut moving_actor = false;
        let mut auto_prev_notice = String::new();
        let mut spotted_events = 0usize;
        let mut lost_events = 0usize;
        let mut speech_seen = 0usize;
        let mut stream_seen = 0usize;
        let mut oneshot_seen = 0usize;
        let mut cutscene_logged = false;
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
            // Cooperative script scheduler: advance the virtual clock by the frame
            // time and let sleeping/waiting script instances run a bounded turn.
            // The auto-test runs faster than real time (at least 100 ms of script
            // time per frame) so scripted cutscenes and long sleeps complete
            // within the fixed frame budget; --png-cutscene still captures the
            // cutscene on its own frame.
            if let Some(eng) = engine.as_mut() {
                let script_dt = if opts.auto {
                    ((dt * 1000.0) as i64).max(100)
                } else {
                    (dt * 1000.0) as i64
                };
                eng.tick(script_dt);
                while sched_seen < eng.sched_log.len() {
                    println!("[vm] {}", eng.sched_log[sched_seen]);
                    sched_seen += 1;
                }
                for i in eng.instances.iter() {
                    if i.state == "error" && !err_seen.iter().any(|(e, f)| e == &i.entity && f == &i.entry) {
                        println!("[vm] ERROR {}::{} steps={} error={:?}", i.entity, i.entry, i.outcome.steps, i.outcome.error);
                        err_seen.push((i.entity.clone(), i.entry.clone()));
                    }
                }
                // Script-requested game text (`DisplayGameText`): resolve the
                // GXT tag (level, then global), strip markup, show it for the
                // GXT duration; `KillGameText` clears it.
                while texts_seen < eng.host.texts.len() {
                    let (t_ms, tag) = eng.host.texts[texts_seen].clone();
                    texts_seen += 1;
                    let (text, dur, key) = match gxt_lookup(gxt.as_ref(), global_gxt.as_ref(), &tag) {
                        Some((t, d, k)) => (t, if d > 0 { d } else { 1500 }, k),
                        None => {
                            println!("[gametext] WARNING frame {fr}: GXT tag {tag} not found in level/global tables");
                            (tag.clone(), 1500, tag.clone())
                        }
                    };
                    gametext_key = format!("{tag} -> {key}");
                    gametext = text;
                    gametext_until = elapsed + dur as f32 / 1000.0;
                    if opts.auto {
                        println!("[gametext] frame {fr} t={t_ms}ms tag={tag} key={key} dur={dur}ms text={:?}", gametext);
                    }
                }
                if eng.host.text_kills > text_kills_seen {
                    let n = eng.host.text_kills - text_kills_seen;
                    text_kills_seen = eng.host.text_kills;
                    if opts.auto {
                        println!("[gametext] frame {fr}: KillGameText x{n} cleared {gametext_key:?} at t={}ms", eng.host.time_ms);
                    }
                    gametext.clear();
                    gametext_key.clear();
                    gametext_until = 0.0;
                }
                // Script-requested audio: play the voice sample and show the
                // subtitle for every new speech/stream entry.
                while speech_seen < eng.host.speeches.len() {
                    let id = eng.host.speeches[speech_seen].0.clone();
                    let src = eng.host.speech_src.get(speech_seen).cloned().unwrap_or_default();
                    speech_seen += 1;
                    play_script_speech(&id, &src, &mut sfx_map, &scripted_bank, &voices, gxt.as_ref(), global_gxt.as_ref(), &mut notice, &mut notice_until, elapsed, opts.auto);
                }
                while stream_seen < eng.host.streams.len() {
                    let id = eng.host.streams[stream_seen].clone();
                    let src = eng.host.stream_src.get(stream_seen).cloned().unwrap_or_default();
                    stream_seen += 1;
                    play_script_speech(&id, &src, &mut sfx_map, &scripted_bank, &voices, gxt.as_ref(), global_gxt.as_ref(), &mut notice, &mut notice_until, elapsed, opts.auto);
                }
                while oneshot_seen < eng.host.sound_oneshots.len() {
                    let id = eng.host.sound_oneshots[oneshot_seen].clone();
                    let src = eng.host.oneshot_src.get(oneshot_seen).cloned().unwrap_or_default();
                    oneshot_seen += 1;
                    let mut routed = false;
                    if let Some(map) = sfx_map.as_mut() {
                        if let Some((idx, played)) = map.play(&id, 0.9, 0.0) {
                            routed = true;
                            if opts.auto {
                                println!("[audio] one-shot {id} from {src} -> SFX {} sample {idx} (played={played})", map.label);
                            }
                        }
                    }
                    if !routed {
                        if let Some(map) = voices.as_ref() {
                            if let Some(hit) = map.resolve(&id) {
                                match scripted_bank.as_ref() {
                                    Some(bank) if hit.sample < bank.sample_count() => {
                                        let played = bank.play_vol(hit.sample, 0.9, 0.0);
                                        routed = true;
                                        if opts.auto {
                                            println!(
                                                "[audio] one-shot {id} from {src} -> Scripted.fsb sample {} tag {} ({} ms) (played={played})",
                                                hit.sample, hit.tag, hit.duration_ms
                                            );
                                        }
                                    }
                                    _ => {
                                        routed = true;
                                        if opts.auto {
                                            println!("[audio] one-shot {id} from {src} -> tag {} sample {} (muted)", hit.tag, hit.sample);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !routed && opts.auto {
                        println!("[audio] one-shot {id} from {src} -> UNMAPPED (no SFX event, no Scripted tag)");
                    }
                }
                report_state(eng, &state_info, &mut last_state);
                if let Some(scr) = eng.host.score_screen.clone() {
                    if score_logged.as_deref() != Some(scr.as_str()) {
                        score_logged = Some(scr.clone());
                        println!("[score] {scr}");
                    }
                }
                if eng.host.level_completed && transition_pending.is_none() {
                    let next = eng.host.next_level.clone().unwrap_or_default();
                    println!(
                        "[level] completed: score={} max={:?} next={}",
                        eng.host.score_points,
                        eng.host.max_score,
                        if next.is_empty() { "(none)" } else { next.as_str() }
                    );
                    transition_pending = Some(next);
                }
                if let Some(m) = mls.as_ref() {
                    let new_boxes: Vec<(String, [f32; 3], [f32; 3])> = eng.host.box_triggers.iter().skip(box_seen).cloned().collect();
                    let new_spheres: Vec<(String, [f32; 3], f32)> = eng.host.sphere_triggers.iter().skip(sphere_seen).cloned().collect();
                    let escripts = eng.host.entity_scripts.clone();
                    let mut new_objs: Vec<(usize, String)> = Vec::new();
                    for (name, mn, mx) in new_boxes {
                        let c = [(mn[0] + mx[0]) * 0.5, (mn[1] + mx[1]) * 0.5, (mn[2] + mx[2]) * 0.5];
                        let script = trigger_script_for(m, &name, &escripts);
                        if let Some(k) = trigger_names.iter().position(|n| n.eq_ignore_ascii_case(&name)) {
                            triggers[k] = c;
                            trigger_boxes[k] = Some((mn, mx));
                            if trigger_scripts[k].is_none() {
                                trigger_scripts[k] = script;
                                if let Some(si) = script {
                                    new_objs.push((si, name.clone()));
                                }
                            }
                            goal_hit[k] = false;
                        } else {
                            trigger_names.push(name.clone());
                            triggers.push(c);
                            trigger_boxes.push(Some((mn, mx)));
                            trigger_scripts.push(script);
                            goal_hit.push(false);
                            if let Some(si) = script {
                                new_objs.push((si, name.clone()));
                            }
                        }
                        println!("[vm] box trigger from script now active: {name}");
                    }
                    for (name, c, r) in new_spheres {
                        let mn = [c[0] - r, c[1] - r, c[2] - r];
                        let mx = [c[0] + r, c[1] + r, c[2] + r];
                        let script = trigger_script_for(m, &name, &escripts);
                        if let Some(k) = trigger_names.iter().position(|n| n.eq_ignore_ascii_case(&name)) {
                            if trigger_scripts[k].is_none() {
                                triggers[k] = c;
                                trigger_boxes[k] = Some((mn, mx));
                                trigger_scripts[k] = script;
                                goal_hit[k] = false;
                                if let Some(si) = script {
                                    new_objs.push((si, name.clone()));
                                }
                            }
                        } else {
                            trigger_names.push(name.clone());
                            triggers.push(c);
                            trigger_boxes.push(Some((mn, mx)));
                            trigger_scripts.push(script);
                            goal_hit.push(false);
                            if let Some(si) = script {
                                new_objs.push((si, name.clone()));
                            }
                        }
                        println!("[vm] sphere trigger from script now active: {name}");
                    }
                    for (si, name) in new_objs {
                        let s = &m.scripts[si];
                        if has_entry(s, "oncreate") {
                            eng.max_steps = 500_000;
                            let out = eng.run_trigger(&s.entity, "oncreate", &name);
                            if let Some(o) = out {
                                if o.error.is_some() {
                                    println!("vm: {}::oncreate (trigger {}) stopped steps={} error={:?}", s.entity, name, o.steps, o.error);
                                }
                            }
                        }
                    }
                    box_seen = eng.host.box_triggers.len();
                    sphere_seen = eng.host.sphere_triggers.len();
                }
                if opts.auto && eng.host.cutscene != cutscene_logged {
                    cutscene_logged = eng.host.cutscene;
                    println!(
                        "[cutscene] active={} cam_keys={} target_keys={} fov={:?} hud={}",
                        eng.host.cutscene, eng.host.cutscene_cam_pos.len(), eng.host.cutscene_cam_target.len(),
                        eng.host.cutscene_fov, eng.host.show_hud_in_cutscene
                    );
                }
            }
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
                // Auto-test radar cutscene trigger: move the player into the
                // triggerRadarCutscene box when a non-normal difficulty or a
                // cutscene screenshot was asked for.
                if auto && title_override.is_none() && fr == 166 && (opts.png_cutscene || opts.difficulty.unwrap_or(1) != 1) {
                    if let Some(k) = trigger_names.iter().position(|n| n.eq_ignore_ascii_case("triggerradarcutscene")) {
                        if let Some((mn, mx)) = trigger_boxes[k] {
                            p.pos = [(mn[0] + mx[0]) * 0.5, mn[1].max(0.05), (mn[2] + mx[2]) * 0.5];
                            p.vy = 0.0;
                            println!(
                                "[auto] frame {fr}: player moved into triggerRadarCutscene box at ({:.2},{:.2},{:.2})",
                                p.pos[0], p.pos[1], p.pos[2]
                            );
                        }
                    }
                }
                // Auto-test state tour: after the key schedule, fire the real
                // mission events through the VM so the levelscript advances
                // through its states (OnDeath, OnEnterTrigger, elevator GoUp,
                // skip script). Virtual time moves 2 s so handlers settle.
                if auto && title_override.is_none() {
                    const TOUR_A01: [(u32, &str, &str); 8] = [
                        (176, "sobbingwoman(hunter)", "ondeath"),
                        (190, "triggerdoorlocked", "onentertrigger"),
                        (204, "triggersavepoint1", "onentertrigger"),
                        (218, "buttoninsideelev(s)", "onusebyplayer"),
                        (232, "triggersavepoint2", "onentertrigger"),
                        (246, "triggersecucam", "onentertrigger"),
                        (260, "triggercarparkstart", "onentertrigger"),
                        (274, "triggerenteringtruck", "skipme"),
                    ];
                    // A02: start triggers (shared genTrigger dispatcher), then a
                    // reload at the House save point and one at the Basement save
                    // point to exercise the other two lLevelState branches.
                    const TOUR_A02: [(u32, &str, &str); 10] = [
                        (176, "gentrigger@tClimbTut", "onentertrigger"),
                        (186, "gentrigger@tDuckTut", "onentertrigger"),
                        (196, "gentrigger@tHouseCutscene", "onentertrigger"),
                        (210, "gentrigger@tExplainCrowbar", "onentertrigger"),
                        (222, "@house", ""),
                        (236, "gentrigger@tSearchableManager", "onentertrigger"),
                        (248, "gentrigger@tStairCreak", "onentertrigger"),
                        (260, "gentrigger@tBathroomBreak", "onentertrigger"),
                        (272, "@basement", ""),
                        (286, "gentrigger@tSyringe", "onentertrigger"),
                    ];
                    let TOUR: &[(u32, &str, &str)] = if level_code == "A02" { &TOUR_A02 } else { &TOUR_A01 };
                    if let Some(eng) = engine.as_mut() {
                        // Pause the tour while a cutscene runs (radar tutorial in
                        // A01): the scripted H_RADR1/2/3 texts and cutsceneend
                        // need to play out before the level can end. Events that
                        // become due while paused fire together afterwards.
                        let mut in_cutscene = eng.host.cutscene;
                        while tour_idx < TOUR.len() {
                            let (tf, ent, ent_fn) = TOUR[tour_idx];
                            if fr < tf || in_cutscene {
                                break;
                            }
                            tour_idx += 1;
                            if ent == "sobbingwoman(hunter)" && last_state.unwrap_or(0) != 0 {
                                println!("[tour] frame {fr}: {ent} already dead (state {last_state:?}), event fired earlier");
                                continue;
                            }
                            tour_done.push(ent);
                            eng.max_steps = 500_000;
                            let out = if let Some(obj) = ent.strip_prefix("gentrigger@") {
                                eng.run_trigger("gentrigger", ent_fn, obj)
                            } else if ent == "@house" || ent == "@basement" {
                                if !eng.host.destroyed.iter().any(|x| x == "gen_save_point") {
                                    eng.host.destroyed.push("gen_save_point".into());
                                }
                                if ent == "@basement" && !eng.host.destroyed.iter().any(|x| x == "gen_save_point01") {
                                    eng.host.destroyed.push("gen_save_point01".into());
                                }
                                let lname = mls.as_ref().and_then(|m| level_script_idx.map(|li| m.scripts[li].entity.clone()));
                                match lname {
                                    Some(n) => eng.run_on(&n, "LoadFromSavePoint"),
                                    None => None,
                                }
                            } else {
                                eng.run_on(ent, ent_fn)
                            };
                            let horizon = eng.host.time_ms + 2000;
                            eng.run_until(horizon, 6000);
                            match &out {
                                Some(o) => println!(
                                    "[tour] frame {fr}: {}::{} steps={} finished={} waiting={} error={:?}",
                                    ent, ent_fn, o.steps, o.finished, o.waiting, o.error
                                ),
                                None => println!("[tour] frame {fr}: {}::{}: script not found in this level", ent, ent_fn),
                            }
                            report_state(eng, &state_info, &mut last_state);
                            if ent == "buttoninsideelev(s)" {
                                // First press calls the elevator down (Start ->
                                // GoDown); let it finish so lButtonTutRemoved
                                // becomes TRUE. The second press sends it up
                                // (Start -> GoUp): LiftLoonie01 rides and GoUp
                                // sets lLevelState := LeftElevator.
                                eng.run_until(eng.host.time_ms + 14000, 80000);
                                report_state(eng, &state_info, &mut last_state);
                                let out2 = eng.run_on(ent, ent_fn);
                                eng.run_until(eng.host.time_ms + 20000, 160000);
                                match &out2 {
                                    Some(o) => println!(
                                        "[tour] frame {fr}: {}::{} second press steps={} finished={} waiting={} error={:?}",
                                        ent, ent_fn, o.steps, o.finished, o.waiting, o.error
                                    ),
                                    None => {}
                                }
                                report_state(eng, &state_info, &mut last_state);
                            }
                            // A tour event may start a cutscene: let it play out
                            // on the following frames before firing later events.
                            if eng.host.cutscene {
                                in_cutscene = true;
                            }
                        }
                    }
                }
                // objectives: trigger zones run their OnEnterTrigger script through
                // the MLS VM; a SetLevelGoal result moves the GXT goal, removed
                // entities disable their zone. Without a script the GXT goal
                // simply advances.
                for (ti, t) in triggers.iter().enumerate() {
                    let in_zone = match trigger_boxes[ti] {
                        Some((mn, mx)) => {
                            p.pos[0] >= mn[0] - 0.3 && p.pos[0] <= mx[0] + 0.3
                                && p.pos[2] >= mn[2] - 0.3 && p.pos[2] <= mx[2] + 0.3
                                && p.pos[1] + 1.7 >= mn[1] - 0.6 && p.pos[1] <= mx[1] + 0.6
                        }
                        None => dist_xz(*t, p.pos) < 2.5,
                    };
                    if !goal_hit[ti] && in_zone {
                        goal_hit[ti] = true;
                        let mut script_goal: Option<String> = None;
                        if let (Some(eng), Some(si)) = (engine.as_mut(), trigger_scripts[ti]) {
                            let s = &eng.mls.scripts[si];
                            let entity = s.entity.clone();
                            let entry = if s.funcs.iter().any(|f| f.name.eq_ignore_ascii_case("onentertrigger")) {
                                "onentertrigger".to_string()
                            } else {
                                s.funcs[0].name.clone()
                            };
                            eng.host.syringes = 0;
                            eng.max_steps = 500_000;
                            let ng = eng.host.goals.len();
                            let nt = eng.host.texts.len();
                            let nr = eng.host.removed.len();
                            let nd = eng.host.destroyed.len();
                            let ni = eng.instances.len();
                            let trig_name = trigger_names[ti].clone();
                            let out = eng.run_trigger(&entity, &entry, &trig_name).unwrap_or_default();
                            let new_goals = &eng.host.goals[ng..];
                            let new_removed = &eng.host.removed[nr..];
                            let new_destroyed = &eng.host.destroyed[nd..];
                            let kids: Vec<String> = eng.instances[ni..]
                                .iter()
                                .filter(|i| {
                                    !(i.depth == 0
                                        && i.entity.eq_ignore_ascii_case(&entity)
                                        && i.entry.eq_ignore_ascii_case(&entry))
                                })
                                .map(|i| format!("{}::{}[{}]", i.entity, i.entry, i.state))
                                .collect();
                            let state_name = if out.finished { "finished" } else if out.waiting { "waiting" } else { "stopped" };
                            println!(
                                "[vm] {}::{} state={} steps={} calls={} goals={:?} texts={} removed={:?} destroyed={:?} speeches={} children={:?} skipped={} error={:?}",
                                entity, entry, state_name, out.steps, out.calls, new_goals, eng.host.texts.len() - nt,
                                new_removed, new_destroyed, eng.host.speeches.len(), kids,
                                eng.host.noops.len(), out.error
                            );
                            if let Some(g) = new_goals.last() {
                                script_goal = Some(g.clone());
                            }
                            if let Some((_, t)) = eng.host.texts.last().filter(|_| eng.host.texts.len() > nt) {
                                notice = format!("SCRIPT TEXT: {t}");
                                notice_until = elapsed + 3.0;
                            }
                            for n in new_removed.iter().chain(new_destroyed.iter()) {
                                if let Some(k) = trigger_names.iter().position(|tn| tn.eq_ignore_ascii_case(n)) {
                                    goal_hit[k] = true;
                                }
                            }
                        }
                        if let Some(eng) = engine.as_ref() {
                            sync_doors_from_vm(&eng.host, &mut doors);
                        }
                        let mut moved = false;
                        if let Some(g) = &script_goal {
                            if let Some(gi) = goal_keys.iter().position(|k| k == g) {
                                goal_idx = gi;
                                moved = true;
                            }
                        }
                        if !moved && goal_idx + 1 < goal_texts.len() {
                            goal_idx += 1;
                        }
                        notice = format!("CHECKPOINT: {}", goal_texts.get(goal_idx).map(|s| s.as_str()).unwrap_or("GOAL UPDATED"));
                        notice_until = elapsed + 3.5;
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
                        let dname = doors[di].name.to_ascii_lowercase();
                        let locked = engine.as_ref().map(|e| e.host.locked.contains(&dname)).unwrap_or(false);
                        if locked {
                            notice = "DOOR LOCKED".to_string();
                        } else {
                            doors[di].open = !doors[di].open;
                            if let Some(eng) = engine.as_mut() {
                                eng.host.doors.insert(dname, if doors[di].open { 1 } else { 0 });
                            }
                            if let Some(bank) = &door_bank {
                                let di = bank.find_contains("open").unwrap_or(0);
                                let (g, pan) = spatial(cam.yaw, p.pos, doors[di].pos);
                                bank.play_vol(di, 0.85 * g, pan);
                            }
                            notice = format!("DOOR {}", if doors[di].open { "OPENED" } else { "CLOSED" });
                        }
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
                            if let (Some(bank), Some(hi)) = (&weapons_bank, hit_idx) {
                                bank.play_vol(hi, 1.0, 0.0);
                            }
                            notice = "EXECUTION!".to_string();
                            let hname = enemies[ei].name.clone();
                            let tier = if enemies[ei].alerted { 1u8 } else { 2u8 };
                            if let Some(eng) = engine.as_mut() {
                                let pts = eng.host.award_execution(&hname, tier, false);
                                println!("[score] execution {hname} tier {tier} +{pts} (total {})", eng.host.score_points);
                                if let Some(msg) = run_hunter_event(eng, &hname, "ondeath") {
                                    println!("[vm] hunter death {msg}");
                                }
                            }
                        } else {
                            enemies[ei].hp -= 34;
                            enemies[ei].anim = ANIM_HIT;
                            enemies[ei].anim_start = elapsed;
                            if let (Some(bank), Some(pi)) = (&weapons_bank, punch_idx) {
                                bank.play_vol(pi, 0.9, 0.0);
                            }
                            if let (Some(bank), Some(hi)) = (&weapons_bank, hit_idx) {
                                bank.play_vol(hi, 0.8, 0.0);
                            }
                            if enemies[ei].hp <= 0 {
                                enemies[ei].alive = false;
                                enemies[ei].anim = ANIM_DEAD;
                                notice = "HUNTER DOWN".to_string();
                                let hname = enemies[ei].name.clone();
                                if let Some(eng) = engine.as_mut() {
                                    let pts = eng.host.award_execution(&hname, 0, false);
                                    println!("[score] kill {hname} +{pts} (total {})", eng.host.score_points);
                                    if let Some(msg) = run_hunter_event(eng, &hname, "ondeath") {
                                        println!("[vm] hunter death {msg}");
                                    }
                                }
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

                // Hunter AI driven by the mission-script AI model: every hunter
                // reads its script goals (`host.ai_goals_for`). HuntEnemy chases
                // and attacks its target (the player or a rival hunter), goto
                // goals walk to a named GRF node or vector, and without a goal
                // the hunter follows its script idle patrol path or home node.
                // Blind and deaf flags also come from the scripts.
                if enemy_hit_t > 0.0 {
                    enemy_hit_t -= dt;
                }
                let mut dmg = 0i32;
                let mut other_dmg: Vec<(usize, i32)> = Vec::new();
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
                    // Script AI state for this hunter.
                    let (script_goals, script_patrol, blind, deaf) = match engine.as_ref() {
                        Some(e) => (
                            e.host.ai_goals_for(&enemies[ei].name),
                            e.host.ai_patrol_for(&enemies[ei].name).cloned(),
                            e.host.blind.contains(&enemies[ei].name),
                            e.host.deaf.contains(&enemies[ei].name),
                        ),
                        None => (Vec::new(), None, false, false),
                    };
                    let hunt_player = script_goals.iter().any(|g| g.kind == AiGoalKind::HuntEnemy && g.entity == "player(player)");
                    let hunt_name = script_goals
                        .iter()
                        .find(|g| g.kind == AiGoalKind::HuntEnemy)
                        .map(|g| g.name.clone())
                        .unwrap_or_default();
                    // Rival hunter target (leader fights): position and index.
                    let hunt_other: Option<([f32; 3], usize)> = script_goals
                        .iter()
                        .find(|g| g.kind == AiGoalKind::HuntEnemy && g.entity != "player(player)")
                        .and_then(|g| {
                            enemies
                                .iter()
                                .enumerate()
                                .find(|(k, o)| *k != ei && o.alive && o.name == g.entity)
                                .map(|(k, o)| (o.pos, k))
                        });
                    let goto_goal: Option<AiGoal> = script_goals
                        .iter()
                        .find(|g| {
                            matches!(g.kind, AiGoalKind::GotoNode | AiGoalKind::GotoNodeIdle | AiGoalKind::GotoVector | AiGoalKind::Other)
                        })
                        .cloned();
                    let en = &mut enemies[ei];
                    let prev_mode = en.ai_mode;
                    let prev_goal = en.ai_goal.clone();
                    if en.anim == ANIM_ATTACK && elapsed - en.anim_start > 0.65 {
                        en.anim = ANIM_IDLE;
                    }
                    if en.anim == ANIM_HIT && elapsed - en.anim_start > 0.6 {
                        en.anim = ANIM_IDLE;
                    }
                    // Notice test: player in the front cone within 16 m, or heard
                    // within 2.5 m. Only hunters with a HuntEnemy goal on the player
                    // react; chasing keeps the player known while in sight; 5 s
                    // without sight (or more than 30 m away) starts a search of the
                    // last seen point.
                    let fx = en.yaw.sin();
                    let fz = en.yaw.cos();
                    let in_cone = d > 0.01 && (dx * fx + dz * fz) / d > 0.5;
                    let sight = !blind && d < 16.0 && in_cone;
                    let heard = !deaf && d <= 2.5;
                    let detected = hunt_player && (heard || sight);
                    if en.alerted && !hunt_player {
                        en.alerted = false;
                        en.lost_t = 0.0;
                    }
                    if en.alerted {
                        if detected {
                            en.lost_t = 0.0;
                            en.last_seen = p.pos;
                        } else {
                            en.lost_t += dt;
                        }
                        if en.lost_t > 5.0 || d > 30.0 {
                            en.alerted = false;
                            en.lost_t = 0.0;
                            en.search_t = 6.0;
                            lost_events += 1;
                        }
                    } else if detected {
                        en.alerted = true;
                        en.lost_t = 0.0;
                        en.search_t = 0.0;
                        en.last_seen = p.pos;
                        spotted_events += 1;
                        if let Some(eng) = engine.as_mut() {
                            if eng.host.add_evidence("witness", &en.name) {
                                println!("[score] evidence witness: {} (score {})", en.name, eng.host.score_points);
                            }
                        }
                    }
                    if !en.alerted {
                        if en.search_t > 0.0 && hunt_player {
                            // Search: walk to the last seen point, then look around.
                            en.ai_mode = "search";
                            en.ai_goal = hunt_name.clone();
                            en.search_t -= dt;
                            let sx = en.last_seen[0] - cur[0];
                            let sz = en.last_seen[2] - cur[2];
                            let sd = (sx * sx + sz * sz).sqrt();
                            if sd > 0.9 {
                                let step = (1.5 * dt).min(sd);
                                let nx = cur[0] + sx / sd * step;
                                let nz = cur[2] + sz / sd * step;
                                en.pos = [nx, cur[1], nz];
                                en.yaw = sx.atan2(sz);
                                if en.anim != ANIM_WALK {
                                    en.anim = ANIM_WALK;
                                    en.anim_start = elapsed;
                                }
                            } else {
                                en.yaw += 1.4 * dt;
                                if en.anim == ANIM_WALK {
                                    en.anim = ANIM_IDLE;
                                }
                            }
                            if let Some(inst) = b.scene.inst.as_mut() {
                                if let Some(e) = inst.entities.get_mut(idx) {
                                    scene::set_entity_pose(e, en.pos, en.yaw);
                                }
                            }
                        } else if let Some(gg) = &goto_goal {
                            // Goto goal: walk to the named GRF node or vector.
                            let mut tgt: Option<[f32; 3]> = gg.pos;
                            if tgt.is_none() && !gg.node.is_empty() {
                                if let Some(g) = &ai_graph {
                                    tgt = g
                                        .nodes
                                        .iter()
                                        .find(|n| !n.name.is_empty() && n.name.eq_ignore_ascii_case(&gg.node))
                                        .map(|n| n.pos);
                                }
                            }
                            if let Some(tp) = tgt {
                                en.ai_mode = "goto";
                                en.ai_goal = gg.name.clone();
                                let gx = tp[0] - cur[0];
                                let gz = tp[2] - cur[2];
                                let gd = (gx * gx + gz * gz).sqrt();
                                if gd < 0.75 {
                                    // Reached: the AI model removes the goal from the
                                    // subpack and scripts waiting on it wake up.
                                    if let Some(e) = engine.as_mut() {
                                        if e.host.ai_complete_goal(&gg.name) {
                                            println!("[ai] {} reached '{}' (goal {} done)", en.name, gg.node, gg.name);
                                        }
                                    }
                                    if en.anim == ANIM_WALK {
                                        en.anim = ANIM_IDLE;
                                    }
                                } else {
                                    let spd = 1.2 + (gg.speed.max(0) as f32 * 0.05).min(1.6);
                                    let step = (spd * dt).min(gd);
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
                                en.ai_mode = "idle";
                                en.ai_goal = gg.name.clone();
                                if en.anim == ANIM_WALK {
                                    en.anim = ANIM_IDLE;
                                }
                            }
                        } else if let Some(pat) = &script_patrol {
                            // Script idle patrol: follow the named GRF path, or walk
                            // to the idle home node.
                            let mut goal: Option<[f32; 3]> = None;
                            let path_idx = if !pat.path.is_empty() {
                                ai_graph
                                    .as_ref()
                                    .and_then(|g| g.paths.iter().position(|pp| pp.name.eq_ignore_ascii_case(&pat.path)))
                            } else {
                                None
                            };
                            if let (Some(g), Some(pi)) = (&ai_graph, path_idx) {
                                let nodes = &g.paths[pi].nodes;
                                if !nodes.is_empty() {
                                    if en.ai_goal != pat.path {
                                        en.ai_goal = pat.path.clone();
                                        // Start at the path node closest to the hunter.
                                        let mut best = (f32::MAX, 0usize);
                                        for (j, &ni) in nodes.iter().enumerate() {
                                            let np = g.nodes[ni as usize].pos;
                                            let d2 = (np[0] - cur[0]).powi(2) + (np[2] - cur[2]).powi(2);
                                            if d2 < best.0 {
                                                best = (d2, j);
                                            }
                                        }
                                        en.patrol_i = best.1;
                                    }
                                    let n = &g.nodes[nodes[en.patrol_i % nodes.len()] as usize];
                                    let wd = ((n.pos[0] - cur[0]).powi(2) + (n.pos[2] - cur[2]).powi(2)).sqrt();
                                    if wd < 0.9 {
                                        en.patrol_i = (en.patrol_i + 1) % nodes.len();
                                        en.wait_t = 1.2;
                                    } else if en.wait_t > 0.0 {
                                        en.wait_t -= dt;
                                        en.yaw += 0.8 * dt;
                                    } else {
                                        goal = Some([n.pos[0], cur[1], n.pos[2]]);
                                    }
                                }
                                en.ai_mode = "patrol";
                            } else if !pat.home_node.is_empty() {
                                if let Some(g) = &ai_graph {
                                    if let Some(n) = g
                                        .nodes
                                        .iter()
                                        .find(|n| !n.name.is_empty() && n.name.eq_ignore_ascii_case(&pat.home_node))
                                    {
                                        let wd = ((n.pos[0] - cur[0]).powi(2) + (n.pos[2] - cur[2]).powi(2)).sqrt();
                                        if wd > 0.9 {
                                            goal = Some([n.pos[0], cur[1], n.pos[2]]);
                                        }
                                    }
                                }
                                en.ai_mode = "patrol";
                                en.ai_goal = pat.home_node.clone();
                            } else {
                                en.ai_mode = "idle";
                                en.ai_goal.clear();
                            }
                            if let Some(goal) = goal {
                                let gx = goal[0] - cur[0];
                                let gz = goal[2] - cur[2];
                                let gd = (gx * gx + gz * gz).sqrt();
                                if gd > 0.02 {
                                    let step = (1.1 * dt).min(gd);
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
                            } else if en.anim == ANIM_WALK {
                                en.anim = ANIM_IDLE;
                            }
                        } else {
                            // No script goal/patrol for this hunter: stand still.
                            en.ai_mode = "idle";
                            en.ai_goal.clear();
                            if en.anim == ANIM_WALK {
                                en.anim = ANIM_IDLE;
                            }
                        }
                        if opts.auto && (en.ai_mode != prev_mode || en.ai_goal != prev_goal) {
                            println!("[ai] {} mode={} goal={} pos=({:.1},{:.1})", en.name, en.ai_mode, en.ai_goal, en.pos[0], en.pos[2]);
                        }
                        en.cd -= dt;
                        continue;
                    }
                    // HuntEnemy: chase the target (player or rival hunter) with
                    // GRF waypoints when far, straight line when close; attack
                    // within 1.25 m.
                    let (target, target_is_player, target_k) = match hunt_other {
                        Some((tp, k)) => (tp, false, Some(k)),
                        None => (p.pos, true, None),
                    };
                    let tdx = target[0] - cur[0];
                    let tdz = target[2] - cur[2];
                    let td = (tdx * tdx + tdz * tdz).sqrt();
                    en.ai_mode = "hunt";
                    en.ai_goal = hunt_name.clone();
                    if td > 1.25 {
                        let mut goal = [target[0], cur[1], target[2]];
                        if td >= 3.5 {
                            if let Some(g) = &ai_graph {
                                en.path_t -= dt;
                                if en.path_t <= 0.0 {
                                    en.path_t = 0.7;
                                    en.path = match (g.nearest_node(cur), g.nearest_node(target)) {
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
                                    if !(last && td < wd) && wd > 0.4 {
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
                        en.yaw = tdx.atan2(tdz);
                        if en.anim == ANIM_WALK {
                            en.anim = ANIM_IDLE;
                        }
                        if let Some(inst) = b.scene.inst.as_mut() {
                            if let Some(e) = inst.entities.get_mut(idx) {
                                scene::set_entity_pose(e, cur, en.yaw);
                            }
                        }
                        let can_hit = if target_is_player { en.cd <= 0.0 && enemy_hit_t <= 0.0 } else { en.cd <= 0.0 };
                        if can_hit {
                            en.cd = 1.3;
                            en.anim = ANIM_ATTACK;
                            en.anim_start = elapsed;
                            if let Some(k) = target_k {
                                other_dmg.push((k, 8));
                            } else {
                                enemy_hit_t = 0.9;
                                dmg += 8;
                                notice = "HUNTER ATTACK!".to_string();
                                notice_until = elapsed + 1.5;
                            }
                            if let Some(bank) = &weapons_bank {
                                let idx = punch_idx.or(hit_idx).unwrap_or(0);
                                let (g, pan) = spatial(cam.yaw, p.pos, cur);
                                bank.play_vol(idx, 0.9 * g, pan);
                            }
                        }
                    }
                    if opts.auto && (en.ai_mode != prev_mode || en.ai_goal != prev_goal) {
                        println!("[ai] {} mode={} goal={} pos=({:.1},{:.1})", en.name, en.ai_mode, en.ai_goal, en.pos[0], en.pos[2]);
                    }
                    en.cd -= dt;
                }
                for (k, amount) in other_dmg {
                    if let Some(o) = enemies.get_mut(k) {
                        if o.alive {
                            o.hp -= amount;
                            o.anim = ANIM_HIT;
                            o.anim_start = elapsed;
                            if o.hp <= 0 {
                                o.alive = false;
                                o.hp = 0;
                                o.anim = ANIM_DEAD;
                                o.anim_start = elapsed;
                                notice = format!("SCRIPT FIGHT: {} DOWN", o.name);
                                notice_until = elapsed + 2.0;
                                let hname = o.name.clone();
                                if let Some(eng) = engine.as_mut() {
                                    let pts = eng.host.award_execution(&hname, 0, false);
                                    println!("[score] script kill {hname} +{pts} (total {})", eng.host.score_points);
                                    if let Some(msg) = run_hunter_event(eng, &hname, "ondeath") {
                                        println!("[vm] hunter death {msg}");
                                    }
                                }
                            }
                        }
                    }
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
            // Cutscene camera from the script: between CutSceneStart and
            // CutSceneEnd interpolate the camera position/target keys set by
            // CutSceneCameraSetPos/SetTarget; FOV from CutSceneCameraSetFOV.
            let mut cutscene_active = false;
            if let Some(eng) = engine.as_ref() {
                let h = &eng.host;
                if h.cutscene {
                    cutscene_active = true;
                    if !h.cutscene_cam_pos.is_empty() {
                        let t = ((h.time_ms - h.cutscene_start_ms).max(0) as f32) / 1000.0;
                        let cp = interp_keys(&h.cutscene_cam_pos, t);
                        cam.pos = cp;
                        if !h.cutscene_cam_target.is_empty() {
                            let tg = interp_keys(&h.cutscene_cam_target, t);
                            let dx = tg[0] - cp[0];
                            let dy = tg[1] - cp[1];
                            let dz = tg[2] - cp[2];
                            let len = (dx * dx + dz * dz).sqrt();
                            if len > 1e-4 {
                                cam.yaw = dx.atan2(dz);
                            }
                            cam.pitch = -dy.atan2(len.max(1e-4));
                        }
                        if let Some(f) = h.cutscene_fov {
                            if f > 5.0 && f < 150.0 {
                                cam.fov_y_deg = f;
                            }
                        }
                    } else if let Some(cp) = h.script_cam_pos {
                        // Legacy camera commands: SetCameraPosition,
                        // SetCameraView and SetZoomLerp drive the cutscene view.
                        cam.pos = cp;
                        if let Some(v) = h.script_cam_view {
                            let len = (v[0] * v[0] + v[2] * v[2]).sqrt();
                            if len > 1e-5 {
                                cam.yaw = v[0].atan2(v[2]);
                            }
                            if len > 1e-5 || v[1].abs() > 1e-5 {
                                // forward = (sin(yaw)cos(pitch), sin(pitch), cos(yaw)cos(pitch))
                                cam.pitch = v[1].atan2(len.max(1e-5));
                            }
                        }
                        if let Some((a, b, secs)) = h.zoom_lerp {
                            let t = ((h.time_ms - h.cutscene_start_ms).max(0) as f32) / 1000.0;
                            let f = if secs > 1e-4 { (t / secs).clamp(0.0, 1.0) } else { 1.0 };
                            let zoom = a + (b - a) * f;
                            if zoom > 0.05 {
                                cam.fov_y_deg = (70.0 * zoom).clamp(5.0, 150.0);
                            }
                        }
                    }
                }
            }
            // Per-entity posing: each hunter uses its own state clip, all other
            // skinned entities keep the level idle loop.
            {
                let enemy_skinned: Vec<usize> = enemies.iter().filter_map(|e| e.skinned_idx).collect();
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
                    if let (Some(si), Some((c, t))) = (en.skinned_idx, pose) {
                        scene::update_skinned(&mut b.scene, si, Some((c, t)));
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
            let cutscene_hides_hud = match engine.as_ref() {
                Some(e) => e.host.cutscene && !e.host.show_hud_in_cutscene,
                None => false,
            };
            if !opts.no_hud && !cutscene_hides_hud {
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
                if elapsed < gametext_until && !gametext.is_empty() {
                    let max_chars = (((w as i32 - 96) / (6 * hs)).max(24)) as usize;
                    let lines = wrap_text(&gametext, max_chars);
                    let line_h = 12 * hs;
                    let total = (lines.len() as i32 - 1) * line_h;
                    let gy = (h as i32 * 62 / 100) - total / 2;
                    for (li, line) in lines.iter().enumerate() {
                        let lw = hud::text_width(line, hs);
                        let lx = ((w as i32 - lw) / 2).max(8);
                        hud::draw_text_shadow(&mut frame, lx, gy + li as i32 * line_h, hs, line, [255, 250, 220]);
                    }
                }
                let help = "WASD MOVE  ARROWS LOOK  E DOOR  F ATTACK/EXECUTE  F5 SAVE  F9 LOAD  SHIFT RUN  ESC QUIT";
                let help_scale = if w >= 1000 { hs } else { 1 };
                let hy = h as i32 - 7 * help_scale - 6;
                hud::draw_text_shadow(&mut frame, 6, hy, help_scale, help, [200, 200, 200]);
            }
            if cutscene_active {
                cutscene_frames += 1;
            } else {
                cutscene_frames = 0;
            }
            let cutscene_cam_now = engine.as_ref().map_or(false, |e| {
                e.host.cutscene && (!e.host.cutscene_cam_pos.is_empty() || e.host.script_cam_pos.is_some())
            });
            if let Some(out) = &opts.png {
                if opts.png_cutscene && !cutscene_png_done && cutscene_cam_now && cutscene_frames >= 2 && !gametext.is_empty() && elapsed < gametext_until {
                    png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
                    println!(
                        "wrote {out} ({w}x{h}) frame {fr} [cutscene camera pos=({:.2},{:.2},{:.2}) yaw={:.1} pitch={:.1} fov={:.1}]",
                        cam.pos[0], cam.pos[1], cam.pos[2], cam.yaw.to_degrees(), cam.pitch.to_degrees(), cam.fov_y_deg
                    );
                    cutscene_png_done = true;
                }
                if !opts.png_cutscene {
                    let save_at = opts.png_frame.unwrap_or_else(|| max_frames.unwrap_or(1).saturating_sub(1));
                    if fr == save_at {
                        png::write_rgba_file(Path::new(out), w, h, &frame.rgba)?;
                        println!("wrote {out} ({w}x{h}) frame {fr}");
                    }
                }
            }
            window.present(&frame.rgba);
            frames += 1;
            if transition_pending.is_some() {
                break;
            }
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
            "logic end: hp={hp} goal={} doors_open={} triggers_hit={} hunters_alive={}/{} spotted={} lost={} last_notice={:?} save_file={}",
            goal_idx + 1, doors.iter().filter(|d| d.open).count(), goal_hit.iter().filter(|x| **x).count(),
            alive_end, enemies.len(), spotted_events, lost_events, notice, tmp_save.is_file()
        );
        if let Some(p) = &player {
            println!(
                "player end: feet=({:.2},{:.2},{:.2}) grounded={}",
                p.pos[0], p.pos[1], p.pos[2], p.grounded
            );
        }
        if let Some(eng) = engine.as_ref() {
            if let Some(scr) = &eng.host.score_screen {
                println!("score end: {scr}");
            }
            println!(
                "state end: lLevelState={:?} evidence={:?} events={:?} goals={:?}",
                last_state, eng.host.evidence, eng.host.score_events, eng.host.goals
            );
        }
        if !tour_done.is_empty() {
            println!("tour end: events dispatched {tour_done:?}");
        }
        if let Some(next) = transition_pending.clone() {
            let next_bsp = game_root.join("levels").join(&next).join("scene1_pc.bsp");
            if title_override.is_none() && next_bsp.is_file() {
                println!("[level] transition: loading {next} ({})", next_bsp.display());
                audio::stop_all();
                let next_s = next_bsp.to_string_lossy().to_string();
                return play_level(&next_s, opts, Some(&next));
            }
            println!("[level] transition: next level {next:?} not available, end of run");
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
