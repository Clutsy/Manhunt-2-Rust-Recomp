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
| IFP animation libraries (`ANCT`/`BLOC`/`ANPK`/`NAME`/`SEQT`, frame types 1–3) | implemented |
| BSP world containers (`DLRW`): header + relocation table | implemented |
| **World geometry (`DLRW`)**: bounds, 132-ish global materials, geometry blocks (same header as MDL meshes, type 0x252 = 40-byte vertices) | **implemented**: 48/48 worlds, 2,050 blocks, 1,316,671 vertices, 842,951 triangles |
| **Software renderer** (perspective camera, near clip, z-buffer, perspective-correct texture mapping, vertex tint, two-sided light, alpha-test) | **implemented**, pure Rust |
| **INST entities** (`entity_pc.inst`: class, resource, Z-up position + quaternion, instance type, properties `int`/`flo`/`boo`/`str`) | **implemented**: 16/16 files, 9,629 entities, 101,482 properties |
| **Entities in the world**: `modelspc.mdl` entries matched by root bone name, placed with quaternion + position, textured from `modelspc.tex` | **implemented**: A01 527/629 entities drawn, 123,538 extra triangles, 173/173 model textures |
| **Player physics** (collider from DLRW triangles, cylinder vs walls, floor snap, step-up 0.55, gravity, jump) | **implemented** (`walk` test command + unit tests) |
| **Win32 window + keyboard** (GDI DIB presentation, W/A/S/D, arrows, Space, Shift, Esc) | **implemented**, direct FFI only |
| `mh2play` runtime: `info`, `probe`, `shot` (PNG), `walk` (headless physics test), `play` (first-person walk, `--fly` free camera) | **implemented** |
| FSB3/FSB4 sound banks: header + sample-name scan | identify only; audio decode pending |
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

# runtime: world viewer (from scratch)
cargo run --release --bin mh2play -- info Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
cargo run --release --bin mh2play -- shot Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp out/a01.png --size 1280x720
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --no-entities --fly
cargo run --release --bin mh2play -- play Manhunt2/levels/A12_Plaza/scene1_pc.bsp --size 800x450 --frames 30
cargo run --release --bin mh2play -- walk Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --seconds 3
cargo run --release --bin mh2play -- probe Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
```

`shot`/`play` pick the texture archive automatically (`sceneN_pc.tex` next to
the BSP). Without camera options they run a two-stage search for a start view:
eye height 1.6 above the ground layer, only on walkable floor triangles, best
open coverage. `--cam x,y,z,yaw,pitch` selects an exact view.

Entities are loaded automatically from `entity_pc.inst`, `modelspc.mdl` and
`modelspc.tex` next to the BSP (`--no-entities` disables them).

`play` is first-person walking: **W/A/S/D** move, **arrow keys** look,
**Space** jump, **Shift** run, **Esc** quit. The start position is the `player`
entity of the level; gravity, floor snap, step-up and wall sliding use the world
triangles (`walk` runs the same physics headless and prints the path). With
`--fly` the camera is free again: **Space/Ctrl** up/down, **Shift** fast.
Frames are rendered on the CPU at the requested `--size` and presented
stretched to the window (about 39 ms per 800x450 frame with A01 entities).

Previews rendered by `mh2play shot` are in `previews/` (`a01_asylum.png`,
`a01_start.png` — the player start view with entities —, `a06_cia_trap.png`,
`a12_plaza.png`, `a16_tv_studio.png`).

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

## What is still missing to play

1. **Game logic**: mission scripts (GLG LevelSetup plus binary `.bin` logic),
   objectives, AI, enemies, doors, triggers, execution system, scoring, save/load.
   The executable side: ~16,225 of 16,234 functions are still not recompiled (9 done).
2. **Animation playback**: IFP tracks are parsed but not sampled; characters are drawn
   in bind pose (skin palette not decoded, rigid parent-bone transform). No camera cuts.
3. **Missing entities**: classes without a model entry are skipped (A01: 25 of them,
   e.g. `Trigger`, `EntitySound_(ES)`, `AIAction`, `PFX`, pickups, the player model
   `Danny_Ingame-DAsy` which lives in another MDL). No animation states, no interaction.
4. **HUD and UI**: GXT/TEX parsers exist, no menu or HUD layer yet.
5. **Audio**: FSB3/FSB4 sample decode (FMOD codecs: ADPCM/MPEG/etc.), 3D sound,
   music, speech; `.fev`/`.fxb` event banks.
6. **Video**: Bink `.bik` playback.
7. **Physics refinement**: `collisions_pc.col` and `mapai_pc.grf` are not decoded;
   walking uses the world render triangles (no doors, ladders, cover, crouch or
   camera collision yet).
8. **Extras**: fog/weather from LevelSetup, decals/particles, mod overlays,
   removal of the original limits (2 GB memory, 80 KB text-script cap, ...).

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
