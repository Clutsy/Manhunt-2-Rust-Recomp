//! Clean-room interpreter for the `MHLS` script bytecode (subset).
//!
//! The VM is a 32-bit word stack machine. Values on the expression stack are
//! raw 32-bit words (`Val::Num`, used as integers or IEEE floats depending on
//! the operation), strings (`Val::Str`) or memory pointers (`Val::Ptr`). The
//! calling convention is:
//!
//! - `10 01` pops the expression stack into the argument list of the next call
//!   (`10 02` turns the pointer + size pair into a string argument, `10 03` /
//!   `10 04` are the same for string destinations).
//! - a call id (index of the command table, `mls_commands`) pops its arguments,
//!   runs the host command and pushes the result.
//! - comparisons arm a mode with `23 04 01` (int, plus `12 01 01`),
//!   `4E 12 01 01` (float) or `49 12 01 01` (string); the operator
//!   (`3D` `<`, `3E` `<=`, `3F` `=`, `40` `<>`, `41` `>=`, `42` `>`) then pops
//!   two operands, pushes 0/1 and jumps to its target when false.
//! - `24 01 n` sets the condition flag to `top == n`; `3F <target>` jumps to
//!   the target (and pops the value) when the flag is true. This single pair
//!   encodes `if`/`while` (n = 0, jump when the value is false) and `switch`
//!   cases (n = case value, jump when the value matches).
//! - `0F 04` is an integer-mode marker, `0F 01`/`0F 02` pointer/attribute
//!   markers, `34 09 n` reserves the script frame, `3C <target>` is an
//!   unconditional jump, `11 09 0A 0F 0A 3A n` ends a procedure and
//!   `11 09 0A 0F 0A 3B 00` ends the script.
//!
//! The engine side (`GameHost`) is a small game state with commands wired to
//! it: `Sleep` advances the fake clock, `SetLevelGoal`/`ClearLevelGoal` change
//! the goal list, `RemoveEntity`/`DestroyEntity` mark entities removed,
//! `DisplayGameText`/`IsGameTextDisplaying`, `FrisbeeSpeech*`, `GetEntity`,
//! `GetEntityName`, `GetPlayer`, `IsEntityAlive`, `IsNamedItemInInventory`,
//! `RunScript`, doors, visibility and locks. Commands that the host does not
//! implement are skipped as no-ops and counted in `GameHost::noops`.
//!
//! Not supported (the VM stops with an error and the instruction offset):
//! game variables, level-var strings/arrays, unknown opcodes. The semantics
//! above are inferred from the shipped scripts and a public script compiler
//! (see README); they are not taken from the original executable.

use std::collections::{HashMap, HashSet};

use crate::mls::{MlsFile, MlsScript};
use crate::mls_commands::command_name;

/// `this` entity reference used by the scripts (`push 73`).
pub const THIS: u32 = 0x49;

/// Raw 32-bit value used by the script arithmetic.
pub type Num = u32;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Num(Num),
    Str(String),
    /// String argument made by `10 02` from a pointer and a size: the text plus
    /// the place it lives in (`space` 1 header/DATA, 2 frame, 4 level string;
    /// `kind` 1 = DATA/literal area, 4 = header/string var). `stringcopy` uses
    /// the place to write the destination variable.
    StrRef { space: u32, kind: u32, off: u32, size: u32, text: String },
    /// Pointer into header data (`space` 1) or the script frame (`space` 2).
    Ptr { space: u32, kind: u32, off: u32 },
}

impl Val {
    pub fn num(n: i32) -> Val {
        Val::Num(n as u32)
    }
    pub fn as_i32(&self) -> i32 {
        match self {
            Val::Num(v) => *v as i32,
            Val::Str(s) => s.parse::<i32>().unwrap_or(0),
            Val::StrRef { text, .. } => text.parse::<i32>().unwrap_or(0),
            Val::Ptr { .. } => 0,
        }
    }
    pub fn as_f32(&self) -> f32 {
        match self {
            Val::Num(v) => f32::from_bits(*v),
            _ => 0.0,
        }
    }
    pub fn as_str(&self) -> String {
        match self {
            Val::Str(s) => s.clone(),
            Val::StrRef { text, .. } => text.clone(),
            Val::Num(v) => format!("{v}"),
            Val::Ptr { off, .. } => format!("ptr(0x{off:X})"),
        }
    }
    fn truthy(&self) -> bool {
        match self {
            Val::Num(v) => *v != 0,
            Val::Str(s) => !s.is_empty(),
            Val::StrRef { text, .. } => !text.is_empty(),
            Val::Ptr { .. } => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cmp {
    Int,
    Float,
    Str,
    /// `for` loop test armed by `23 01 02`: exit when the counter passes the limit.
    For,
}

/// Result of one script run (or of one scheduler turn of an instance).
#[derive(Debug, Clone, Default)]
pub struct RunOutcome {
    /// True when the script reached its own `script end` (or was killed).
    pub finished: bool,
    /// Instruction offset and reason when the VM stopped on unsupported code.
    pub error: Option<String>,
    pub steps: u64,
    pub calls: u64,
    /// True when the instance stopped because it waits (Sleep or a world
    /// condition that did not change): not finished and not an error.
    pub waiting: bool,
}

/// Why `Vm::drive` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmYield {
    /// Still running (not returned yet).
    Running,
    /// Reached `script end` or was killed.
    Finished,
    /// Executed `Sleep`: waits for the wake time in `sleep_until`.
    Slept,
    /// Used its step budget for this turn: yields to the other instances.
    Quantum,
    /// Total step limit hit.
    StepLimit,
    /// Unsupported code.
    Error,
}

/// Kind of goal defined by the AI script commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiGoalKind {
    HuntEnemy,
    GotoNode,
    GotoNodeIdle,
    GotoVector,
    Other,
}

/// One AI goal defined by the mission scripts (`AIDefineGoal*`).
#[derive(Debug, Clone)]
pub struct AiGoal {
    pub name: String,
    pub kind: AiGoalKind,
    /// Target entity for HuntEnemy; the hunter entity for Goto goals.
    pub entity: String,
    pub node: String,
    pub pos: Option<[f32; 3]>,
    pub priority: i32,
    pub speed: i32,
    pub flag: bool,
}

/// Idle/patrol settings of one hunter from `AISetIdleHomeNode` and
/// `AISetHunterIdlePatrol`.
#[derive(Debug, Clone, Default)]
pub struct AiPatrol {
    pub kind: i32,
    pub priority: i32,
    pub path: String,
    pub home_node: String,
    pub stop_node: String,
    pub stop_time: i32,
    pub stay_on_path: bool,
}

/// Fake game state driven by the script commands.
#[derive(Debug, Clone)]
pub struct GameHost {
    /// Fake clock in milliseconds (`Sleep` advances it).
    pub time_ms: i64,
    /// Goals currently shown (`SetLevelGoal` / `ClearLevelGoal`).
    pub goals: Vec<String>,
    /// Every goal ever set, in order.
    pub goal_history: Vec<String>,
    pub cleared_goals: Vec<String>,
    /// Entities removed (`RemoveEntity`) or destroyed (`DestroyEntity`).
    pub removed: Vec<String>,
    pub destroyed: Vec<String>,
    /// On-screen texts with the time they were requested.
    pub texts: Vec<(i64, String)>,
    /// `IsGameTextDisplaying` is true while `time_ms < text_until_ms`.
    pub text_ms: i64,
    pub text_until_ms: i64,
    /// `KillGameText` count: each call clears the current game text.
    pub text_kills: u32,
    /// GXT display durations by upper-case tag (level + global tables);
    /// `DisplayGameText` uses them for `IsGameTextDisplaying`.
    pub gxt_durations: HashMap<String, i64>,
    /// `IsFrisbeeSpeechCompleted` is true when `time_ms >= speech_done_ms`.
    pub speech_done_ms: i64,
    pub speech_ms: i64,
    pub speeches: Vec<(String, i64, i64)>,
    /// Script audio streams: `IsScriptAudioStreamCompleted` is true when
    /// `time_ms >= stream_done_ms`.
    pub stream_done_ms: i64,
    pub stream_ms: i64,
    pub streams: Vec<String>,
    /// Script entity::entry that requested each speech / stream / one-shot.
    pub speech_src: Vec<String>,
    pub stream_src: Vec<String>,
    pub oneshot_src: Vec<String>,
    /// Player inventory: count of the syringe item (constant 113).
    pub syringes: i32,
    /// Level string variables (`1C`), keyed by level offset (shared by scripts).
    pub level_strings: HashMap<u32, String>,
    /// Game variables (`1D`/`1E`), shared by every script of the mission.
    pub game_vars: HashMap<u32, u32>,
    /// Deterministic random generator state (`RandNum`).
    pub rng: u32,
    /// Last vec3d written by `SetVector`, keyed by memory pointer.
    pub vectors: HashMap<(u32, u32), [f32; 3]>,
    /// Box triggers made by `CreateBoxTrigger(name, min, max)`.
    pub box_triggers: Vec<(String, [f32; 3], [f32; 3])>,
    /// Sphere triggers made by `CreateSphereTrigger(pos, radius, name)`.
    pub sphere_triggers: Vec<(String, [f32; 3], f32)>,
    pub entities: HashMap<String, u32>,
    pub names: HashMap<u32, String>,
    next_handle: u32,
    pub dead: HashSet<String>,
    pub hidden: HashSet<String>,
    pub unlocked: HashSet<String>,
    /// Entities locked with `LockEntity` (unlock with `UnLockEntity`).
    pub locked: HashSet<String>,
    /// Entities made blind/deaf by `AIMakeEntityBlind` / `AIMakeEntityDeaf`.
    pub blind: HashSet<String>,
    pub deaf: HashSet<String>,
    /// AI model filled by the AI script commands.
    pub ai_leaders: HashSet<String>,
    pub ai_leader_enemies: HashMap<String, Vec<String>>,
    /// Subpack key `leader|subpack` -> hunter entities in the subpack.
    pub ai_subpacks: HashMap<String, Vec<String>>,
    /// Subpack key -> goal names (`AIAddGoalForSubpack`).
    pub ai_subpack_goals: HashMap<String, Vec<String>>,
    pub ai_subpack_combat: HashMap<String, i32>,
    pub ai_goals: HashMap<String, AiGoal>,
    /// Goals already completed (goto node reached); a later
    /// `AIAddGoalForSubpack` with the same name enables the goal again.
    pub ai_done_goals: HashSet<String>,
    /// Hunter entity -> idle/patrol settings.
    pub ai_patrol: HashMap<String, AiPatrol>,
    /// `SetEntityScriptsFromEntity(source, target)`: target entity -> the
    /// entity whose scripts it shares (all names lower-case).
    pub entity_scripts: HashMap<String, String>,
    /// Cutscene state from the script commands (`CutSceneStart`/`End`):
    /// camera keyframes `(time s, pos)`, look-at keys, FOV, start time.
    pub cutscene: bool,
    pub cutscene_start_ms: i64,
    pub cutscene_cam_pos: Vec<(f32, [f32; 3])>,
    pub cutscene_cam_target: Vec<(f32, [f32; 3])>,
    pub cutscene_fov: Option<f32>,
    /// Legacy script camera (`SetCameraPosition`, `SetCameraView`,
    /// `SetZoomLerp(zoom_start, zoom_end, seconds)`), used by cutscenes that
    /// do not set `CutSceneCameraSetPos` keys.
    pub script_cam_pos: Option<[f32; 3]>,
    pub script_cam_view: Option<[f32; 3]>,
    pub zoom_lerp: Option<(f32, f32, f32)>,
    /// `SetShowHudInCutscene` and `ToggleHudFlag(flag, on)`.
    pub show_hud_in_cutscene: bool,
    pub hud_flags: HashMap<i32, bool>,
    /// One-shot sounds requested by the scripts (`PlayAudioOneShotFromEntity`).
    pub sound_oneshots: Vec<String>,
    pub doors: HashMap<String, i32>,
    pub positions: HashMap<String, [f32; 3]>,
    pub debug: Vec<String>,
    pub log: Vec<String>,
    /// Commands without an implementation: name -> times called.
    pub noops: HashMap<String, u32>,
    noops_order: Vec<String>,
    /// `RunScript(script, function)` requests.
    pub run_requests: Vec<(String, String)>,
    pub next_level: Option<String>,
    pub level_completed: bool,
    pub max_score: Option<i32>,
    /// Difficulty returned by `GetDifficultyLevel` (1 = normal).
    pub difficulty: i32,
    /// Scoring kept by the VM host: kills, executions and points awarded.
    pub score_points: i32,
    pub score_kills: u32,
    pub score_executions: u32,
    pub score_env_executions: u32,
    pub score_time_bonus: i32,
    pub score_rating: Option<i32>,
    pub score_events: Vec<String>,
    /// Witness / camera evidence collected against the player.
    pub evidence: Vec<String>,
    /// End-of-level score screen text, filled by `SetLevelCompleted`.
    pub score_screen: Option<String>,
    /// Mover (elevator) model for `MoveMoverToIdlePosition` / `GetMoverState`:
    /// state is 0 (stopped) until `mover_start_ms`, 1 (forward) until
    /// `mover_end_ms`, then 0 (stopped) again.
    pub mover_start_ms: i64,
    pub mover_end_ms: i64,
    /// Mover (elevator) motion model: entity name, start position and target
    /// vector (`SetMoverIdlePosition`); `GetEntityPosition` interpolates.
    pub mover_entity: String,
    pub mover_from: [f32; 3],
    pub mover_target: Option<[f32; 3]>,
    pub deactivated_saves: Vec<String>,
    pub script_removed: bool,
    pub script_killed: bool,
    pub player_known: bool,
    pub execution_in_progress: bool,
    /// Name of the running script entity (from `ENTT`).
    pub entity: String,
    /// Name of the running script chunk.
    pub script: String,
    /// Entry function of the running script instance.
    pub entry: String,
}

impl GameHost {
    pub fn new(script: &MlsScript) -> GameHost {
        let mut h = GameHost {
            time_ms: 0,
            goals: Vec::new(),
            goal_history: Vec::new(),
            cleared_goals: Vec::new(),
            removed: Vec::new(),
            destroyed: Vec::new(),
            texts: Vec::new(),
            text_ms: 1500,
            text_until_ms: 0,
            text_kills: 0,
            gxt_durations: HashMap::new(),
            speech_done_ms: 0,
            speech_ms: 400,
            speeches: Vec::new(),
            speech_src: Vec::new(),
            stream_done_ms: 0,
            stream_ms: 1200,
            streams: Vec::new(),
            stream_src: Vec::new(),
            syringes: 0,
            level_strings: HashMap::new(),
            game_vars: HashMap::new(),
            rng: 0x1234_5678,
            vectors: HashMap::new(),
            box_triggers: Vec::new(),
            sphere_triggers: Vec::new(),
            entities: HashMap::new(),
            names: HashMap::new(),
            next_handle: 0x100,
            dead: HashSet::new(),
            hidden: HashSet::new(),
            unlocked: HashSet::new(),
            locked: HashSet::new(),
            blind: HashSet::new(),
            deaf: HashSet::new(),
            ai_leaders: HashSet::new(),
            ai_leader_enemies: HashMap::new(),
            ai_subpacks: HashMap::new(),
            ai_subpack_goals: HashMap::new(),
            ai_subpack_combat: HashMap::new(),
            ai_goals: HashMap::new(),
            ai_done_goals: HashSet::new(),
            ai_patrol: HashMap::new(),
            entity_scripts: HashMap::new(),
            cutscene: false,
            cutscene_start_ms: 0,
            cutscene_cam_pos: Vec::new(),
            cutscene_cam_target: Vec::new(),
            cutscene_fov: None,
            script_cam_pos: None,
            script_cam_view: None,
            zoom_lerp: None,
            show_hud_in_cutscene: true,
            hud_flags: HashMap::new(),
            sound_oneshots: Vec::new(),
            oneshot_src: Vec::new(),
            doors: HashMap::new(),
            positions: HashMap::new(),
            debug: Vec::new(),
            log: Vec::new(),
            noops: HashMap::new(),
            noops_order: Vec::new(),
            run_requests: Vec::new(),
            next_level: None,
            level_completed: false,
            max_score: None,
            difficulty: 1,
            score_points: 0,
            score_kills: 0,
            score_executions: 0,
            score_env_executions: 0,
            score_time_bonus: 0,
            score_rating: None,
            score_events: Vec::new(),
            evidence: Vec::new(),
            score_screen: None,
            mover_start_ms: 0,
            mover_end_ms: 0,
            mover_entity: String::new(),
            mover_from: [0.0; 3],
            mover_target: None,
            deactivated_saves: Vec::new(),
            script_removed: false,
            script_killed: false,
            player_known: true,
            execution_in_progress: false,
            entity: script.entity.to_ascii_lowercase(),
            script: script.name.clone(),
            entry: String::new(),
        };
        h.names.insert(1, "player".into());
        h.entities.insert("player".into(), 1);
        h
    }

    /// Stable handle for an entity name (case-insensitive).
    pub fn handle(&mut self, name: &str) -> u32 {
        let key = name.to_ascii_lowercase();
        if let Some(&id) = self.entities.get(&key) {
            return id;
        }
        let id = self.next_handle;
        self.next_handle += 1;
        self.entities.insert(key.clone(), id);
        self.names.insert(id, key);
        id
    }

    /// Name for an entity value (`73`/`this` maps to the script entity).
    pub fn name_of(&self, v: &Val) -> String {
        match v {
            Val::Num(n) if *n == THIS || *n == 0x4A => {
                if self.entity.is_empty() {
                    "this".into()
                } else {
                    self.entity.clone()
                }
            }
            Val::Num(n) => self
                .names
                .get(n)
                .cloned()
                .unwrap_or_else(|| format!("entity_{n:#x}")),
            Val::Str(s) => s.to_ascii_lowercase(),
            Val::StrRef { text, .. } => text.to_ascii_lowercase(),
            Val::Ptr { .. } => "ptr".into(),
        }
    }

    /// Hash of the observable game state (the clock is not included). The
    /// script scheduler compares it between rounds: if a round of running
    /// instances did not change it, instances spinning without `Sleep` go to
    /// the `waiting` state until the world changes.
    pub fn fingerprint(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        mix(&mut h, self.goals.len() as u64);
        for g in &self.goals {
            hash_text(&mut h, g);
        }
        for g in &self.goal_history {
            hash_text(&mut h, g);
        }
        hash_usize(&mut h, self.cleared_goals.len());
        hash_usize(&mut h, self.removed.len());
        hash_usize(&mut h, self.destroyed.len());
        hash_usize(&mut h, self.texts.len());
        if let Some((t, s)) = self.texts.last() {
            mix(&mut h, *t as u64);
            hash_text(&mut h, s);
        }
        hash_usize(&mut h, self.speeches.len());
        hash_usize(&mut h, self.streams.len());
        mix(&mut h, self.text_until_ms as u64);
        mix(&mut h, self.speech_done_ms as u64);
        mix(&mut h, self.stream_done_ms as u64);
        mix(&mut h, self.syringes as u64);
        for set in [&self.hidden, &self.unlocked, &self.locked, &self.blind, &self.deaf, &self.dead] {
            let mut sum = 0u64;
            for x in set.iter() {
                sum = sum.wrapping_add(text_hash(x));
            }
            mix(&mut h, sum);
            mix(&mut h, set.len() as u64);
        }
        let mut dsum = 0u64;
        for (k, v) in &self.doors {
            dsum = dsum.wrapping_add(text_hash(k) ^ (*v as u64).wrapping_mul(0x9E37));
        }
        mix(&mut h, dsum);
        mix(&mut h, self.doors.len() as u64);
        let mut vsum = 0u64;
        for (k, v) in &self.game_vars {
            vsum = vsum.wrapping_add(text_hash(&k.to_string()) ^ (*v as u64));
        }
        mix(&mut h, vsum);
        let mut ssum = 0u64;
        for (k, v) in &self.level_strings {
            ssum = ssum.wrapping_add((*k as u64) ^ text_hash(v));
        }
        mix(&mut h, ssum);
        let mut nsum = 0u64;
        for v in self.noops.values() {
            nsum = nsum.wrapping_add(*v as u64);
        }
        mix(&mut h, nsum);
        mix(&mut h, self.log.len() as u64);
        mix(&mut h, self.debug.len() as u64);
        mix(&mut h, self.vectors.len() as u64);
        mix(&mut h, self.box_triggers.len() as u64);
        mix(&mut h, self.sphere_triggers.len() as u64);
        mix(&mut h, self.positions.len() as u64);
        mix(&mut h, self.deactivated_saves.len() as u64);
        mix(&mut h, self.level_completed as u64);
        mix(&mut h, self.next_level.is_some() as u64);
        mix(&mut h, self.max_score.unwrap_or(-1) as u64);
        mix(&mut h, self.difficulty as u64);
        mix(&mut h, self.score_points as u64);
        mix(&mut h, ((self.score_kills as u64) << 32) ^ self.score_executions as u64);
        mix(&mut h, (self.score_env_executions as u64) ^ ((self.score_time_bonus as u64) << 16));
        mix(&mut h, self.score_rating.unwrap_or(-1) as u64);
        mix(&mut h, self.evidence.len() as u64);
        mix(&mut h, self.score_events.len() as u64);
        mix(&mut h, self.score_screen.is_some() as u64);
        mix(&mut h, (self.mover_start_ms as u64) ^ ((self.mover_end_ms as u64) << 1));
        let vec_bits = |v: [f32; 3]| v[0].to_bits() as u64 ^ ((v[1].to_bits() as u64) << 1) ^ ((v[2].to_bits() as u64) << 2);
        mix(&mut h, self.script_cam_pos.map_or(0, vec_bits));
        mix(&mut h, self.script_cam_view.map_or(0, vec_bits));
        mix(&mut h, self.zoom_lerp.map_or(0, |z| z.0.to_bits() as u64 ^ ((z.1.to_bits() as u64) << 1) ^ (z.2.to_bits() as u64)));
        mix(&mut h, self.script_removed as u64);
        mix(&mut h, self.player_known as u64);
        mix(&mut h, self.execution_in_progress as u64);
        mix(&mut h, self.run_requests.len() as u64);
        mix(&mut h, self.ai_goals.len() as u64);
        mix(&mut h, self.ai_done_goals.len() as u64);
        mix(&mut h, (self.cutscene as u64) | ((self.show_hud_in_cutscene as u64) << 1));
        mix(&mut h, (self.cutscene_cam_pos.len() as u64) ^ ((self.cutscene_cam_target.len() as u64) << 8));
        mix(&mut h, self.cutscene_fov.map_or(0, |f| f.to_bits() as u64));
        let mut hud_sum = 0u64;
        for (k, v) in &self.hud_flags {
            hud_sum = hud_sum.wrapping_add((*k as u64) ^ ((*v as u64) << 16));
        }
        mix(&mut h, hud_sum);
        mix(&mut h, self.sound_oneshots.len() as u64);
        mix(&mut h, self.ai_leaders.len() as u64);
        let mut asum = 0u64;
        for (k, v) in &self.ai_subpacks {
            asum = asum.wrapping_add(text_hash(k) ^ (v.len() as u64));
        }
        for (k, v) in &self.ai_subpack_goals {
            asum = asum.wrapping_add(text_hash(k).rotate_left(7) ^ (v.len() as u64).wrapping_mul(31));
        }
        for (k, v) in &self.ai_patrol {
            asum = asum.wrapping_add(text_hash(k) ^ (v.path.len() as u64).wrapping_mul(131));
        }
        mix(&mut h, asum);
        h
    }

    fn subpack_key(leader: &str, subpack: &str) -> String {
        format!("{}|{}", leader.to_ascii_lowercase(), subpack.to_ascii_lowercase())
    }

    /// Subpacks a hunter belongs to (`leader|subpack`, lower-case).
    pub fn ai_hunter_subpacks(&self, hunter: &str) -> Vec<String> {
        let h = hunter.to_ascii_lowercase();
        let mut v = Vec::new();
        for (key, members) in &self.ai_subpacks {
            if members.iter().any(|m| *m == h) {
                v.push(key.clone());
            }
        }
        v.sort();
        v
    }

    /// Goals that apply to `hunter`: the goals of every subpack the hunter is
    /// in, plus the direct goals defined for the hunter (`AIDefineGoalGoto*`).
    /// Sorted by priority (highest first).
    pub fn ai_goals_for(&self, hunter: &str) -> Vec<AiGoal> {
        let h = hunter.to_ascii_lowercase();
        let mut names: Vec<String> = Vec::new();
        for key in self.ai_hunter_subpacks(&h) {
            if let Some(gs) = self.ai_subpack_goals.get(&key) {
                for g in gs {
                    if !names.contains(g) {
                        names.push(g.clone());
                    }
                }
            }
        }
        let mut out: Vec<AiGoal> = Vec::new();
        for name in &names {
            if self.ai_done_goals.contains(name) {
                continue;
            }
            if let Some(g) = self.ai_goals.get(name) {
                out.push(g.clone());
            }
        }
        // Direct goals (`entity == hunter`) are active when the hunter is not
        // on an idle patrol (e.g. Mutter02 runs to its node right after Init)
        // or when the mission added the goal to one of its subpacks.
        let patrolled = self.ai_patrol.get(&h).map_or(false, |p| !p.path.is_empty() || !p.home_node.is_empty());
        for g in self.ai_goals.values() {
            if g.entity == h
                && g.kind != AiGoalKind::HuntEnemy
                && !self.ai_done_goals.contains(&g.name)
                && !out.iter().any(|x| x.name == g.name)
                && (!patrolled || names.contains(&g.name))
            {
                out.push(g.clone());
            }
        }
        out.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.name.cmp(&b.name)));
        out
    }

    pub fn ai_patrol_for(&self, hunter: &str) -> Option<&AiPatrol> {
        self.ai_patrol.get(&hunter.to_ascii_lowercase())
    }

    /// True when `goal` is in the goal list of subpack `leader`/`subpack`.
    pub fn ai_subpack_has_goal(&self, leader: &str, subpack: &str, goal: &str) -> bool {
        let key = Self::subpack_key(leader, subpack);
        let g = goal.to_ascii_lowercase();
        self.ai_subpack_goals.get(&key).map_or(false, |v| v.iter().any(|x| *x == g))
    }

    /// Removes a completed goal from every subpack (the AI engine does this
    /// when a goto goal is reached). Returns true when something changed.
    pub fn ai_complete_goal(&mut self, goal: &str) -> bool {
        let g = goal.to_ascii_lowercase();
        let mut changed = false;
        for v in self.ai_subpack_goals.values_mut() {
            let n = v.len();
            v.retain(|x| *x != g);
            if v.len() != n {
                changed = true;
            }
        }
        if changed {
            self.ai_done_goals.insert(g.clone());
            self.log(format!("ai goal done: {g}"));
        }
        changed
    }

    /// Award a kill: `tier` 0 = combat/gun kill, 1 = hasty, 2 = violent,
    /// 3 = gruesome execution; environmental executions get a bonus.
    pub fn award_execution(&mut self, hunter: &str, tier: u8, environmental: bool) -> i32 {
        let base = match tier {
            0 => 1,
            1 => 3,
            2 => 5,
            _ => 8,
        };
        let pts = base + if environmental { 4 } else { 0 };
        self.score_kills += 1;
        if tier > 0 {
            self.score_executions += 1;
        }
        if environmental {
            self.score_env_executions += 1;
        }
        self.score_points += pts;
        let ev = format!(
            "{hunter}: tier {tier}{} +{pts} (total {})",
            if environmental { " environmental" } else { "" },
            self.score_points
        );
        self.score_events.push(ev.clone());
        self.log(format!("score: {ev}"));
        pts
    }

    /// Add evidence against the player (witness or security camera). Each new
    /// evidence item costs 2 points (the score never goes below zero).
    pub fn add_evidence(&mut self, kind: &str, detail: &str) -> bool {
        let ev = format!("{kind}: {detail}");
        let key = ev.to_ascii_lowercase();
        if self.evidence.iter().any(|e| e.to_ascii_lowercase() == key) {
            return false;
        }
        self.evidence.push(ev.clone());
        self.score_points = (self.score_points - 2).max(0);
        self.score_events.push(format!("evidence {ev} -2 (total {})", self.score_points));
        self.log(format!("evidence: {ev}"));
        true
    }

    /// End-of-level scoring called by `SetLevelCompleted`: time bonus, rating
    /// out of 5 and the score-screen text.
    pub fn finish_level(&mut self) {
        if self.score_screen.is_some() {
            return;
        }
        let max = self.max_score.unwrap_or(45).max(1);
        let minutes = self.time_ms as f32 / 60_000.0;
        let time_bonus = ((5.0 - minutes / 2.0).floor().max(0.0)) as i32;
        self.score_time_bonus = time_bonus;
        let raw = (self.score_points + time_bonus).min(max);
        let rating = ((raw * 5 + max / 2) / max).clamp(0, 5);
        self.score_rating = Some(rating);
        let screen = format!(
            "FINAL SCORE {raw}/{max}  rating {rating}/5  hunters killed {}  executed {} (environmental {})  time bonus {}  evidence {}  time {:.1}s",
            self.score_kills, self.score_executions, self.score_env_executions, time_bonus,
            self.evidence.len(), self.time_ms as f32 / 1000.0
        );
        self.score_screen = Some(screen.clone());
        self.log(format!("score screen: {screen}"));
    }

    fn noop(&mut self, name: &str) {
        if !self.noops.contains_key(name) {
            self.noops_order.push(name.to_string());
        }
        *self.noops.entry(name.to_string()).or_insert(0) += 1;
    }

    fn log(&mut self, line: String) {
        self.log.push(line);
    }
}

fn mix(h: &mut u64, v: u64) {
    *h ^= v.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    *h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
}

fn text_hash(s: &str) -> u64 {
    let mut x = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        x ^= b as u64;
        x = x.wrapping_mul(0x0000_0100_0000_01B3);
    }
    x
}

fn hash_text(h: &mut u64, s: &str) {
    mix(h, text_hash(s));
}

fn hash_usize(h: &mut u64, n: usize) {
    mix(h, n as u64);
}

fn arg(args: &[Val], i: usize) -> Val {
    args.get(i).cloned().unwrap_or(Val::num(0))
}

fn arg_name(args: &[Val], i: usize) -> String {
    match args.get(i) {
        Some(Val::Str(s)) => s.clone(),
        Some(Val::StrRef { text, .. }) => text.clone(),
        Some(v) => v.as_str(),
        None => String::new(),
    }
}

/// Whether a command pushes a return value: `Some(true)` value, `Some(false)`
/// void, `None` unknown (a dummy 0 is pushed so expressions stay balanced).
pub fn returns_value(name: &str) -> Option<bool> {
    let l = name.to_ascii_lowercase();
    if ACCEPTED_NOOPS.contains(&l.as_str()) {
        return Some(false);
    }
    Some(match l.as_str() {
        "getentity" | "getentityname" | "getplayer" | "isentityalive" | "getdifficultylevel"
        | "getdamage" | "ishunterknockeddown" | "isplayerwalking" | "iswhitenoisedisplaying"
        | "isplayerwallsquashed" | "playerfullbodyanimdone" | "aiisgoalnameinsubpack"
        | "insidetrigger" | "getambientaudiotrack" | "getmoverstate"
        | "isnameditemininventory" | "isgametextdisplaying" | "isfrisbeespeechcompleted"
        | "frisbeespeechisfinished" | "getdoorstate" | "isplayerpositionknown"
        | "isexecutioninprogress" | "thislevelbeencompletedalready" | "areallhuntersdead"
        | "ishuntersubpackempty" | "getanimationlength" | "randnum" | "round" | "sin" | "cos"
        | "createboxtrigger" | "createspheretrigger"
        | "aigethunterlastnodename" | "getentityhealth" | "isplayer" | "isentitydead"
        | "isindoor" | "getdistance" | "getscriptaudioiscompleted"
        | "isscriptaudiostreamcompleted" | "iscutsceneinprogress" => true,
        "sleep" | "setlevelgoal" | "clearlevelgoal" | "displaygametext" | "setlevelcompleted"
        | "removeentity" | "destroyentity" | "removethisscript" | "killscript"
        | "killthisscript" | "frisbeespeechplay" | "frisbeespeechstop" | "runscript"
        | "setdoorstate" | "showentity" | "hideentity" | "unlockentity" | "lockentity"
        | "unfreezeentity" | "setnextlevelbyname" | "setmaxscoreforlevel"
        | "deactivatesavepoint" | "setvector" | "getentityposition" | "getentityview"
        | "getdropposforplayerpickups"
        | "playscriptaudiostreamauto" | "playscriptaudiostreamfromentityauto"
        | "endscriptaudiostream" | "setcolourramp" | "enableaction" | "fakehunterdestroyall"
        | "setmaxnumberofrats" | "switchlitteron" | "setqtmbaseprobability"
        | "graphmodifyconnections" | "setslidedoorajardistance" | "entityplayanim"
        | "aientityplayanim" | "aientityplayanimlooped" | "entityignorecollisions"
        | "setentityscriptsfromentity" | "setpedlockonable" | "setpedhurtotherpeds"
        | "setentityinvulnerable" | "sethunterexecutable" | "sethunterhidehealth"
        | "aiaddhuntertoleadersubpack" | "aisethunteronradar" | "radarpositionclearentity"
        | "radarpositionsetentity" | "aisetentityidleoverride" | "aientitycancelanim"
        | "aisethunteridleactionminmax" | "aisethunteridleactionminmaxradius"
        | "aisetidlehnode" | "aissetidlehnode" | "aissetidlehomenode"
        | "aidefinegoalgotonodeidle" | "aisethunteridlepatrol" | "aiaddplayer"
        | "aitargetentity" | "aimakeentitydeaf" | "aimakeentityblind" | "aimakeentityinvulnerable"
        | "moventity" | "moveentity" | "setpedorientation" | "cutscenestart" | "cutsceneend"
        | "setmoverstate" | "unfreezeentity2" | "playaudioloopedfromentity" | "switchlightoff"
        | "switchlighton" | "registernonexecutablehunterinlevel" | "sethuntermute"
        | "stringcopy" | "substr" | "stringcat" | "setcurrentlod" | "aiaddentity"
        | "aiaddsubpackforleader"
        | "aiaddgoalforsubpack" | "moveentity" | "setdamage" | "setslidedoorspeed"
        | "setswitchstate" | "togglehudflag" | "sethuntermeleettraits" | "setcameraview"
        | "setcameraposition" | "setzoomlerp" | "setshowhudincutscene" | "cutscenestart"
        | "cutsceneend" | "spawnentitywithvelocity" | "spawnentitywithdirection"
        | "playscriptaudiostreamfromposautolooped" | "playaudioloopedfromentity"
        | "setentityscriptsfromentity" | "triggeraddentityclass" | "triggerremoveentityclass"
        | "triggersavepoint" | "killgametext" | "playerplayfullbodyanim" | "attachtoentity"
        | "getdifficultylevel" | "getdamage" | "ishunterknockeddown" | "isplayerwalking"
        | "iswhitenoisedisplaying" | "isplayerwallsquashed" | "playerfullbodyanimdone"
        | "aiisgoalnameinsubpack" | "insidetrigger" | "getambientaudiotrack"
        | "killentity" | "killentitywithoutanim" => false,
        _ => return None,
    })
}

/// Number of arguments of the implemented commands (for nested calls). The
/// argument list is cleared at every call anyway; this only keeps the last
/// `n` pending values when an earlier argument is still waiting for an outer
/// call.
pub fn command_arity(name: &str) -> Option<usize> {
    let l = name.to_ascii_lowercase();
    Some(match l.as_str() {
        "getplayer" | "isgametextdisplaying" | "isfrisbeespeechcompleted"
        | "removethisscript" | "killthisscript"
        | "setlevelcompleted" | "fakehunterdestroyall" | "isplayerpositionknown"
        | "isexecutioninprogress" | "thislevelbeencompletedalready" | "areallhuntersdead"
        | "ishuntersubpackempty" | "cutscenestart" | "iscutsceneinprogress"
        | "cutscenecamerastart" | "cutscenecamerainit" => 0,
        "sleep" | "setlevelgoal" | "clearlevelgoal" | "getentity" | "removeentity"
        | "destroyentity" | "isentityalive" | "displaygametext" | "getentityname"
        | "setnextlevelbyname" | "setmaxscoreforlevel" | "deactivatesavepoint"
        | "unlockentity" | "lockentity" | "unfreezeentity" | "showentity" | "hideentity"
        | "getdoorstate" | "setmaxnumberofrats"
        | "switchlitteron" | "endscriptaudiostream" | "frisbeespeechstop"
        | "setqtmbaseprobability" | "getanimationlength" | "cutsceneend" | "setshowhudincutscene"
        | "frisbeespeechisfinished" | "switchlightoff" | "switchlighton"
        | "aideletegoaldefinition" | "aientityalwaysenabled" | "aigethunterlastnodename"
        | "aiignoreentityifdead" | "aiisidle" | "aisetleaderinvisible"
        | "cutscenecamerasethandycam" | "endaudiolooped"
        | "getlastitempickedup" | "getpedorientation" | "isentitydying" | "ishunterinshadow"
        | "killentity" | "killentitywithoutanim" | "playdirectorspeechplaceholder"
        | "playerplayfullbodyanim" | "radarpositionclearentity" | "setplayerheading"
        | "setplayerjumpflag" | "aientitygohomeifidle" | "enablejumpattacks"
        | "setambientaudiotrack" | "setplayercontrollable" | "setqtmdeadbodyprobabilitymodifier"
        | "setqtmlength" | "setqtmpresses" | "setqtmsoundprobabilitymodifier"
        | "setqtmstaminaprobabilitymodifier" | "setscriptaudiostreamocclusion" | "showtriggers"
        | "aiaddplayer" => 1,
        "getdoorstate2" => 1,
        "setdoorstate" | "enableaction" | "setpedhurtotherpeds" | "setslidedoorajardistance"
        | "aimakeentityblind" | "aimakeentitydeaf" | "aiaddleaderenemy" | "aiaddsubpackforleader"
        | "aisetidlehomenode" | "aisetentitystayonpath"
        | "graphmodifyconnections" | "isnameditemininventory" | "runscript"
        | "playscriptaudiostreamauto" | "playscriptaudiostreamaux" | "sethuntermute" | "togglehudflag"
        | "cutscenecamerasetfov" | "sethunterhidehealth" | "sethunterexecutable"
        | "setentityinvulnerable" | "setpedlockonable" | "killscript" | "setmoverstate"
        | "setmoveridleposition" | "aientityplayanim" | "aicancelhunteridleaction"
        | "aicutsceneentityenable" | "aisetentityallowsurprise" | "aisetidletalkprobability"
        | "aitriggersoundknownlocationnoradar" | "aisethunteronradar" | "cutscenecamerasetroll"
        | "cutsceneregisterskipscript" | "enableuseable" | "entityignorecollisions"
        | "hudtoggleflashflags" | "hunteruseswitch" | "lockped" | "playerignorethisentity"
        | "radarcreateblip" | "radarpositionsetentity" | "removescript" | "setdamage"
        | "setentityscriptsfromentity" | "sethuntermeleetraits" | "sethunterrunspeed"
        | "setmoverspeed" | "setpeddonotdecay" | "setpedorientation" | "setslidedoorspeed"
        | "setspotlighttarget" | "setspotlighttransitiontime" | "setstreamlipsyncspeaker"
        | "setswitchstate" | "triggeraddentityclass" | "triggerremoveentityclass"
        | "triggersavepoint" | "attachtoentity" | "getdropposforplayerpickups"
        | "getentityposition" | "getentityview"
        | "ainumberinsubpack" | "ailookatentity" | "aientitycancelanim"
        | "aientityignoredeadbodies" | "airemovehunterfromleadersubpack" | "aisetentitycrouch"
        | "aitriggersound" | "aitriggersoundnoradar" | "additemtoinventory"
        | "calcdistancetoentity" | "setdooroverrideangle" | "sethunterruntime" | "setjittereffect"
        | "callscript" => 2,
        "entityplayanim" | "frisbeespeechplay" | "setcolourramp"
        | "aiaddhuntertoleadersubpack"
        | "registernonexecutablehunterinlevel" | "aiaddhuntertoleader" | "aisetsubpackcombattype"
        | "aiaddgoalforsubpack" | "airemovegoalfromsubpack" | "aientityplayanimlooped"
        | "aisetentityidleoverride" | "aisethunteridleaction" | "aiplaycommunication"
        | "applyforcetophysicsobject" | "moveentity" | "setentityfade" | "spawnmovingentity"
        | "aisethunterhomenodedirection" | "createcrawltrigger" | "inflictdamage"
        | "setambienttrackvolume" | "setplayergotonode" | "stringcat" => 3,
        "setcameraposition" | "setcameraview" => 1,
        "setzoomlerp" => 3,
        "setvector" | "cutscenecamerasetpos" | "cutscenecamerasettarget"
        | "playscriptaudiostreamfromposauto" | "playscriptaudiostreamfromentityaux"
        | "playscriptaudiostreamfromentityautolooped"
        | "playscriptaudiostreamfromposautolooped" | "playscriptaudiostreamfromentityauto"
        | "aireturnsubpackentityname" | "initspotlight" | "spawnentitywithdirection"
        | "spawnentitywithvelocity" | "enablegraphconnection" | "substr" => 4,
        "playaudiooneshotfromentity" | "playaudioloopedfromentity"
        | "aisethunteridleactionminmax" => 5,
        "stringcopy" | "setcurrentlod" => 2,
        "createboxtrigger" | "createspheretrigger" => 3,
        "aiaddentity" | "randnum" | "round" | "aisetentityasleader" => 1,
        "aidefinegoalhuntenemy" | "aisetidlepatrolstop" => 4,
        "aidefinegoalgotonode" | "aidefinegoalgotonodeidle" | "aidefinegoalgotonodestayonpath"
        | "aisethunteridlepatrol" | "aidefinegoalhidenamedhunter"
        | "aisethunteridleactionminmaxradius" => 6,
        "aidefinegoalgotovector" => 7,
        "getdifficultylevel" | "getambientaudiotrack" | "isplayerwalking"
        | "iswhitenoisedisplaying" | "isplayerwallsquashed" | "playerfullbodyanimdone" => 0,
        "getmoverstate" | "movemovertoidleposition" | "setmoverstate" | "setmoveridleposition" => 1,
        "getdamage" | "ishunterknockeddown" => 1,
        "insidetrigger" => 2,
        "aiisgoalnameinsubpack" => 3,
        _ => return None,
    })
}

/// Known commands that this host accepts as no-ops (log line only): AI goals and
/// subpacks, cutscene camera and markers, HUD flags, one-shot audio, physics and
/// trigger classes. They have no effect on the script state used here.
const ACCEPTED_NOOPS: &[&str] = &[
    "setmoverspeed", "aisethunteridleaction", "cutscenecamerainit", "setpeddonotdecay",
    "aisetentitystayonpath", "applyforcetophysicsobject", "aidefinegoalgotovector",
    "cutscenecamerasetpos", "aisetleaderinvisible", "triggeraddentityclass",
    "triggersavepoint", "setpedorientation", "aientityalwaysenabled",
    "aidefinegoalhuntenemy", "cutscenecamerasetfov", "cutscenecamerasettarget",
    "cutscenecamerasetroll", "cutscenecameraset", "aisetidlehomenode", "cutscenecamerasethandycam", "aisetidlepatrolstop", "aicutsceneentityenable",
    "aicutsceneallentitiesenable", "cancelhuntercutsceneanim",
    "sethuntermeleetraits",
    "aisetsubpackcombattype", "playerdropbody", "playerignorethisentity",
    "playscriptaudiostreamfromentityautolooped", "playscriptaudiostreamfromposautolooped",
    "endaudiolooped", "sethunterrunspeed", "setstreamlipsyncspeaker", "cutscenestart",
    "airemovegoalfromsubpack", "aimakeentityblind", "aimakeentitydeaf",
    "cutsceneregisterskipscript", "triggerremoveentityclass", "aisetidletalkprobability",
    "spawnentitywithvelocity", "spawnentitywithdirection", "lockped",
    "aisetentityallowsurprise", "cutsceneend", "hudtoggleflashflags",
    "aidefinegoalgotonodestayonpath", "aisetentityasleader", "cutscenecamerastart",
    "aiignoreentityifdead", "aidefinegoalgotonode", "ailookatentity", "aiaddleaderenemy",
    "playaudiooneshotfromentity",
    "setshowhudincutscene", "setdamage", "setslidedoorspeed", "setswitchstate",
    "togglehudflag", "sethuntermeleettraits", "attachtoentity",
    "playerplayfullbodyanim", "triggeraddentityclass", "triggerremoveentityclass",
    "playaudioloopedfromentity",
];

impl GameHost {
    /// Entity position for `GetEntityPosition`: seeded map (case-insensitive)
    /// plus the animated mover (elevator) while a target is known.
    fn entity_pos(&self, n: &str) -> [f32; 3] {
        let base = self
            .positions
            .get(n)
            .or_else(|| self.positions.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v))
            .copied()
            .unwrap_or([0.0; 3]);
        if !self.mover_entity.is_empty() && self.mover_entity.eq_ignore_ascii_case(n) {
            if let Some(t) = self.mover_target {
                if self.mover_end_ms > self.mover_start_ms {
                    if self.time_ms >= self.mover_end_ms {
                        return t;
                    }
                    if self.time_ms <= self.mover_start_ms {
                        return self.mover_from;
                    }
                    let f = ((self.time_ms - self.mover_start_ms) as f32
                        / (self.mover_end_ms - self.mover_start_ms) as f32)
                        .clamp(0.0, 1.0);
                    return [
                        self.mover_from[0] + (t[0] - self.mover_from[0]) * f,
                        self.mover_from[1] + (t[1] - self.mover_from[1]) * f,
                        self.mover_from[2] + (t[2] - self.mover_from[2]) * f,
                    ];
                }
            }
        }
        base
    }

    /// Run one script command. Returns the value pushed on the stack and
    /// appends memory writes to `writes` (space, offset, bytes).
    pub fn call(
        &mut self,
        id: u32,
        name: &str,
        args: &[Val],
        writes: &mut Vec<(u32, u32, u32, Vec<u8>)>,
    ) -> Val {
        let l = name.to_ascii_lowercase();
        if std::env::var_os("MH2VM_CMDS").is_some()
            && (l.contains("audio") || l.contains("speech") || l.contains("gametext"))
        {
            eprintln!("CMD {}::{} {name} args={:?}", self.entity, self.entry, args);
        }
        match l.as_str() {
            "sleep" => {
                let ms = arg(args, 0).as_i32().max(0) as i64;
                self.time_ms += ms;
                Val::num(0)
            }
            "setlevelgoal" => {
                let g = arg_name(args, 0).to_ascii_uppercase();
                if !self.goals.iter().any(|x| *x == g) {
                    self.goals.push(g.clone());
                }
                self.goal_history.push(g.clone());
                self.log(format!("goal set: {g}"));
                Val::num(1)
            }
            "clearlevelgoal" => {
                let g = arg_name(args, 0).to_ascii_uppercase();
                self.goals.retain(|x| *x != g);
                self.cleared_goals.push(g.clone());
                self.log(format!("goal cleared: {g}"));
                Val::num(1)
            }
            "displaygametext" => {
                let t = arg_name(args, 0);
                self.texts.push((self.time_ms, t.clone()));
                // Real display time from the GXT table (level/global loaded by
                // the host); 0 or missing keys keep the 1500 ms default.
                let dur = self.gxt_durations.get(&t.to_ascii_uppercase()).copied().unwrap_or(0);
                self.text_ms = if dur > 0 { dur } else { 1500 };
                self.text_until_ms = self.time_ms + self.text_ms;
                self.log(format!("text: {t} ({dur} ms)"));
                Val::num(1)
            }
            "killgametext" => {
                self.text_until_ms = self.time_ms;
                self.text_kills += 1;
                self.log("text cleared".into());
                Val::num(1)
            }
            "isgametextdisplaying" => Val::num((self.time_ms < self.text_until_ms) as i32),
            "setcameraposition" => {
                if let Some(Val::Ptr { space, off, .. }) = args.get(0) {
                    if let Some(v) = self.vectors.get(&(*space, *off)).copied() {
                        self.script_cam_pos = Some(v);
                        self.log(format!("camera position: {:.3},{:.3},{:.3}", v[0], v[1], v[2]));
                    }
                }
                Val::num(1)
            }
            "setcameraview" => {
                if let Some(Val::Ptr { space, off, .. }) = args.get(0) {
                    if let Some(v) = self.vectors.get(&(*space, *off)).copied() {
                        self.script_cam_view = Some(v);
                        self.log(format!("camera view: {:.3},{:.3},{:.3}", v[0], v[1], v[2]));
                    }
                }
                Val::num(1)
            }
            "movemovertoidleposition" => {
                let n = self.name_of(&arg(args, 0));
                self.mover_from = self.entity_pos(&n);
                self.mover_entity = n;
                self.mover_start_ms = self.time_ms + 50;
                self.mover_end_ms = self.time_ms + 1150;
                self.log("mover: moving to idle position".into());
                Val::num(1)
            }
            "setmoveridleposition" => {
                let n = self.name_of(&arg(args, 0));
                if let Some(Val::Ptr { space, off, .. }) = args.get(1) {
                    if let Some(v) = self.vectors.get(&(*space, *off)).copied() {
                        self.mover_entity = n;
                        self.mover_target = Some(v);
                        self.log(format!("mover idle position: {:.2},{:.2},{:.2}", v[0], v[1], v[2]));
                    }
                }
                Val::num(1)
            }
            "setmoverstate" => {
                // MOVER_STOPPED = 0, MOVER_FORWARD = 1 (BACKWARD = 2).
                let n = self.name_of(&arg(args, 0));
                let st = arg(args, 1).as_i32();
                if st == 0 {
                    if let Some(t) = self.mover_target {
                        self.positions.insert(n.clone(), t);
                    }
                    self.mover_entity = n;
                    self.mover_start_ms = self.time_ms;
                    self.mover_end_ms = self.time_ms;
                    self.log("mover: stopped".into());
                } else {
                    self.mover_from = self.entity_pos(&n);
                    self.mover_entity = n;
                    self.mover_start_ms = self.time_ms;
                    self.mover_end_ms = self.time_ms + 1500;
                    self.log(format!("mover: state {st}"));
                }
                Val::num(1)
            }
            "getmoverstate" => {
                let st = if self.time_ms < self.mover_start_ms {
                    0
                } else if self.time_ms < self.mover_end_ms {
                    1
                } else {
                    0
                };
                Val::num(st)
            }
            "setzoomlerp" => {
                self.zoom_lerp = Some((arg(args, 0).as_f32(), arg(args, 1).as_f32(), arg(args, 2).as_f32()));
                self.log("zoom lerp set".into());
                Val::num(1)
            }
            "setlevelcompleted" => {
                self.level_completed = true;
                self.finish_level();
                self.log("level completed".into());
                Val::num(1)
            }
            "getentity" => {
                let n = arg_name(args, 0);
                // Destroyed/removed objects answer nil (0), like the original
                // engine: scripts test GetEntity(name) = nil / <> nil.
                if self.destroyed.iter().any(|x| x.eq_ignore_ascii_case(&n))
                    || self.removed.iter().any(|x| x.eq_ignore_ascii_case(&n))
                {
                    return Val::num(0);
                }
                let h = self.handle(&n);
                Val::Num(h)
            }
            "getentityname" => {
                let n = self.name_of(&arg(args, 0));
                Val::Str(n)
            }
            "getplayer" => Val::num(1),
            "isentityalive" => {
                let v = arg(args, 0);
                // GetEntity of a removed/killed entity returns nil (0);
                // IsEntityAlive(nil) is false, like the original engine.
                if matches!(v, Val::Num(0)) {
                    return Val::num(0);
                }
                let n = self.name_of(&v);
                Val::num((!self.dead.contains(&n)) as i32)
            }
            "isnameditemininventory" => {
                // Returns the item count, or -1 when the item is not carried
                // (scripts test `IsNamedItemInInventory(...) = -1`).
                let item = arg(args, 1).as_i32();
                let n = if item == 113 && self.syringes > 0 { self.syringes } else { -1 };
                Val::num(n)
            }
            "removeentity" => {
                let n = self.name_of(&arg(args, 0));
                self.removed.push(n.clone());
                self.dead.insert(n.clone());
                self.log(format!("entity removed: {n}"));
                Val::num(1)
            }
            "destroyentity" => {
                let n = self.name_of(&arg(args, 0));
                self.destroyed.push(n.clone());
                self.dead.insert(n.clone());
                self.log(format!("entity destroyed: {n}"));
                Val::num(1)
            }
            "removethisscript" => {
                self.script_removed = true;
                self.log("script removed".into());
                Val::num(1)
            }
            "killthisscript" => {
                self.script_killed = true;
                self.log("script killed".into());
                Val::num(1)
            }
            "killscript" => {
                let target = self.name_of(&arg(args, 0)).to_ascii_lowercase();
                let func = arg_name(args, 1);
                if target == self.entity.to_ascii_lowercase()
                    && func.eq_ignore_ascii_case(&self.entry)
                {
                    self.script_killed = true;
                    self.log("script killed".into());
                } else {
                    self.log(format!("kill script: {target} :: {func}"));
                }
                Val::num(1)
            }
            "frisbeespeechplay" => {
                let n = arg_name(args, 0);
                let a = arg(args, 1).as_i32() as i64;
                let b = arg(args, 2).as_i32() as i64;
                self.speeches.push((n.clone(), a, b));
                self.speech_src.push(format!("{}::{}", self.entity, self.entry));
                self.speech_done_ms = self.time_ms + self.speech_ms;
                self.log(format!("speech play: {n} ({a}, {b})"));
                Val::num(1)
            }
            "isfrisbeespeechcompleted" | "frisbeespeechisfinished" => {
                Val::num((self.time_ms >= self.speech_done_ms) as i32)
            }
            "frisbeespeechstop" | "endscriptaudiostream" => {
                self.speech_done_ms = self.time_ms;
                Val::num(1)
            }
            "runscript" => {
                let s = self.name_of(&arg(args, 0));
                let f = arg_name(args, 1);
                self.run_requests.push((s.clone(), f.clone()));
                self.log(format!("run script: {s} :: {f}"));
                Val::num(1)
            }
            "stringcopy" => {
                // stringcopy(dst, src): copy the source text into the destination
                // variable (header/DATA string, frame string or level string).
                let src = match args.get(1) {
                    Some(Val::Str(s)) => s.clone(),
                    Some(Val::StrRef { text, .. }) => text.clone(),
                    _ => String::new(),
                };
                if let Some(Val::StrRef { space, kind, off, size, .. }) = args.get(0) {
                    let max = *size as usize;
                    let mut b: Vec<u8> = src.bytes().take(max.saturating_sub(1)).collect();
                    b.push(0);
                    writes.push((*space, *kind, *off, b));
                    self.log(format!("stringcopy -> {src}"));
                }
                Val::num(0)
            }
            "substr" => {
                // SubStr(dst, src, start, count): character substring (0-based).
                let src = match args.get(1) {
                    Some(Val::Str(s)) => s.clone(),
                    Some(Val::StrRef { text, .. }) => text.clone(),
                    _ => String::new(),
                };
                let start = arg(args, 2).as_i32();
                let count = arg(args, 3).as_i32();
                let bytes = src.as_bytes();
                let out = if start < 0 || count <= 0 || start as usize >= bytes.len() {
                    String::new()
                } else {
                    let s = start as usize;
                    let e = (s + count as usize).min(bytes.len());
                    crate::binio::decode_cp1252(&bytes[s..e])
                };
                if let Some(Val::StrRef { space, kind, off, size, .. }) = args.get(0) {
                    let max = *size as usize;
                    let mut b: Vec<u8> = out.bytes().take(max.saturating_sub(1)).collect();
                    b.push(0);
                    writes.push((*space, *kind, *off, b));
                    self.log(format!("substr -> {out}"));
                }
                Val::num(0)
            }
            "stringcat" => {
                // StringCat(dst, a, b): concatenate two strings into dst.
                let a = match args.get(1) {
                    Some(Val::Str(s)) => s.clone(),
                    Some(Val::StrRef { text, .. }) => text.clone(),
                    _ => String::new(),
                };
                let b = match args.get(2) {
                    Some(Val::Str(s)) => s.clone(),
                    Some(Val::StrRef { text, .. }) => text.clone(),
                    _ => String::new(),
                };
                let out = format!("{a}{b}");
                if let Some(Val::StrRef { space, kind, off, size, .. }) = args.get(0) {
                    let max = *size as usize;
                    let mut b: Vec<u8> = out.bytes().take(max.saturating_sub(1)).collect();
                    b.push(0);
                    writes.push((*space, *kind, *off, b));
                    self.log(format!("stringcat -> {out}"));
                }
                Val::num(0)
            }
            "setentityscriptsfromentity" => {
                // SetEntityScriptsFromEntity(source, target): the target entity
                // runs the same entity scripts as the source.
                let source = self.name_of(&arg(args, 0));
                let target = self.name_of(&arg(args, 1));
                self.entity_scripts.insert(target.clone(), source.clone());
                self.log(format!("entity scripts: {target} -> {source}"));
                Val::num(1)
            }
            "randnum" => {
                let n = arg(args, 0).as_i32();
                if n <= 0 {
                    Val::num(0)
                } else {
                    self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    Val::num(((self.rng >> 16) % n as u32) as i32)
                }
            }
            "round" => {
                // Accepts an int or a float (float bits in the word).
                let v = arg(args, 0).as_i32() as u32;
                let f = f32::from_bits(v);
                if f.is_finite() && (v >> 23) & 0xFF != 0 {
                    Val::num(f.round() as i32)
                } else {
                    Val::num(v as i32)
                }
            }
            "createboxtrigger" => {
                // CreateBoxTrigger(pos, pos2, name): two vec3d corners.
                let name = arg_name(args, 2);
                let a = match args.get(0) {
                    Some(Val::Ptr { space, off, .. }) => *self.vectors.get(&(*space, *off)).unwrap_or(&[0.0; 3]),
                    _ => [0.0; 3],
                };
                let b = match args.get(1) {
                    Some(Val::Ptr { space, off, .. }) => *self.vectors.get(&(*space, *off)).unwrap_or(&[0.0; 3]),
                    _ => [0.0; 3],
                };
                let min = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
                let max = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
                self.log(format!(
                    "box trigger {name}: ({:.2},{:.2},{:.2})..({:.2},{:.2},{:.2})",
                    min[0], min[1], min[2], max[0], max[1], max[2]
                ));
                self.box_triggers.push((name.clone(), min, max));
                Val::Num(self.handle(&name))
            }
            "createspheretrigger" => {
                // CreateSphereTrigger(pos, radius, name).
                let name = arg_name(args, 2);
                let c = match args.get(0) {
                    Some(Val::Ptr { space, off, .. }) => *self.vectors.get(&(*space, *off)).unwrap_or(&[0.0; 3]),
                    _ => [0.0; 3],
                };
                let r = arg(args, 1).as_f32();
                self.log(format!("sphere trigger {name}: ({:.2},{:.2},{:.2}) r {r:.2}", c[0], c[1], c[2]));
                self.sphere_triggers.push((name.clone(), c, r));
                Val::Num(self.handle(&name))
            }
            "setcurrentlod" => Val::num(1),
            "setdoorstate" => {
                let n = self.name_of(&arg(args, 0));
                let st = arg(args, 1).as_i32();
                self.doors.insert(n.clone(), st);
                self.log(format!("door {n} state {st}"));
                Val::num(1)
            }
            "getdoorstate" => {
                let n = self.name_of(&arg(args, 0));
                Val::num(*self.doors.get(&n).unwrap_or(&0))
            }
            "showentity" => {
                let n = self.name_of(&arg(args, 0));
                self.hidden.remove(&n);
                Val::num(1)
            }
            "hideentity" => {
                let n = self.name_of(&arg(args, 0));
                self.hidden.insert(n.clone());
                self.log(format!("hidden: {n}"));
                Val::num(1)
            }
            "unlockentity" | "unfreezeentity" => {
                let n = self.name_of(&arg(args, 0));
                self.locked.remove(&n);
                self.unlocked.insert(n);
                Val::num(1)
            }
            "lockentity" => {
                let n = self.name_of(&arg(args, 0));
                self.locked.insert(n.clone());
                self.unlocked.remove(&n);
                self.log(format!("locked: {n}"));
                Val::num(1)
            }
            "aimakeentityblind" | "aimakeentitydeaf" => {
                let n = self.name_of(&arg(args, 0));
                let on = arg(args, 1).as_i32() != 0;
                let set = if l == "aimakeentityblind" { &mut self.blind } else { &mut self.deaf };
                if on {
                    set.insert(n.clone());
                } else {
                    set.remove(&n);
                }
                self.log(format!("{name}({n}, {})", on as i32));
                Val::num(1)
            }
            "setnextlevelbyname" => {
                let n = arg_name(args, 0);
                self.next_level = Some(n.clone());
                self.log(format!("next level: {n}"));
                Val::num(1)
            }
            "setmaxscoreforlevel" => {
                self.max_score = Some(arg(args, 0).as_i32());
                Val::num(1)
            }
            "deactivatesavepoint" => {
                let n = self.name_of(&arg(args, 0));
                self.deactivated_saves.push(n);
                Val::num(1)
            }
            "isplayerpositionknown" => Val::num(self.player_known as i32),
            "isexecutioninprogress" => Val::num(self.execution_in_progress as i32),
            "getentityposition" | "getentityview" | "getdropposforplayerpickups" => {
                // Source `pos := GetEntityPosition(entity)` compiles to
                // GetEntityPosition(entity, &pos): void, writes x, y, z floats
                // through the hidden destination pointer.
                let n = self.name_of(&arg(args, 0));
                let pos = self.entity_pos(&n);
                if let Some(Val::Ptr { space, kind, off }) = args.get(1) {
                    self.vectors.insert((*space, *off), pos);
                    let mut b = Vec::with_capacity(12);
                    for f in pos {
                        b.extend_from_slice(&f.to_le_bytes());
                    }
                    writes.push((*space, *kind, *off, b));
                }
                Val::num(1)
            }
            "setvector" => {
                if let Some(Val::Ptr { space, kind, off }) = args.get(0) {
                    let v = [arg(args, 1).as_f32(), arg(args, 2).as_f32(), arg(args, 3).as_f32()];
                    self.vectors.insert((*space, *off), v);
                    let mut b = Vec::with_capacity(12);
                    for f in v {
                        b.extend_from_slice(&f.to_le_bytes());
                    }
                    writes.push((*space, *kind, *off, b));
                }
                Val::num(1)
            }
            "playscriptaudiostreamauto" | "playscriptaudiostreamfromentityauto" => {
                let n = arg_name(args, 0);
                self.streams.push(n.clone());
                self.stream_src.push(format!("{}::{}", self.entity, self.entry));
                self.stream_done_ms = self.time_ms + self.stream_ms;
                self.log(format!("audio stream: {n}"));
                Val::num(1)
            }
            "isscriptaudiostreamcompleted" => Val::num((self.time_ms >= self.stream_done_ms) as i32),
            "endscriptaudiostream" | "stopscriptaudiostream" => {
                self.stream_done_ms = self.time_ms;
                Val::num(1)
            }
            "iscutsceneinprogress" => Val::num(self.cutscene as i32),
            "getdifficultylevel" => Val::num(self.difficulty),
            "getdamage" | "ishunterknockeddown" | "isplayerwalking" | "iswhitenoisedisplaying"
            | "isplayerwallsquashed" | "insidetrigger"
            | "getambientaudiotrack" => Val::num(0),
            "playerfullbodyanimdone" => Val::num(1),
            "moveentity" => {
                let n = self.name_of(&arg(args, 0));
                if let Some(Val::Ptr { space, off, .. }) = args.get(1) {
                    if let Some(v) = self.vectors.get(&(*space, *off)).copied() {
                        self.positions.insert(n.clone(), v);
                        self.log(format!("move entity: {n} -> {v:?}"));
                    }
                }
                Val::num(1)
            }
            "killentity" | "killentitywithoutanim" => {
                let n = self.name_of(&arg(args, 0));
                self.dead.insert(n.clone());
                if !self.destroyed.iter().any(|x| *x == n) {
                    self.destroyed.push(n.clone());
                }
                self.log(format!("kill entity: {n}"));
                Val::num(1)
            }
            "playscriptaudiostreamfromposautolooped" => {
                let n = arg_name(args, 0);
                self.streams.push(n.clone());
                self.stream_src.push(format!("{}::{}", self.entity, self.entry));
                self.log(format!("audio looped: {n}"));
                Val::num(1)
            }
            "playaudioloopedfromentity" => {
                // PlayAudioLoopedFromEntity(entity, bank, sample, vol, range)
                let n = arg_name(args, 2);
                self.streams.push(n.clone());
                self.stream_src.push(format!("{}::{}", self.entity, self.entry));
                self.log(format!("audio looped: {n}"));
                Val::num(1)
            }
            "playaudiooneshotfromentity" => {
                // PlayAudioOneShotFromEntity(entity, bank, sample, vol, range)
                let n = arg_name(args, 2);
                self.sound_oneshots.push(n.clone());
                self.oneshot_src.push(format!("{}::{}", self.entity, self.entry));
                self.log(format!("audio one-shot: {n}"));
                Val::num(1)
            }
            "playscriptaudiostreamfromposauto" | "playscriptaudiostreamfromentityaux"
            | "playscriptaudiostreamaux" | "playscriptaudiostreamfromentityautolooped" => {
                let n = arg_name(args, 0);
                self.streams.push(n.clone());
                self.stream_src.push(format!("{}::{}", self.entity, self.entry));
                self.stream_done_ms = self.time_ms + self.stream_ms;
                self.log(format!("audio stream: {n}"));
                Val::num(1)
            }
            "cutscenestart" => {
                // Camera keys may be set before CutSceneStart (A02 HouseCutscene)
                // or after it (A01 FenceFlashback): keep them and only reset the
                // camera in CutsceneCameraInit / CutSceneEnd.
                self.cutscene = true;
                self.cutscene_start_ms = self.time_ms;
                self.log("cutscene start".into());
                Val::num(1)
            }
            "cutsceneend" => {
                self.cutscene = false;
                self.cutscene_cam_pos.clear();
                self.cutscene_cam_target.clear();
                self.cutscene_fov = None;
                self.script_cam_pos = None;
                self.script_cam_view = None;
                self.zoom_lerp = None;
                self.log("cutscene end".into());
                Val::num(1)
            }
            "cutscenecamerainit" => {
                self.cutscene_cam_pos.clear();
                self.cutscene_cam_target.clear();
                self.cutscene_fov = None;
                Val::num(1)
            }
            "cutscenecamerasetpos" => {
                let t = arg(args, 0).as_f32();
                let p = [arg(args, 1).as_f32(), arg(args, 2).as_f32(), arg(args, 3).as_f32()];
                self.cutscene_cam_pos.push((t, p));
                Val::num(1)
            }
            "cutscenecamerasettarget" => {
                let t = arg(args, 0).as_f32();
                let p = [arg(args, 1).as_f32(), arg(args, 2).as_f32(), arg(args, 3).as_f32()];
                self.cutscene_cam_target.push((t, p));
                Val::num(1)
            }
            "cutscenecamerasetfov" => {
                self.cutscene_fov = Some(arg(args, 1).as_f32());
                Val::num(1)
            }
            "setshowhudincutscene" => {
                self.show_hud_in_cutscene = arg(args, 0).as_i32() != 0;
                self.log(format!("hud in cutscene: {}", self.show_hud_in_cutscene));
                Val::num(1)
            }
            "togglehudflag" => {
                let f = arg(args, 0).as_i32();
                let on = arg(args, 1).as_i32() != 0;
                self.hud_flags.insert(f, on);
                Val::num(1)
            }
            "getanimationlength" => Val::Num(1000),
            "thislevelbeencompletedalready" => Val::num(0),
            "areallhuntersdead" | "ishuntersubpackempty" => Val::num(0),
            "aiisgoalnameinsubpack" => {
                let a = arg_name(args, 0);
                let b = arg_name(args, 1);
                let g = arg_name(args, 2);
                Val::num(self.ai_subpack_has_goal(&a, &b, &g) as i32)
            }
            "aiaddentity" => {
                let n = self.name_of(&arg(args, 0));
                self.log(format!("ai add entity: {n}"));
                Val::num(1)
            }
            "aisetentityasleader" => {
                let n = self.name_of(&arg(args, 0));
                self.ai_leaders.insert(n.clone());
                self.log(format!("ai leader: {n}"));
                Val::num(1)
            }
            "aiaddleaderenemy" => {
                let a = self.name_of(&arg(args, 0));
                let b = self.name_of(&arg(args, 1));
                let e = self.ai_leader_enemies.entry(a.clone()).or_default();
                if !e.contains(&b) {
                    e.push(b.clone());
                }
                self.log(format!("ai leader enemy: {a} -> {b}"));
                Val::num(1)
            }
            "aiaddsubpackforleader" => {
                let a = self.name_of(&arg(args, 0));
                let b = arg_name(args, 1).to_ascii_lowercase();
                self.ai_subpacks.entry(Self::subpack_key(&a, &b)).or_default();
                self.log(format!("ai subpack: {a} {b}"));
                Val::num(1)
            }
            "aiaddhuntertoleadersubpack" | "aiaddhuntertoleader" => {
                let a = self.name_of(&arg(args, 0));
                let b = arg_name(args, 1).to_ascii_lowercase();
                let h = self.name_of(&arg(args, 2));
                let e = self.ai_subpacks.entry(Self::subpack_key(&a, &b)).or_default();
                if !e.contains(&h) {
                    e.push(h.clone());
                }
                self.log(format!("ai subpack hunter: {b} <- {h}"));
                Val::num(1)
            }
            "aisetsubpackcombattype" => {
                let a = self.name_of(&arg(args, 0));
                let b = arg_name(args, 1).to_ascii_lowercase();
                let t = arg(args, 2).as_i32();
                self.ai_subpack_combat.insert(Self::subpack_key(&a, &b), t);
                Val::num(1)
            }
            "aidefinegoalhuntenemy" => {
                let g = arg_name(args, 0).to_ascii_lowercase();
                let enemy = self.name_of(&arg(args, 1));
                let flag = arg(args, 2).as_i32() != 0;
                let pri = arg(args, 3).as_i32();
                self.ai_goals.insert(
                    g.clone(),
                    AiGoal { name: g.clone(), kind: AiGoalKind::HuntEnemy, entity: enemy.clone(), node: String::new(), pos: None, priority: pri, speed: 0, flag },
                );
                self.log(format!("ai goal: {g} hunt {enemy}"));
                Val::num(1)
            }
            "aidefinegoalgotonode" | "aidefinegoalgotonodeidle" | "aidefinegoalgotonodestayonpath" => {
                let g = arg_name(args, 0).to_ascii_lowercase();
                let hunter = self.name_of(&arg(args, 1));
                let pri = arg(args, 2).as_i32();
                let node = arg_name(args, 3).to_ascii_lowercase();
                let speed = arg(args, 4).as_i32();
                let flag = arg(args, 5).as_i32() != 0;
                let kind = if l == "aidefinegoalgotonodeidle" { AiGoalKind::GotoNodeIdle } else { AiGoalKind::GotoNode };
                self.ai_goals.insert(
                    g.clone(),
                    AiGoal { name: g.clone(), kind, entity: hunter.clone(), node: node.clone(), pos: None, priority: pri, speed, flag },
                );
                self.log(format!("ai goal: {g} goto node {node} for {hunter}"));
                Val::num(1)
            }
            "aidefinegoalgotovector" => {
                let g = arg_name(args, 0).to_ascii_lowercase();
                let hunter = self.name_of(&arg(args, 1));
                let pri = arg(args, 2).as_i32();
                let mut pos = None;
                if let Some(Val::Ptr { space, off, .. }) = args.get(3) {
                    pos = self.vectors.get(&(*space, *off)).copied();
                }
                let speed = arg(args, 4).as_i32();
                let flag = arg(args, 5).as_i32() != 0;
                self.ai_goals.insert(
                    g.clone(),
                    AiGoal { name: g.clone(), kind: AiGoalKind::GotoVector, entity: hunter.clone(), node: String::new(), pos, priority: pri, speed, flag },
                );
                self.log(format!("ai goal: {g} goto vector {pos:?} for {hunter}"));
                Val::num(1)
            }
            "aiaddgoalforsubpack" => {
                let a = self.name_of(&arg(args, 0));
                let b = arg_name(args, 1).to_ascii_lowercase();
                let g = arg_name(args, 2).to_ascii_lowercase();
                self.ai_done_goals.remove(&g);
                let e = self.ai_subpack_goals.entry(Self::subpack_key(&a, &b)).or_default();
                if !e.contains(&g) {
                    e.push(g.clone());
                }
                self.log(format!("ai subpack goal: {b} <- {g}"));
                Val::num(1)
            }
            "airemovegoalfromsubpack" => {
                let a = self.name_of(&arg(args, 0));
                let b = arg_name(args, 1).to_ascii_lowercase();
                let g = arg_name(args, 2).to_ascii_lowercase();
                if let Some(e) = self.ai_subpack_goals.get_mut(&Self::subpack_key(&a, &b)) {
                    e.retain(|x| *x != g);
                }
                Val::num(1)
            }
            "aisetidlehomenode" => {
                let h = self.name_of(&arg(args, 0));
                let node = arg_name(args, 1).to_ascii_lowercase();
                self.ai_patrol.entry(h.clone()).or_default().home_node = node.clone();
                self.log(format!("ai home node: {h} -> {node}"));
                Val::num(1)
            }
            "aisethunteridlepatrol" => {
                let h = self.name_of(&arg(args, 0));
                let kind = arg(args, 1).as_i32();
                let pri = arg(args, 2).as_i32();
                let path = arg_name(args, 5).to_ascii_lowercase();
                let p = self.ai_patrol.entry(h.clone()).or_default();
                p.kind = kind;
                p.priority = pri;
                p.path = path.clone();
                self.log(format!("ai idle patrol: {h} path {path}"));
                Val::num(1)
            }
            "aisetidlepatrolstop" => {
                let h = self.name_of(&arg(args, 0));
                let node = arg_name(args, 1).to_ascii_lowercase();
                let t = arg(args, 2).as_i32();
                let p = self.ai_patrol.entry(h).or_default();
                p.stop_node = node;
                p.stop_time = t;
                Val::num(1)
            }
            "aisetentitystayonpath" => {
                let h = self.name_of(&arg(args, 0));
                let on = arg(args, 1).as_i32() != 0;
                self.ai_patrol.entry(h.clone()).or_default().stay_on_path = on;
                self.log(format!("ai stay on path: {h} {on}"));
                Val::num(1)
            }
            // Commands without game-side meaning in this host: accepted no-ops.
            "setcolourramp" | "enableaction" | "fakehunterdestroyall" | "setmaxnumberofrats"
            | "switchlitteron" | "setqtmbaseprobability" | "graphmodifyconnections"
            | "setslidedoorajardistance" | "entityplayanim" | "aientityplayanim"
            | "aientityplayanimlooped" | "entityignorecollisions" | "setentityscriptsfromentity"
            | "playaudioloopedfromentity" | "switchlightoff" | "switchlighton"
            | "registernonexecutablehunterinlevel" | "sethuntermute" | "stopaudiolooped"
            | "aiaddentity" | "aiaddsubpackforleader" | "aiaddgoalforsubpack"
            | "setpedlockonable" | "setpedhurtotherpeds" | "setentityinvulnerable"
            | "sethunterexecutable" | "sethunterhidehealth" | "aiaddhuntertoleadersubpack"
            | "aisethunteronradar" | "radarpositionclearentity" | "radarpositionsetentity"
            | "aisetentityidleoverride" | "aientitycancelanim" | "aisethunteridleactionminmax"
            | "aisethunteridleactionminmaxradius" | "aisetidlehomehnode" | "aissetidlehnode"
            | "aidefinegoalgotonodeidle" | "aiaddhuntertoleader" | "aisethunteridlepatrol"
            | "aiaddplayer" | "aitargetentity" => {
                let _ = id;
                self.log(format!("{name}({})", args.len()));
                Val::num(1)
            }
            _ if ACCEPTED_NOOPS.contains(&l.as_str()) => {
                let _ = id;
                self.log(format!("{name}({})", args.len()));
                Val::num(1)
            }
            _ => {
                self.noop(name);
                Val::num(0)
            }
        }
    }
}

/// One running script.
pub struct Vm<'a> {
    script: &'a MlsScript,
    words: Vec<u32>,
    pub pc: usize,
    pub eval: Vec<Val>,
    pub args: Vec<Val>,
    frame: Vec<u8>,
    header: Vec<u8>,
    /// Mutable copy of the `DATA` string area (literals and script string vars).
    data: Vec<u8>,
    frames: Vec<usize>,
    cmp: Option<Cmp>,
    cond: bool,
    /// Value consumed by `24 01 n` (kept for the next cases of a `switch`).
    cond_val: Num,
    pub steps: u64,
    pub calls: u64,
    max_steps: u64,
    end: usize,
    done: bool,
    level_strings: HashMap<u32, String>,
    /// Print each instruction to stderr (debugging aid).
    pub trace: bool,
    /// Cooperative mode (used by `ScriptEngine`): `Sleep` records a wake time
    /// and yields instead of advancing the clock inside the instruction.
    pub cooperative: bool,
    /// Wake time set by `Sleep` in cooperative mode.
    pub sleep_until: Option<i64>,
    /// Why the last `drive` call returned.
    pub yield_kind: VmYield,
}

impl<'a> Vm<'a> {
    pub fn new(script: &'a MlsScript) -> Vm<'a> {
        let words: Vec<u32> = script
            .code
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        Vm {
            script,
            words,
            pc: 0,
            eval: Vec::new(),
            args: Vec::new(),
            frame: vec![0u8; 0x200],
            header: vec![0u8; 0x2000],
            data: script.data.clone(),
            frames: Vec::new(),
            cmp: None,
            cond: false,
            cond_val: 0,
            steps: 0,
            calls: 0,
            max_steps: 200_000,
            end: 0,
            done: false,
            level_strings: HashMap::new(),
            trace: std::env::var_os("MH2VM_TRACE").is_some(),
            cooperative: false,
            sleep_until: None,
            yield_kind: VmYield::Running,
        }
    }

    fn word(&self, i: usize) -> u32 {
        self.words.get(i).copied().unwrap_or(0)
    }

    fn read_bytes(&self, space: u32, off: u32, len: usize) -> Vec<u8> {
        let mem: &[u8] = if space == 1 { &self.header } else { &self.frame };
        let o = off as usize;
        if o >= mem.len() {
            return vec![0; len];
        }
        let end = (o + len).min(mem.len());
        let mut v = mem[o..end].to_vec();
        v.resize(len, 0);
        v
    }

    fn write_bytes(&mut self, space: u32, off: u32, data: &[u8]) {
        let o = off as usize;
        let mem = if space == 1 { &mut self.header } else { &mut self.frame };
        if o + data.len() > mem.len() {
            mem.resize(o + data.len() + 64, 0);
        }
        mem[o..o + data.len()].copy_from_slice(data);
    }

    /// Write a string variable: level strings (`space` 4) go to the shared
    /// level-string map, header/DATA strings (`space` 1, kind 1 or 4) go to the
    /// mutable `data` copy, frame strings (`space` 2) to the frame.
    fn write_str_var(&mut self, space: u32, kind: u32, off: u32, bytes: &[u8]) {
        let o = off as usize;
        if space == 4 {
            self.level_strings.insert(off, Vm::cstr_at(bytes));
            return;
        }
        if space == 1 && (kind == 1 || kind == 4) {
            if o + bytes.len() > self.data.len() {
                self.data.resize(o + bytes.len() + 64, 0);
            }
            self.data[o..o + bytes.len()].copy_from_slice(bytes);
            return;
        }
        if space == 2 && (kind == 1 || kind == 4) {
            if o + bytes.len() > self.frame.len() {
                self.frame.resize(o + bytes.len() + 64, 0);
            }
            self.frame[o..o + bytes.len()].copy_from_slice(bytes);
            return;
        }
        self.write_bytes(space, off, bytes);
    }

    pub fn read_u32(&self, space: u32, off: u32) -> u32 {
        let b = self.read_bytes(space, off, 4);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    pub fn write_u32(&mut self, space: u32, off: u32, v: u32) {
        self.write_bytes(space, off, &v.to_le_bytes());
    }

    fn write_vec3(&mut self, space: u32, off: u32, v: [f32; 3]) {
        let mut b = Vec::with_capacity(12);
        for f in v {
            b.extend_from_slice(&f.to_le_bytes());
        }
        self.write_bytes(space, off, &b);
    }

    fn cstr_at(slice: &[u8]) -> String {
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        crate::binio::decode_cp1252(&slice[..end])
    }

    fn read_str(&self, space: u32, kind: u32, off: u32) -> String {
        let o = off as usize;
        if space == 4 {
            return self.level_strings.get(&off).cloned().unwrap_or_default();
        }
        if space == 1 && (kind == 1 || kind == 4) {
            if o >= self.data.len() {
                return String::new();
            }
            let end = (o + 256).min(self.data.len());
            return Vm::cstr_at(&self.data[o..end]);
        }
        if space == 1 && kind == 1 {
            if o >= self.script.data.len() {
                return String::new();
            }
            return Vm::cstr_at(&self.script.data[o..]);
        }
        let mem: &[u8] = if space == 1 { &self.header } else { &self.frame };
        if o >= mem.len() {
            return String::new();
        }
        let end = (o + 256).min(mem.len());
        Vm::cstr_at(&mem[o..end])
    }

    fn pop_val(&mut self) -> Val {
        self.eval
            .pop()
            .or_else(|| self.args.pop())
            .unwrap_or(Val::Num(0))
    }

    fn push(&mut self, v: Val) {
        self.eval.push(v);
    }

    /// Find a function's word range (start, end).
    fn function_range(&self, entry: &str) -> Option<(usize, usize)> {
        let mut starts: Vec<(usize, usize)> = self
            .script
            .funcs
            .iter()
            .enumerate()
            .map(|(k, f)| ((f.code_offset as usize) / 4, k))
            .collect();
        starts.sort();
        for (idx, &(start, k)) in starts.iter().enumerate() {
            let f = &self.script.funcs[k];
            if f.name.eq_ignore_ascii_case(entry) {
                let end = starts.get(idx + 1).map(|&(s, _)| s).unwrap_or(self.words.len());
                return Some((start, end.min(self.words.len())));
            }
        }
        None
    }

    /// Entry names of the script.
    pub fn entry_names(&self) -> Vec<&str> {
        self.script.funcs.iter().map(|f| f.name.as_str()).collect()
    }

    /// Run one entry function (e.g. `oncreate`, `onentertrigger`) on `host`.
    /// `level` holds the level variables shared by all scripts of the mission.
    pub fn run(
        &mut self,
        entry: &str,
        host: &mut GameHost,
        level: &mut HashMap<u32, u32>,
        max_steps: u64,
    ) -> RunOutcome {
        if let Err(e) = self.begin(entry, host, true) {
            return RunOutcome { error: Some(e), ..RunOutcome::default() };
        }
        self.drive(host, level, max_steps, max_steps + 1, false)
    }

    /// Run another entry function of this script on the same instance: the
    /// script variables (`frame` and the mutable `data` area) keep the values
    /// left by the previous entry (e.g. `OnCreate` then `OnEnterTrigger`).
    pub fn run_existing(
        &mut self,
        entry: &str,
        host: &mut GameHost,
        level: &mut HashMap<u32, u32>,
        max_steps: u64,
    ) -> RunOutcome {
        if let Err(e) = self.begin(entry, host, false) {
            return RunOutcome { error: Some(e), ..RunOutcome::default() };
        }
        self.drive(host, level, max_steps, max_steps + 1, false)
    }

    /// Set the program counter to the start of `entry` and reset the call
    /// stacks. `fresh` also resets the script variables (frame and data).
    pub fn begin(&mut self, entry: &str, host: &mut GameHost, fresh: bool) -> Result<(), String> {
        let Some((start, end)) = self.function_range(entry) else {
            return Err(format!(
                "entry {entry:?} not found (have: {})",
                self.entry_names().join(", ")
            ));
        };
        self.pc = start;
        self.end = end;
        self.done = false;
        self.eval.clear();
        self.args.clear();
        self.frames.clear();
        self.cmp = None;
        self.cond = false;
        self.cond_val = 0;
        self.level_strings = host.level_strings.clone();
        if fresh {
            self.data = self.script.data.clone();
            self.frame = vec![0u8; 0x200];
        }
        host.entity = self.script.entity.to_ascii_lowercase();
        host.script = self.script.name.clone();
        host.entry = entry.to_string();
        host.script_killed = false;
        host.script_removed = false;
        self.sleep_until = None;
        self.yield_kind = VmYield::Running;
        Ok(())
    }

    /// Execute up to `budget` instructions (and up to `max_steps` total).
    /// In cooperative mode a `Sleep` stops the turn with `VmYield::Slept` and
    /// the wake time in `sleep_until`; using the whole budget stops the turn
    /// with `VmYield::Quantum`. In non-cooperative mode `Sleep` advances
    /// `host.time_ms` and the loop runs until the script ends.
    pub fn drive(
        &mut self,
        host: &mut GameHost,
        level: &mut HashMap<u32, u32>,
        max_steps: u64,
        budget: u64,
        cooperative: bool,
    ) -> RunOutcome {
        let mut out = RunOutcome::default();
        self.max_steps = max_steps;
        self.cooperative = cooperative;
        let start_steps = self.steps;
        self.yield_kind = VmYield::Running;
        loop {
            if self.pc >= self.end || self.pc >= self.words.len() {
                self.yield_kind = VmYield::Finished;
                self.done = true;
                break;
            }
            self.steps += 1;
            if self.steps > self.max_steps {
                self.yield_kind = VmYield::StepLimit;
                out.error = Some(format!("step limit {max_steps} at 0x{:X}", self.pc * 4));
                break;
            }
            if self.steps - start_steps >= budget {
                self.yield_kind = VmYield::Quantum;
                break;
            }
            if let Err(e) = self.step(host, level) {
                self.yield_kind = VmYield::Error;
                out.error = Some(format!("{e} at 0x{:X}", self.pc * 4));
                break;
            }
            if host.script_killed {
                self.yield_kind = VmYield::Finished;
                break;
            }
            if self.done {
                self.yield_kind = VmYield::Finished;
                break;
            }
            if self.sleep_until.is_some() {
                self.yield_kind = VmYield::Slept;
                break;
            }
        }
        out.finished = self.yield_kind == VmYield::Finished;
        out.waiting = matches!(self.yield_kind, VmYield::Slept | VmYield::Quantum);
        out.steps = self.steps;
        out.calls = self.calls;
        host.level_strings = self.level_strings.clone();
        out
    }

    fn step(&mut self, host: &mut GameHost, level: &mut HashMap<u32, u32>) -> Result<(), String> {
        let pc = self.pc;
        let w = self.word(pc);
        if self.trace {
            eprintln!(
                "  [{:04X}] w={:X} eval={:?} args={:?} cond={}",
                pc * 4,
                w,
                self.eval,
                self.args,
                self.cond
            );
        }
        let w1 = self.word(pc + 1);
        // Script start: 10 0A 11 0A 09.
        if w == 0x10 && w1 == 0x0A && self.word(pc + 2) == 0x11 && self.word(pc + 3) == 0x0A && self.word(pc + 4) == 0x09 {
            self.pc += 5;
            return Ok(());
        }
        // Script end: 11 09 0A 0F 0A 3B 00.
        if w == 0x11 && w1 == 0x09 && self.word(pc + 5) == 0x3B {
            self.done = true;
            return Ok(());
        }
        // Procedure end: 11 09 0A 0F 0A 3A <arg block size>.
        if w == 0x11 && w1 == 0x09 && self.word(pc + 5) == 0x3A {
            match self.frames.pop() {
                Some(ret) => self.pc = ret,
                None => self.done = true,
            }
            return Ok(());
        }
        // Procedure call: 10 04 11 02 00 32 02 1C 10 02 39 <target byte offset>.
        if w == 0x10
            && w1 == 0x04
            && self.word(pc + 2) == 0x11
            && self.word(pc + 3) == 0x02
            && self.word(pc + 8) == 0x10
            && self.word(pc + 9) == 0x02
            && self.word(pc + 10) == 0x39
        {
            let target = (self.word(pc + 11) / 4) as usize;
            if target >= self.words.len() {
                return Err(format!("procedure target 0x{:X} outside code", target * 4));
            }
            self.frames.push(pc + 12);
            self.pc = target;
            return Ok(());
        }
        match w {
            // Integer subtract: 11 01 04.
            0x11 if w1 == 0x01 => {
                let b = self.pop_val().as_i32();
                let a = self.pop_val().as_i32();
                self.push(Val::num(a.wrapping_sub(b)));
                self.pc += 3;
            }
            0x10 => match w1 {
                1 | 3 | 4 => {
                    let v = self.eval.pop().unwrap_or(Val::Num(0));
                    self.args.push(v);
                    self.pc += 2;
                }
                2 => {
                    // Return string: pointer from the expression stack + size from args.
                    // A pointer stays a reference (`StrRef`) so `stringcopy` can write it.
                    let ptr = self.eval.pop();
                    let size = self.args.pop().map(|v| v.as_i32().max(0) as u32).unwrap_or(0);
                    let v = match ptr {
                        Some(Val::Ptr { space, kind, off }) => {
                            let text = self.read_str(space, kind, off);
                            Val::StrRef { space, kind, off, size, text }
                        }
                        Some(Val::Str(s)) => Val::Str(s),
                        Some(Val::StrRef { text, .. }) => Val::Str(text),
                        _ => Val::Str(String::new()),
                    };
                    self.args.push(v);
                    self.pc += 2;
                }
                0x0A => {
                    // `10 0a` only appears inside the 5-word script start.
                    self.pc += 2;
                }
                other => return Err(format!("unsupported opcode 0x10 {other:#x}")),
            },
            0x12 => {
                let v = self.word(pc + 2);
                self.push(Val::Num(v));
                self.pc += 3;
            }
            0x13 | 0x14 => {
                let off = self.word(pc + 3);
                let space = if w == 0x14 { 1 } else { 2 };
                let v = self.read_u32(space, off);
                self.push(Val::Num(v));
                self.pc += 4;
            }
            0x15 | 0x16 => {
                let off = self.word(pc + 2);
                let space = if w == 0x16 { 1 } else { 2 };
                let v = self.eval.pop().unwrap_or(Val::Num(0));
                self.write_u32(space, off, v.as_i32() as u32);
                self.pc += 4;
            }
            0x17 => {
                // Store attribute: value from stack, pointer from args.
                let val = self.eval.pop().or_else(|| self.args.last().cloned()).unwrap_or(Val::Num(0));
                let ptr = if matches!(self.eval.last(), Some(Val::Ptr { .. })) {
                    self.eval.pop()
                } else {
                    self.args.pop()
                };
                if let Some(Val::Ptr { space, off, .. }) = ptr {
                    self.write_u32(space, off, val.as_i32() as u32);
                }
                self.pc += 4;
            }
            0x18 => {
                let ptr = self.pop_val();
                if let Val::Ptr { space, off, .. } = ptr {
                    let v = self.read_u32(space, off);
                    self.push(Val::Num(v));
                } else {
                    self.push(Val::Num(0));
                }
                self.pc += 4;
            }
            0x1A => {
                let off = self.word(pc + 2);
                let v = self.eval.pop().unwrap_or(Val::Num(0));
                level.insert(off, v.as_i32() as u32);
                self.pc += 4;
            }
            0x1B => {
                let off = self.word(pc + 1);
                let v = *level.get(&off).unwrap_or(&0);
                self.push(Val::Num(v));
                self.pc += 4;
            }
            0x1C => {
                // Level string variable: `1C 01 <offset> <size>` (read) or
                // `1C 04 <offset> 20` (write destination).
                let sub = self.word(pc + 1);
                let off = self.word(pc + 2);
                let kind = if sub == 4 { 4 } else { 5 };
                self.push(Val::Ptr { space: 4, kind, off });
                self.pc += 4;
            }
            0x1D => {
                // Write game variable: 1D 01 <offset> 04.
                let off = self.word(pc + 2);
                let v = self.eval.pop().unwrap_or(Val::Num(0));
                host.game_vars.insert(off, v.as_i32() as u32);
                self.pc += 4;
            }
            0x1E => {
                // Read game variable: 1E <offset> 04 01.
                let off = self.word(pc + 1);
                let v = *host.game_vars.get(&off).unwrap_or(&0);
                self.push(Val::Num(v));
                self.pc += 4;
            }
            0x2D => {
                // for-loop step (level var): 2D 04 <offset>.
                let off = self.word(pc + 2);
                let v = *level.get(&off).unwrap_or(&0);
                level.insert(off, v.wrapping_add(1));
                self.pc += 3;
            }
            0x2E | 0x30 => {
                // for-loop exit marker (level var 2E, script var 30): 3 words.
                self.pc += 3;
            }
            0x2F => {
                // for-loop step (script var): 2F 04 <offset - 4>; the real variable
                // is 4 bytes after the operand.
                let off = self.word(pc + 2).wrapping_add(4);
                let v = self.read_u32(2, off);
                self.write_u32(2, off, v.wrapping_add(1));
                self.pc += 3;
            }
            0x21 | 0x22 => {
                let kind = self.word(pc + 2);
                let off = self.word(pc + 3);
                let space = if w == 0x21 { 1 } else { 2 };
                self.push(Val::Ptr { space, kind, off });
                self.pc += 4;
            }
            0x23 => {
                // 0F 04 23 04 01 [12 01 01]: arm the integer comparison.
                // 23 01 02: arm the `for` loop test (counter vs limit).
                self.cmp = Some(if self.word(pc + 1) == 1 && self.word(pc + 2) == 2 {
                    Cmp::For
                } else {
                    Cmp::Int
                });
                self.pc += 3;
                if self.word(self.pc) == 0x12 && self.word(self.pc + 1) == 1 && self.word(self.pc + 2) == 1 {
                    self.pc += 3;
                }
            }
            0x24 => {
                // Condition / switch case: consume the top value (or reuse the
                // previous one for the next `case` of a switch) and test it
                // against n. n = 0 is `if`/`while` (jump when the value is false).
                let n = self.word(pc + 2);
                if let Some(v) = self.eval.pop() {
                    self.cond_val = match v {
                        Val::Num(x) => x,
                        other => other.truthy() as u32,
                    };
                }
                self.cond = self.cond_val == n;
                self.pc += 3;
            }
            0x25 | 0x27 => {
                let b = self.pop_val().truthy();
                let a = self.pop_val().truthy();
                let r = if w == 0x25 { a && b } else { a || b };
                self.push(Val::num(r as i32));
                self.pc += 3;
            }
            0x29 => {
                let a = self.pop_val().truthy();
                self.push(Val::num((!a) as i32));
                self.pc += 3;
            }
            0x2A => {
                let a = self.pop_val().as_i32();
                self.push(Val::num(a.wrapping_neg()));
                self.pc += 2;
            }
            0x31 => {
                // Add integer: 31 01 04.
                let b = self.pop_val().as_i32();
                let a = self.pop_val().as_i32();
                self.push(Val::num(a.wrapping_add(b)));
                self.pc += 3;
            }
            0x33 => {
                // Compare/subtract mode marker (`33 01 01`, `33 04 01`).
                self.pc += 3;
            }
            0x32 => {
                // Move attribute pointer: 32 01 <delta>.
                let d = self.word(pc + 2);
                if let Val::Ptr { space, kind, off } = self.pop_val() {
                    self.push(Val::Ptr { space, kind, off: off.wrapping_add(d) });
                } else {
                    self.push(Val::Num(0));
                }
                self.pc += 3;
            }
            0x34 => {
                // Reserve frame: 34 09 <bytes>.
                let size = self.word(pc + 2) as usize;
                if size + 0x40 > self.frame.len() {
                    self.frame.resize(size + 0x40, 0);
                }
                self.pc += 3;
            }
            0x3C => {
                self.pc = (self.word(pc + 1) / 4) as usize;
            }
            0x3D | 0x3E | 0x3F | 0x40 | 0x41 | 0x42 => {
                let target = (self.word(pc + 1) / 4) as usize;
                if let Some(mode) = self.cmp.take() {
                    // Comparison operator: pops two operands, pushes 0/1, jumps when false.
                    let b = self.pop_val();
                    let a = self.pop_val();
                    let r = match mode {
                        Cmp::Int => {
                            let (x, y) = (a.as_i32(), b.as_i32());
                            match w {
                                0x3D => x < y,
                                0x3E => x <= y,
                                0x3F => x == y,
                                0x40 => x != y,
                                0x41 => x >= y,
                                _ => x > y,
                            }
                        }
                        Cmp::Float => {
                            let (x, y) = (a.as_f32(), b.as_f32());
                            match w {
                                0x3D => x < y,
                                0x3E => x <= y,
                                0x3F => x == y,
                                0x40 => x != y,
                                0x41 => x >= y,
                                _ => x > y,
                            }
                        }
                        Cmp::For => {
                            // `for` test: b = counter (top), a = limit. The loop
                            // exits when the counter passes the limit (`41` is
                            // emitted for every for loop, so it acts as `>`).
                            let (x, y) = (b.as_i32(), a.as_i32());
                            match w {
                                0x41 => x > y,
                                0x42 => x >= y,
                                0x3D => x < y,
                                0x3E => x <= y,
                                0x3F => x == y,
                                _ => x != y,
                            }
                        }
                        Cmp::Str => {
                            let x = match &a {
                                Val::Str(s) => s.clone(),
                                Val::StrRef { text, .. } => text.clone(),
                                Val::Ptr { space, kind, off } => self.read_str(*space, *kind, *off),
                                _ => a.as_str(),
                            };
                            let y = match &b {
                                Val::Str(s) => s.clone(),
                                Val::StrRef { text, .. } => text.clone(),
                                Val::Ptr { space, kind, off } => self.read_str(*space, *kind, *off),
                                _ => b.as_str(),
                            };
                            match w {
                                0x3D => x < y,
                                0x3E => x <= y,
                                0x3F => x == y,
                                0x40 => x != y,
                                0x41 => x >= y,
                                _ => x > y,
                            }
                        }
                    };
                    self.push(Val::num(r as i32));
                    if !r {
                        self.pc = target;
                    } else {
                        self.pc += 2;
                    }
                } else {
                    // Statement jump: jump when the condition flag is set.
                    if self.cond {
                        self.pc = target;
                    } else {
                        self.pc += 2;
                    }
                }
            }
            0x44 => {
                // Assign object: the value was already written by the command.
                self.eval.pop();
                self.pc += 1;
            }
            0x48 => {
                // String copy: source string on the stack, destination pointer in args.
                let src = self.eval.pop();
                let s = match src {
                    Some(Val::Str(s)) => s,
                    Some(Val::StrRef { text, .. }) => text,
                    Some(Val::Ptr { space, kind, off }) => self.read_str(space, kind, off),
                    _ => String::new(),
                };
                let dst = self.args.iter().rev().find_map(|v| match v {
                    Val::Ptr { space, kind, off } => Some((*space, *kind, *off)),
                    _ => None,
                });
                if let Some((space, kind, off)) = dst {
                    let max = self
                        .args
                        .iter()
                        .rev()
                        .find_map(|v| match v {
                            Val::Num(n) => Some(*n as usize),
                            _ => None,
                        })
                        .unwrap_or(s.len() + 1);
                    let mut bytes: Vec<u8> = s.bytes().take(max.saturating_sub(1)).collect();
                    bytes.push(0);
                    if max > 0 {
                        self.write_str_var(space, kind, off, &bytes);
                    }
                }
                self.args.clear();
                self.pc += 1;
            }
            0x49 => {
                self.cmp = Some(Cmp::Str);
                self.pc += 1;
                if self.word(self.pc) == 0x12 && self.word(self.pc + 1) == 1 && self.word(self.pc + 2) == 1 {
                    self.pc += 3;
                }
            }
            0x4D => {
                let a = self.pop_val().as_i32();
                self.push(Val::Num((a as f32).to_bits()));
                self.pc += 1;
            }
            0x4E => {
                self.cmp = Some(Cmp::Float);
                self.pc += 1;
                if self.word(self.pc) == 0x12 && self.word(self.pc + 1) == 1 && self.word(self.pc + 2) == 1 {
                    self.pc += 3;
                }
            }
            0x4F => {
                // Negate float: 4F 32 09 04.
                let a = self.pop_val().as_f32();
                self.push(Val::Num((-a).to_bits()));
                self.pc += 4;
            }
            0x50..=0x53 => {
                let b = self.pop_val().as_f32();
                let a = self.pop_val().as_f32();
                let r = match w {
                    0x50 => a + b,
                    0x51 => a - b,
                    0x52 => a * b,
                    _ => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a / b
                        }
                    }
                };
                self.push(Val::Num(r.to_bits()));
                self.pc += 1;
            }
            0x0F => {
                let sub = w1;
                self.pc += match sub {
                    1 | 2 | 4 => 2,
                    3 => 3,
                    _ => return Err(format!("unsupported mode 0x0F {sub:#x}")),
                };
            }
            0x73 => {
                // WriteDebug(value): argument list first (string literals), else
                // the expression stack (call results, numbers).
                let v = self.args.pop().or_else(|| self.eval.pop()).unwrap_or(Val::Num(0));
                let line = match &v {
                    Val::Ptr { space, kind, off } => self.read_str(*space, *kind, *off),
                    Val::Str(s) => s.clone(),
                    Val::StrRef { text, .. } => text.clone(),
                    Val::Num(n) => format!("{n}"),
                };
                host.debug.push(line);
                self.pc += 1;
            }
            0x74 => {
                self.pc += 1;
            }
            _ => {
                // Call id?
                if let Some(name) = command_name(w) {
                    let n = command_arity(name).unwrap_or(self.args.len()).min(self.args.len());
                    // Keep any earlier pending values: they are the arguments of
                    // an outer call that is still being evaluated.
                    let call_args: Vec<Val> = self.args.split_off(self.args.len() - n);
                    self.calls += 1;
                    if name.eq_ignore_ascii_case("sleep") {
                        let ms = arg(&call_args, 0).as_i32().max(0) as i64;
                        if self.cooperative {
                            self.sleep_until = Some(host.time_ms + ms);
                        } else {
                            host.time_ms += ms;
                        }
                        self.pc += 1;
                        return Ok(());
                    }
                    let mut writes: Vec<(u32, u32, u32, Vec<u8>)> = Vec::new();
                    let res = host.call(w, name, &call_args, &mut writes);
                    for (space, kind, off, bytes) in writes {
                        self.write_str_var(space, kind, off, &bytes);
                    }
                    if returns_value(name) != Some(false) {
                        self.eval.push(res);
                    }
                    self.pc += 1;
                } else if w <= 0x8000 && w != 0 {
                    // Unknown command id: skip as a no-op with a log entry.
                    let label = format!("cmd_0x{w:X}");
                    host.noop(&label);
                    self.args.clear();
                    self.eval.push(Val::num(0));
                    self.calls += 1;
                    self.pc += 1;
                } else {
                    return Err(format!("unsupported opcode 0x{w:X}"));
                }
            }
        }
        Ok(())
    }
}

/// Summary of one script instance run by the [`ScriptEngine`].
#[derive(Debug, Clone)]
pub struct InstanceInfo {
    pub depth: u32,
    pub script: String,
    pub entity: String,
    pub entry: String,
    pub outcome: RunOutcome,
    /// "finished", "waiting", "running" or "error".
    pub state: &'static str,
}

/// Result of one scheduler pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchedStats {
    pub turns: u32,
    pub finished: usize,
    pub waiting: usize,
    pub errors: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskState {
    Runnable,
    Waiting,
    Finished,
}

struct Task<'a> {
    vm: Vm<'a>,
    si: usize,
    entry: String,
    depth: u32,
    state: TaskState,
    /// Wake time (ms) for a `Sleep` wait; `None` = waiting for a world change.
    wake: Option<i64>,
    /// World fingerprint when the task went into a world wait.
    wait_fp: u64,
    /// Key of the persistent instance (lower-case entity name), if any.
    persistent: Option<String>,
    /// Object name for per-object script instances (`this` / GetEntityName):
    /// triggers and shared entity scripts like A02 genTrigger.
    entity_override: Option<String>,
    outcome: RunOutcome,
}

/// Cooperative scheduler over one `MlsFile`.
///
/// Every script instance has its own `Vm` (stack, frame, script variables, pc)
/// and shares the game state (`host`), the level variables and the level
/// strings. A turn gives an instance up to `quantum` instructions:
/// - `Sleep(ms)` stops the turn and sets a wake time; the virtual clock moves
///   to the earliest wake time only when no instance can run.
/// - Using the whole quantum without changing the world puts the instance in
///   the `waiting` state until the world state changes (fingerprint).
/// - `RunScript` requests start child instances as separate tasks.
/// There is no preemption inside a VM instruction: instances yield only at
/// `Sleep`, at the end of their quantum, or when they finish.
pub struct ScriptEngine<'a> {
    pub mls: &'a MlsFile,
    pub host: GameHost,
    pub level: HashMap<u32, u32>,
    pub instances: Vec<InstanceInfo>,
    /// Requests that named a script or function not present in the `MlsFile`.
    pub missing: Vec<(String, String)>,
    pub max_depth: u32,
    pub max_instances: usize,
    pub max_steps: u64,
    /// Instructions one instance runs before it yields to the others.
    pub quantum: u64,
    /// Fast-forward time (ms) used by `run`/`run_index`/`run_on`.
    pub fast_forward_ms: i64,
    /// Scheduler notes: waiting counts and waits.
    pub sched_log: Vec<String>,
    /// Stats of the last scheduler pass.
    pub last: SchedStats,
    tasks: Vec<Task<'a>>,
}

impl<'a> ScriptEngine<'a> {
    pub fn new(mls: &'a MlsFile) -> ScriptEngine<'a> {
        let host = match mls.scripts.first() {
            Some(s) => GameHost::new(s),
            None => GameHost {
                time_ms: 0,
                goals: Vec::new(),
                goal_history: Vec::new(),
                cleared_goals: Vec::new(),
                removed: Vec::new(),
                destroyed: Vec::new(),
                texts: Vec::new(),
                text_ms: 1500,
                text_until_ms: 0,
                text_kills: 0,
                gxt_durations: HashMap::new(),
                speech_done_ms: 0,
                speech_ms: 400,
                speeches: Vec::new(),
            speech_src: Vec::new(),
                stream_done_ms: 0,
                stream_ms: 1200,
                streams: Vec::new(),
            stream_src: Vec::new(),
                syringes: 0,
                level_strings: HashMap::new(),
                game_vars: HashMap::new(),
                rng: 0x1234_5678,
                vectors: HashMap::new(),
                box_triggers: Vec::new(),
                sphere_triggers: Vec::new(),
                entities: HashMap::new(),
                names: HashMap::new(),
                next_handle: 0x100,
                dead: HashSet::new(),
                hidden: HashSet::new(),
                unlocked: HashSet::new(),
                locked: HashSet::new(),
                blind: HashSet::new(),
                deaf: HashSet::new(),
                ai_leaders: HashSet::new(),
                ai_leader_enemies: HashMap::new(),
                ai_subpacks: HashMap::new(),
                ai_subpack_goals: HashMap::new(),
                ai_subpack_combat: HashMap::new(),
                ai_goals: HashMap::new(),
                ai_done_goals: HashSet::new(),
                ai_patrol: HashMap::new(),
                entity_scripts: HashMap::new(),
                cutscene: false,
                cutscene_start_ms: 0,
                cutscene_cam_pos: Vec::new(),
                cutscene_cam_target: Vec::new(),
                cutscene_fov: None,
                script_cam_pos: None,
                script_cam_view: None,
                zoom_lerp: None,
                show_hud_in_cutscene: true,
                hud_flags: HashMap::new(),
                sound_oneshots: Vec::new(),
            oneshot_src: Vec::new(),
                doors: HashMap::new(),
                positions: HashMap::new(),
                debug: Vec::new(),
                log: Vec::new(),
                noops: HashMap::new(),
                noops_order: Vec::new(),
                run_requests: Vec::new(),
                next_level: None,
                level_completed: false,
                max_score: None,
                difficulty: 1,
                score_points: 0,
                score_kills: 0,
                score_executions: 0,
                score_env_executions: 0,
                score_time_bonus: 0,
                score_rating: None,
                score_events: Vec::new(),
                evidence: Vec::new(),
                score_screen: None,
                mover_start_ms: 0,
                mover_end_ms: 0,
                mover_entity: String::new(),
                mover_from: [0.0; 3],
                mover_target: None,
                deactivated_saves: Vec::new(),
                script_removed: false,
                script_killed: false,
                player_known: true,
                execution_in_progress: false,
                entity: String::new(),
                script: String::new(),
                entry: String::new(),
            },
        };
        ScriptEngine {
            mls,
            host,
            level: HashMap::new(),
            instances: Vec::new(),
            missing: Vec::new(),
            max_depth: 4,
            max_instances: 64,
            max_steps: 200_000,
            quantum: 2000,
            fast_forward_ms: 60_000,
            sched_log: Vec::new(),
            last: SchedStats::default(),
            tasks: Vec::new(),
        }
    }

    /// Script chunk index by entity name or chunk name (case-insensitive).
    pub fn find_script(&self, name: &str) -> Option<usize> {
        self.mls
            .scripts
            .iter()
            .position(|s| s.entity.eq_ignore_ascii_case(name))
            .or_else(|| self.mls.scripts.iter().position(|s| s.name.eq_ignore_ascii_case(name)))
    }

    /// Entry function name as written in the script chunk (case-insensitive).
    pub fn find_entry(&self, si: usize, entry: &str) -> Option<String> {
        self.mls.scripts[si]
            .funcs
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(entry))
            .map(|f| f.name.clone())
    }

    /// Number of instances currently in the `waiting` state.
    pub fn waiting_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.state == TaskState::Waiting).count()
    }

    fn active_tasks(&self) -> usize {
        self.tasks.iter().filter(|t| t.state != TaskState::Finished).count()
    }

    fn new_task(&mut self, si: usize, entry_name: &str, depth: u32, fresh: bool, persistent: Option<String>) -> Option<usize> {
        if self.active_tasks() >= self.max_instances {
            return None;
        }
        let mut vm = Vm::new(&self.mls.scripts[si]);
        let begun = vm.begin(entry_name, &mut self.host, fresh);
        let (state, outcome) = match begun {
            Ok(()) => (TaskState::Runnable, RunOutcome::default()),
            Err(e) => {
                vm.yield_kind = VmYield::Error;
                (TaskState::Finished, RunOutcome { error: Some(e), ..RunOutcome::default() })
            }
        };
        self.tasks.push(Task {
            vm,
            si,
            entry: entry_name.to_string(),
            depth,
            state,
            wake: None,
            wait_fp: 0,
            persistent,
            entity_override: None,
            outcome,
        });
        Some(self.tasks.len() - 1)
    }

    fn spawn_requests(&mut self, parent_depth: u32) {
        let requests = std::mem::take(&mut self.host.run_requests);
        for (target, func) in requests {
            if parent_depth >= self.max_depth || self.active_tasks() >= self.max_instances {
                break;
            }
            match self.find_script(&target) {
                Some(csi) if self.find_entry(csi, &func).is_some() => {
                    let d = parent_depth + 1;
                    let name = self.find_entry(csi, &func).unwrap_or(func);
                    self.new_task(csi, &name, d, true, None);
                }
                _ => self.missing.push((target, func)),
            }
        }
    }

    fn spawn_script(&mut self, si: usize, entry: &str, depth: u32) -> Option<usize> {
        let entry_name = self.find_entry(si, entry)?;
        self.new_task(si, &entry_name, depth, true, None)
    }

    fn run_turn(&mut self, idx: usize) {
        let out = {
            let Self { tasks, host, level, max_steps, quantum, mls, .. } = self;
            let t = &mut tasks[idx];
            // Each turn belongs to one instance: `this` must resolve to its
            // script entity even while other instances run between turns.
            let sc = &mls.scripts[t.si];
            host.entity = t
                .entity_override
                .clone()
                .unwrap_or_else(|| sc.entity.to_ascii_lowercase());
            host.script = sc.name.clone();
            host.entry = t.entry.clone();
            // The levelscript addresses the shared level variables through its
            // own header memory; mirror them into the shared `level` map so
            // its `lLevelState` is the same variable other scripts see.
            let levelscript = t.si == 0 || sc.name.eq_ignore_ascii_case("levelscript");
            if levelscript {
                for (off, v) in level.iter() {
                    t.vm.write_u32(1, *off, *v);
                }
            }
            // The step limit guards one turn against runaway loops; a task that
            // waits and resumes many times gets a fresh budget each turn while
            // the reported step count stays cumulative.
            let turn_limit = t.vm.steps + *max_steps;
            let out = t.vm.drive(host, level, turn_limit, *quantum, true);
            if levelscript {
                for sym in &sc.symbols {
                    if sym.offset != 0xFFFF_FFFF && sym.size == 4 && matches!(sym.vtype, 1 | 4 | 8) {
                        level.insert(sym.offset, t.vm.read_u32(1, sym.offset));
                    }
                }
            }
            out
        };
        let kind = self.tasks[idx].vm.yield_kind;
        let wake = self.tasks[idx].vm.sleep_until.take();
        let depth = self.tasks[idx].depth;
        self.tasks[idx].outcome = out;
        match kind {
            VmYield::Slept => {
                self.tasks[idx].state = TaskState::Waiting;
                self.tasks[idx].wake = wake;
            }
            VmYield::Quantum => {
                // stays runnable; the round progress check may put it in waiting
            }
            _ => {
                self.tasks[idx].state = TaskState::Finished;
                self.tasks[idx].wake = None;
            }
        }
        self.spawn_requests(depth);
    }

    fn world_fp(&self) -> u64 {
        let mut h = self.host.fingerprint();
        let mut l = 0u64;
        for (k, v) in &self.level {
            l = l.wrapping_add(((*k as u64) << 32) ^ (*v as u64));
        }
        mix(&mut h, l);
        mix(&mut h, self.tasks.len() as u64);
        h
    }

    fn wake_due(&mut self, fp: u64) {
        let now = self.host.time_ms;
        for t in self.tasks.iter_mut() {
            if t.state == TaskState::Waiting {
                let timer_due = t.wake.map(|w| w <= now).unwrap_or(false);
                let world_changed = t.wake.is_none() && t.wait_fp != fp;
                if timer_due || world_changed {
                    t.state = TaskState::Runnable;
                    t.wake = None;
                }
            }
        }
    }

    fn sync_instances(&mut self) {
        let mut v = Vec::with_capacity(self.tasks.len());
        for t in &self.tasks {
            let s = &self.mls.scripts[t.si];
            let state = if t.outcome.error.is_some() {
                "error"
            } else {
                match t.state {
                    TaskState::Finished => "finished",
                    TaskState::Waiting => "waiting",
                    TaskState::Runnable => "running",
                }
            };
            v.push(InstanceInfo {
                depth: t.depth,
                script: s.name.clone(),
                entity: s.entity.clone(),
                entry: t.entry.clone(),
                outcome: t.outcome.clone(),
                state,
            });
        }
        self.instances = v;
    }

    fn stats(&self, turns: u32) -> SchedStats {
        let finished = self
            .tasks
            .iter()
            .filter(|t| t.state == TaskState::Finished && t.outcome.error.is_none())
            .count();
        let errors = self.tasks.iter().filter(|t| t.outcome.error.is_some()).count();
        let waiting = self.tasks.iter().filter(|t| t.state == TaskState::Waiting).count();
        SchedStats { turns, finished, waiting, errors, total: self.tasks.len() }
    }

    fn drive_rounds(&mut self, horizon: Option<i64>, mut max_turns: u32) -> SchedStats {
        self.host.run_requests.clear();
        let mut turns = 0u32;
        let mut logged_waiting = false;
        loop {
            if max_turns == 0 {
                break;
            }
            let fp = self.world_fp();
            self.wake_due(fp);
            let runnable: Vec<usize> = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.state == TaskState::Runnable)
                .map(|(i, _)| i)
                .collect();
            if runnable.is_empty() {
                // Nothing can run now: in fast-forward mode move the virtual
                // clock to the next wake time within the horizon.
                let mut moved = false;
                if let Some(h) = horizon {
                    let next = self
                        .tasks
                        .iter()
                        .filter(|t| t.state == TaskState::Waiting)
                        .filter_map(|t| t.wake)
                        .filter(|w| *w <= h)
                        .min();
                    if let Some(w) = next {
                        if w > self.host.time_ms {
                            self.host.time_ms = w;
                        }
                        self.wake_due(self.world_fp());
                        if self.tasks.iter().any(|t| t.state == TaskState::Runnable) {
                            moved = true;
                        }
                    }
                }
                if moved {
                    continue;
                }
                break;
            }
            let fp_before = fp;
            let mut did = false;
            for idx in runnable {
                if max_turns == 0 {
                    break;
                }
                did = true;
                self.run_turn(idx);
                max_turns -= 1;
                turns += 1;
            }
            if !did {
                break;
            }
            let fp_after = self.world_fp();
            if fp_after == fp_before {
                // No instance changed the world in this round: instances that
                // used their quantum without sleeping are spinning on a
                // condition that did not change -> waiting for the world.
                let mut newly = 0usize;
                for t in self.tasks.iter_mut() {
                    if t.state == TaskState::Runnable {
                        t.state = TaskState::Waiting;
                        t.wake = None;
                        t.wait_fp = fp_after;
                        newly += 1;
                    }
                }
                if newly > 0 {
                    let line = format!(
                        "scheduler: {newly} instance(s) waiting for a world change at {} ms",
                        self.host.time_ms
                    );
                    self.sched_log.push(line);
                    logged_waiting = true;
                }
            }
        }
        let _ = logged_waiting;
        self.sync_instances();
        let new = self.stats(turns);
        let changed = new.finished != self.last.finished
            || new.waiting != self.last.waiting
            || new.errors != self.last.errors
            || new.total != self.last.total;
        self.last = new;
        if turns > 0 && changed && (new.waiting > 0 || new.finished > 0 || new.errors > 0) {
            let line = format!(
                "scheduler: {} waiting, {} finished, {} error(s), {} instances (time {} ms)",
                new.waiting, new.finished, new.errors, new.total, self.host.time_ms
            );
            self.sched_log.push(line);
        }
        new
    }

    /// Run runnable instances cooperatively. When nothing can run, the virtual
    /// clock moves to the next `Sleep` wake time up to `horizon_ms` (absolute
    /// virtual time). Instances that spin on an unchanged world stop in the
    /// `waiting` state (not an error). Returns the scheduler stats.
    pub fn run_until(&mut self, horizon_ms: i64, max_turns: u32) -> SchedStats {
        self.drive_rounds(Some(horizon_ms), max_turns)
    }

    /// Advance the virtual clock by `dt_ms` and run the waiting instances
    /// whose time or world condition is ready (bounded pass for the game loop).
    pub fn tick(&mut self, dt_ms: i64) -> SchedStats {
        if dt_ms > 0 {
            self.host.time_ms += dt_ms;
        }
        self.drive_rounds(None, 400)
    }

    /// Start `entry` of script chunk `si` as a new instance and run the engine
    /// up to `fast_forward_ms` of virtual time. Returns the outcome of the new
    /// instance (finished, waiting, or error).
    pub fn run_index(&mut self, si: usize, entry: &str, depth: u32) -> RunOutcome {
        let entity = self.mls.scripts[si].entity.clone();
        let Some(entry_name) = self.find_entry(si, entry) else {
            return RunOutcome {
                error: Some(format!("entry {entry:?} not found in script {entity}")),
                ..RunOutcome::default()
            };
        };
        let Some(idx) = self.new_task(si, &entry_name, depth, true, None) else {
            return RunOutcome { error: Some("instance limit".into()), ..RunOutcome::default() };
        };
        let horizon = self.host.time_ms + self.fast_forward_ms;
        self.drive_rounds(Some(horizon), 20_000);
        self.tasks[idx].outcome.clone()
    }

    /// Start a script by entity/chunk name and entry function (fresh instance).
    pub fn run(&mut self, selector: &str, entry: &str) -> Option<RunOutcome> {
        let si = self.find_script(selector)?;
        Some(self.run_index(si, entry, 0))
    }

    /// Create a new script instance task (fresh Vm) without running it yet.
    /// Call `run_until` or `tick` afterwards to run it.
    pub fn spawn(&mut self, selector: &str, entry: &str) -> Option<usize> {
        let si = self.find_script(selector)?;
        let entry_name = self.find_entry(si, entry)?;
        self.new_task(si, &entry_name, 0, true, None)
    }

    /// Run an event on the persistent instance of a script chunk (created on
    /// first use): script variables written by `OnCreate` stay for the next
    /// events. If the instance already finished its previous function a new
    /// one starts; if it is still waiting, the call does nothing now.
    pub fn run_on(&mut self, selector: &str, entry: &str) -> Option<RunOutcome> {
        let si = self.find_script(selector)?;
        let entity = self.mls.scripts[si].entity.clone();
        let Some(entry_name) = self.find_entry(si, entry) else {
            return Some(RunOutcome {
                error: Some(format!("entry {entry:?} not found in script {entity}")),
                ..RunOutcome::default()
            });
        };
        let key = entity.to_ascii_lowercase();
        let existing = self.tasks.iter().position(|t| t.persistent.as_deref() == Some(key.as_str()));
        let idx = match existing {
            Some(i) => {
                if self.tasks[i].state != TaskState::Finished {
                    return Some(self.tasks[i].outcome.clone());
                }
                let begun = {
                    let Self { tasks, host, .. } = self;
                    tasks[i].vm.begin(&entry_name, host, false)
                };
                if let Err(e) = begun {
                    self.tasks[i].outcome = RunOutcome { error: Some(e), ..Default::default() };
                    self.tasks[i].state = TaskState::Finished;
                    self.sync_instances();
                    return Some(self.tasks[i].outcome.clone());
                }
                self.tasks[i].entry = entry_name;
                self.tasks[i].state = TaskState::Runnable;
                self.tasks[i].wake = None;
                self.tasks[i].wait_fp = 0;
                self.tasks[i].outcome = RunOutcome::default();
                i
            }
            None => match self.new_task(si, &entry_name, 0, true, Some(key)) {
                Some(i) => i,
                None => return Some(RunOutcome { error: Some("instance limit".into()), ..RunOutcome::default() }),
            },
        };
        self.drive_rounds(None, 500);
        Some(self.tasks[idx].outcome.clone())
    }

    /// Run an event on a per-object instance of a script chunk. Several level
    /// objects can share one chunk (A02: every trigger uses `genTrigger`), each
    /// with its own variables and `this` / GetEntityName(this) = object name.
    pub fn run_trigger(&mut self, selector: &str, entry: &str, object: &str) -> Option<RunOutcome> {
        let si = self.find_script(selector)?;
        let script_entity = self.mls.scripts[si].entity.clone();
        let Some(entry_name) = self.find_entry(si, entry) else {
            return Some(RunOutcome {
                error: Some(format!("entry {entry:?} not found in script {script_entity}")),
                ..RunOutcome::default()
            });
        };
        // Keep the original case for `this`/GetEntityName: scripts compare
        // `self = 'tClimbTut'` with case-sensitive strings. The task key stays
        // lower-case.
        let obj_key = object.to_ascii_lowercase();
        let key = if script_entity.eq_ignore_ascii_case(object) {
            script_entity.to_ascii_lowercase()
        } else {
            format!("{}@{}", script_entity.to_ascii_lowercase(), obj_key)
        };
        let existing = self.tasks.iter().position(|t| t.persistent.as_deref() == Some(key.as_str()));
        let idx = match existing {
            Some(i) => {
                if self.tasks[i].state != TaskState::Finished {
                    return Some(self.tasks[i].outcome.clone());
                }
                let begun = {
                    let Self { tasks, host, .. } = self;
                    tasks[i].vm.begin(&entry_name, host, false)
                };
                if let Err(e) = begun {
                    self.tasks[i].outcome = RunOutcome { error: Some(e), ..Default::default() };
                    self.tasks[i].state = TaskState::Finished;
                    self.sync_instances();
                    return Some(self.tasks[i].outcome.clone());
                }
                self.tasks[i].entry = entry_name;
                self.tasks[i].state = TaskState::Runnable;
                self.tasks[i].wake = None;
                self.tasks[i].wait_fp = 0;
                self.tasks[i].outcome = RunOutcome::default();
                i
            }
            None => match self.new_task(si, &entry_name, 0, true, Some(key)) {
                Some(i) => {
                    self.tasks[i].entity_override = Some(object.to_string());
                    i
                }
                None => return Some(RunOutcome { error: Some("instance limit".into()), ..RunOutcome::default() }),
            },
        };
        self.drive_rounds(None, 500);
        Some(self.tasks[idx].outcome.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mls::{MlsFile, MlsFunction};

    fn load_a01() -> Option<MlsFile> {
        let raw = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/A01_Escape_Asylum.mls").ok()?;
        Some(MlsFile::parse(&raw).expect("A01 mls"))
    }

    fn run_script<'a>(
        mls: &'a MlsFile,
        name: &str,
        entry: &str,
        setup: impl FnOnce(&mut GameHost),
    ) -> (RunOutcome, GameHost) {
        let s = mls.scripts.iter().find(|s| s.name == name).expect("script");
        let mut host = GameHost::new(s);
        setup(&mut host);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run(entry, &mut host, &mut level, 200_000);
        (out, host)
    }

    #[test]
    fn runs_tsyringeremind_until_finished() {
        let Some(mls) = load_a01() else { return };
        // The previous reminder speech ends at t=250 ms; the player has no syringe.
        let (out, host) = run_script(&mls, "tsyringeremind", "onentertrigger", |h| {
            h.speech_done_ms = 250;
        });
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        // while NOT IsFrisbeeSpeechCompleted do Sleep(100): 3 sleeps -> 300 ms.
        assert_eq!(host.time_ms, 300, "time passed");
        // Without syringes IsNamedItemInInventory returns -1, so the reminder
        // speech is played: FrisbeeSpeechPlay('SRE2', 75, 25).
        assert_eq!(host.speeches, vec![("SRE2".to_string(), 75, 25)]);
        // WriteDebug('DESTROYING REMINDER').
        assert!(host.debug.iter().any(|d| d == "DESTROYING REMINDER"), "{:?}", host.debug);
        // DestroyEntity(this).
        assert!(host.destroyed.iter().any(|d| d == "triggersyringeremind"), "{:?}", host.destroyed);
        assert!(host.noops.is_empty(), "unexpected no-ops: {:?}", host.noops);
    }

    #[test]
    fn runs_tsyringeremind_with_syringe_plays_speech() {
        let Some(mls) = load_a01() else { return };
        let (out, host) = run_script(&mls, "tsyringeremind", "onentertrigger", |h| {
            h.speech_done_ms = 100;
            h.syringes = 1;
        });
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        assert_eq!(host.time_ms, 100);
        // IsNamedItemInInventory(player, CT_SYRINGE) is 1 with a syringe, not
        // -1, so the reminder speech is skipped.
        assert!(host.speeches.is_empty(), "{:?}", host.speeches);
        assert!(host.destroyed.iter().any(|d| d == "triggersyringeremind"));
    }

    #[test]
    fn runs_trigger_script_goal_text_and_sleeps() {
        let Some(mls) = load_a01() else { return };
        // chunks[24] = "entityscript" / triggerexectutfinal.
        let s = &mls.scripts[24];
        assert_eq!(s.entity, "triggerexectutfinal");
        let mut host = GameHost::new(s);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run("onentertrigger", &mut host, &mut level, 100_000);
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        // SetLevelGoal('GOAL5'); DisplayGameText('NEX4'); DisplayGameText('NEX1');
        assert_eq!(host.goals, vec!["GOAL5".to_string()]);
        let texts: Vec<&str> = host.texts.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts, vec!["NEX4", "NEX1"]);
        // Two while loops wait for each 1500 ms text to expire.
        assert_eq!(host.time_ms, 3000, "time passed");
        assert!(host.script_removed);
        assert!(host.speeches.is_empty());
        assert!(host.noops.is_empty(), "unexpected no-ops: {:?}", host.noops);
    }

    #[test]
    fn runs_daftvisionchecka_focus() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "daftvisionchecka").expect("script");
        let mut host = GameHost::new(s);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run("onfocus", &mut host, &mut level, 10_000);
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished);
        assert_eq!(host.goals, vec!["GOAL9".to_string()]);
        assert_eq!(host.texts.len(), 1);
        assert_eq!(host.texts[0].1, "LIFT3");
        assert!(host.script_removed);
        assert!(host.noops.is_empty(), "{:?}", host.noops);
    }

    #[test]
    fn runs_levelscript_start_of_level_state_switch() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run("onlevelstateswitch", &mut host, &mut level, 500_000);
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        // StartOfLevel case: goals GOAL1, GOAL4, GOAL1A; tutorial text MOVE1;
        // intro speeches LEO31 and LEO32; waits for the fake audio stream.
        assert_eq!(host.goals, vec!["GOAL1".to_string(), "GOAL4".to_string(), "GOAL1A".to_string()]);
        assert!(host.texts.iter().any(|(_, t)| t == "MOVE1"), "{:?}", host.texts);
        let sp: Vec<&str> = host.speeches.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(sp, vec!["LEO31", "LEO32"]);
        assert!(host.time_ms >= 3000, "time passed: {}", host.time_ms);
        assert!(host.debug.iter().any(|d| d == "Intro has finished"), "{:?}", host.debug);
        // Only the unimplemented trigger/unknown ids are skipped (no-ops).
        assert!(
            host.noops.keys().all(|k| k.starts_with("cmd_0x") || k == "CreateBoxTrigger"),
            "unexpected no-ops: {:?}",
            host.noops
        );
    }

    #[test]
    fn runs_levelscript_oncreate_on_fake_state() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run("oncreate", &mut host, &mut level, 200_000);
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        // OnCreate sets the next level and the score limit.
        assert_eq!(host.next_level.as_deref(), Some("A02_The_Old_House"));
        assert_eq!(host.max_score, Some(45));
        // InitAI sets AIInited := TRUE in the script header memory.
        let ai_inited = vm.read_u32(1, 0x1798);
        assert_eq!(ai_inited, 1, "AIInited header var");
        assert!(host.debug.iter().any(|d| d.contains("OnCreate")), "{:?}", host.debug);
        // OnCreate locks the asylum doors and closes the gates through the VM.
        assert!(host.locked.contains("gate02(sd)"), "locked: {:?}", host.locked);
        assert!(host.locked.contains("asylum_doora_sl(d)"), "locked: {:?}", host.locked);
        assert!(host.doors.contains_key("gate01(sd)"), "doors: {:?}", host.doors);
    }

    #[test]
    fn ai_blind_deaf_and_lock_commands_change_host_state() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut w = Vec::new();
        host.call(0x171, "AIMakeEntityBlind", &[Val::Str("wackyrunner(hunter)".into()), Val::num(1)], &mut w);
        host.call(0x172, "AIMakeEntityDeaf", &[Val::Str("sobbingwoman(hunter)".into()), Val::num(1)], &mut w);
        assert!(host.blind.contains("wackyrunner(hunter)"));
        assert!(host.deaf.contains("sobbingwoman(hunter)"));
        host.call(0x171, "AIMakeEntityBlind", &[Val::Str("wackyrunner(hunter)".into()), Val::num(0)], &mut w);
        assert!(!host.blind.contains("wackyrunner(hunter)"));
        host.call(0x97, "SetDoorState", &[Val::Str("gate01(sd)".into()), Val::num(1)], &mut w);
        assert_eq!(host.doors.get("gate01(sd)"), Some(&1));
        host.call(0x98, "LockEntity", &[Val::Str("gate01(sd)".into())], &mut w);
        assert!(host.locked.contains("gate01(sd)"));
        host.call(0x99, "UnLockEntity", &[Val::Str("gate01(sd)".into())], &mut w);
        assert!(!host.locked.contains("gate01(sd)"));
    }

    #[test]
    fn a01_start_of_level_fills_ai_model() {
        let Some(mls) = load_a01() else { return };
        let mut eng = ScriptEngine::new(&mls);
        eng.max_steps = 500_000;
        let out = eng.run("levelscript", "oncreate").expect("oncreate");
        assert_eq!(out.error, None, "{out:?}");
        let h = &eng.host;
        assert!(h.ai_leaders.contains("leader(leader)"), "leaders {:?}", h.ai_leaders);
        assert!(h.ai_leaders.contains("leader2(leader)"));
        assert!(h.ai_leader_enemies.get("leader(leader)").map_or(false, |v| v.contains(&"player(player)".to_string())));
        // InitAI defined the hunt-player goal and assigned it to the subpacks.
        let g = h.ai_goals.get("goalhuntplayer").expect("goalHuntPlayer defined");
        assert_eq!(g.kind, AiGoalKind::HuntEnemy);
        assert_eq!(g.entity, "player(player)");
        assert!(h.ai_subpack_has_goal("leader(leader)", "substealthtut1", "goalhuntplayer"));
        // The Init script of StealthTut(hunter) put it in subStealthTut1 with its
        // idle patrol path, so the play loop can drive it from the script.
        let sp = h.ai_hunter_subpacks("stealthtut(hunter)");
        assert!(sp.contains(&"leader(leader)|substealthtut1".to_string()), "subpacks {sp:?}");
        let goals = h.ai_goals_for("stealthtut(hunter)");
        assert!(goals.iter().any(|g| g.kind == AiGoalKind::HuntEnemy && g.entity == "player(player)"), "goals {goals:?}");
        // StealthTutTwo's Init sets the idle patrol path from the script.
        let sp2 = h.ai_hunter_subpacks("stealthtuttwo(hunter)");
        assert!(sp2.contains(&"leader(leader)|substealthtut2".to_string()), "subpacks {sp2:?}");
        let pat = h.ai_patrol_for("stealthtuttwo(hunter)").expect("patrol from script");
        assert_eq!(pat.path, "pathstealthtwo", "patrol {pat:?}");
        // AIIsGoalNameInSubpack reads the model; completing a goal removes it.
        let mut w = Vec::new();
        let find = |host: &mut GameHost, goal: &str| -> i32 {
            let mut w = Vec::new();
            match host.call(0, "AIIsGoalNameInSubpack", &[Val::Str("leader(leader)".into()), Val::Str("substealthtut1".into()), Val::Str(goal.into())], &mut w) {
                Val::Num(n) => n as i32,
                _ => -1,
            }
        };
        assert_eq!(find(&mut eng.host, "goalHuntPlayer"), 1);
        assert_eq!(find(&mut eng.host, "gStealthOne"), 0);
        // Add a goto goal to the subpack, then complete it.
        let host = &mut eng.host;
        host.call(0, "AIDefineGoalGotoNode", &[Val::Str("gTest".into()), Val::Str("StealthTut(hunter)".into()), Val::num(1), Val::Str("STEALTHONE".into()), Val::num(2), Val::num(1)], &mut w);
        host.call(0, "AIAddGoalForSubpack", &[Val::Str("leader(leader)".into()), Val::Str("subStealthTut1".into()), Val::Str("gTest".into())], &mut w);
        assert!(host.ai_subpack_has_goal("leader(leader)", "substealthtut1", "gTest"));
        assert!(host.ai_goals_for("stealthtut(hunter)").iter().any(|g| g.name == "gtest" && g.kind == AiGoalKind::GotoNode));
        assert!(host.ai_complete_goal("gTest"));
        assert!(!host.ai_subpack_has_goal("leader(leader)", "substealthtut1", "gTest"));
        assert!(!host.ai_goals_for("stealthtut(hunter)").iter().any(|g| g.name == "gtest"));
    }

    #[test]
    fn cutscene_audio_and_hud_commands_change_host_state() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut w = Vec::new();
        assert_eq!(host.call(0, "IsCutSceneInProgress", &[], &mut w).as_i32(), 0);
        host.call(0, "CutSceneStart", &[], &mut w);
        assert!(host.cutscene);
        assert_eq!(host.call(0, "IsCutSceneInProgress", &[], &mut w).as_i32(), 1);
        let fl = |x: f32| Val::Num(x.to_bits());
        host.call(0, "CutSceneCameraSetPos", &[fl(0.0), fl(-10.0), fl(20.0), fl(30.0)], &mut w);
        host.call(0, "CutSceneCameraSetPos", &[fl(5.0), fl(-14.0), fl(22.0), fl(38.0)], &mut w);
        host.call(0, "CutSceneCameraSetTarget", &[fl(0.0), fl(-11.0), fl(21.0), fl(10.0)], &mut w);
        host.call(0, "CutSceneCameraSetFOV", &[fl(0.0), fl(55.0)], &mut w);
        assert_eq!(host.cutscene_cam_pos.len(), 2);
        assert_eq!(host.cutscene_cam_pos[1].1, [-14.0, 22.0, 38.0]);
        assert_eq!(host.cutscene_cam_target.len(), 1);
        assert_eq!(host.cutscene_fov, Some(55.0));
        host.call(0, "CutSceneEnd", &[Val::num(0)], &mut w);
        assert!(!host.cutscene);
        host.call(0, "SetShowHudInCutscene", &[Val::num(0)], &mut w);
        assert!(!host.show_hud_in_cutscene);
        host.call(0, "ToggleHudFlag", &[Val::num(2), Val::num(1)], &mut w);
        assert_eq!(host.hud_flags.get(&2), Some(&true));
        // Audio: stream commands mark the stream and completion is time based.
        host.call(0, "PlayScriptAudioStreamFromPosAuto", &[Val::Str("LGHTN1".into()), Val::num(100), Val::Ptr { space: 0, kind: 0, off: 0 }, Val::num(40)], &mut w);
        assert!(host.streams.iter().any(|x| x == "lghtn1" || x == "LGHTN1"), "streams {:?}", host.streams);
        assert_eq!(host.call(0, "IsScriptAudioStreamCompleted", &[], &mut w).as_i32(), 0);
        host.time_ms += host.stream_ms + 1;
        assert_eq!(host.call(0, "IsScriptAudioStreamCompleted", &[], &mut w).as_i32(), 1);
        host.call(0, "PlayAudioOneShotFromEntity", &[Val::Str("StealthTut(hunter)".into()), Val::Str("LEVEL".into()), Val::Str("INMATE2".into()), Val::num(50), Val::num(40)], &mut w);
        assert!(host.sound_oneshots.iter().any(|x| x.eq_ignore_ascii_case("inmate2")), "oneshots {:?}", host.sound_oneshots);
    }

    #[test]
    fn camera_level_transition_and_scoring_commands_change_host_state() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut w = Vec::new();
        let fl = |x: f32| Val::Num(x.to_bits());
        let pos = Val::Ptr { space: 2, kind: 0, off: 0x40 };
        let view = Val::Ptr { space: 2, kind: 0, off: 0x50 };
        host.call(0, "SetVector", &[pos.clone(), fl(-43.2184), fl(3.1142), fl(27.7275)], &mut w);
        host.call(0, "SetCameraPosition", &[pos.clone()], &mut w);
        host.call(0, "SetVector", &[view.clone(), fl(-0.970187), fl(-0.235141), fl(-0.0586975)], &mut w);
        host.call(0, "SetCameraView", &[view.clone()], &mut w);
        host.call(0, "SetZoomLerp", &[fl(0.814214), fl(0.814214), fl(0.1)], &mut w);
        let cp = host.script_cam_pos.expect("camera position");
        assert!((cp[0] + 43.2184).abs() < 1e-3 && (cp[1] - 3.1142).abs() < 1e-3 && (cp[2] - 27.7275).abs() < 1e-3, "{cp:?}");
        let cv = host.script_cam_view.expect("camera view");
        assert!((cv[0] + 0.970187).abs() < 1e-4 && (cv[1] + 0.235141).abs() < 1e-4, "{cv:?}");
        let z = host.zoom_lerp.expect("zoom lerp");
        assert!((z.0 - 0.814214).abs() < 1e-4 && (z.2 - 0.1).abs() < 1e-4, "{z:?}");
        assert!(!host.noops.contains_key("SetCameraPosition"), "{:?}", host.noops);
        // Difficulty and scoring/evidence.
        host.difficulty = 2;
        assert_eq!(host.call(0, "GetDifficultyLevel", &[], &mut w).as_i32(), 2);
        host.call(0, "SetMaxScoreForLevel", &[Val::num(45)], &mut w);
        assert_eq!(host.award_execution("sobbingwoman(hunter)", 3, false), 8);
        assert_eq!(host.award_execution("guard(hunter)", 1, true), 7);
        assert!(host.add_evidence("witness", "guard(hunter)"));
        assert!(!host.add_evidence("witness", "guard(hunter)"));
        assert_eq!(host.score_executions, 2);
        assert_eq!(host.score_env_executions, 1);
        assert_eq!(host.score_points, 8 + 7 - 2);
        assert_eq!(host.evidence.len(), 1);
        // SetNextLevelByName + SetLevelCompleted: next level, rating and screen.
        host.call(0, "SetNextLevelByName", &[Val::Str("A02_The_Old_House".into())], &mut w);
        assert_eq!(host.next_level.as_deref(), Some("A02_The_Old_House"));
        assert_eq!(host.call(0, "SetLevelCompleted", &[], &mut w).as_i32(), 1);
        assert!(host.level_completed);
        let screen = host.score_screen.clone().expect("score screen");
        assert!(screen.contains("FINAL SCORE 18/45"), "{screen}");
        assert!(screen.contains("rating 2/5"), "{screen}");
        assert_eq!(host.score_rating, Some(2));
    }

    #[test]
    fn mover_state_runs_forward_then_stops() {
        let Some(mls) = load_a01() else { return };
        let s = mls.scripts.iter().find(|s| s.name == "levelscript").expect("levelscript");
        let mut host = GameHost::new(s);
        let mut w = Vec::new();
        host.time_ms = 1000;
        assert_eq!(host.call(0, "GetMoverState", &[Val::num(1)], &mut w).as_i32(), 0);
        host.call(0, "MoveMoverToIdlePosition", &[Val::num(1)], &mut w);
        assert_eq!(host.call(0, "GetMoverState", &[Val::num(1)], &mut w).as_i32(), 0);
        host.time_ms = 1100;
        assert_eq!(host.call(0, "GetMoverState", &[Val::num(1)], &mut w).as_i32(), 1);
        host.time_ms = 2300;
        assert_eq!(host.call(0, "GetMoverState", &[Val::num(1)], &mut w).as_i32(), 0);
    }

    /// Build a one-function synthetic script (`main` at offset 0).
    fn mini(words: &[u32], data: &[u8]) -> &'static MlsScript {
        let mut code = Vec::new();
        for w in words {
            code.extend_from_slice(&w.to_le_bytes());
        }
        Box::leak(Box::new(MlsScript {
            name: "mini".into(),
            functions: vec!["main".into()],
            funcs: vec![MlsFunction { name: "main".into(), params_size: 0, code_offset: 0 }],
            code_size: code.len(),
            data_size: data.len(),
            code,
            data: data.to_vec(),
            smem: vec![],
            dmem: vec![],
            source: None,
            line_map: vec![],
            strings: vec![],
            symbols: vec![],
            entity: "mini_ent".into(),
        }))
    }

    fn run_mini(words: &[u32], data: &[u8]) -> (GameHost, HashMap<u32, u32>, RunOutcome) {
        let s = mini(words, data);
        let mut host = GameHost::new(s);
        let mut level = HashMap::new();
        let mut vm = Vm::new(s);
        let out = vm.run("main", &mut host, &mut level, 10_000);
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished, "{out:?}");
        (host, level, out)
    }

    const START: [u32; 5] = [0x10, 0x0A, 0x11, 0x0A, 0x09];
    const END: [u32; 7] = [0x11, 0x09, 0x0A, 0x0F, 0x0A, 0x3B, 0x00];

    #[test]
    fn game_vars_write_and_read() {
        // gv[0x34] := 42; level[0x56] := gv[0x34]; level[0x57] := gv[0x77] (unset -> 0)
        let words: Vec<u32> = [
            &START[..],
            &[0x12, 1, 42],
            &[0x1D, 1, 0x34, 4],
            &[0x1E, 0x34, 4, 1],
            &[0x1A, 1, 0x56, 4],
            &[0x1E, 0x77, 4, 1],
            &[0x1A, 1, 0x57, 4],
            &END[..],
        ]
        .concat();
        let (host, level, _) = run_mini(&words, &[]);
        assert_eq!(host.game_vars.get(&0x34), Some(&42));
        assert_eq!(level.get(&0x56), Some(&42));
        assert_eq!(level.get(&0x57), Some(&0));
    }

    #[test]
    fn for_loop_counts_from_one_to_limit_inclusive() {
        // var +8 = 1; for var +8 := 1 to 3 do var +4 := var +4 + 1;
        // level[0x60] := var +4  (expect 3 iterations)
        // word indexes: 0 start, 5 push 1, 8 store +8, head=12, body=26, exit=47
        let words: Vec<u32> = [
            &START[..],                                               // 0..5
            &[0x12, 1, 1],                                            // 5
            &[0x15, 4, 8, 1],                                         // 8
            &[0x12, 1, 3],                                            // 12 head: push limit 3
            &[0x13, 2, 4, 8],                                         // 15 load counter
            &[0x23, 1, 2],                                            // 19 for compare
            &[0x41, 26 * 4],                                          // 22 -> body
            &[0x3C, 47 * 4],                                          // 24 -> exit
            &[0x13, 1, 4, 4],                                         // 26 body: load var +4
            &[0x12, 1, 1],                                            // 30
            &[0x0F, 4],                                               // 33
            &[0x31, 1, 4],                                            // 35 add int
            &[0x15, 4, 4, 1],                                         // 38 store var +4
            &[0x2F, 4, 4],                                            // 42 step (var +8 = 4+4)
            &[0x3C, 12 * 4],                                          // 45 -> head
            &[0x30, 4, 4],                                            // 47 exit marker
            &[0x13, 1, 4, 4],                                         // 50
            &[0x1A, 1, 0x60, 4],                                      // 54
            &END[..],                                                 // 58..65
        ]
        .concat();
        assert_eq!(words.len(), 65);
        let (_, level, _) = run_mini(&words, &[]);
        assert_eq!(level.get(&0x60), Some(&3), "for 1..3 must run 3 times");
    }

    #[test]
    fn level_var_loop_step_2d_2e() {
        // level[0x200] := 0; 2D 04 00000200 x3; 2E 04 00000200
        let words: Vec<u32> = [
            &START[..],
            &[0x12, 1, 0],
            &[0x1A, 1, 0x200, 4],
            &[0x2D, 4, 0x200],
            &[0x2D, 4, 0x200],
            &[0x2D, 4, 0x200],
            &[0x2E, 4, 0x200],
            &END[..],
        ]
        .concat();
        let (_, level, _) = run_mini(&words, &[]);
        assert_eq!(level.get(&0x200), Some(&3));
    }

    #[test]
    fn randnum_and_round() {
        let mut w: Vec<u32> = START.to_vec();
        // four RandNum(100) calls stored in level vars +0x70..+0x7C
        for k in 0..4u32 {
            w.extend_from_slice(&[0x12, 1, 100, 0x10, 1, 0x69, 0x1A, 1, 0x70 + k * 4, 4]);
        }
        // RandNum(1) -> 0
        w.extend_from_slice(&[0x12, 1, 1, 0x10, 1, 0x69, 0x1A, 1, 0x80, 4]);
        // Round(2.6) -> 3 (float bits 0x40266666)
        w.extend_from_slice(&[0x12, 1, 0x4026_6666, 0x10, 1, 0x59, 0x1A, 1, 0x84, 4]);
        // Round(7) -> 7 (int argument)
        w.extend_from_slice(&[0x12, 1, 7, 0x10, 1, 0x59, 0x1A, 1, 0x88, 4]);
        w.extend_from_slice(&END);
        let (_, level, _) = run_mini(&w, &[]);
        let rolls: Vec<u32> = (0..4).map(|k| *level.get(&(0x70 + k * 4)).unwrap()).collect();
        assert!(rolls.iter().all(|v| *v < 100), "{rolls:?}");
        assert!(rolls.iter().collect::<HashSet<_>>().len() > 1, "not random: {rolls:?}");
        assert_eq!(level.get(&0x80), Some(&0));
        assert_eq!(level.get(&0x84), Some(&3));
        assert_eq!(level.get(&0x88), Some(&7));
    }

    #[test]
    fn level_var_string_write_and_stringcopy() {
        // data[0] = "hello"
        // StringCopy(level string +0x40, 'hello'): dst via 1C 04 40 20, src via DATA ptr.
        // Then `lvl := 'hello'` via 0x48 (src on eval, dst ptr + size in args).
        let words: Vec<u32> = [
            &START[..],
            &[0x1C, 4, 0x40, 0x20],
            &[0x12, 2, 32],
            &[0x10, 1],
            &[0x10, 2],
            &[0x21, 4, 1, 0],
            &[0x12, 2, 6],
            &[0x10, 1],
            &[0x10, 2],
            &[0x6D],
            &[0x21, 4, 1, 0],
            &[0x1C, 4, 0x50, 0x20],
            &[0x12, 3, 32],
            &[0x10, 4],
            &[0x10, 3],
            &[0x48],
            &END[..],
        ]
        .concat();
        let (host, _, _) = run_mini(&words, b"hello\0");
        assert_eq!(host.level_strings.get(&0x40).map(|s| s.as_str()), Some("hello"));
        assert_eq!(host.level_strings.get(&0x50).map(|s| s.as_str()), Some("hello"));
    }

    #[test]
    fn substr_stringcat_and_entity_scripts() {
        assert_eq!(returns_value("SubStr"), Some(false));
        assert_eq!(returns_value("StringCat"), Some(false));
        assert_eq!(returns_value("SetEntityScriptsFromEntity"), Some(false));

        let s = mini(&[], b"");
        let mut host = GameHost::new(s);
        let dst = |off| Val::StrRef { space: 4, kind: 4, off, size: 32, text: String::new() };

        // SubStr(level +0x40, 'Searchable01_(O)', 11, 6) -> "1_(O)"
        let mut w = Vec::new();
        host.call(
            0,
            "SubStr",
            &[
                dst(0x40),
                Val::Str("Searchable01_(O)".into()),
                Val::Num(11),
                Val::Num(6),
            ],
            &mut w,
        );
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].0, w[0].1, w[0].2), (4, 4, 0x40));
        assert_eq!(&w[0].3[..], b"1_(O)\0");

        // StringCat(level +0x50, 'TrigC', '1_(O)') -> "TrigC1_(O)"
        w.clear();
        host.call(
            0,
            "StringCat",
            &[
                dst(0x50),
                Val::Str("TrigC".into()),
                Val::Str("1_(O)".into()),
            ],
            &mut w,
        );
        assert_eq!(w.len(), 1);
        assert_eq!(&w[0].3[..], b"TrigC1_(O)\0");

        // Negative start / zero count -> empty string (NUL only).
        w.clear();
        host.call(
            0,
            "SubStr",
            &[
                dst(0x60),
                Val::Str("Searchable01_(O)".into()),
                Val::Num(u32::MAX), // -1 as i32
                Val::Num(6),
            ],
            &mut w,
        );
        assert_eq!(&w[0].3[..], b"\0");

        // SetEntityScriptsFromEntity('Trig1_(O)', 'TrigC1_(O)')
        w.clear();
        host.call(
            0,
            "SetEntityScriptsFromEntity",
            &[
                Val::Str("Trig1_(O)".into()),
                Val::Str("TrigC1_(O)".into()),
            ],
            &mut w,
        );
        assert_eq!(
            host.entity_scripts.get("trigc1_(o)").map(|s| s.as_str()),
            Some("trig1_(o)")
        );
    }

    #[test]
    fn box_trigger_and_new_command_ids() {
        // data[0] = "box1"
        let words: Vec<u32> = [
            &START[..],
            // SetVector(frame +0x10, 1, 2, 3)
            &[0x22, 4, 1, 0x10, 0x10, 1, 0x12, 1, 0x3F80_0000, 0x10, 1, 0x12, 1, 0x4000_0000, 0x10, 1,
              0x12, 1, 0x4040_0000, 0x10, 1, 0x184],
            // SetVector(frame +0x20, 5, 6, 7)
            &[0x22, 4, 1, 0x20, 0x10, 1, 0x12, 1, 0x40A0_0000, 0x10, 1, 0x12, 1, 0x40C0_0000, 0x10, 1,
              0x12, 1, 0x40E0_0000, 0x10, 1, 0x184],
            // CreateBoxTrigger(frame +0x10, frame +0x20, DATA[0] "box1")
            &[0x22, 4, 1, 0x10, 0x10, 1, 0x22, 4, 1, 0x20, 0x10, 1, 0x21, 4, 1, 0, 0x12, 2, 5, 0x10, 1,
              0x10, 2, 0x128],
            &[0x1A, 1, 0x70, 4],
            // SetCurrentLOD(this, 0); AIAddEntity(this); AIAddSubpackForLeader(this, 'box1', 0)
            &[0x12, 1, 0x49, 0x10, 1, 0x12, 1, 0, 0x10, 1, 0x12D],
            &[0x12, 1, 0x49, 0x10, 1, 0x14D],
            &[0x12, 1, 0x49, 0x10, 1, 0x21, 4, 1, 0, 0x12, 2, 5, 0x10, 1, 0x10, 2, 0x12, 1, 0, 0x10, 1, 0x150],
            &END[..],
        ]
        .concat();
        let (host, level, _) = run_mini(&words, b"box1\0");
        assert_eq!(host.box_triggers.len(), 1, "{:?}", host.box_triggers);
        let (name, min, max) = &host.box_triggers[0];
        assert_eq!(name, "box1");
        assert_eq!(*min, [1.0, 2.0, 3.0]);
        assert_eq!(*max, [5.0, 6.0, 7.0]);
        assert_ne!(*level.get(&0x70).unwrap_or(&0), 0, "trigger handle stored");
        assert!(host.noops.is_empty(), "unexpected no-ops: {:?}", host.noops);
    }

    #[test]
    fn triggerscript_keeps_state_between_events_and_starts_writhe() {
        // Script 48 (triggernearaloonie): OnCreate stores me := GetEntityName(this);
        // OnEnterTrigger calls RunScript(me, 'Writhe'). Writhe loops with
        // AIPlayCommunication(gLoonieName, ...) and sleep(RandNum(200) + 300).
        let Some(mls) = load_a01() else {
            eprintln!("A01 mls not found, test skipped");
            return;
        };
        let mut eng = ScriptEngine::new(&mls);
        eng.max_steps = 4_000;
        let out1 = eng.run_on("triggernearaloonie", "oncreate").expect("oncreate");
        assert!(out1.finished, "{:?}", out1);
        assert!(eng.host.debug.iter().any(|d| d.contains("OnCreate")), "{:?}", eng.host.debug);
        let ng = eng.host.goals.len();
        let out2 = eng.run_on("triggernearaloonie", "onentertrigger").expect("onentertrigger");
        assert_eq!(out2.error, None, "{:?}", out2);
        // The persistent instance kept `me` from OnCreate.
        assert!(
            eng.host.debug.iter().any(|d| d.contains("triggernearaloonie"))
                && eng.host.debug.iter().any(|d| d.contains("OnEnterTrigger")),
            "debug: {:?}",
            eng.host.debug
        );
        // RunScript(me, 'Writhe') started the Writhe function of the same chunk
        // as a separate child instance. Writhe loops with Sleep: it is waiting,
        // not an error, and it did not burn its step budget.
        let child = eng
            .instances
            .iter()
            .find(|i| i.depth == 1 && i.entry.eq_ignore_ascii_case("writhe"))
            .unwrap_or_else(|| panic!("no Writhe child: {:?}", eng.instances.iter().map(|i| format!("{}::{}", i.entity, i.entry)).collect::<Vec<_>>()));
        assert_eq!(child.entity.to_ascii_lowercase(), "triggernearaloonie");
        assert_eq!(child.state, "waiting", "{:?}", child.outcome);
        assert_eq!(child.outcome.error, None, "{:?}", child.outcome);
        assert!(!child.outcome.finished, "{:?}", child.outcome);
        assert!(child.outcome.steps > 0 && child.outcome.steps < 2_000, "{:?}", child.outcome);
        assert!(eng.missing.is_empty(), "missing: {:?}", eng.missing);
        assert_eq!(eng.host.goals.len(), ng);
        // A tick wakes it: it runs one more Sleep cycle and waits again.
        let steps_before = child.outcome.steps;
        eng.tick(1000);
        let after = eng
            .instances
            .iter()
            .find(|i| i.depth == 1 && i.entry.eq_ignore_ascii_case("writhe"))
            .unwrap();
        assert_eq!(after.state, "waiting");
        assert!(after.outcome.steps > steps_before, "{:?} -> {:?}", steps_before, after.outcome);
        assert!(eng.waiting_count() >= 1);
        assert!(eng.sched_log.iter().any(|l| l.contains("waiting")), "{:?}", eng.sched_log);
    }

    #[test]
    fn runscript_starts_real_child_instances() {
        let Some(mls) = load_a01() else { return };
        let mut eng = ScriptEngine::new(&mls);
        let out = eng.run("levelscript", "oncreate").expect("levelscript");
        assert_eq!(out.error, None, "{out:?}");
        assert!(out.finished);
        // levelscript::oncreate calls RunScript('A01_Escape_Asylum', 'OnLevelStateSwitch')
        // which starts a fresh levelscript instance; that one is the StartOfLevel
        // state and starts its own child scripts (Init scripts, BlinkRed, ...).
        let child = eng
            .instances
            .iter()
            .find(|i| i.depth == 1 && i.entry.eq_ignore_ascii_case("onlevelstateswitch"))
            .unwrap_or_else(|| panic!("no child instance: {:?}", eng.instances.iter().map(|i| format!("{}::{}", i.entity, i.entry)).collect::<Vec<_>>()));
        assert_eq!(child.entity, "a01_escape_asylum");
        assert_eq!(child.script, "levelscript");
        assert_eq!(child.outcome.error, None, "{:?}", child.outcome);
        assert!(child.outcome.finished, "{:?}", child.outcome);
        assert!(child.outcome.steps > 0);
        // The child shares the game state with the parent: it set the goals.
        assert!(eng.host.goals.contains(&"GOAL1".to_string()), "{:?}", eng.host.goals);
        assert!(eng.host.goals.contains(&"GOAL1A".to_string()), "{:?}", eng.host.goals);
        // Grandchildren started by the child's own RunScript requests.
        let grand: Vec<&str> = eng.instances.iter().filter(|i| i.depth == 2).map(|i| i.entry.as_str()).collect();
        assert!(grand.iter().any(|e| e.eq_ignore_ascii_case("init")), "grandchildren: {:?}", eng.instances.iter().map(|i| format!("{}::{}", i.entity, i.entry)).collect::<Vec<_>>());
        // The parent run's result is still there (next level from oncreate).
        assert_eq!(eng.host.next_level.as_deref(), Some("A02_The_Old_House"));
    }

    #[test]
    fn all_a01_chunks_have_no_unsupported_opcodes() {
        let Some(mls) = load_a01() else { return };
        let (mut finished, mut step_limited) = (0u32, 0u32);
        let mut errors: Vec<String> = Vec::new();
        let mut skipped: HashMap<String, u32> = HashMap::new();
        for s in &mls.scripts {
            let entry = ["oncreate", "onentertrigger", "init"]
                .iter()
                .find(|c| s.funcs.iter().any(|f| f.name.eq_ignore_ascii_case(c)))
                .map(|c| c.to_string())
                .unwrap_or_else(|| s.funcs.first().map(|f| f.name.clone()).unwrap_or_default());
            if entry.is_empty() {
                continue;
            }
            let mut host = GameHost::new(s);
            let mut level = HashMap::new();
            let mut vm = Vm::new(s);
            let out = vm.run(&entry, &mut host, &mut level, 200_000);
            if out.finished {
                finished += 1;
            } else if let Some(e) = &out.error {
                if e.starts_with("step limit") {
                    step_limited += 1;
                } else {
                    errors.push(format!("{}::{entry}: {e}", s.entity));
                }
            }
            for k in host.noops.keys() {
                *skipped.entry(k.clone()).or_insert(0) += 1;
            }
        }
        eprintln!("A01 all chunks: finished {finished}, step-limited {step_limited}, errors {}, skipped {:?}", errors.len(), skipped);
        assert!(errors.is_empty(), "unsupported code: {errors:#?}");
        assert_eq!(finished + step_limited, 98);
        // Every command called by the 98 chunks is known: no command skipped.
        assert!(skipped.is_empty(), "skipped commands: {skipped:?}");
    }

    fn mk_script(entity: &str, words: &[u32], data: &[u8]) -> MlsScript {
        let mut code = Vec::new();
        for w in words {
            code.extend_from_slice(&w.to_le_bytes());
        }
        MlsScript {
            name: entity.into(),
            functions: vec!["main".into()],
            funcs: vec![MlsFunction { name: "main".into(), params_size: 0, code_offset: 0 }],
            code_size: code.len(),
            data_size: data.len(),
            code,
            data: data.to_vec(),
            smem: vec![],
            dmem: vec![],
            source: None,
            line_map: vec![],
            strings: vec![],
            symbols: vec![],
            entity: entity.into(),
        }
    }

    fn mk_mls(scripts: Vec<MlsScript>) -> MlsFile {
        MlsFile {
            version: 3,
            scripts,
            goals: vec![],
            triggers: vec![],
            hunters: vec![],
            states: vec![],
            strings: 0,
        }
    }

    /// Push a string literal from DATA and make it an argument (StrRef).
    fn emit_lit(w: &mut Vec<u32>, off: u32, len: u32) {
        w.extend_from_slice(&[0x21, 4, 1, off, 0x12, 2, len, 0x10, 1, 0x10, 2]);
    }

    /// `while IsEntityAlive(GetEntity(name)) do <body>` head; returns the index
    /// of the `3F` target word to patch with the exit offset.
    fn emit_while_alive(w: &mut Vec<u32>, name_off: u32, name_len: u32) -> (usize, usize) {
        let head = w.len();
        emit_lit(w, name_off, name_len);
        w.push(0x77); // GetEntity
        w.extend_from_slice(&[0x10, 1]);
        w.push(0x1AA); // IsEntityAlive
        w.extend_from_slice(&[0x24, 1, 0]);
        let jump = w.len();
        w.extend_from_slice(&[0x3F, 0]); // patch -> exit
        (head, jump)
    }

    #[test]
    fn scheduler_two_scripts_wait_for_each_other_and_finish() {
        // A waits until 't1' is dead (B kills it), then kills 't2' and sets A_DONE.
        // B kills 't1', then waits until 't2' is dead (A kills it), sets B_DONE.
        // Both run as separate instances: each one needs the other to advance.
        let data = b"t1\0t2\0A_DONE\0B_DONE\0";
        let mut wa = START.to_vec();
        let (head, jump) = emit_while_alive(&mut wa, 0, 2);
        wa.extend_from_slice(&[0x12, 1, 50, 0x10, 1, 0x6A]); // Sleep(50)
        wa.extend_from_slice(&[0x3C, head as u32 * 4]);
        wa[jump + 1] = wa.len() as u32 * 4;
        emit_lit(&mut wa, 3, 2);
        wa.push(0x80); // KillEntity('t2')
        emit_lit(&mut wa, 6, 6);
        wa.push(0x241); // SetLevelGoal('A_DONE')
        wa.extend_from_slice(&END);

        let mut wb = START.to_vec();
        emit_lit(&mut wb, 0, 2);
        wb.push(0x80); // KillEntity('t1')
        let (head, jump) = emit_while_alive(&mut wb, 3, 2);
        wb.extend_from_slice(&[0x12, 1, 50, 0x10, 1, 0x6A]); // Sleep(50)
        wb.extend_from_slice(&[0x3C, head as u32 * 4]);
        wb[jump + 1] = wb.len() as u32 * 4;
        emit_lit(&mut wb, 13, 6);
        wb.push(0x241); // SetLevelGoal('B_DONE')
        wb.extend_from_slice(&END);

        let mls = mk_mls(vec![mk_script("a_waiter", &wa, data), mk_script("b_killer", &wb, data)]);
        let mut eng = ScriptEngine::new(&mls);
        assert!(eng.spawn("a_waiter", "main").is_some());
        assert!(eng.spawn("b_killer", "main").is_some());
        let st = eng.run_until(5_000, 2_000);
        assert_eq!(st.errors, 0, "{:?}", eng.sched_log);
        assert_eq!(st.finished, 2, "both must finish: {:?} {}", eng.instances.iter().map(|i| format!("{}:{}", i.entity, i.state)).collect::<Vec<_>>(), eng.sched_log.join(" | "));
        assert!(eng.instances.iter().all(|i| i.state == "finished"), "{:?}", eng.instances.iter().map(|i| i.state).collect::<Vec<_>>());
        assert!(eng.host.goals.contains(&"A_DONE".to_string()), "{:?}", eng.host.goals);
        assert!(eng.host.goals.contains(&"B_DONE".to_string()), "{:?}", eng.host.goals);
        assert!(eng.host.dead.contains("t1") && eng.host.dead.contains("t2"), "dead: {:?}", eng.host.dead);
        assert!(eng.host.time_ms >= 50, "virtual time advanced by Sleep: {}", eng.host.time_ms);
        assert_eq!(eng.waiting_count(), 0);
    }

    #[test]
    fn scheduler_while_alive_sleep_waits_for_world_change() {
        // while IsEntityAlive(GetEntity('guard')) do Sleep(100) end; SetLevelGoal('CLEAR')
        let data = b"guard\0CLEAR\0";
        let mut w = START.to_vec();
        let (head, jump) = emit_while_alive(&mut w, 0, 5);
        w.extend_from_slice(&[0x12, 1, 100, 0x10, 1, 0x6A]); // Sleep(100)
        w.extend_from_slice(&[0x3C, head as u32 * 4]);
        w[jump + 1] = w.len() as u32 * 4;
        emit_lit(&mut w, 6, 5);
        w.push(0x241); // SetLevelGoal('CLEAR')
        w.extend_from_slice(&END);
        let mls = mk_mls(vec![mk_script("watcher", &w, data)]);
        let mut eng = ScriptEngine::new(&mls);
        eng.spawn("watcher", "main").expect("spawn");
        // Fast-forward 3 s of virtual time: the script sleeps 100 ms per loop
        // and checks the condition again; it must stay waiting, not error.
        let st = eng.run_until(3_000, 1_000);
        assert_eq!(st.errors, 0, "{:?}", eng.sched_log);
        assert_eq!(st.waiting, 1, "{:?}", eng.instances.iter().map(|i| i.state).collect::<Vec<_>>());
        assert_eq!(st.finished, 0);
        let inst = &eng.instances[0];
        assert_eq!(inst.state, "waiting");
        assert_eq!(inst.outcome.error, None, "{:?}", inst.outcome);
        assert!(inst.outcome.waiting);
        // A Sleep loop must not burn the 200k step limit: ~30 loops of a few steps.
        assert!(inst.outcome.steps > 10 && inst.outcome.steps < 600, "steps: {}", inst.outcome.steps);
        assert!(eng.host.time_ms >= 3_000 && eng.host.time_ms < 3_200, "time: {}", eng.host.time_ms);
        assert!(eng.sched_log.iter().any(|l| l.contains("waiting")), "{:?}", eng.sched_log);
        assert!(!eng.host.goals.contains(&"CLEAR".to_string()));
        // The world changes: 'guard' dies. The next tick wakes the sleeper,
        // it checks the condition, exits the loop and sets the goal.
        eng.host.dead.insert("guard".into());
        eng.tick(150);
        let inst = &eng.instances[0];
        assert_eq!(inst.state, "finished", "{:?} {}", inst.state, inst.outcome.error.clone().unwrap_or_default());
        assert!(inst.outcome.finished);
        assert!(eng.host.goals.contains(&"CLEAR".to_string()), "{:?}", eng.host.goals);
        assert_eq!(eng.waiting_count(), 0);
    }

    #[test]
    fn scheduler_busy_wait_goes_to_waiting_and_resumes_on_world_change() {
        // while IsEntityAlive(GetEntity('guard')) do end; SetLevelGoal('CLEAR')
        // No Sleep: after one quantum without a world change the instance must
        // be in the waiting state (not an error, not a step limit).
        let data = b"guard\0CLEAR\0";
        let mut w = START.to_vec();
        let (head, jump) = emit_while_alive(&mut w, 0, 5);
        w.extend_from_slice(&[0x3C, head as u32 * 4]);
        w[jump + 1] = w.len() as u32 * 4;
        emit_lit(&mut w, 6, 5);
        w.push(0x241);
        w.extend_from_slice(&END);
        let mls = mk_mls(vec![mk_script("spinner", &w, data)]);
        let mut eng = ScriptEngine::new(&mls);
        eng.spawn("spinner", "main").expect("spawn");
        let st = eng.run_until(1_000, 100);
        assert_eq!(st.errors, 0, "{:?}", eng.sched_log);
        assert_eq!(st.waiting, 1);
        let inst = &eng.instances[0];
        assert_eq!(inst.state, "waiting");
        assert_eq!(inst.outcome.error, None, "{:?}", inst.outcome);
        assert!(inst.outcome.steps <= eng.quantum + 2, "steps: {}", inst.outcome.steps);
        assert_eq!(eng.host.time_ms, 0, "busy wait must not advance time");
        assert!(eng.sched_log.iter().any(|l| l.contains("world change")), "{:?}", eng.sched_log);
        // World changes: the waiting instance resumes and finishes.
        eng.host.dead.insert("guard".into());
        eng.tick(0);
        let inst = &eng.instances[0];
        assert_eq!(inst.state, "finished", "{:?}", inst.outcome.error);
        assert!(eng.host.goals.contains(&"CLEAR".to_string()), "{:?}", eng.host.goals);
    }

    #[test]
    fn scheduler_waiting_on_ai_goal_resumes_when_goal_completes() {
        // while AIIsGoalNameInSubpack('leader(leader)', 'subStealthTut1',
        //                              'goalHideOne') do Sleep(10) end;
        // SetLevelGoal('CLEAR')
        let data = b"leader(leader)\0subStealthTut1\0goalHideOne\0CLEAR\0";
        let mut w = START.to_vec();
        let head = w.len();
        emit_lit(&mut w, 0, 14);
        emit_lit(&mut w, 15, 14);
        emit_lit(&mut w, 30, 11);
        w.push(0x2A5); // AIIsGoalNameInSubpack
        w.extend_from_slice(&[0x24, 1, 0]);
        let jump = w.len();
        w.extend_from_slice(&[0x3F, 0]);
        w.extend_from_slice(&[0x12, 1, 10, 0x10, 1, 0x6A]); // Sleep(10)
        w.extend_from_slice(&[0x3C, head as u32 * 4]);
        w[jump + 1] = w.len() as u32 * 4;
        emit_lit(&mut w, 42, 5);
        w.push(0x241); // SetLevelGoal('CLEAR')
        w.extend_from_slice(&END);
        let mls = mk_mls(vec![mk_script("watcher", &w, data)]);
        let mut eng = ScriptEngine::new(&mls);
        let mut writes = Vec::new();
        eng.host.call(
            0,
            "AIAddGoalForSubpack",
            &[Val::Str("leader(leader)".into()), Val::Str("subStealthTut1".into()), Val::Str("goalHideOne".into())],
            &mut writes,
        );
        eng.spawn("watcher", "main").expect("spawn");
        let st = eng.run_until(500, 500);
        assert_eq!(st.errors, 0, "{:?}", eng.sched_log);
        assert_eq!(st.waiting, 1, "{:?}", eng.instances.iter().map(|i| i.state).collect::<Vec<_>>());
        assert_eq!(eng.instances[0].state, "waiting");
        assert!(eng.instances[0].outcome.steps < 1_500, "steps: {}", eng.instances[0].outcome.steps);
        assert!(!eng.host.goals.contains(&"CLEAR".to_string()));
        // The play AI loop reaches the goto node and completes the goal: it
        // leaves the subpack and the waiting script wakes up on the next tick.
        assert!(eng.host.ai_complete_goal("goalHideOne"));
        assert!(!eng.host.ai_subpack_has_goal("leader(leader)", "subStealthTut1", "goalHideOne"));
        eng.tick(20);
        assert_eq!(eng.instances[0].state, "finished", "{:?}", eng.instances[0].outcome.error);
        assert!(eng.host.goals.contains(&"CLEAR".to_string()), "{:?}", eng.host.goals);
    }
}
