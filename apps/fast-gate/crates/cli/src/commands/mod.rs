//! One module per command. Each has `command()`, its definition; `reply()`, which does the work
//! and returns a [`Reply`] without printing; and `EXAMPLES`, two or three runs per command path.

pub mod check;
pub mod config;
pub mod load_args;

use fast_gate_diag::Diagnostic;
use serde_json::{Map, Value};

/// What a command found: text for a person, fields for the JSON document, diagnostics, and the
/// commands that usually come next. The caller prints it.
#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    pub fields: Map<String, Value>,
    pub diagnostics: Vec<Diagnostic>,
    pub next: Vec<String>,
}

impl Reply {
    /// A reply that is only diagnostics, such as a config that failed to load.
    pub fn failed(diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            diagnostics,
            ..Self::default()
        }
    }

    /// Puts one field in the JSON document. A value JSON cannot hold, such as a path that is not
    /// UTF-8, becomes an error instead, because a field that is wrong or missing is worse than a
    /// failed command.
    pub fn field(&mut self, name: &str, value: &impl serde::Serialize) {
        match serde_json::to_value(value) {
            Ok(v) => {
                self.fields.insert(name.to_owned(), v);
            }
            Err(e) => self.diagnostics.push(Diagnostic::error(
                &fast_gate_diag::codes::config::NOT_JSON,
                format!("`{name}` cannot be written as JSON: {e}"),
            )),
        }
    }

    /// The exit code: the worst diagnostic's, or 0.
    pub fn exit_code(&self) -> u8 {
        fast_gate_diag::exit_code(&self.diagnostics)
    }
}

/// One example run: the argv after `fast-gate`, and what it does.
pub struct Example {
    pub run: &'static [&'static str],
    pub does: &'static str,
}

/// The examples for one command path, as help text.
pub fn examples_help(examples: &[(&str, &[Example])], path: &str) -> String {
    let runs = examples
        .iter()
        .filter(|(p, _)| *p == path)
        .flat_map(|(_, list)| list.iter());
    let mut text = String::from("Examples:");
    for e in runs {
        text.push_str(&format!(
            "\n  fast-gate {}\n      {}",
            e.run.join(" "),
            e.does
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every example parses against its command's own definition.
    #[test]
    fn every_example_is_a_valid_command_line() {
        let all = [
            (check::command(), check::EXAMPLES),
            (config::command(), config::EXAMPLES),
        ];
        for (command, examples) in all {
            for (path, list) in examples {
                assert!(
                    (2..=3).contains(&list.len()),
                    "{path} needs 2 or 3 examples"
                );
                for e in *list {
                    let argv = std::iter::once("fast-gate").chain(e.run.iter().skip(1).copied());
                    let parsed = command
                        .clone()
                        .no_binary_name(false)
                        .try_get_matches_from(argv);
                    assert!(parsed.is_ok(), "{:?}: {:?}", e.run, parsed.err());
                    assert!(
                        e.run.join(" ").starts_with(path),
                        "{:?} is not under {path}",
                        e.run
                    );
                }
            }
        }
    }
}
