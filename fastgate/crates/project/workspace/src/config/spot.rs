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
    yaml: bool,
}

impl Loaded {
    /// Whether the config is in YAML, the only form that a release reads.
    pub fn in_yaml(&self) -> bool {
        self.file.extension().is_some_and(|end| end == "yaml")
    }

    /// Where `check` stands.
    pub fn spot(&self, check: &str) -> Spot {
        let yaml = self.in_yaml();
        let written = self.config.model.targets.get(check);
        let file = written.map_or(&self.file, |target| &target.source.file);
        let path = match yaml {
            false => format!("target.{check}"),
            true => self.keys_to(check),
        };
        Spot {
            file: file.strip_prefix(&self.root).unwrap_or(file).to_owned(),
            path,
            yaml,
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
        if !self.yaml {
            let key = if key == "writes" { "rewrites" } else { key };
            return format!("[{}]\n{key} = {value}", self.path);
        }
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

    fn spot(path: &str, yaml: bool) -> Spot {
        Spot {
            file: "x".into(),
            path: path.into(),
            yaml,
        }
    }

    #[test]
    fn the_lines_have_the_form_of_the_file() {
        assert_eq!(
            spot("test.unit", true).lines("writes", r#"["a"]"#),
            "test:\n  unit:\n    writes: [\"a\"]"
        );
        assert_eq!(
            spot("target.t", false).lines("writes", r#"["a"]"#),
            "[target.t]\nrewrites = [\"a\"]"
        );
    }
}
