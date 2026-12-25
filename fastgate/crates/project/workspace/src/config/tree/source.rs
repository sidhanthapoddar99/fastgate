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

#[cfg(test)]
mod tests {
    use super::*;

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
