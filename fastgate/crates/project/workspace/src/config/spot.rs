//! Where a check stands in the config, so that a message can name the file and print the lines that
//! belong there.

use crate::config::{Loaded, RunKind};
use crate::select::Rung;
use std::path::PathBuf;

/// The place of one check in its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    /// From the project's main folder.
    pub file: PathBuf,
    /// The keys that lead to the check, with dots: `test.unit`.
    pub path: String,
}

impl Loaded {
    /// Where `check` stands.
    pub fn spot(&self, check: &str) -> Spot {
        let written = self.config.model.targets.get(check);
        let file = written.map_or(&self.file, |target| &target.source.file);
        Spot {
            file: file.strip_prefix(&self.root).unwrap_or(file).to_owned(),
            path: self.keys_to(check),
        }
    }

    /// The keys of the boundary's file that lead to `check`: a check by its kind, a command of the
    /// project below `custom`, a group of tests below `test`.
    fn keys_to(&self, check: &str) -> String {
        let name = check.split_once('.').map_or(check, |(_, name)| name);
        let command = self
            .config
            .runs
            .get(check)
            .is_some_and(|run| matches!(run.kind, RunKind::Command { .. }));
        let target = self.config.model.targets.get(check);
        match target.map_or(Rung::Test, |target| target.rung) {
            _ if command => format!("custom.{name}"),
            Rung::Lint => "lint".to_owned(),
            Rung::Format => "format".to_owned(),
            Rung::Typecheck => "typecheck".to_owned(),
            Rung::Test | Rung::Check => format!("test.{name}"),
        }
    }
}

impl Spot {
    /// The lines that give the check the list `value`, written as `["a", "b"]`, under `key`.
    pub fn lines(&self, key: &str, value: &str) -> String {
        nested(&self.path, &format!("{key}: {value}"))
    }
}

/// `line` below the keys of `path`, as YAML.
pub fn nested(path: &str, line: &str) -> String {
    let mut text = String::new();
    let mut indent = String::new();
    for name in path.split('.') {
        text.push_str(&format!("{indent}{name}:\n"));
        indent.push_str("  ");
    }
    text + &indent + line
}

#[cfg(test)]
mod tests {
    use super::Spot;

    #[test]
    fn the_lines_have_the_form_of_the_file() {
        let spot = Spot {
            file: "x".into(),
            path: "test.unit".into(),
        };
        assert_eq!(
            spot.lines("writes", r#"["a"]"#),
            "test:\n  unit:\n    writes: [\"a\"]"
        );
    }
}
