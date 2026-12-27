//! `mh2vm`: run one `MHLS` script function on a fake game state.
//!
//! The VM is a clean-room stack interpreter for the script bytecode (see
//! `mls_vm.rs`). The fake state has a clock (`Sleep` advances it), a goal
//! list, entities, texts and speeches. This binary runs a script entry to its
//! end and prints what the script did: time passed, goals set, entities
//! removed, text/speech calls, debug lines and skipped (no-op) commands.
//!
//! Usage: mh2vm <mls file> <script name|index> [options]
//!   --entry <fn>      entry function (default: oncreate, else onentertrigger,
//!                     else the first function)
//!   --speech-ms <n>   time when the previous speech ends (default 0)
//!   --syringes <n>    player syringe count (default 0)
//!   --text-ms <n>     DisplayGameText duration (default 1500)
//!   --steps <n>       step limit (default 200000)
//!   --follow          use the script engine: RunScript requests really start
//!                     the target script chunk as its own VM instance
//!   --list            list the functions of the script and exit

use std::collections::HashMap;

use manhunt2_recomp::mls::MlsFile;
use manhunt2_recomp::mls_vm::{GameHost, InstanceInfo, ScriptEngine, Vm};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 || args[0] == "--help" || args[0] == "-h" {
        eprintln!("usage: mh2vm <mls file> <script name|index> [--entry fn] [--speech-ms n] [--syringes n] [--text-ms n] [--steps n] [--list]");
        std::process::exit(2);
    }
    let raw = match std::fs::read(&args[0]) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot read {}: {e}", args[0]);
            std::process::exit(1);
        }
    };
    let mls = match MlsFile::parse(&raw) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("parse error: {e}");
            std::process::exit(1);
        }
    };
    let selector = &args[1];
    let script_idx = match selector.parse::<usize>() {
        Ok(i) if i < mls.scripts.len() => i,
        _ => match mls
            .scripts
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(selector))
            .or_else(|| mls.scripts.iter().position(|s| s.entity.eq_ignore_ascii_case(selector)))
        {
            Some(i) => i,
            None => {
                eprintln!("script {selector:?} not found ({} chunks)", mls.scripts.len());
                std::process::exit(1);
            }
        },
    };
    let script = &mls.scripts[script_idx];
    let mut entry: Option<String> = None;
    let mut speech_ms = 0i64;
    let mut syringes = 0i32;
    let mut text_ms = 1500i64;
    let mut max_steps = 200_000u64;
    let mut list = false;
    let mut follow = false;
    let mut i = 2;
    while i < args.len() {
        let need = |i: usize| -> String {
            args.get(i).cloned().unwrap_or_else(|| {
                eprintln!("missing value for {}", args[i - 1]);
                std::process::exit(2);
            })
        };
        match args[i].as_str() {
            "--entry" => {
                entry = Some(need(i + 1));
                i += 2;
            }
            "--speech-ms" => {
                speech_ms = need(i + 1).parse().unwrap_or(0);
                i += 2;
            }
            "--syringes" => {
                syringes = need(i + 1).parse().unwrap_or(0);
                i += 2;
            }
            "--text-ms" => {
                text_ms = need(i + 1).parse().unwrap_or(1500);
                i += 2;
            }
            "--steps" => {
                max_steps = need(i + 1).parse().unwrap_or(200_000);
                i += 2;
            }
            "--list" => {
                list = true;
                i += 1;
            }
            "--follow" => {
                follow = true;
                i += 1;
            }
            other => {
                eprintln!("unknown option {other}");
                std::process::exit(2);
            }
        }
    }
    println!(
        "script {}  entity {}  words {}  funcs {}",
        script.name,
        script.entity,
        script.word_count(),
        script.funcs.len()
    );
    println!(
        "chunks: code={} data={} smem={} dmem={}",
        script.code.len(),
        script.data.len(),
        script.smem.len(),
        script.dmem.len()
    );
    if list {
        for f in &script.funcs {
            println!("  entry {:<28} code @0x{:X}  params {} B", f.name, f.code_offset, f.params_size);
        }
        return;
    }
    let entry = entry.unwrap_or_else(|| {
        for cand in ["oncreate", "onentertrigger", "init"] {
            if script.funcs.iter().any(|f| f.name.eq_ignore_ascii_case(cand)) {
                return cand.to_string();
            }
        }
        script.funcs.first().map(|f| f.name.clone()).unwrap_or_default()
    });
    let (out, host, instances, missing, sched): (_, GameHost, Vec<InstanceInfo>, Vec<(String, String)>, Vec<String>) = if follow {
        let mut eng = ScriptEngine::new(&mls);
        eng.max_steps = max_steps;
        eng.host.speech_done_ms = speech_ms;
        eng.host.syringes = syringes;
        eng.host.text_ms = text_ms;
        let out = if entry.contains(',') {
            let mut last = None;
            for part in entry.split(',') {
                last = eng.run_on(&script.entity, part.trim());
            }
            last.unwrap_or_default()
        } else {
            eng.run_index(script_idx, &entry, 0)
        };
        (out, eng.host, eng.instances, eng.missing, eng.sched_log)
    } else {
        let mut host = GameHost::new(script);
        host.speech_done_ms = speech_ms;
        host.syringes = syringes;
        host.text_ms = text_ms;
        let mut level: HashMap<u32, u32> = HashMap::new();
        let mut vm = Vm::new(script);
        let out = vm.run(&entry, &mut host, &mut level, max_steps);
        (out, host, Vec::new(), Vec::new(), Vec::new())
    };
    println!("entry {entry}");
    match &out.error {
        Some(e) => println!("result: ERROR {e}"),
        None => println!(
            "result: {}",
            if out.finished {
                "finished"
            } else if out.waiting {
                "waiting"
            } else {
                "stopped"
            }
        ),
    }
    println!("vm: {} steps, {} command calls, time {} ms", out.steps, out.calls, host.time_ms);
    println!("goals: {:?}", host.goals);
    if !host.cleared_goals.is_empty() {
        println!("goals cleared: {:?}", host.cleared_goals);
    }
    if !host.texts.is_empty() {
        let texts: Vec<String> = host.texts.iter().map(|(t, s)| format!("{s}@{t}ms")).collect();
        println!("texts: {:?}", texts);
    }
    if !host.speeches.is_empty() {
        println!("speeches: {:?}", host.speeches);
    }
    if !host.removed.is_empty() {
        println!("removed: {:?}", host.removed);
    }
    if !host.destroyed.is_empty() {
        println!("destroyed: {:?}", host.destroyed);
    }
    if !host.run_requests.is_empty() {
        println!("run script requests: {:?}", host.run_requests);
    }
    if let Some(n) = &host.next_level {
        println!("next level: {n}");
    }
    if let Some(s) = host.max_score {
        println!("max score: {s}");
    }
    if host.level_completed {
        println!("level completed: true");
    }
    if follow {
        println!("instances ({}):", instances.len());
        for i in &instances {
            println!(
                "  [depth {}] {}::{} {} steps={} calls={} error={:?}",
                i.depth,
                i.entity,
                i.entry,
                i.state,
                i.outcome.steps,
                i.outcome.calls,
                i.outcome.error
            );
        }
        for line in sched.iter().rev().take(4).rev() {
            println!("  {line}");
        }
        if !missing.is_empty() {
            println!("run requests without a script in this file: {:?}", missing);
        }
    }
    println!("script_removed={} script_killed={}", host.script_removed, host.script_killed);
    println!("debug lines: {}", host.debug.len());
    for d in host.debug.iter().take(12) {
        println!("  dbg: {d}");
    }
    if !host.noops.is_empty() {
        let mut v: Vec<(&String, &u32)> = host.noops.iter().collect();
        v.sort_by_key(|(k, _)| k.as_str());
        let list: Vec<String> = v.iter().map(|(k, n)| format!("{k} x{n}")).collect();
        println!("skipped commands (no-op): {}", list.join(", "));
    }
    if !host.log.is_empty() {
        println!("log:");
        for l in host.log.iter().take(60) {
            println!("  {l}");
        }
        if host.log.len() > 60 {
            println!("  ... {} more lines", host.log.len() - 60);
        }
    }
    if out.error.is_some() {
        std::process::exit(1);
    }
}
