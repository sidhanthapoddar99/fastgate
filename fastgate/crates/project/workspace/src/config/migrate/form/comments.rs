//! The comments of the old files, each held until the setting that it stands above or beside is
//! written again. What nobody took is told at the end, so no comment goes in silence.

use crate::config::form::yaml::Comment;
use crate::config::migrate::scan;
use crate::config::tree::source::Source;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A comment that no setting took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Left {
    pub file: PathBuf,
    pub line: u32,
    pub text: String,
}

/// The comments of every old file, by file and line from 1.
#[derive(Debug, Default)]
pub(super) struct Comments {
    files: BTreeMap<PathBuf, Lines>,
    /// Comments of lines that may be written again, by the line's place.
    copied: BTreeMap<String, Comment>,
}

#[derive(Debug, Default)]
struct Lines {
    /// Lines that hold only a comment.
    alone: BTreeMap<u32, String>,
    beside: BTreeMap<u32, String>,
    /// The line of the first setting.
    first: u32,
}

impl Comments {
    pub(crate) fn add(&mut self, file: &Path, text: &str) {
        let yaml = file.extension().is_some_and(|e| e == "yaml" || e == "yml");
        let found = if yaml { in_yaml(text) } else { in_toml(text) };
        let mut lines = Lines::default();
        for (line, comment, alone) in found {
            let comment = comment.trim_start_matches('#');
            let comment = comment.strip_prefix(' ').unwrap_or(comment).trim_end();
            let into = if alone {
                &mut lines.alone
            } else {
                &mut lines.beside
            };
            into.insert(line, comment.to_owned());
        }
        let setting = |line: &str| !line.trim().is_empty() && !line.trim().starts_with('#');
        let first = text.lines().position(setting).unwrap_or(usize::MAX - 1);
        lines.first = u32::try_from(first + 1).unwrap_or(u32::MAX);
        self.files.insert(file.to_owned(), lines);
    }

    /// The first comment of a file, when an empty line parts it from the first setting: it is
    /// about the file.
    pub(crate) fn header(&mut self, file: &Path) -> Vec<String> {
        let Some(lines) = self.files.get_mut(file) else {
            return Vec::new();
        };
        let start = lines.alone.keys().next().copied().unwrap_or(u32::MAX);
        let mut header = Vec::new();
        let mut line = start;
        while let Some(text) = lines.alone.get(&line) {
            header.push(text.clone());
            line += 1;
        }
        if start >= lines.first || line >= lines.first {
            return Vec::new();
        }
        lines.alone.retain(|at, _| *at >= line);
        header
    }

    /// The comment above and beside the line of `source`, once.
    pub(crate) fn take(&mut self, source: &Source) -> Comment {
        let Source::File { file, line, .. } = source else {
            return Comment::default();
        };
        let Some(lines) = self.files.get_mut(file) else {
            return Comment::default();
        };
        let mut above = Vec::new();
        let mut at = line.saturating_sub(1);
        while let Some(text) = lines.alone.remove(&at) {
            above.insert(0, text);
            at = at.saturating_sub(1);
        }
        Comment {
            above,
            beside: lines.beside.remove(line),
        }
    }

    /// The comment of `source` for a line that is written more than once. It counts as taken.
    pub(crate) fn copy(&mut self, source: &Source) -> Comment {
        let comment = self.take(source);
        let place = format!("{source}");
        if !comment.is_empty() {
            self.copied.insert(place, comment.clone());
            return comment;
        }
        self.copied.get(&place).cloned().unwrap_or_default()
    }

    /// What nobody took, one entry for each group of lines.
    pub(crate) fn left(&self) -> Vec<Left> {
        let mut left: Vec<Left> = Vec::new();
        for (file, lines) in &self.files {
            let mut all: Vec<_> = lines.alone.iter().chain(&lines.beside).collect();
            all.sort();
            let mut before = None;
            for (line, text) in all {
                match left.last_mut() {
                    Some(last) if before == Some(line - 1) && last.file == *file => {
                        last.text.push('\n');
                        last.text.push_str(text);
                    }
                    _ => left.push(Left {
                        file: file.clone(),
                        line: *line,
                        text: text.clone(),
                    }),
                }
                before = Some(*line);
            }
        }
        left
    }
}

/// Each comment with its line from 1, and whether it stands alone on the line.
type Found = Vec<(u32, String, bool)>;

fn in_toml(text: &str) -> Found {
    let (_, body) = scan::strip_bom(text);
    let doc = scan::scan(body);
    let comments = scan::extract_comments_with_lines(&doc);
    let found = comments.into_iter().map(|(line, comment)| {
        let alone = doc.lines[line].text.trim_start().starts_with('#');
        (line as u32 + 1, comment.to_owned(), alone)
    });
    found.collect()
}

fn in_yaml(text: &str) -> Found {
    let mut found = Found::new();
    for (at, line) in text.lines().enumerate() {
        if let Some(start) = yaml_comment(line) {
            let alone = line[..start].trim().is_empty();
            found.push((at as u32 + 1, line[start..].to_owned(), alone));
        }
    }
    found
}

/// Where the comment of a line begins: a `#` at its start or after a space, outside quotes.
fn yaml_comment(line: &str) -> Option<usize> {
    let mut quote = None;
    let mut space = true;
    for (at, letter) in line.char_indices() {
        match (quote, letter) {
            (None, '#') if space => return Some(at),
            (None, '"' | '\'') if space || line[..at].ends_with(['[', ',', '{']) => {
                quote = Some(letter);
            }
            (Some(open), letter) if open == letter => quote = None,
            _ => {}
        }
        space = letter.is_whitespace();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: u32) -> Source {
        Source::File {
            file: "a.toml".into(),
            line,
            column: 1,
        }
    }

    #[test]
    fn a_comment_goes_with_its_setting_and_the_rest_is_told() {
        let mut comments = Comments::default();
        let text =
            "# About the file.\n\n# Above\n# two\na = \"# no\" # beside\n\n# Alone\n\nb = 1\n";
        comments.add(Path::new("a.toml"), text);
        assert_eq!(comments.header(Path::new("a.toml")), ["About the file."]);
        let comment = comments.take(&at(5));
        assert_eq!(comment.above, ["Above", "two"]);
        assert_eq!(comment.beside.as_deref(), Some("beside"));
        assert!(comments.take(&at(5)).is_empty(), "each comment goes once");
        assert!(comments.take(&at(9)).is_empty());
        let left = comments.left();
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].line, left[0].text.as_str()), (7, "Alone"));
    }

    #[test]
    fn a_yaml_comment_starts_outside_quotes() {
        assert_eq!(yaml_comment("run: [sh, \"# no\"]  # yes"), Some(19));
        assert_eq!(yaml_comment("url: a#b"), None);
        assert_eq!(yaml_comment("- don't # yes"), Some(8));
    }
}
