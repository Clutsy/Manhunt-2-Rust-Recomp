# Manhunt 2 — Rust Recompilation

A clean-room, from-scratch Rust rebuild of **Manhunt 2** (Rockstar Leeds, PC
2009). No game data is included in this repository: the tools read the copy of
the game in `Manhunt2/`.

The crate has **zero external dependencies** (no crates, no downloads at build
time). The runtime does not load or call the original `Manhunt2.exe` or any of
its DLLs (FMOD, Bink, D3D, DInput): it uses only the Rust standard library and
direct Win32 calls for its own window. The game *data* files (models, textures,
worlds, text) remain the input of the asset loaders, as for any recompilation.

## What exists right now

| Layer | Status |
| --- | --- |
| Z2HM packed container (`Z2HM` + zlib), inflate/Adler-32/CRC-32 | implemented in pure Rust |
| GLG text scripts + `TextScript_Parse`-style parser (`RECORD`/`END`, `LEVEL` list) | implemented |
| GXT text tables (`TKEY`/`TDAT`, UTF-16LE) | implemented |
| TEX archives (`TCDT`, linked descriptors, embedded DDS) + DXT1/DXT3/DXT5 and uncompressed RGB ramp decode + PNG export | implemented |
| MDL models (`PMLC`: entries, bones, object infos, meshes, materials, 5 vertex formats) + OBJ export | implemented |
| **MDL skin palette + animation-id table**: bone hierarchy in DFS order = vertex bone-index palette; `anim_id` table at body+0x28 (`{u16 id, u16 flags, u32 bone}`); character entries without a table (`leo_bodA`, `asy_bodB`, ...) get ids by bone name (Bip01=1000, Bip01_Pelvis=1045, ...) | **implemented** (A01: 32 skinned entities) |
| IFP animation libraries (`ANCT`/`BLOC`/`ANPK`/`NAME`/`SEQT`, frame types 1–3) | implemented |
| **Animation sampling** (`anim.rs`): clip lookup by name, slerp rotations / lerp translations, looping, frame-type-1 tracks keep the bind translation | **implemented** (unit tests + retail `ASY_LEO_IDLE1`, `BAT_IDLELOOP_IDLE_ANIM`) |
| **Skinned characters in the scene** (`scene.rs`): delta skinning `animated_world * inverse(bind_world)`, hierarchical bone transforms, IFP quaternions used as inverse of the MDL local rotation | **implemented**; A01 32/527 entities skinned, 535 blocks, 123,538 triangles; `--anim NAME --time T` poses them at any clip time |
| **HUD + level menu** (`hud.rs`, `mission.rs`): built-in 5x7 bitmap font, HUD panel, level-select screen from the global level list with level icons `a00..a19` from `gui_pc.tex`; `hud::draw_image` (scaled alpha blit) and `draw_hp_bar` using the original `hs_bar` / `hs_barfill` textures (rectangle fallback) | **implemented** |
| **Mission setup** (`mission.rs`): `RECORD PLAYER` model, fog colour/start/end, near/far clip, weather overrides (`RAINY` → far clip 110), ambient; 20-level menu order from `resource1.glg` / `global/initscripts/resource23.glg`; level GXT texts; `resource3.glg` per-class entity definitions (`CLASS`, `MODEL`, `HIT_POINTS`, ...); `GOAL*` objectives from GXT with `~...~` markup removed | **implemented** |
| **Mission scripts `.mls`** (`mls.rs`): `MHLS` v3 container, `MHSC` chunks, `SCPT` function table (72-byte entries), `NAME`, `CODE`/`DATA` sizes, string scan → goals, hunters, triggers, level states | **implemented**: 16/16 files, 712 chunks, 2,168 functions (bytecode VM **not** executed) |
| **COL / GRF / BIK** (`col.rs`, `grf.rs`, `bik.rs`) | **implemented (partial)**: COL 16/16 files, 1,729/1,729 class entries (name, bounding sphere, local vertices); GRF 16/16 graphs (GNIA header, 23,230 declared nodes, 2,181 named points); BIK 25/25 headers (46,405 frames, 1,548 s). Face indices, GRF node records and the Bink codec are **not decoded** |
| **Gameplay logic in `play`**: GXT objectives advanced by `Trigger_Inst` zones, `Door_Inst` doors (E), `Hunter_Inst`/`Leader_Inst` entities with a model as hunters (chase within 20 m, attack within 1.25 m), F hit / execution (hunter HP <= 30), player HP 100 + respawn, F5/F9 save/load (`%TEMP%/mh2_recomp_save.txt`), notices + objective line on the HUD, `--auto-test` harness with synthetic keys | **implemented (simplified, not the original bytecode VM)** |
| **Player model + third person**: `global/<player_model>_pc.mdl/.tex` (`Danny_Ingame-DAsy`, 3 blocks, 2,423 triangles), idle and walk IFP clips, camera 3.2 m behind the player (`--first-person` for the old view), `shot --actor` (with `--anim/--time` to pose it) | **implemented** |
| **Audio**: footsteps, door (`doors.fsb`), execution (`execute.fsb` sample 0), level speech bank (`Speech/<level>.fsb`), level music (`Music/<Axx>/STREAMS.fsb`) through WinMM `PlaySoundW` (`play`/`play_loop`, single async channel, no mixing); `mh2play snd <fsb> <idx|name> [--loop] [--seconds S]` prints the `PlaySoundW` return value | **implemented**; music streams report 14 channels and are skipped; speech sample is not tied to the event line |
| BSP world containers (`DLRW`): header + relocation table | implemented |
| **World geometry (`DLRW`)**: bounds, 132-ish global materials, geometry blocks (same header as MDL meshes, type 0x252 = 40-byte vertices) | **implemented**: 48/48 worlds, 2,050 blocks, 1,316,671 vertices, 842,951 triangles |
| **Software renderer** (perspective camera, near clip, z-buffer, perspective-correct texture mapping, vertex tint, two-sided light, alpha-test) | **implemented**, pure Rust |
| **INST entities** (`entity_pc.inst`: class, resource, Z-up position + quaternion, instance type, properties `int`/`flo`/`boo`/`str`) | **implemented**: 16/16 files, 9,629 entities, 101,482 properties |
| **Entities in the world**: `modelspc.mdl` entries matched by root bone name, placed with quaternion + position, textured from `modelspc.tex` | **implemented**: A01 527/629 entities drawn, 123,538 extra triangles, 173/173 model textures |
| **Player physics** (collider from DLRW triangles, cylinder vs walls, floor snap, step-up 0.55, gravity, jump) | **implemented** (`walk` test command + unit tests) |
| **Win32 window + keyboard** (GDI DIB presentation, W/A/S/D, arrows, Space, Shift, Esc, Enter) | **implemented**, direct FFI only |
| `mh2play` runtime: `info`, `probe`, `shot` (PNG, `--anim/--time/--hud/--actor`), `walk` (headless physics test), `play` (third-person walk with player model, animated NPCs, logic, audio, HUD; `--first-person`, `--fly`, `--auto-test`, `--mute`), `snd`, `menu` (level select with icons), `levels` | **implemented** |
| **FSB3/FSB4 sound banks** (`fsb.rs`): full sample headers (incl. FSB3 "basic headers" with 8-byte entries), IMA ADPCM decoder (36-byte blocks → 64 samples), PCM16 WAV writer | **implemented**: 73/73 banks, 32,670 samples (all IMA ADPCM), first sample of every bank decoded |
| `Manhunt2.exe` analysis: PE sections, imports, function inventory | implemented |
| Recompiled game functions (with original addresses + unit tests) | 9 functions, see `mh2recomp recomp` |

## Usage

```sh
# tools
cargo run --release --bin mh2recomp -- verify Manhunt2
cargo run --release --bin mh2recomp -- scan Manhunt2
cargo run --release --bin mh2recomp -- recomp
cargo run --release --bin mh2recomp -- exe Manhunt2/Manhunt2.exe
cargo run --release --bin mh2recomp -- gxt Manhunt2/global/game.gxt --grep ACCEPT
cargo run --release --bin mh2recomp -- tex Manhunt2/global/gmodelspc.tex list
cargo run --release --bin mh2recomp -- mdl "Manhunt2/Desert Eagle/Desert_Eagle_(CT).mdl" info
cargo run --release --bin mh2recomp -- mission Manhunt2/levels/A01_Escape_Asylum
cargo run --release --bin mh2recomp -- levels Manhunt2
cargo run --release --bin mh2recomp -- fsb Manhunt2/audio/PC/SFX/foot.fsb wav FS_CARPET_WALK_LEFT_01 out.wav
cargo run --release --bin mh2recomp -- mls Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls
cargo run --release --bin mh2recomp -- bik Manhunt2/movies/A01_Escape_Asylum_I.bik
cargo run --release --bin mh2recomp -- col Manhunt2/levels/A01_Escape_Asylum/collisions_pc.col
cargo run --release --bin mh2recomp -- grf Manhunt2/levels/A01_Escape_Asylum/mapai_pc.grf

# runtime: world viewer (from scratch)
cargo run --release --bin mh2play -- info Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
cargo run --release --bin mh2play -- shot Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp out/a01.png --size 1280x720
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --no-entities --fly
cargo run --release --bin mh2play -- play Manhunt2/levels/A12_Plaza/scene1_pc.bsp --size 800x450 --frames 30
cargo run --release --bin mh2play -- walk Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --seconds 3
cargo run --release --bin mh2play -- probe Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
cargo run --release --bin mh2play -- shot Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp out/anim.png --anim BAT_IDLELOOP_IDLE_ANIM --time 0.8 --hud
cargo run --release --bin mh2play -- menu
cargo run --release --bin mh2play -- levels
cargo run --release --bin mh2play -- shot Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp out/actor.png --actor --anim BAT_IDLELOOP_IDLE_ANIM --time 0.8 --cam -44.6,1.35,10.6,180,0 --yaw 0
cargo run --release --bin mh2play -- snd Manhunt2/audio/PC/SFX/doors.fsb openbit1 --seconds 1
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --frames 200 --auto-test --mute
```

`shot`/`play` pick the texture archive automatically (`sceneN_pc.tex` next to
the BSP). Without camera options they run a two-stage search for a start view:
eye height 1.6 above the ground layer, only on walkable floor triangles, best
open coverage. `--cam x,y,z,yaw,pitch` selects an exact view.

Entities are loaded automatically from `entity_pc.inst`, `modelspc.mdl` and
`modelspc.tex` next to the BSP (`--no-entities` disables them). Character
entries with skinned vertices are posed with the IFP clip selected by `--anim`
(or the default idle loop in `play`); `--no-anim` keeps the bind pose.

`play` is third-person walking by default: **W/A/S/D** move, **arrow keys**
look, **Space** jump, **Shift** run, **E** opens/closes the nearest door,
**F** hits the nearest hunter (a hunter at HP <= 30 is executed), **F5** /
**F9** save/load, **Esc** quit. The player entity of the level is the start
position; gravity, floor snap, step-up and wall sliding use the world triangles
(`walk` runs the same physics headless). `--first-person` removes the player
model from view; `--fly` is the free camera (**Space/Ctrl** up/down, **Shift**
fast). Frames are rendered on the CPU at `--size` and presented stretched to
the window (about 30 ms per 640x360 frame in A01 with 32 skinned entities and
the player model). HUD: level, position/HP, goal counter, hunters/doors/trigger
counters, animation, original HP bar, current GXT objective, event notice, help
line. `--auto-test` drives the keys from a fixed frame schedule and prints each
logic event; `--mute` skips all audio banks. `menu` lists the 20 levels from
`global/initscripts/resource23.glg`; **W/S or arrows** select, **Enter** loads
the level into the same `play` mode.

Previews rendered by `mh2play shot` are in `previews/` (`a01_asylum.png`,
`a01_start.png` — the player start view with entities —, `a01_anim.png` —
skinned character animated with the idle clip, HUD on —, `a01_actor.png` —
the global player model Danny in the A01 cell block, idle pose, seen from the
third-person camera —, `a06_cia_trap.png`, `a12_plaza.png`,
`a16_tv_studio.png`).

## Prior art checked online (no code or binaries downloaded into the project)

- **MaryNCRT/MANHUNT-2-DECOMPILED** — C/C++ decompilation of the PC executable
  (build 0x4992F67C): ~0.16 % of 16,234 game functions readable, 11 verified.
  Used as documentation for function addresses/behaviour of the ported functions.
- **xesf/manhunt-releases** — from-scratch C++11/OpenGL reimplementation of
  Manhunt 1 and Manhunt 2 (release binaries only, source not published); Manhunt 2
  support in progress. Proves a from-scratch engine reimplementation is viable.
- **spicybung/BLeeds** — Blender I/O addon and format documentation for Rockstar
  Leeds formats (wiki: MDL, BSP, WRLD). Used as format reference.
- **sor3nt.github.io MH2 MDL documentation**, **Allens-MH2-Scripts**, **GXT format
  wiki** — additional format references.
- **unbaked.games** — project tracker.

## What is still missing / limits

1. **Mission bytecode VM**: the `.mls` scripts are decoded (scripts, functions,
   strings, goals, hunters, triggers, states) but the SCM-like bytecode is not
   executed. `play` runs a simplified logic layer over the level data: GXT
   objectives advance on `Trigger_Inst` zones, `Door_Inst` doors toggle with E,
   `Hunter_Inst`/`Leader_Inst` entities with a model chase and attack, F hits or
   executes (hunter HP <= 30), F5/F9 save/load position, HP and goal index.
   Scoring, evidence/stealth rules, mission states, cutscenes, the original AI
   graph (`mapai_pc.grf` node records) and per-script event handlers are not
   reproduced. `--auto-test` exercises the paths with synthetic input.
2. **Executable functions**: 9 of 16,234 function starts are recompiled (see
   `mh2recomp recomp`). None were added in this step.
3. **Video**: Bink `.bik` headers parse (25/25 files: size, frames, fps) but the
   Bink video/audio codec is proprietary and not decoded: no intro/outro video.
4. **COL/GRF**: COL entries decode name, bounding sphere and local vertices;
   face indices and GRF node records are not decoded, so physics still uses the
   world render triangles. Doors do not block movement.
5. **Audio limits**: WinMM `PlaySoundW` has a single asynchronous channel, so
   music, speech and effects cut each other off (no mixing, no 3D panning, no
   volume control). Music `STREAMS.fsb` banks declare 14 channels (not a valid
   WinMM layout) and are skipped by the guard; speech plays sample 0 of the
   level bank, not the dialogue line of the event; `.fev`/`.fxb` event banks are
   unused. Volume was not verified by ear: `snd` prints the `PlaySoundW` result,
   which was TRUE for doors, execute and speech samples on this PC.
6. **HUD/menu**: bitmap text HUD plus the original `hs_bar`/`hs_barfill` HP bar
   and level icons from `gui_pc.tex`; the original multi-layer title/menu TEX
   screens are not rebuilt. Subtitles are single-line notices from GXT goal and
   event texts.
7. **Entities without models**: 25 A01 classes are still skipped (lights,
   sounds, triggers, pickups, `EntitySound_(ES)`, `Trigger`, ...). The player
   model is now drawn in `play` (idle/walk clips) and `shot --actor` (bind or
   `--anim` pose).
8. **Animation**: no blending or state machine; hunters keep the idle clip while
   moving; death/execution animations are not played and dead hunters stay in
   place.
9. **Extras**: decals/particles, mod overlays, original limits removal.

## Notes

- The game folder is in `.gitignore` (`/Manhunt2`): the repository only contains
  source code, documentation and small rendered previews.
- Verification (`verify`) parses all real assets in the `Manhunt2` folder and
  reports totals and failures.
- Coordinates: DLRW worlds and renderer are Y-up; INST placements are Z-up and
  converted with `world = (x, z, -y)`. MDL meshes are treated as Y-up like the world.
- INST chunk layout: class C string, resource C string, pad to 4 bytes with `'p'`
  (0x70), position 3xf32, quaternion 4xf32, optional instance-name C string
  (short chunks end here), pad to 4, then 12-byte property records.
