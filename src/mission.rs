//! Mission setup from the level GLG scripts and the global level list.
//!
//! `resource1.glg` of a level starts with `# LevelSetup.ini`: `RECORD PLAYER`
//! (player model), `RECORD DEFAULT_SETTINGS` (fog, clips, ambient, weather)
//! and weather records. The in-game level menu order comes from
//! `global/initscripts/resource23.glg` (`LEVEL` lines with ENABLE_LEVEL_ORDER).

use crate::glg;
use crate::script;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct LevelSetup {
    pub player_model: Option<String>,
    pub fog_colour: Option<[u8; 4]>,
    pub fog_start: Option<f32>,
    pub fog_end: Option<f32>,
    pub far_clip: Option<f32>,
    pub near_clip: Option<f32>,
    pub startup_weather: Option<String>,
    pub ambient: Option<[u8; 4]>,
}

fn parse_floats(text: &str) -> Vec<f32> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.trim_end_matches(|c: char| c == 'f' || c == 'F').parse::<f32>().ok())
        .collect()
}

fn parse_u8s(text: &str) -> Option<[u8; 4]> {
    let v = parse_floats(text);
    if v.len() >= 3 {
        let a = v.get(3).map(|x| x.clamp(0.0, 255.0) as u8).unwrap_or(255);
        Some([
            v[0].clamp(0.0, 255.0) as u8,
            v[1].clamp(0.0, 255.0) as u8,
            v[2].clamp(0.0, 255.0) as u8,
            a,
        ])
    } else {
        None
    }
}

fn record_entries<'a>(s: &'a script::Script, name: &str) -> Vec<&'a (String, Vec<String>)> {
    s.records
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .map(|r| r.entries.iter().collect())
        .unwrap_or_default()
}

fn apply_settings(setup: &mut LevelSetup, entries: &[&(String, Vec<String>)]) {
    for (key, values) in entries {
        let value = values.join(" ");
        match key.to_ascii_uppercase().as_str() {
            "FOG_COLOUR" | "FOG_COLOR" => setup.fog_colour = parse_u8s(&value),
            "AMBIENT" => setup.ambient = parse_u8s(&value),
            "FOG_START" => setup.fog_start = parse_floats(&value).first().copied(),
            "FOG_END" => setup.fog_end = parse_floats(&value).first().copied(),
            "FAR_CLIP" | "FARCLIP" => setup.far_clip = parse_floats(&value).first().copied(),
            "NEAR_CLIP" => setup.near_clip = parse_floats(&value).first().copied(),
            "STARTUP_WEATHER" => setup.startup_weather = values.first().cloned(),
            _ => {}
        }
    }
}

/// Parse `resource1.glg` of a level folder.
pub fn load_level_setup(level_dir: &Path) -> Option<LevelSetup> {
    let (text, _) = glg::load_text(&level_dir.join("resource1.glg")).ok()?;
    let s = script::parse(&text).ok()?;
    let mut setup = LevelSetup::default();
    for (key, values) in record_entries(&s, "PLAYER") {
        if key.eq_ignore_ascii_case("MODEL") {
            setup.player_model = values.first().cloned();
        }
    }
    apply_settings(&mut setup, &record_entries(&s, "DEFAULT_SETTINGS"));
    // Weather records can override clipping/fog (e.g. RAINY: FARCLIP 110, FOGSTART 15).
    if let Some(weather) = setup.startup_weather.clone() {
        apply_settings(&mut setup, &record_entries(&s, &weather));
    }
    Some(setup)
}

/// Ordered level list from the global init script.
pub fn level_list(game_root: &Path) -> Result<Vec<String>, String> {
    let path = game_root.join("global/initscripts/resource23.glg");
    let (text, _) = glg::load_text(&path)?;
    let s = script::parse(&text)?;
    let levels = s.level_list();
    if levels.is_empty() {
        return Err(format!("{} has no LEVEL list", path.display()));
    }
    Ok(levels)
}

/// Per-class entity definition from `resource3.glg`.
#[derive(Debug, Clone, Default)]
pub struct EntityDef {
    pub name: String,
    pub class: String,
    pub model: Option<String>,
    pub collision: Option<String>,
    pub hit_points: Option<i32>,
    pub armour: Option<String>,
}

/// Parse `resource3.glg` (generated entity type table): one record per class
/// with `CLASS`, `MODEL`, `COLLISION_DATA`, `HIT_POINTS`, `ARMOUR_CLASS`, ...
pub fn load_entity_defs(level_dir: &Path) -> Option<std::collections::HashMap<String, EntityDef>> {
    let (text, _) = glg::load_text(&level_dir.join("resource3.glg")).ok()?;
    let s = script::parse(&text).ok()?;
    let mut map = std::collections::HashMap::new();
    for r in &s.records {
        if r.name.eq_ignore_ascii_case("dummy") {
            continue;
        }
        let mut def = EntityDef { name: r.name.clone(), ..Default::default() };
        for (k, v) in &r.entries {
            let val = v.first().cloned();
            match k.to_ascii_uppercase().as_str() {
                "CLASS" => def.class = val.unwrap_or_default(),
                "MODEL" => def.model = val,
                "COLLISION_DATA" => def.collision = val,
                "HIT_POINTS" => def.hit_points = val.and_then(|x| x.parse().ok()),
                "ARMOUR_CLASS" => def.armour = val,
                _ => {}
            }
        }
        map.insert(r.name.clone(), def);
    }
    if map.is_empty() { None } else { Some(map) }
}

/// Remove GXT colour/action markup (`~colour_location~text~colour~` -> `text`).
pub fn clean_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        if c == '~' {
            in_tag = !in_tag;
        } else if !in_tag {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// Mission objective texts: GXT entries whose key starts with `GOAL`, ordered
/// by goal number (GOAL1, GOAL1A, GOAL1B, GOAL2, ...).
pub fn goals(level_dir: &Path, level_name: &str) -> Vec<(String, String)> {
    let mut list = mission_texts(level_dir, level_name)
        .into_iter()
        .filter(|(k, _)| k.starts_with("GOAL"))
        .collect::<Vec<_>>();
    fn key(k: &str) -> (u32, String) {
        let rest = &k[4..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let n = digits.parse::<u32>().unwrap_or(0);
        (n, rest[digits.len()..].to_string())
    }
    list.sort_by_key(|(k, _)| key(k));
    list.into_iter().map(|(k, v)| (k, clean_game_text(&v))).collect()
}

/// GXT text for display: replace `~ACTION_*~` tokens with the PC key names
/// and drop colour/layout tokens (`~red~`, `~colour~`, `~circle~`, ...).
pub fn clean_game_text(text: &str) -> String {
    let mut out = String::new();
    let mut tag = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        if c == '~' {
            if in_tag {
                let key = match tag.to_ascii_uppercase().as_str() {
                    "ACTION_MOVE_FORWARD" => "W",
                    "ACTION_MOVE_BACKWARDS" | "ACTION_MOVE_BACK" => "S",
                    "ACTION_MOVE_LEFT" => "A",
                    "ACTION_MOVE_RIGHT" => "D",
                    "ACTION_RUN" | "ACTION_SPRINT" => "SHIFT",
                    "ACTION_SNEAK" | "ACTION_CRAWL" => "CTRL",
                    "ACTION_USE" | "ACTION_CLIMB" | "ACTION_PICKUP" => "E",
                    "ACTION_PUNCH" => "LMB",
                    "ACTION_LOCKON" => "RMB",
                    "ACTION_EXECUTE" => "F",
                    "ACTION_JUMP" | "ACTION_BLOCK" | "ACTION_WALLSQUASH" => "SPACE",
                    "ACTION_DROP" => "Q",
                    "ACTION_LOOKAROUND" => "MOUSE",
                    "ACTION_MENU" => "ESC",
                    "ACTION_GRAPPLE" | "ACTION_GRAPPLE_BLOCK" => "RMB",
                    "ACTION_PEEKL" | "ACTION_PEEKR" => "Q/E",
                    "ACTION_INVENT_SWAP" => "TAB",
                    "NBSP" => " ",
                    _ => "",
                };
                out.push_str(key);
                tag.clear();
                in_tag = false;
            } else {
                in_tag = true;
            }
        } else if in_tag {
            tag.push(c);
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Mission text table (`<Level>.gxt`) entries for objectives/subtitles.
pub fn mission_texts(level_dir: &Path, level_name: &str) -> Vec<(String, String)> {
    let path = level_dir.join(format!("{level_name}.gxt"));
    let Ok(raw) = std::fs::read(&path) else { return Vec::new() };
    let Ok(gxt) = crate::gxt::Gxt::parse(&raw) else { return Vec::new() };
    gxt.entries.iter().map(|e| (e.name.clone(), e.text.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_list_accepts_commas_and_f_suffix() {
        assert_eq!(parse_floats("110.0f"), vec![110.0]);
        assert_eq!(parse_floats("14, 15, 12, 255"), vec![14.0, 15.0, 12.0, 255.0]);
    }

    #[test]
    fn reads_retail_a01_setup_and_level_list() {
        let dir = Path::new("Manhunt2/levels/A01_Escape_Asylum");
        if !dir.is_dir() {
            return;
        }
        let setup = load_level_setup(dir).expect("A01 LevelSetup");
        assert_eq!(setup.player_model.as_deref(), Some("Danny_Ingame-DAsy"));
        assert_eq!(setup.fog_colour, Some([14, 15, 12, 255]));
        assert_eq!(setup.startup_weather.as_deref(), Some("RAINY"));
        // RAINY overrides FARCLIP to 110; fog start stays 6.
        assert_eq!(setup.far_clip, Some(110.0));
        assert_eq!(setup.fog_start, Some(6.0));
        let root = Path::new("Manhunt2");
        if root.is_dir() {
            let levels = level_list(root).expect("level list");
            assert_eq!(levels.len(), 20);
            assert_eq!(levels[0], "A01_Escape_Asylum");
        }
    }
}
