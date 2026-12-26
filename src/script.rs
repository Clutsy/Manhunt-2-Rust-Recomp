//! Parser for the engine's text scripts (`TextScript_Parse`, 0x00541F90).
//!
//! The language is line-oriented:
//! - `#` starts a comment outside double quotes;
//! - `RECORD <NAME>` ... `END` blocks hold `KEY value...` lines;
//! - top-level lines are commands such as `LEVEL A01_Escape_Asylum`;
//! - an `END` outside a `RECORD` is a plain top-level command: the decal and
//!   execution tables (initscripts resource21/25/28) use it to terminate
//!   headerless data sections.
//!
//! The recompiled reader replaces the original's fixed 80,000-byte buffer with
//! an unbounded parser (one of the planned removals of the original limits).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub entries: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub keyword: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Script {
    pub records: Vec<Record>,
    pub commands: Vec<Command>,
}

/// Remove a `#` comment that is outside double quotes.
pub fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Split a line into tokens; double quotes group text and are removed.
pub fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    tokens.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

/// Parse a whole text script. Keywords and record names are compared
/// case-insensitively; stored keywords are upper-cased, values keep their case.
pub fn parse(text: &str) -> Result<Script, String> {
    let mut script = Script::default();
    let mut current: Option<Record> = None;

    for (lineno, raw_line) in text.lines().enumerate() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let tokens = tokenize(line);
        if tokens.is_empty() {
            continue;
        }
        let head = tokens[0].to_ascii_uppercase();
        if head == "RECORD" {
            if current.is_some() {
                return Err(format!("line {}: nested RECORD", lineno + 1));
            }
            let name = tokens
                .get(1)
                .cloned()
                .ok_or_else(|| format!("line {}: RECORD without a name", lineno + 1))?;
            current = Some(Record { name, entries: Vec::new() });
            continue;
        }
        if head == "END" {
            match current.take() {
                Some(record) => script.records.push(record),
                None => script.commands.push(Command { keyword: head, args: tokens[1..].to_vec() }),
            }
            continue;
        }
        match current.as_mut() {
            Some(record) => record.entries.push((head, tokens[1..].to_vec())),
            None => script.commands.push(Command { keyword: head, args: tokens[1..].to_vec() }),
        }
    }

    if let Some(record) = current {
        return Err(format!("unterminated RECORD {} at end of file", record.name));
    }
    Ok(script)
}

impl Script {
    pub fn record(&self, name: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.name.eq_ignore_ascii_case(name))
    }

    /// All argument lists of a top-level command, in file order.
    pub fn command_args(&self, keyword: &str) -> Vec<&[String]> {
        let wanted = keyword.to_ascii_uppercase();
        self.commands
            .iter()
            .filter(|c| c.keyword == wanted)
            .map(|c| c.args.as_slice())
            .collect()
    }

    /// `LEVEL <name>` order used by the main menu (resource23.glg).
    pub fn level_list(&self) -> Vec<String> {
        self.command_args("LEVEL")
            .into_iter()
            .filter_map(|args| args.first().cloned())
            .collect()
    }

    /// `ENABLE_LEVEL_ORDER 0|1`.
    pub fn enable_level_order(&self) -> Option<i32> {
        self.command_args("ENABLE_LEVEL_ORDER")
            .into_iter()
            .next()
            .and_then(|args| args.first())
            .and_then(|s| s.parse().ok())
    }
}

impl Record {
    pub fn get(&self, key: &str) -> Option<&[String]> {
        let wanted = key.to_ascii_uppercase();
        self.entries
            .iter()
            .find(|(k, _)| *k == wanted)
            .map(|(_, values)| values.as_slice())
    }

    pub fn get_joined(&self, key: &str) -> Option<String> {
        self.get(key).map(|values| values.join(" "))
    }

    pub fn get_f32(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(|v| v.first()).and_then(|s| s.parse().ok())
    }

    pub fn get_i32(&self, key: &str) -> Option<i32> {
        self.get(key).and_then(|v| v.first()).and_then(|s| s.parse().ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_records_and_commands() {
        let text = "# header\r\nENABLE_LEVEL_ORDER  1\r\nLEVEL A01_Escape_Asylum\r\nRECORD PLAYER\r\n\tMODEL \"Danny In\" # comment\r\n\tNEAR_CLIP 0.1\r\nEND\r\n";
        let script = parse(text).unwrap();
        assert_eq!(script.enable_level_order(), Some(1));
        assert_eq!(script.level_list(), vec!["A01_Escape_Asylum".to_string()]);
        let player = script.record("player").unwrap();
        assert_eq!(player.get_joined("MODEL").as_deref(), Some("Danny In"));
        assert_eq!(player.get_f32("near_clip"), Some(0.1));
    }

    #[test]
    fn rejects_unterminated_record() {
        assert!(parse("RECORD X\nKEY 1\n").is_err());
    }

    #[test]
    fn top_level_end_is_a_command() {
        let s = parse("CUT_THROAT_RAZOR JUMP\r\n\tpn1a_wound 52 0.115 0.122\r\nEND\r\n").unwrap();
        assert!(s.records.is_empty());
        assert_eq!(s.commands[0].keyword, "CUT_THROAT_RAZOR");
        assert_eq!(s.commands[1].keyword, "PN1A_WOUND");
        assert_eq!(s.commands[2].keyword, "END");
    }
}
