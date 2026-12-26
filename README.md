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
| **Win32 window + keyboard** (GDI DIB presentation, W/A/S/D, arrows, Shift, Esc) | **implemented**, direct FFI only |
| `mh2play` runtime: `info`, `probe`, `shot` (PNG), `play` (window) | **implemented** |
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
cargo run --release --bin mh2play -- play Manhunt2/levels/A12_Plaza/scene1_pc.bsp --size 800x450 --frames 30
cargo run --release --bin mh2play -- probe Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp
```

`shot`/`play` pick the texture archive automatically (`sceneN_pc.tex` next to
the BSP). Without camera options they run a two-stage search for a start view:
eye height 1.6 above the ground layer, only on walkable floor triangles, best
open coverage. `--cam x,y,z,yaw,pitch` selects an exact view.

`play` controls: **W/A/S/D** move, **Space/Ctrl** up/down, **arrow keys** look,
**Shift** fast, **Esc** quit. Frames are rendered on the CPU at the requested
`--size` and presented stretched to the window.

Previews rendered by `mh2play shot` are in `previews/` (`a01_asylum.png`,
`a06_cia_trap.png`, `a12_plaza.png`, `a16_tv_studio.png`).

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

1. **World viewer is not a game yet**: `play` is free-fly, with no collision and no player.
2. **Collision and physics**: parse `collisions_pc.col` (COL), `mapai_pc.grf` (AI grid/cover),
   floor/wall sliding, gravity, stairs, doors. Spawn points and triggers.
3. **Entities and models in the world**: parse `entity_pc.inst` (placements) and
   render/pose `modelspc.mdl` entries at their world transforms (MDL parser and OBJ
   exporter already exist); place the player model (`Danny_Ingame-DAsy`).
4. **Animation playback**: sample IFP tracks (quaternions/positions) and skinned
   meshes for characters; camera cuts (`*.bin`).
5. **Game logic**: mission scripts (GLG LevelSetup plus binary `.bin` logic),
   objectives, AI, execution system, scoring, save/load. The executable side:
   ~16,225 of 16,234 functions are still not recompiled (9 done).
6. **Audio**: FSB3/FSB4 sample decode (FMOD codecs: ADPCM/MPEG/etc.), 3D sound,
   music, speech; `.fev`/`.fxb` event banks.
7. **Video and UI**: Bink `.bik` playback; HUD/menus from `picload_pc.tex`,
   `gui_pc.tex`, GXT strings (parsers exist, no UI layer yet).
8. **Extras**: weather/fog from LevelSetup, decals, particles, mod overlays,
   removal of the original limits (2 GB memory, 80 KB text-script cap, ...).

## Notes

- The game folder is in `.gitignore` (`/Manhunt2`): the repository only contains
  source code, documentation and small rendered previews.
- Verification (`verify`) parses all real assets in the `Manhunt2` folder and
  reports totals and failures.
