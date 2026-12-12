//! The Go test stream. A package has one final event, and each case has its own final event.

use fastgate_diag::{Diagnostic, Location};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Event {
    pub action: String,
    /// The package a build message is about.
    #[serde(default)]
    pub import_path: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub test: String,
    #[serde(default)]
    pub output: String,
    pub elapsed: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Started,
    Passed,
    Failed,
    Skipped,
}

#[derive(Default)]
pub(crate) struct Packages {
    states: BTreeMap<String, State>,
    pub build_failed: bool,
    /// Each package's first compiler error, as `file:line:column: message`.
    errors: BTreeMap<String, String>,
}

impl Packages {
    pub(crate) fn event(&mut self, event: &Event) -> Result<(), String> {
        if event.action == "build-fail" {
            self.build_failed = true;
        }
        if event.action == "build-output"
            && let Some(error) = compiler_error(&event.output)
        {
            self.errors
                .entry(event.import_path.clone())
                .or_insert_with(|| error.to_owned());
        }
        if !event.test.is_empty() {
            if self.states.get(&event.package) != Some(&State::Started) {
                return Err(format!(
                    "Go reported a case outside an open package: {}",
                    event.package
                ));
            }
            return Ok(());
        }
        if event.package.is_empty() {
            return Ok(());
        }
        let next = match event.action.as_str() {
            "start" => State::Started,
            "pass" => State::Passed,
            "fail" => State::Failed,
            "skip" => State::Skipped,
            _ => return Ok(()),
        };
        let before = self.states.insert(event.package.clone(), next);
        match (before, next) {
            (None, State::Started)
            | (Some(State::Started), State::Passed | State::Failed | State::Skipped) => Ok(()),
            _ => Err(format!(
                "unexpected Go package event {} for {}",
                event.action, event.package
            )),
        }
    }

    /// `failure` with the compiler's error as its reason and its place: the first by package name,
    /// because the order Go builds packages in differs from run to run.
    pub(crate) fn explain(&self, mut failure: Diagnostic) -> Diagnostic {
        let Some((place, message)) = self.errors.values().next().and_then(|e| placed(e)) else {
            return failure;
        };
        failure.cause = format!("{}: {}", failure.cause, message);
        failure.location = Some(place);
        failure
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.states.keys().map(String::as_str)
    }

    pub(crate) fn failed(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|(_, state)| **state == State::Failed)
            .map(|(name, _)| name.as_str())
    }

    pub(crate) fn complete<'a>(
        &self,
        expected: impl Iterator<Item = &'a str>,
    ) -> Result<(), String> {
        for name in expected {
            if !matches!(
                self.states.get(name),
                Some(State::Passed | State::Failed | State::Skipped)
            ) {
                return Err(format!("Go gave no final result for package {name}"));
            }
        }
        Ok(())
    }
}

pub(crate) fn read(line: &str) -> Result<Event, String> {
    serde_json::from_str(line).map_err(|e| format!("invalid go test JSON: {e}"))
}

/// The compiler error in one line of a build's output. A line that starts with `#` names the
/// package, and the line's other forms, such as a linker's, carry no place.
fn compiler_error(output: &str) -> Option<&str> {
    let line = output.trim();
    let line = line.strip_prefix("vet: ").unwrap_or(line);
    (!line.starts_with('#') && placed(line).is_some()).then_some(line)
}

/// The place and the message of `file:line:column: message`.
fn placed(error: &str) -> Option<(Location, &str)> {
    let (place, message) = error.split_once(": ")?;
    let (rest, column) = place.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    let file = Location::file(file).at(line.parse().ok()?, column.parse().ok()?);
    Some((file, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::run::TARGET_FAILED;

    #[test]
    fn a_failed_build_says_the_first_error_of_the_first_package() {
        let mut packages = Packages::default();
        for (package, output) in [
            ("p/z", "z.go:1:1: undefined: z"),
            ("p/a", "# p/a"),
            ("p/a", "a/a.go:3:23: cannot use \\\"no\\\" as int value"),
            ("p/a", "a/a.go:9:2: undefined: b"),
        ] {
            let line = format!(
                r#"{{"ImportPath":"{package}","Action":"build-output","Output":"{output}\n"}}"#
            );
            packages.event(&read(&line).expect("event")).expect("order");
        }
        let failure = Diagnostic::error(&TARGET_FAILED, "no build");
        let said = packages.explain(failure);
        assert_eq!(said.cause, "no build: cannot use \"no\" as int value");
        assert_eq!(said.location, Some(Location::file("a/a.go").at(3, 23)));
    }
}
