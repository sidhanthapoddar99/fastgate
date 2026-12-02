//! The Go test stream. A package has one final event, and each case has its own final event.

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Event {
    pub action: String,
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
pub(super) struct Packages {
    states: BTreeMap<String, State>,
    pub build_failed: bool,
}

impl Packages {
    pub fn event(&mut self, event: &Event) -> Result<(), String> {
        if event.action == "build-fail" {
            self.build_failed = true;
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

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.states.keys().map(String::as_str)
    }

    pub fn passed(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|(_, state)| **state == State::Passed)
            .map(|(name, _)| name.as_str())
    }

    pub fn failed(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|(_, state)| **state == State::Failed)
            .map(|(name, _)| name.as_str())
    }

    pub fn complete<'a>(&self, expected: impl Iterator<Item = &'a str>) -> Result<(), String> {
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

pub(super) fn read(line: &str) -> Result<Event, String> {
    serde_json::from_str(line).map_err(|e| format!("invalid go test JSON: {e}"))
}
