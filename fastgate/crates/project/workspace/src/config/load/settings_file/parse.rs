//! The reader of one boundary's settings file. It is not TOML, because a list section holds bare
//! patterns, so it reads only three kinds of line: a section header such as `[paths]`, a pattern
//! line in a list section, and a `key = value` line in `[settings]`. Blank lines and lines that
//! start with `#` are skipped. Every fault names its line.

use std::collections::BTreeMap;

/// The sections that hold `.gitignore`-style pattern lines, one per boundary list key.
pub const LISTS: [&str; 3] = ["paths", "ignore", "include"];

/// The section that holds `key = value` lines.
pub(super) const SETTINGS: &str = "settings";

/// One line's text and its number, counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    pub number: u32,
    pub text: String,
}

/// A section as written: the line of its header and its lines in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Section {
    pub header: u32,
    pub lines: Vec<Line>,
}

/// A `[settings]` line: its key, the value's text and the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Setting {
    pub key: String,
    pub value: String,
    pub line: u32,
}

/// The file's sections by name, and the parsed `[settings]` lines.
#[derive(Debug, Default)]
pub(super) struct Parsed {
    pub sections: BTreeMap<String, Section>,
    pub settings: Vec<Setting>,
}

/// One fault: its line and what is wrong there.
pub(super) type Fault = (u32, String);

/// Reads the whole file, collecting every fault, so one load names them all.
pub(super) fn parse(text: &str) -> (Parsed, Vec<Fault>) {
    let mut parsed = Parsed::default();
    let mut faults = Vec::new();
    // `None` before the first header; `Some(None)` inside a refused section, whose lines are
    // skipped so they give no second fault.
    let mut current: Option<Option<String>> = None;
    for (index, raw) in text.lines().enumerate() {
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let text = raw.trim_end();
        if text.trim_start().is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(name) = header(text) {
            current = Some(open(&mut parsed, name, number, &mut faults));
            continue;
        }
        let name = match &current {
            None => {
                faults.push((number, "a line before the first section; start with `[paths]`, `[ignore]`, `[include]` or `[settings]`".into()));
                continue;
            }
            Some(None) => continue,
            Some(Some(name)) => name.as_str(),
        };
        if name == SETTINGS {
            match setting(text, number) {
                Ok(found) => parsed.settings.push(found),
                Err(why) => faults.push((number, why)),
            }
        }
        let section = parsed.sections.get_mut(name).expect("an open section");
        section.lines.push(Line {
            number,
            text: text.to_owned(),
        });
    }
    (parsed, faults)
}

/// The name of a line that is a whole section header: `[` a lowercase word `]`.
pub(super) fn header(text: &str) -> Option<&str> {
    let name = text.strip_prefix('[')?.strip_suffix(']')?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '-')).then_some(name)
}

/// Starts a section, refusing an unknown one or one given twice. The lines of a refused section
/// are read into no section, so they give no second fault.
fn open(parsed: &mut Parsed, name: &str, number: u32, faults: &mut Vec<Fault>) -> Option<String> {
    if !LISTS.contains(&name) && name != SETTINGS {
        faults.push((number, format!("unknown section `[{name}]`; the sections are `[paths]`, `[ignore]`, `[include]` and `[settings]`")));
        return None;
    }
    if let Some(first) = parsed.sections.get(name) {
        let why = format!(
            "`[{name}]` is given twice; it was first given on line {}",
            first.header
        );
        faults.push((number, why));
        return None;
    }
    parsed.sections.insert(
        name.to_owned(),
        Section {
            header: number,
            lines: Vec::new(),
        },
    );
    Some(name.to_owned())
}

/// A `key = value` line. The key is a setting's name as `fastgate.toml` spells it.
fn setting(text: &str, line: u32) -> Result<Setting, String> {
    let Some((key, value)) = text.split_once('=') else {
        return Err("a `[settings]` line is `key = value`".into());
    };
    let (key, value) = (key.trim(), value.trim());
    let named = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !named || value.is_empty() {
        return Err("a `[settings]` line is `key = value`, with a key such as `docs`".into());
    }
    Ok(Setting {
        key: key.to_owned(),
        value: value.to_owned(),
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_their_lines_in_order_with_their_numbers() {
        let text = "# header\n\n[paths]\na/**\n!a/x\n[settings]\ndocs = include\n";
        let (parsed, faults) = parse(text);
        assert!(faults.is_empty(), "{faults:?}");
        let paths = &parsed.sections["paths"];
        assert_eq!(paths.header, 3);
        let lines: Vec<_> = paths
            .lines
            .iter()
            .map(|l| (l.number, l.text.as_str()))
            .collect();
        assert_eq!(lines, [(4, "a/**"), (5, "!a/x")]);
        assert_eq!(
            parsed.settings,
            [Setting {
                key: "docs".into(),
                value: "include".into(),
                line: 7
            }]
        );
    }

    #[test]
    fn every_malformed_line_is_named_by_its_number() {
        let text = "a/**\n[paths]\nb\n[paths]\nc\n[other]\nd\n[settings]\ndocs\n";
        let (_, faults) = parse(text);
        let lines: Vec<_> = faults.iter().map(|(line, _)| *line).collect();
        assert_eq!(lines, [1, 4, 6, 9], "{faults:?}");
    }
}
