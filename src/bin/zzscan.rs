use manhunt2_recomp::gxt::Gxt;
use manhunt2_recomp::mls::MlsFile;
use std::collections::BTreeSet;
use std::path::Path;

/// Parse a call argument list starting at `open` (byte index of `(`).
/// Returns (argument count, index after `)`).
fn parse_call_args(bytes: &[u8], open: usize) -> (usize, usize) {
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut args = 1usize;
    let mut has_any = false;
    let mut k = open;
    while k < bytes.len() {
        let c = bytes[k];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == b'\'' || c == b'"' {
            quote = Some(c);
            has_any = true;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                if !has_any {
                    args = 0;
                }
                return (args, k + 1);
            }
        } else if c == b',' && depth == 1 {
            args += 1;
        } else if !c.is_ascii_whitespace() {
            has_any = true;
        }
        k += 1;
    }
    (if has_any { args } else { 0 }, bytes.len())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: zzscan <mls> [token...]");
        return;
    }
    if let Some(path) = args[0].strip_prefix("@skin=") {
        let mut wt = manhunt2_recomp::raster::WorldTextures { slots: Vec::new(), fallback: Vec::new(), missing: Vec::new(), found: 0 };
        let mut set = manhunt2_recomp::raster::TextureSet::new();
        let es = manhunt2_recomp::scene::build_entities(Path::new(path), &mut wt, &mut set);
        let inst = es.inst.as_ref().unwrap();
        for s in &es.skinned {
            let e = &inst.entities[s.entity_idx];
            println!("skinned idx={:3} class={:24} res={:34} inst={}", s.entity_idx, e.class_name, e.resource, e.inst_name);
        }
        return;
    }
    if let Some(path) = args[0].strip_prefix("@inst=") {
        let raw = std::fs::read(path).unwrap();
        let inst = manhunt2_recomp::inst::InstFile::parse(&raw).unwrap();
        for (i, e) in inst.entities.iter().enumerate() {
            let r = e.resource.to_ascii_lowercase();
            let n = e.inst_name.to_ascii_lowercase();
            let c = e.class_name.to_ascii_lowercase();
            if r.contains("hunter") || r.contains("leader") || n.contains("hunter") || n.contains("leader") || c.contains("plr") || n.contains("trigger") || c.contains("trigger") || c.contains("save") {
                println!("{i:3} class={:22} res={:36} inst={:24} pos={:?}", e.class_name, e.resource, e.inst_name, e.world_pos());
            }
        }
        return;
    }
    let raw = std::fs::read(&args[0]).unwrap();
    let mls = MlsFile::parse(&raw).unwrap();
    if let Some(spec) = args[1..].iter().find(|a| a.starts_with("@dump=")) {
        let idx: usize = spec[6..].parse().unwrap_or(0);
        if let Some(s) = mls.scripts.get(idx) {
            println!("== [{}] {} entity={}", idx, s.name, s.entity);
            println!("{}", s.source.clone().unwrap_or_else(|| "(no source)".into()));
        }
        return;
    }
    if args[1..].iter().any(|a| a == "@audit2") {
        use manhunt2_recomp::mls_commands::COMMANDS;
        use manhunt2_recomp::mls_vm::command_arity;
        use std::collections::{BTreeMap, HashMap};
        let mut known: HashMap<String, &'static str> = HashMap::new();
        for (_, n) in COMMANDS {
            known.insert(n.to_ascii_lowercase(), n);
        }
        let mut seen: BTreeMap<String, (Option<usize>, BTreeMap<usize, (usize, String)>)> = BTreeMap::new();
        for (si, s) in mls.scripts.iter().enumerate() {
            let Some(src) = &s.source else { continue };
            // Remove { ... } comments while keeping string literals.
            let mut clean = String::new();
            let mut depth = 0i32;
            let mut quote: Option<char> = None;
            for c in src.chars() {
                if let Some(q) = quote {
                    if depth == 0 {
                        clean.push(c);
                    }
                    if c == q {
                        quote = None;
                    }
                    continue;
                }
                if c == '\'' || c == '"' {
                    quote = Some(c);
                    if depth == 0 {
                        clean.push(c);
                    }
                    continue;
                }
                if c == '{' {
                    depth += 1;
                    continue;
                }
                if c == '}' {
                    depth = (depth - 1).max(0);
                    continue;
                }
                if depth == 0 {
                    clean.push(if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c });
                }
            }
            let bytes = clean.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                    i += 1;
                    continue;
                }
                let st = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let name = &clean[st..i];
                let low = name.to_ascii_lowercase();
                let mut j = i;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j >= bytes.len() || bytes[j] != b'(' || !known.contains_key(&low) {
                    continue;
                }
                let (args, end) = parse_call_args(bytes, j);
                let ex = format!("[{si}] {}", s.entity);
                let _ = end;
                let table = command_arity(&low);
                let entry = seen.entry(known[&low].to_string()).or_insert_with(|| (table, BTreeMap::new()));
                let e = entry.1.entry(args).or_insert((0, ex));
                e.0 += 1;
            }
        }
        println!("== command call arities from source vs table:");
        for (name, (table, calls)) in &seen {
            // Vec3D-returning calls pass a hidden destination pointer: source
            // argument count + 1 is the bytecode argument count.
            let hidden = matches!(name.as_str(), "GetEntityPosition" | "GetEntityView");
            let bad = calls.keys().any(|a| Some(*a) != *table && !(hidden && *table == Some(a + 1))) || table.is_none();
            if bad {
                let counts: Vec<String> = calls.iter().map(|(a, (n, ex))| format!("{a} args x{n} ({ex})")).collect();
                println!("  {name:34} table={:?} calls={}", table, counts.join(", "));
            }
        }
        return;
    }
    if args[1..].iter().any(|a| a == "@audit") {
        use manhunt2_recomp::mls_vm::command_arity;
        use std::collections::BTreeMap;
        let mut bad: BTreeMap<String, (Option<usize>, usize, String)> = BTreeMap::new();
        let mut unknown: BTreeMap<String, usize> = BTreeMap::new();
        for (si, s) in mls.scripts.iter().enumerate() {
            let Some(src) = &s.source else { continue };
            for line in src.lines() {
                let bytes = line.as_bytes();
                let mut i = 0usize;
                while i < bytes.len() {
                    if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                        i += 1;
                        continue;
                    }
                    let st = i;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                        i += 1;
                    }
                    let name = &line[st..i];
                    let mut j = i;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    if j >= bytes.len() || bytes[j] != b'(' {
                        continue;
                    }
                    let low = name.to_ascii_lowercase();
                    if matches!(
                        low.as_str(),
                        "if" | "while" | "not" | "and" | "or" | "until" | "return"
                    ) {
                        continue;
                    }
                    // Find the matching close paren on this line.
                    let mut depth = 0i32;
                    let mut quote: Option<u8> = None;
                    let mut end = None;
                    let mut args = 1usize;
                    let mut has_any = false;
                    let mut k = j;
                    while k < bytes.len() {
                        let c = bytes[k];
                        if let Some(q) = quote {
                            if c == q {
                                quote = None;
                            }
                        } else if c == b'\'' || c == b'"' {
                            quote = Some(c);
                            has_any = true;
                        } else if c == b'(' {
                            depth += 1;
                        } else if c == b')' {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(k);
                                break;
                            }
                        } else if c == b',' && depth == 1 {
                            args += 1;
                        } else if !c.is_ascii_whitespace() {
                            has_any = true;
                        }
                        k += 1;
                    }
                    let Some(e) = end else { continue };
                    if !has_any {
                        args = 0;
                    }
                    let _ = e;
                    match command_arity(&low) {
                        Some(n) if n != args => {
                            let key = format!("{name} (table {n}, call {args})");
                            bad.entry(key).or_insert((Some(n), args, format!("[{si}] {}: {}", s.entity, line.trim())));
                        }
                        Some(_) => {}
                        None => {
                            *unknown.entry(name.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        println!("== arity mismatches ({}):", bad.len());
        for (k, (_, _, ex)) in &bad {
            println!("  {k}  e.g. {ex}");
        }
        println!("== names without arity entry ({}):", unknown.len());
        for (k, n) in &unknown {
            println!("  {k} x{n}");
        }
        return;
    }
    let tokens: Vec<String> = args[1..].iter().filter(|a| !a.starts_with('@')).map(|s| s.to_ascii_lowercase()).collect();
    let mut seen = BTreeSet::new();
    for (si, s) in mls.scripts.iter().enumerate() {
        let mut lines: Vec<String> = Vec::new();
        if let Some(src) = &s.source {
            for line in src.lines() {
                let l = line.to_ascii_lowercase();
                if tokens.iter().any(|t| l.contains(t)) {
                    lines.push(line.trim().to_string());
                }
            }
        } else {
            for st in &s.strings {
                if tokens.iter().any(|t| st.to_ascii_lowercase().contains(t)) {
                    lines.push(format!("(string) {st}"));
                }
            }
        }
        for l in lines {
            let key = format!("{}|{}", s.entity, l);
            if seen.insert(key) {
                println!("[{si}] {} :: {}", if s.entity.is_empty() { &s.name } else { &s.entity }, l);
            }
        }
    }
    // All DisplayGameText literals in the sources.
    let dir = Path::new(&args[0]).parent().unwrap();
    let level = dir.file_name().unwrap().to_string_lossy().to_string();
    let gxt = std::fs::read(dir.join(format!("{level}.gxt")))
        .ok()
        .and_then(|r| Gxt::parse(&r).ok());
    let global = std::fs::read("Manhunt2/global/game.gxt")
        .ok()
        .and_then(|r| Gxt::parse(&r).ok());
    let mut tags: BTreeSet<String> = BTreeSet::new();
    for s in &mls.scripts {
        let Some(src) = &s.source else { continue };
        let lower = src.to_ascii_lowercase();
        let mut pos = 0usize;
        while let Some(k) = lower[pos..].find("displaygametext") {
            let at = pos + k + "displaygametext".len();
            let rest = &src[at..];
            let trimmed = rest.trim_start();
            if let Some(after) = trimmed.strip_prefix('(') {
                let t = after.trim_start();
                if let Some(q) = t.chars().next().filter(|c| *c == '\'' || *c == '"') {
                    if let Some(end) = t[1..].find(q) {
                        let tag = t[1..1 + end].to_string();
                        if !tag.is_empty() && !tag.contains(' ') {
                            if tags.insert(tag.clone()) {
                                let hit = gxt.as_ref().and_then(|g| g.get_pc(&tag));
                                let ghit = global.as_ref().and_then(|g| g.get_pc(&tag));
                                let status = if let Some(e) = hit {
                                    format!("LEVEL {} '{}' ({} ms)", e.name, e.text.chars().take(60).collect::<String>(), e.duration_ms)
                                } else if let Some(e) = ghit {
                                    format!("GLOBAL {} '{}' ({} ms)", e.name, e.text.chars().take(60).collect::<String>(), e.duration_ms)
                                } else {
                                    "MISSING".to_string()
                                };
                                println!("TEXT {tag:20} <- {:<28} {status}", s.entity);
                            }
                        }
                    }
                }
            }
            pos = at;
        }
    }
}
