//! The Go test stream. A package has one final event, and each case has its own final event.

use fastgate_diag::{Diagnostic, Location};
use fastgate_run::judge::tool_error::{ToolError, link_error};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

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
    #[serde(default)]
    pub time: String,
    /// The package whose failed build failed this one.
    #[serde(default)]
    pub failed_build: String,
}

impl Event {
    /// When Go sent it, as the nanoseconds since the minute began, from a time such as
    /// `2026-12-25T02:01:07.123456789+05:30`.
    pub(crate) fn in_minute(&self) -> Option<u64> {
        let (_, clock) = self.time.split_once('T')?;
        let second: u64 = clock.get(6..8)?.parse().ok()?;
        let part = clock.get(8..)?.strip_prefix('.').unwrap_or_default();
        let digits: String = part
            .chars()
            .take_while(char::is_ascii_digit)
            .take(9)
            .collect();
        let nanos: u64 = format!("{digits:0<9}").parse().ok()?;
        Some(second * 1_000_000_000 + nanos)
    }

    /// The line Go ends a passed package with: its time or `(cached)`, and then notes such as
    /// `[no tests to run]`. Nothing else in the stream says that Go replayed an earlier run.
    pub(crate) fn passed_line(&self) -> Option<&str> {
        if self.action != "output" || !self.test.is_empty() {
            return None;
        }
        let (package, rest) = self.output.strip_prefix("ok  \t")?.split_once('\t')?;
        (package == self.package).then_some(rest)
    }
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
    /// The packages that failed because a build failed.
    unbuilt: BTreeSet<String>,
    /// What each package's failed build printed, line by line.
    builds: BTreeMap<String, Vec<String>>,
}

impl Packages {
    /// Go emits one package skip for each package with no test files.
    pub(crate) fn no_tests(&self) -> bool {
        !self.states.is_empty() && self.states.values().all(|state| *state == State::Skipped)
    }

    pub(crate) fn event(&mut self, event: &Event) -> Result<(), String> {
        self.build(event);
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

    fn build(&mut self, event: &Event) {
        if event.action == "build-fail" {
            self.build_failed = true;
        }
        if event.action == "build-output" {
            self.builds
                .entry(event.import_path.clone())
                .or_default()
                .push(event.output.clone());
        }
        if !event.failed_build.is_empty() {
            self.unbuilt.insert(event.package.clone());
        }
    }

    /// `failure` with the build's error as its reason: the first by package name, because the order
    /// Go builds packages in differs from run to run.
    pub(crate) fn explain(
        &self,
        redact: &dyn Fn(&str) -> String,
        failure: Diagnostic,
    ) -> Diagnostic {
        let error = self
            .builds
            .iter()
            .find_map(|(package, printed)| build_error(package, &redact(&printed.concat())));
        ToolError::explain(error, failure)
    }

    pub(crate) fn passed(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|(_, state)| **state == State::Passed)
            .map(|(name, _)| name.as_str())
    }

    /// The packages that were built and failed.
    pub(crate) fn failed(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|(name, state)| **state == State::Failed && !self.unbuilt.contains(*name))
            .map(|(name, _)| name.as_str())
    }

    /// Forgets how `package` ended, because it runs again.
    pub(crate) fn reopen(&mut self, package: &str) {
        self.states.remove(package);
    }

    /// Whether every package that started has its end, and each of `expected` too.
    pub(crate) fn complete<'a>(
        &'a self,
        expected: impl Iterator<Item = &'a str>,
    ) -> Result<(), String> {
        let started = self.states.keys().map(String::as_str);
        for name in started.chain(expected) {
            if matches!(self.states.get(name), None | Some(State::Started)) {
                return Err(format!("Go gave no final result for package {name}"));
            }
        }
        Ok(())
    }
}

pub(crate) fn read(line: &str) -> Result<Event, String> {
    serde_json::from_str(line).map_err(|e| format!("invalid go test JSON: {e}"))
}

/// What was wrong in `package`, from what its build printed: the compiler's first error, else the
/// linker's, else the first line, which names no fault by itself, with the package. A line that
/// starts with `#` names the package.
fn build_error(package: &str, printed: &str) -> Option<ToolError> {
    let lines = || {
        let lines = printed.lines().map(str::trim);
        lines.filter(|line| !line.is_empty() && !line.starts_with('#'))
    };
    let compiler = lines().find_map(|line| {
        let (place, message) = placed(line.strip_prefix("vet: ").unwrap_or(line))?;
        Some(ToolError {
            text: message.to_owned(),
            place: Some(place),
        })
    });
    let text = |text| ToolError { text, place: None };
    compiler
        .or_else(|| link_error(lines()).map(|why| text(format!("linking failed: {why}"))))
        .or_else(|| {
            let first = lines().next()?;
            Some(text(format!("{first} (package `{package}`)")))
        })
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
        let said = packages.explain(&|text| text.to_owned(), failure);
        assert_eq!(said.cause, "no build: cannot use \"no\" as int value");
        assert_eq!(said.location, Some(Location::file("a/a.go").at(3, 23)));
        let words = "cannot use \"no\" as int value";
        assert_eq!(said.tool_error.as_deref(), Some(words));
    }

    #[test]
    fn a_build_that_failed_outside_the_compiler_says_the_linker_or_its_package() {
        let text = |printed: &str| build_error("p/a", printed).map(|error| error.text);
        let link = |name: &str| {
            text(&format!(
                "# p/a.test\n/go/link: running gcc failed: exit status 1\n/usr/bin/gcc -o \
                 /tmp/b1/a.test\n/usr/bin/ld: /tmp/go-link-1/0.o: undefined reference to `{name}'\n"
            ))
        };
        assert_eq!(
            link("x").as_deref(),
            Some("linking failed: undefined reference to `x'")
        );
        assert_ne!(link("x"), link("y"));
        assert_eq!(
            text("# p/a\nno room\n").as_deref(),
            Some("no room (package `p/a`)")
        );
        assert_eq!(text("# p/a\n"), None);
    }
}
