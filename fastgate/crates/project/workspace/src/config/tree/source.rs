//! Where a value came from: a place in a file, an environment variable, a flag, or the built-in default.

use fastgate_diag::{Diagnostic, Location};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// The source of one value. Every leaf of the loaded config keeps one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Source {
    /// A place in a file. The path is relative to the project root when the file sits under it,
    /// and absolute otherwise. Line and column count from 1; the column counts characters.
    File {
        file: PathBuf,
        line: u32,
        column: u32,
    },
    /// A `FASTGATE_*` environment variable.
    Env { var: String },
    /// A command-line flag.
    Flag { flag: String },
    /// No layer set it; the built-in default applies.
    #[default]
    Default,
}

impl Source {
    /// The diagnostic location for this source, with the dotted key. Only a file has one.
    pub fn location(&self, key: &str) -> Option<Location> {
        match self {
            Self::File { file, line, column } => {
                let loc = Location::file(file.clone()).at(*line, *column);
                Some(if key.is_empty() { loc } else { loc.key(key) })
            }
            Self::Env { .. } | Self::Flag { .. } | Self::Default => None,
        }
    }

    /// `diag` placed at this source: at its file, line, column and key for a file; for a variable
    /// or a flag, the cause names it, because it has no line to point at.
    pub fn place(&self, mut diag: Diagnostic, key: &str) -> Diagnostic {
        match self {
            Self::File { .. } => match self.location(key) {
                Some(loc) => diag.at(loc),
                None => diag,
            },
            Self::Env { .. } | Self::Flag { .. } => {
                diag.cause.push_str(&format!(" (from {self})"));
                diag
            }
            Self::Default => diag,
        }
    }

    /// The file this source names, if it is a file.
    pub fn file(&self) -> Option<&std::path::Path> {
        match self {
            Self::File { file, .. } => Some(file),
            _ => None,
        }
    }
}

/// `.fastgate/fastgate.yaml:3:7`, `env FASTGATE_LIMIT`, `flag --limit`, `built-in default`.
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File { file, line, column } => write!(f, "{}:{line}:{column}", file.display()),
            Self::Env { var } => write!(f, "env {var}"),
            Self::Flag { flag } => write!(f, "flag {flag}"),
            Self::Default => f.write_str("built-in default"),
        }
    }
}

/// Turns byte offsets in one text into 1-based lines and character columns.
pub(in crate::config) struct LineIndex<'a> {
    text: &'a str,
    /// The byte offset where each line starts.
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(in crate::config) fn new(text: &'a str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, starts }
    }

    /// The line and column of a byte offset. An offset past the end lands on the last position.
    pub(in crate::config) fn line_col(&self, offset: usize) -> (u32, u32) {
        let offset = offset.min(self.text.len());
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line];
        let column = self
            .text
            .get(start..offset)
            .map_or(offset - start, |s| s.chars().count());
        (to_u32(line + 1), to_u32(column + 1))
    }

    /// A file source at a byte offset.
    pub(in crate::config) fn source(&self, file: &std::path::Path, offset: usize) -> Source {
        let (line, column) = self.line_col(offset);
        Source::File {
            file: file.to_path_buf(),
            line,
            column,
        }
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_column_count_from_one_in_characters() {
        let idx = LineIndex::new("ab\nçd\n");
        assert_eq!(idx.line_col(0), (1, 1));
        assert_eq!(idx.line_col(1), (1, 2));
        assert_eq!(idx.line_col(3), (2, 1));
        // `ç` is two bytes; `d` is the second character.
        assert_eq!(idx.line_col(5), (2, 2));
        assert_eq!(idx.line_col(99), (3, 1));
    }

    #[test]
    fn display_names_each_kind() {
        let file = Source::File {
            file: ".fastgate/fastgate.yaml".into(),
            line: 3,
            column: 7,
        };
        assert_eq!(file.to_string(), ".fastgate/fastgate.yaml:3:7");
        assert_eq!(
            Source::Env {
                var: "FASTGATE_LIMIT".into()
            }
            .to_string(),
            "env FASTGATE_LIMIT"
        );
        assert_eq!(Source::Default.to_string(), "built-in default");
        assert_eq!(
            file.location("checks.limit").and_then(|l| l.key),
            Some("checks.limit".into())
        );
    }
}
