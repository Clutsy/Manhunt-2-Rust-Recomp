# Manhunt 2 — Rust Recompilation

A clean-room, from-scratch Rust rebuild of **Manhunt 2** (Rockstar Leeds, PC
2009). No game data is included in this repository: the tools read the copy of
the game in `Manhunt2/`.

The crate has **zero external dependencies** (no crates, no downloads at build
time). The runtime does not load or call the original `Manhunt2.exe` or any of
its DLLs (FMOD, Bink, D3D, DInput): it uses only the Rust standard library and
direct Win32 calls for its own window and audio output. The game *data* files
(models, textures, worlds, text, sounds) remain the input of the asset loaders,
as for any recompilation.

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
| **Skinned characters in the scene** (`scene.rs`): delta skinning `animated_world * inverse(bind_world)`, hierarchical bone transforms, IFP quaternions used as inverse of the MDL local rotation; `update_skinned(scene, idx, clip_time)` poses one entity per call, `set_entity_pose` sets its world position/yaw | **implemented**; A01 32/527 entities skinned, 535 blocks, 123,538 triangles; `--anim NAME --time T` poses them at any clip time |
| **HUD + level menu** (`hud.rs`, `mission.rs`): built-in 5x7 bitmap font, HUD panel, level-select screen from the global level list with level icons `a00..a19` from `gui_pc.tex`; `hud::draw_image` (scaled alpha blit) and `draw_hp_bar` using the original `hs_bar` / `hs_barfill` textures (rectangle fallback) | **implemented** |
| **Title/menu screen with original TEX art**: `FE_mainmenu_layer03` background (aspect-fill, darkened), `FE_MH2_logo`, level icons `a00..a19` (19/20 found), selection box and names from the global level list; `menu --png <file>` exports a frame | **implemented** |
| **Mission setup** (`mission.rs`): `RECORD PLAYER` model, fog colour/start/end, near/far clip, weather overrides (`RAINY` → far clip 110), ambient; 20-level menu order from `resource1.glg` / `global/initscripts/resource23.glg`; level GXT texts; `resource3.glg` per-class entity definitions (`CLASS`, `MODEL`, `HIT_POINTS`, ...); `GOAL*` objectives from GXT with `~...~` markup removed | **implemented** |
| **Mission scripts `.mls`** (`mls.rs`): `MHLS` v3 container, `MHSC` chunks, `SCPT` function table (name + `u32` params size + `u32` code offset), raw `CODE` words, `DATA` string pool, `ENTT` entity name, `STAB` symbols (name, offset, size, type), `DBUG` with the **original script source text** (`SRCE`) and the per-word source line map (`LINE`) | **implemented**: 16/16 files, 712 chunks, 2,168 functions, 16/16 files with source text; `code_offsets_in_range()` |
| **Bytecode explainer** (`mls_disasm.rs`, `mls_commands.rs`): walks `CODE` per function and prints readable tokens (`push 100`, `push string "SRE2"`, `call Sleep`, `jump-if-false 0x58`, `reserve frame 28`, `load script var +0x50 ; me`), with source line numbers and raw words; 400 script command ids and 143 named constants from the public Manhunt Toolkit command table; `--source` prints the shipped source, `--list` lists the chunks | **implemented** |
| **Script VM** (`mls_vm.rs`, binary `mh2vm`): clean-room stack interpreter for `MHLS` bytecode. Base machine: expression stack, argument list (`10 01`/`10 02`), pushes (`12`), script/header/level variables (ints and strings), game variables (`1D` write / `1E` read), string arguments and pointers (`21`/`22`), `stringcopy` on `StrRef` values, level string writes (`1C 04`), int/float math, comparisons (int/float/string), `and`/`or`/`not`, `if`/`while` via `24 01 n` + `3F`, `switch` cases, `for` loops (`2D`..`30`, `23 01 02` compare mode), jumps, procedure calls/returns, script end. Engine side (`GameHost` fake state): `Sleep` (virtual clock), `SetLevelGoal`/`ClearLevelGoal`, `RemoveEntity`/`DestroyEntity`/`KillEntity`, `RemoveThisScript`/`KillThisScript`/`KillScript`, `DisplayGameText`/`IsGameTextDisplaying`, `FrisbeeSpeechPlay`/`IsFrisbeeSpeechCompleted`, `PlayScriptAudioStream*`/`IsScriptAudioStreamCompleted` (fake stream length), `GetEntity`/`GetEntityName`/`GetPlayer`/`IsEntityAlive`/`IsNamedItemInInventory` (‑1 when missing), `RandNum` (deterministic LCG) and `Round`, `CreateBoxTrigger`/`CreateSphereTrigger` (store min/max from `SetVector`), `SetDoorState`/`GetDoorState`, `MoveEntity`, show/hide, `LockEntity`/`UnLockEntity`, `AIMakeEntityBlind`/`AIMakeEntityDeaf`, `SetLevelCompleted`, `SetNextLevelByName`, `SetMaxScoreForLevel`, `GetEntityPosition`/`SetVector`, `SetCurrentLOD`, AI/cutscene/HUD/audio names accepted as void no-ops with a log, debug log. **`RunScript` starts a real child instance** (`ScriptEngine`: separate `Vm` per instance, shared host/level vars/level strings; persistent instances keep script variables between events via `Vm::run_existing`). **Cooperative scheduler**: each instance is a task (`Runnable`/`Waiting`/`Finished`); `Sleep`, long loops and world waits yield the turn, one turn runs at most `quantum` (2000) steps, `run_until` advances virtual time to the next wake, `tick(dt)` advances the clock and wakes timers and world-waiters (world fingerprint changes). An instance that waits for a world change stays in state `waiting` (not an error, no step limit) and resumes when the world changes; the scheduler log reports how many instances are waiting. **AI model** filled by the scripts: `AIAddSubPackForLeader`, `AIAddHunterToLeaderSubpack`, `AISetSubpackCombatType`, `AIDefineGoalHuntEnemy`, `AIDefineGoalGotoNode`/`Idle`/`Vector`, `AIAddGoalForSubpack`, `AIRemoveGoalFromSubpack`, `AISetIdleHomeNode`, `AISetHunterIdlePatrol`, `AISetIdlePatrolStop`, `AISetEntityStayOnPath`, `AISetEntityAsLeader`, `AIAddLeaderEnemy`, `AIIsGoalNameInSubpack` (real value), goal completion (`ai_complete_goal` removes a reached goto goal from the subpacks and wakes waiting scripts). **Cutscene/HUD/audio state**: `CutSceneStart`/`End`, `CutSceneCameraSetPos`/`SetTarget`/`SetFOV`, `SetShowHudInCutscene`, `ToggleHudFlag`, `IsCutSceneInProgress`, `PlayAudioOneShotFromEntity`; `IsScriptAudioStreamCompleted`/`IsFrisbeeSpeechCompleted` are time based. Single-`Vm` run of all 98 A01 chunks: 94 finish, 4 stop at the step limit in `while ... Sleep` loops (under the scheduler those loops wait instead). 0 errors, 0 unsupported opcodes, 0 skipped commands. 22 unit tests in `mls_vm.rs` (game vars, level-var string write, `for`, `RandNum`/`Round`, box trigger + new ids, real `RunScript` chains, lock/blind/deaf state, scheduler: two scripts waiting for each other, `while IsEntityAlive` with and without `Sleep`, waiting on an AI goal; A01 StartOfLevel AI model; cutscene/audio/HUD state) | **implemented (subset; semantics inferred from shipped scripts and a public compiler, not from the original executable)** |
| **COL** (`col.rs`): class entries (name, bounding sphere, local vertices) plus **triangle faces** (`u32` count + 3 vertex indices) for standard mesh entries | **implemented**: 16/16 files, 1,729/1,729 entries, 18,818 triangles from 932 mesh entries (A01: 50/100 entries, 938 triangles); other entries use another header layout |
| **GRF AI graph** (`grf.rs`): full decode — node label/id/position/kind/name, links `(to, cost, flags)`, named paths (node lists), zone names; `nearest_node`, `find_path` (BFS over links treated as undirected), `link_count` | **implemented**: 16/16 files, 23,230 nodes, 119,846 links, 172 named paths, 173 zones |
| **BIK** (`bik.rs`) | headers only: 25/25 files (46,405 frames, 1,548 s); Bink codec **not decoded** |
| **Software audio mixer** (`mixer.rs`): stereo 44.1 kHz, multiple voices, linear resampling, volume, equal-power pan, looping; WinMM `waveOut` output thread with prepare/write/unprepare/close | **implemented**, 2 unit tests |
| **FSB3/FSB4 sound banks** (`fsb.rs`): full sample headers (incl. FSB3 "basic headers" with 8-byte entries), IMA ADPCM decoder, **multi-channel decode** (IMA blocks per channel, PCM16/8 interleaved), mono downmix, cached PCM | **implemented**: 73/73 banks, 32,670 samples (all IMA ADPCM); `STREAMS.fsb` 14 channels × 30 kHz decoded (270 s) |
| **Gameplay audio**: level music loop (`STREAMS.fsb`, volume 0.35), footstep/jump, level speech bank, door, execution, weapon hits (`weapons.fsb`: `punch 1`, `heavy_flesh_hit_1`) with distance gain and stereo pan for door and hunter attacks. **Script-requested speech/subtitles**: every new `FrisbeeSpeechPlay`/`PlayScriptAudioStream*` entry resolves the voice id through the real data (`votag.rs`): the named tags of `Scripted/<level>.tag` (name, duration) are hashed as CRC32 of `scripted\<level>\<tag>\pc_stream.wav` and looked up in `Scripted.dir` (1380 CRCs = samples of `Scripted.fsb`), so `LEO10` plays sample 87 (`LEO10_A`, 3712 ms), `DAN6` sample 34, `LEO40` sample 113, `LEO31` sample 104, `LEO45` sample 115, `BLOCK` sample 9; ids without a tag fall back to the level speech bank. Shows the GXT subtitle; `PlayAudioOneShotFromEntity`/looped sounds use the same lookup with speech-bank fallback | **implemented**; 3 unit tests in `votag.rs` (CRC32 vector, 44 A01 tags, 6 voice→sample mappings); a non-muted A01 run logs `played=true` with the mapped sample; not verified by ear |
| **Gameplay logic in `play`**: GXT objectives, `Door_Inst` doors (E; closed doors block the player with a 0.55 m cylinder), `Hunter_Inst`/`Leader_Inst` entities with a model as hunters (23 in A01, 23/23 matched to script entity names through the MLS hunter/trigger/script tables, script strings and the INST resource `pppStealthTut(hunter)` → `StealthTut(hunter)`, 0 unmatched; **AI driven by the mission-script AI model**: every hunter reads its script goals (`host.ai_goals_for`); `HuntEnemy` chases and attacks its target (the player or a rival hunter), goto goals walk to a GRF node/vector and complete the goal on arrival, otherwise the hunter follows its script idle patrol path (`AISetHunterIdlePatrol`) or idle home node; notice when the player is in the front cone within 16 m or heard within 2.5 m, chase on the **GRF graph** when farther than 3.5 m with 0.7 s path refresh, attack within 1.25 m, lose the player after 5 s without sight or beyond 30 m and search the last seen point for 6 s; hunters without a script goal or patrol idle), per-hunter animation states (idle, walk, attack, hit, death clip frozen on the last frame), syringes pickups heal +25 HP (4 in A01), save points (`Gen_Save_Point` + `Trigger_Inst`, 4 in A01), F hit / execution (hunter HP <= 30), player HP 100 + respawn, F5/F9 save/load (`%TEMP%/mh2_recomp_save.txt`), notices + objective line on the HUD, `--auto-test` harness with synthetic keys. **Mission scripts drive the play state**: `CreateBoxTrigger` boxes become real trigger zones mapped to their `OnEnterTrigger` scripts (16 in A01, 17 zones total), trigger scripts run on persistent instances (`OnCreate` once, then `OnEnterTrigger`), `RunScript` children really start, `SetDoorState` updates play doors, `LockEntity` locks a door (E says `DOOR LOCKED`), `AIMakeEntityBlind`/`AIMakeEntityDeaf` remove the sight/hearing test of that hunter, `SetLevelGoal` moves the GXT goal, removed/destroyed entities disable zones, **script cutscenes** (`CutSceneStart` → `CutSceneEnd`) interpolate the `CutSceneCameraSetPos`/`SetTarget` keys and FOV and hide the HUD when `SetShowHudInCutscene(FALSE)`, script speeches/streams play the mapped voice sample and show the GXT subtitle. **Mission states, scoring and transitions through the VM**: the shared `lLevelState` of the levelscript is mirrored between its header and the shared level variables and read after every VM turn (`[state] lLevelState = N (Name)`; auto-test tour: StartOfLevel → PickedUpSyringe → InOffice → BeforeElevator → LeftElevator → BeforeBeasts → SpottedByCamera → InCarPark → EndOfLevel); box triggers created in later states become live zones at runtime; hunter deaths fire `OnDeath` on the persistent script; witness and camera sightings add evidence (-2 each), execution/kill awards score tiers (`award_execution`), `SetLevelCompleted` builds the score screen (`FINAL SCORE x/45 rating N/5 hunters killed ... time bonus ...`) and the play loop loads the next level named by `SetNextLevelByName` (`A02_The_Old_House`) in the same process. Legacy camera commands `SetCameraPosition`/`SetCameraView`/`SetZoomLerp` drive the cutscene camera when no cutscene key frames exist (radar cutscene with `--difficulty 2`: pos (-43.22,3.11,27.73), view (-0.970,-0.235,-0.059), zoom 0.814 → fov 57°, saved by `--png-cutscene` to `previews/radar_cutscene.png`). `--auto-test` on A01: 15 subpacks, 6 subpack members, `goalHuntPlayer`; `exectut(hunter)` hunts from its script goal and `stealthtuttwo(hunter)` patrols on `pathstealthtwo`, then hunts when it spots the player | **implemented (AI, cutscene camera and speech audio driven by the scripts)** |
| **Player model + third person**: `global/<player_model>_pc.mdl/.tex` (`Danny_Ingame-DAsy`, 3 blocks, 2,423 triangles), idle and walk IFP clips, camera 3.2 m behind the player (`--first-person` for the old view), `shot --actor` (with `--anim/--time` to pose it) | **implemented** |
| BSP world containers (`DLRW`): header + relocation table | implemented |
| **World geometry (`DLRW`)**: bounds, 132-ish global materials, geometry blocks (same header as MDL meshes, type 0x252 = 40-byte vertices) | **implemented**: 48/48 worlds, 2,050 blocks, 1,316,671 vertices, 842,951 triangles |
| **Software renderer** (perspective camera, near clip, z-buffer, perspective-correct texture mapping, vertex tint, two-sided light, alpha-test) | **implemented**, pure Rust |
| **INST entities** (`entity_pc.inst`: class, resource, Z-up position + quaternion, instance type, properties `int`/`flo`/`boo`/`str`) | **implemented**: 16/16 files, 9,629 entities, 101,482 properties |
| **Entities in the world**: `modelspc.mdl` entries matched by root bone name, placed with quaternion + position, textured from `modelspc.tex` | **implemented**: A01 527/629 entities drawn, 123,538 extra triangles, 173/173 model textures |
| **Player physics** (collider from DLRW triangles, cylinder vs walls, floor snap, step-up 0.55, gravity, jump) | **implemented** (`walk` test command + unit tests) |
| **Win32 window + keyboard** (GDI DIB presentation, W/A/S/D, arrows, Space, Shift, Esc, Enter) | **implemented**, direct FFI only |
| `mh2play` runtime: `info`, `probe`, `shot` (PNG, `--anim/--time/--hud/--actor`), `walk` (headless physics test), `play` (third-person walk with player model, animated NPCs, AI, script VM, audio, HUD; `--first-person`, `--fly`, `--auto-test`, `--auto-walk`, `--mute`, `--png out.png [--png-frame N]`, `--script-entity NAME`), `snd`, `menu` (level select with icons, `--png`), `levels`; `mh2vm` runs one `MHLS` script function on a fake game state (`--entry`, `--speech-ms`, `--syringes`, `--text-ms`, `--steps`, `--list`; `--follow` runs `RunScript` children as real instances and `--entry a,b --follow` runs several events on one persistent instance) | **implemented** |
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
cargo run --release --bin mh2recomp -- mls Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls --list
cargo run --release --bin mh2recomp -- mls Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls --script tsyringeremind --source
cargo run --release --bin mh2recomp -- mls Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls --script tsyringeremind --disasm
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
cargo run --release --bin mh2play -- menu --png out/menu.png --size 560x315
cargo run --release --bin mh2play -- levels
cargo run --release --bin mh2play -- shot Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp out/actor.png --actor --anim BAT_IDLELOOP_IDLE_ANIM --time 0.8 --cam -44.6,1.35,10.6,180,0 --yaw 0
cargo run --release --bin mh2play -- snd Manhunt2/audio/PC/Music/A01_Esca/STREAMS.fsb 0 --seconds 1.5
cargo run --release --bin mh2play -- snd Manhunt2/audio/PC/SFX/doors.fsb openbit1 --seconds 1
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --frames 200 --auto-test --mute
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --frames 200 --auto-test --mute --script-entity triggerexectutfinal
cargo run --release --bin mh2play -- play Manhunt2/levels/A01_Escape_Asylum/scene1_pc.bsp --frames 8 --size 560x315 --auto-walk --mute --yaw 66 --png previews/hunters_walk.png --png-frame 4
cargo run --release --bin mh2vm -- Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls tsyringeremind --speech-ms 250
cargo run --release --bin mh2vm -- Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls levelscript
cargo run --release --bin mh2vm -- Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls 24 --text-ms 1500
cargo run --release --bin mh2vm -- Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls daftvisionchecka --list
cargo run --release --bin mh2vm -- Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls 48 --entry oncreate,onentertrigger --follow --steps 2000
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
the window (about 28 ms per 640x360 frame in A01 with 32 skinned entities, the
player model and 23 hunters). HUD: level, position/HP, goal counter,
hunters/doors/trigger counters, animation, original HP bar, current GXT
objective, event notice, help line. `--auto-test` drives the keys from a fixed
frame schedule and prints each logic event; `--mute` skips all audio banks.
`menu` lists the 20 levels from `global/initscripts/resource23.glg` on the
original title art; **W/S or arrows** select, **Enter** loads the level into
the same `play` mode; `menu --png <file> --size WxH` renders one frame to PNG.

Previews rendered by `mh2play` are in `previews/` (`a01_asylum.png`,
`a01_start.png` — the player start view with entities —, `a01_anim.png` —
skinned character animated with the idle clip, HUD on —, `a01_actor.png` —
the global player model Danny in the A01 cell block, idle pose, seen from the
third-person camera —, `menu_tex.png` — the level menu with the original
title art, logo and level icons —, `hunters_walk.png` — the A01 cell block
with the player from behind and two hunters walking toward him (`--auto-walk`
frame 4, HUD on) —, `a06_cia_trap.png`, `a12_plaza.png`, `a16_tv_studio.png`).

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
- **Sor3nt/manhunt-toolkit** — PHP Manhunt toolkit with an MLS compiler/decompiler
  (CompilerV2) and bytecode explainer. Used as documentation for the script
  bytecode layout, the `DBUG`/`STAB`/`DATA` sections and the script command
  ids/names table (`mls_commands.rs`); no toolkit code is included or run.
- **unbaked.games** — project tracker.

## What is still missing / limits

1. **Mission bytecode VM**: runs real `.mls` bytecode (`mls_vm.rs`, `mh2vm`,
   wired into `play`). The opcode and calling-convention semantics (stack,
   argument list, `24 01 n` + `3F` conditions, compare-mode markers, `for`/`2D`..`30`,
   procedure call block) are **inferred** from the shipped scripts and a public
   compiler; they are not taken from the original executable and may differ for
   constructs not seen in A01. State of A01:
   - Game variables (`1D`/`1E`), level-var string writes (`1C 04`, `stringcopy`),
     `for` loops, `RandNum` (deterministic LCG) and `Round` are implemented with
     unit tests. A single-`Vm` run of all 98 A01 chunks: 94 finish, 4 stop at the
     200,000-step limit in `while ... Sleep` wait loops; **0 errors, 0 unsupported
     opcodes, 0 skipped commands**. Under the cooperative scheduler those loops
     yield and stay `waiting` instead of burning steps. Commands of the public
     table that A01 calls without a game-side meaning stay void no-ops with a log.
   - The 7 command ids that were missing from the public name table were
     resolved from the toolkit table offsets (little-endian `offset` field of
     `Manhunt2_full.php`): `0x95` SetSwitchState, `0x18F` SetCameraView, `0x192`
     SetCameraPosition, `0x1AE` SetSlidedoorSpeed, `0x27F` ToggleHudFlag, `0x2B5`
     SetZoomLerp, `0x386` SetShowHudInCutscene; the earlier four (`0x12D`
     SetCurrentLOD, `0x14D` AIAddEntity, `0x150` AIAddSubpackForLeader, `0x156`
     AIAddGoalForSubPack) came from the same table. **No unknown command id is
     left in the A01 chunks**; no id remains unidentified. Some have real
     effects now (`ToggleHudFlag`, `SetShowHudInCutscene`, `CutSceneCameraSetPos`,
     `PlayScriptAudioStream*`); `SetCameraPosition`, `SetCameraView`,
     `SetZoomLerp`, `SetMaxScoreForLevel`, `SetNextLevelByName`,
     `SetLevelCompleted`, `GetDifficultyLevel` and `GetMoverState` /
     `MoveMoverToIdlePosition` have real host state; `SetSlidedoorSpeed` and
     `SetSwitchState` stay no-ops. The levelscript's own header variables of
     level type (`lLevelState`, `lElevatorLevel`) are mirrored into the shared
     `level` map each turn, so its `OnLevelStateSwitch` sees and sets the same
     state variable as the other scripts; finished tasks no longer count
     toward the 64-instance limit and the step budget is per turn.
   - `RunScript` starts a real child instance (`ScriptEngine`): each script
     chunk gets its own `Vm` (stack, frame, data, pc, counters); game state,
     level variables and level strings are shared. A script chunk can keep its
     instance between events (`Vm::run_existing`, used for `OnCreate` then
     `OnEnterTrigger`), so script variables like `me` stay. Nested requests
     start child tasks (depth limit 4, 64 instances). **Cooperative scheduler**:
     instances run round-robin in turns of at most `quantum` (2000) steps;
     `Sleep` sets a wake time without advancing the clock, `run_until` moves
     virtual time to the next wake, `tick(dt)` advances the clock and wakes
     timer-waiters and world-waiters (world fingerprint changed). An instance
     whose `while` makes no progress after a full round becomes `waiting`
     (state reported by `mh2vm --follow` and `play`; never an error, no step
     limit) and resumes when the world changes. The scheduler log prints
     `N instance(s) waiting for a world change at X ms` and `W waiting, F
     finished, E error(s), T instances (time X ms)` when the counts change;
     `play` prints the new lines as `[vm] ...`. `mh2vm --follow` shows all
     instances; `--entry oncreate,onentertrigger --follow` runs two events on
     the same persistent instance.
   - In `play` the level `levelscript::oncreate` and `onlevelstateswitch`
     (StartOfLevel) run at load (goals GOAL1/GOAL4/GOAL1A, MOVE1 tutorial text,
     LEO31/LEO32 speeches, child scripts; 0 skipped commands). The box triggers
     created by the script (16 in A01, 17 zones total) become real play zones
     with their `OnEnterTrigger` scripts; `OnCreate` of every trigger script
     runs once on a persistent instance. Script effects feed the play state:
     `SetDoorState` writes play doors, `LockEntity`/`UnLockEntity` locks them
     (E on a locked door gives `DOOR LOCKED`), `SetLevelGoal` moves the GXT
     goal, `DisplayGameText` shows a notice, removed/destroyed entities disable
     zones, `AIMakeEntityBlind`/`AIMakeEntityDeaf` turn off a hunter's sight or
     hearing test, hunter AI follows the script goals/patrols (see the `play`
     row), reached goto goals are removed from the subpack and wake scripts
     waiting on `AIIsGoalNameInSubpack`, script cutscenes move the camera and
     hide the HUD when asked, script speeches play the mapped voice sample and
     show the GXT subtitle. The levelscript state machine runs through the VM:
     `OnDeath`, `OnEnterTrigger`, elevator `GoUp` (mover model) and the truck
     skip script advance `lLevelState` through StartOfLevel, PickedUpSyringe,
     InOffice, BeforeElevator, LeftElevator, BeforeBeasts, SpottedByCamera,
     InCarPark and EndOfLevel in the auto-test; `SetLevelCompleted` produces
     the score screen and the next level (`A02_The_Old_House`) is loaded in
     the same process. Still simplified or missing in `play`: hunters without
     a script goal or patrol idle, cutscene skip scripts, states LuredHunter /
     KilledHunter / TurnedOnTV are not reached by the auto-test tour (they
     need other events), save/load via VM, voice playback not verified by ear.
     Scripts waiting on world conditions stay `waiting` and resume on world
     changes.
2. **Executable functions**: 9 of 16,234 function starts are recompiled (see
   `mh2recomp recomp`). No new ones were added.
3. **Video**: Bink `.bik` headers parse (25/25 files: size, frames, fps) but the
   Bink video/audio codec is proprietary and not decoded: no intro/outro video.
4. **COL**: standard mesh entries decode vertices and triangle faces; the other
   entries (characters, lights, special objects — 35/100 in A01) use a
   different header layout and give no geometry. Physics still uses the world
   render triangles, and GRF links are treated as undirected for pathfinding.
5. **Audio limits**: the software mixer plays several voices at once (music
   loop, speech, effects, weapons) with volume and equal-power pan, but only
   door and hunter-attack sounds get distance/pan; script speeches resolve the
   real sample through `Scripted/<level>.tag` + `Scripted.dir` CRC32 into
   `Scripted.fsb` (ids without a tag fall back to the numbered speech bank,
   `sample_XXXX`); `.fev`/`.fxb` event banks are unused and there is no
   filter/reverb. Nothing was verified by ear: tests only show that the mixer
   thread starts, voices become active and stop cleanly, the FSB decoders
   produce the expected sample counts, and a run without `--mute` logs
   `played=true` with the mapped samples (`LEO10` → 87, `DAN6` → 34, `LEO40` →
   113, `LEO31` → 104, `LEO32` → 105, `LEO35` → 108).
6. **HUD/menu**: bitmap text HUD, original HP bar and level icons; the title
   screen uses `FE_mainmenu_layer03`, `FE_MH2_logo` and the `a00..a19` icons,
   but other layers (`FE_mainmenu_layer01/02`, cursor, title small logo) are not
   drawn. Subtitles are single-line notices from GXT goal and event texts.
7. **Entities without models**: 25 A01 classes are still skipped (25 of the
   629 entities: lights, sounds, triggers, pickups, `EntitySound_(ES)`,
   `CJ_WILL_MONITER`, ...). Entity sounds and lights are not linked to the
   world; lights come from the BSP ambient only.
8. **Animation**: each hunter switches between fixed clips (walk, attack, hit,
   death) by state; there is no blending, no upper/lower body split and no
   other NPC behaviour animations. Dead hunters stay on the death clip's last
   frame.
9. **Extras**: decals/particles, mod overlays, original limits removal.

## Notes

- The game folder is in `.gitignore` (`/Manhunt2`): the repository only contains
  source code, documentation and small rendered previews.
- Verification (`verify`) parses all real assets in the `Manhunt2` folder and
  reports totals and failures: currently all recognised assets parse (MLS
  16/16, COL 16/16, GRF 16/16, BIK 25/25, all worlds, all entities, 73/73 sound
  banks).
- Coordinates: DLRW worlds and renderer are Y-up; INST placements are Z-up and
  converted with `world = (x, z, -y)`. MDL meshes are treated as Y-up like the world.
  GRF nodes are Y-up too, so their positions are used directly as world points.
- INST chunk layout: class C string, resource C string, pad to 4 bytes with `'p'`
  (0x70), position 3xf32, quaternion 4xf32, optional instance-name C string
  (short chunks end here), pad to 4, then 12-byte property records.
- MLS layout: `MHLS` v3, then `MHSC` chunks with tagged sections `SCPT`, `NAME`,
  `ENTT`, `CODE`, `DATA`, `SMEM`, `DBUG`, `DMEM`, `STAB`. `DBUG` holds `SRCE`
  (the original script source text), `LINE` (one `u32` source line per 32-bit
  `CODE` word) and `TRCE`. `STAB` entries: name[32], `u32` code offset, `u32`
  size, `u32` hierarchy, `u32` value type, `u32` occurrence count, occurrences.
  `DATA` starts with constants, then NUL-terminated strings padded with `0xDA`
  to 4 bytes (strings are stored in order of first use). `CODE` is a stream of
  32-bit words: `12 1 <v>` push value, `12 2 <n>` string/size, `10 1/2` end of
  argument or return, `13/14 1 4 <off>` load script/header variable,
  `21/22 4 1|4 <off>` header/script pointer, `3C/3F <byte offset>` jump /
  jump-if-false, `3D..42` comparisons, `4D` int→float, `50..53` float math,
  `3B 0` end, and single words that are ids of the game script commands
  (e.g. `0x6A` Sleep, `0x86` GetEntityName, `0x12F` SetDamage, `0x366`
  FrisbeeSpeechPlay). The explainer is heuristic: unknown words print as hex.
- GRF layout: `GNIA` header with node count, then per node: label, kind, 3
  floats (position) + float 0.5, name2, then `[a, b]`: with `b == 0` a link
  count and that many `(to, cost, flags)` triples; with `b == 1` two extra words
  then triples up to the next node. `a` is 0 or 1 (format flag, does not change
  the layout). Nodes end with 2–6 zero words; then `u32` path count, paths
  (name, node count, node indices), `u32` zone count, zone names.
