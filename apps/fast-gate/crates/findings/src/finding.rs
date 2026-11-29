//! The one shape every tool's report is read into, so agents and people read one format whatever
//! the tool.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

/// One problem a tool reported.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Finding {
    /// The file, relative to the project root with `/` between folders, or the tool's own path when
    /// it is outside the root. `None` for a finding about the whole run, such as a bad option.
    pub file: Option<String>,
    /// 1-based, when the tool gives one.
    pub line: Option<u32>,
    /// 1-based, when the tool gives one.
    pub column: Option<u32>,
    /// The tool's own rule name or code, such as `F401`, `eslint(no-debugger)` or `TS2322`.
    pub rule: Option<String>,
    pub level: Level,
    pub message: String,
    pub fix: Fix,
}

/// How much a finding weighs. Only an error fails a check, as each tool's own exit code says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Error,
    Warning,
    /// Extra context a tool attaches to another finding, such as a mypy note.
    Note,
}

impl Level {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }
}

/// Whether the tool can fix a finding itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fix {
    /// A fix that keeps the program's meaning; `fast-gate fix` applies it.
    Safe,
    /// A fix that may change the program's meaning; only `fast-gate fix --unsafe` applies it.
    Unsafe,
    /// The tool says it has no fix.
    None,
    /// The tool's report does not say.
    Unknown,
}

impl Finding {
    /// A finding with only a level and a message; the parsers fill in the rest.
    pub fn new(level: Level, message: impl Into<String>) -> Self {
        Self {
            file: None,
            line: None,
            column: None,
            rule: None,
            level,
            message: message.into(),
            fix: Fix::Unknown,
        }
    }

    /// `file:line:column`, as far as it is known.
    pub fn place(&self) -> String {
        let mut s = self.file.clone().unwrap_or_else(|| "(no file)".to_owned());
        if let Some(line) = self.line {
            s.push_str(&format!(":{line}"));
            if let Some(column) = self.column {
                s.push_str(&format!(":{column}"));
            }
        }
        s
    }
}

/// Where a tool ran, so a path it reports can be placed against the project root.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    /// The project root, absolute.
    pub root: &'a Path,
    /// The folder the tool ran in, absolute.
    pub cwd: &'a Path,
}

impl Place<'_> {
    /// A path the tool reported, relative to the project root with `/` between folders. A relative
    /// path is the tool's working folder's. A path outside the root stays as the tool wrote it.
    pub fn file(&self, reported: &str) -> String {
        let joined = self.cwd.join(reported);
        let clean = lexical(&joined);
        match clean.strip_prefix(self.root) {
            Ok(rel) => slashed(rel),
            Err(_) => reported.to_owned(),
        }
    }
}

/// `path` with `.` dropped and each `..` taken against the folder before it, without reading the
/// disk, because a tool reports the path it was given, links and all.
pub fn lexical(path: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A relative path with `/` between its parts.
pub fn slashed(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_path_is_placed_against_the_project_root() {
        let place = Place {
            root: Path::new("/p"),
            cwd: Path::new("/p/apps/web"),
        };
        assert_eq!(place.file("src/a.ts"), "apps/web/src/a.ts");
        assert_eq!(place.file("./src/../b.ts"), "apps/web/b.ts");
        assert_eq!(place.file("/p/apps/web/c.ts"), "apps/web/c.ts");
        assert_eq!(place.file("/elsewhere/d.ts"), "/elsewhere/d.ts");
        assert_eq!(place.file("../../../up.ts"), "../../../up.ts");
    }

    #[test]
    fn the_place_shows_what_is_known() {
        let mut f = Finding::new(Level::Error, "m");
        assert_eq!(f.place(), "(no file)");
        f.file = Some("a.py".into());
        f.line = Some(3);
        assert_eq!(f.place(), "a.py:3");
        f.column = Some(9);
        assert_eq!(f.place(), "a.py:3:9");
    }
}
