//! The old settings file of one boundary, `.fastgate/boundaries/<name>/settings`, which is not
//! TOML: `[paths]`, `[ignore]` and `[include]` hold one `.gitignore` line each, and `[settings]`
//! holds `key = value` lines. Only the converter reads it, with every comment beside its line.

use super::text::Commented;
use std::collections::BTreeMap;

/// The sections that hold one path per line.
pub(super) const LISTS: [&str; 3] = ["paths", "ignore", "include"];
/// The word that pointed a list at its section.
pub(super) const FILE_WORD: &str = "fastgate.file";
/// The word that pointed a setting at `[settings]`.
pub(super) const SETTINGS_WORD: &str = "fastgate.settings";

/// The text fastgate 0.3.2 opened a new settings file with. It describes the old format, so it
/// goes with it.
const HEADER: &str = "\
# Settings of one boundary, read where its key in fastgate.toml says \"fastgate.file\" or
# \"fastgate.settings\". Every path counts from the project root, the folder that holds
# fastgate.toml and .fastgate/, not from this file's folder.
# [paths], [ignore] and [include] take one pattern per line, as in .gitignore: `#` starts a
# comment, a trailing `/` names a folder and everything below it, a name with no `/` matches at
# any depth, and `!` takes back what the lines before it matched. [settings] takes `key = value`.
";

/// The file without the lines that only told how the old format reads.
pub(super) fn without_header(text: &str) -> &str {
    text.strip_prefix(HEADER).unwrap_or(text)
}

/// A section's lines, each with the comments above it.
#[derive(Debug, Default)]
pub(super) struct List {
    /// The comments above the section's header.
    pub above: Vec<String>,
    pub lines: Vec<Commented>,
    /// The comments after its last line.
    pub below: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Settings {
    pub lists: BTreeMap<String, List>,
    /// Each setting's text by key, with the comments above it.
    pub values: BTreeMap<String, Commented>,
}

impl Settings {
    /// Reads the file. A line the old reader refused is refused here too, with its number.
    pub(super) fn read(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        let (mut section, mut above) = (None::<String>, Vec::new());
        for (line, number) in without_header(text).lines().zip(1..) {
            let line = line.trim_end();
            if line.trim_start().is_empty() {
                continue;
            }
            if line.starts_with('#') {
                above.push(line.to_owned());
                continue;
            }
            let fault = |why: &str| format!("line {number}, `{line}`: {why}");
            if let Some(name) = header(line) {
                if name != "settings" && !LISTS.contains(&name) {
                    return Err(fault("no such section"));
                }
                if name != "settings" {
                    let list = List {
                        above: std::mem::take(&mut above),
                        ..List::default()
                    };
                    if out.lists.insert(name.to_owned(), list).is_some() {
                        return Err(fault("the section is given twice"));
                    }
                }
                section = Some(name.to_owned());
                continue;
            }
            let above = std::mem::take(&mut above);
            match section.as_deref() {
                None => return Err(fault("it stands before the first section")),
                Some("settings") => {
                    let (key, value) = line.split_once('=').ok_or_else(|| fault("no value"))?;
                    let (key, text) = (key.trim().to_owned(), value.trim().to_owned());
                    if out.values.insert(key, Commented { above, text }).is_some() {
                        return Err(fault("the setting is given twice"));
                    }
                }
                Some(name) => {
                    let list = out.lists.get_mut(name).expect("an open section");
                    let text = line.to_owned();
                    list.lines.push(Commented { above, text });
                }
            }
        }
        out.rest(section.as_deref(), above);
        Ok(out)
    }

    /// Comments at the end of the file stay with its last section.
    fn rest(&mut self, section: Option<&str>, comments: Vec<String>) {
        match section.and_then(|name| self.lists.get_mut(name)) {
            Some(list) => list.below = comments,
            None => {
                if let Some(last) = self.values.values_mut().next_back() {
                    last.above.extend(comments);
                }
            }
        }
    }
}

/// The name of a line that is a whole section header.
fn header(text: &str) -> Option<&str> {
    let name = text.strip_prefix('[')?.strip_suffix(']')?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '-')).then_some(name)
}
