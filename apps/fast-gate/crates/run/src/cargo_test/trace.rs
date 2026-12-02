//! One Cargo transcript: the build, each wrapped harness, and the cases it accounted for.

mod protocol;
mod suite;
#[cfg(test)]
mod tests;

use super::{AUTOMATIC_DOCTEST_PREFIX, DocPolicy};
use crate::case::{CaseId, CaseResult, rust_binary_id};
use fast_gate_config::project::RunIgnored;
use protocol::{Event, package, text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use suite::{Output, Suite};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Program {
    Binary(String),
    Doc(String),
    DisabledDoc(String),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Programs {
    pub pick: Option<Program>,
    pub doc_packages: Option<BTreeSet<String>>,
}

impl Programs {
    pub fn accepts(&self, program: &Program) -> bool {
        let in_scope = match program {
            Program::DisabledDoc(_) => false,
            Program::Doc(package) => self
                .doc_packages
                .as_ref()
                .is_none_or(|pkgs| pkgs.contains(package)),
            Program::Binary(_) => true,
        };
        in_scope && self.pick.as_ref().is_none_or(|pick| pick == program)
    }
}

pub(super) enum Mode {
    Discover(RunIgnored),
    Run(Programs),
}

#[derive(Debug)]
enum Phase {
    AwaitingVersion,
    Observing {
        version: String,
        stage: Stage,
    },
    Invalid {
        version: Option<String>,
        why: String,
    },
}

#[derive(Debug)]
enum Stage {
    Building,
    BuildFailed,
    Between,
    Named(Program),
    Active(Program, Suite),
    BetweenDocSuites(String),
}

pub(super) enum Line {
    Log,
    Protocol,
    Case(CaseResult),
}

pub(super) struct Trace {
    mode: Mode,
    doc_policy: DocPolicy,
    phase: Phase,
    binaries: BTreeMap<String, String>,
    helpers: BTreeSet<String>,
    marked: BTreeSet<Program>,
    pub rows: BTreeMap<CaseId, CaseResult>,
    pub listed: BTreeMap<CaseId, Program>,
    docs_with_cases: BTreeSet<String>,
}

impl Trace {
    pub fn new(mode: Mode, doc_policy: DocPolicy) -> Self {
        Self {
            mode,
            doc_policy,
            phase: Phase::AwaitingVersion,
            binaries: BTreeMap::new(),
            helpers: BTreeSet::new(),
            marked: BTreeSet::new(),
            rows: BTreeMap::new(),
            listed: BTreeMap::new(),
            docs_with_cases: BTreeSet::new(),
        }
    }

    pub fn read(&mut self, line: &str) -> Line {
        if let Some(version) = line.strip_prefix("fast-gate-cargo-version ") {
            return self.advance(Ok(Event::Version(version)));
        }
        if !line.trim_start().starts_with('{') {
            return Line::Log;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => return self.advance(Err("malformed Cargo or libtest JSON".into())),
        };
        match protocol::event(&value, &self.mode) {
            Ok(None) => Line::Log,
            Ok(Some(event)) => self.advance(Ok(event)),
            Err(why) => self.advance(Err(why)),
        }
    }

    fn advance(&mut self, event: Result<Event<'_>, String>) -> Line {
        let from = std::mem::replace(&mut self.phase, Phase::AwaitingVersion);
        let (phase, line) = match (from, event) {
            (invalid @ Phase::Invalid { .. }, _) => (invalid, Line::Protocol),
            (Phase::AwaitingVersion, Ok(Event::Version(version)))
                if version.starts_with("cargo ") =>
            {
                (
                    Phase::Observing {
                        version: version.to_owned(),
                        stage: Stage::Building,
                    },
                    Line::Protocol,
                )
            }
            (Phase::AwaitingVersion, event) => (
                Phase::Invalid {
                    version: None,
                    why: event
                        .err()
                        .unwrap_or_else(|| "Cargo's version was not observed first".into()),
                },
                Line::Protocol,
            ),
            (Phase::Observing { version, stage }, event) => {
                match event.and_then(|e| self.step(stage, e)) {
                    Ok((stage, line)) => (Phase::Observing { version, stage }, line),
                    Err(why) => (
                        Phase::Invalid {
                            version: Some(version),
                            why,
                        },
                        Line::Protocol,
                    ),
                }
            }
        };
        self.phase = phase;
        line
    }

    fn step(&mut self, stage: Stage, event: Event<'_>) -> Result<(Stage, Line), String> {
        let next = match (stage, event) {
            (Stage::Building, Event::Artifact(value)) => {
                self.artifact(value)?;
                Stage::Building
            }
            (Stage::Building, Event::BuildScript) => Stage::Building,
            (Stage::Building, Event::Built(true)) => Stage::Between,
            (Stage::Building, Event::Built(false)) => Stage::BuildFailed,
            (Stage::Between, Event::Marker(program, selected)) => self.mark(program, selected)?,
            (Stage::Named(program), Event::Open(suite)) => Stage::Active(program, suite),
            (Stage::BetweenDocSuites(package), Event::Open(suite)) => {
                Stage::Active(Program::Doc(package), suite)
            }
            (Stage::Active(program, mut suite), Event::Output(value)) => {
                let id = self.case_id(&program, suite::name(value)?);
                let line = self.record(&program, id, suite.read(value)?)?;
                return Ok((Stage::Active(program, suite), line));
            }
            (Stage::Active(program, suite), Event::Close(value)) => {
                suite.close(value)?;
                match program {
                    Program::Binary(_) => Stage::Between,
                    Program::Doc(package) => Stage::BetweenDocSuites(package),
                    Program::DisabledDoc(_) => {
                        return Err("a disabled doctest opened a suite".into());
                    }
                }
            }
            (Stage::BetweenDocSuites(name), Event::DocClosed(package)) if name == package => {
                Stage::Between
            }
            (_, Event::Version(_)) => {
                return Err("Cargo's version observation was duplicated".into());
            }
            _ => return Err("Cargo or libtest reported an event out of order".into()),
        };
        Ok((next, Line::Protocol))
    }

    fn mark(&mut self, program: Program, selected: bool) -> Result<Stage, String> {
        let expected = match &self.mode {
            Mode::Discover(_) => !matches!(&program, Program::DisabledDoc(_)),
            Mode::Run(programs) => programs.accepts(&program),
        };
        if selected != expected {
            return Err("Cargo's wrapper chose a different program".into());
        }
        if let Program::Binary(path) = &program
            && !self.binaries.contains_key(path)
        {
            return Err("a test binary had no Cargo artifact".into());
        }
        if !self.marked.insert(program.clone()) {
            return Err("Cargo started one test program twice".into());
        }
        Ok(if selected {
            Stage::Named(program)
        } else {
            Stage::Between
        })
    }

    fn record(&mut self, program: &Program, id: CaseId, result: Output) -> Result<Line, String> {
        match result {
            Output::Other => Ok(Line::Protocol),
            Output::Case(reported, duration, text, message) => {
                let mut row = CaseResult::new(id.clone(), reported, duration);
                row.output = text;
                row.message = message;
                if self.rows.insert(id, row.clone()).is_some() {
                    return Err("libtest reported one case twice".into());
                }
                Ok(Line::Case(row))
            }
            Output::Discovered(ignored) => {
                if let Program::Doc(package) = program {
                    self.docs_with_cases.insert(package.clone());
                }
                let include = match self.mode {
                    Mode::Discover(RunIgnored::Default) => !ignored,
                    Mode::Discover(RunIgnored::Only) => ignored,
                    Mode::Discover(RunIgnored::All) => true,
                    Mode::Run(_) => return Err("libtest listed a case during execution".into()),
                };
                if include && self.listed.insert(id, program.clone()).is_some() {
                    return Err("libtest listed one case twice".into());
                }
                Ok(Line::Protocol)
            }
        }
    }

    pub fn version(&self) -> Option<&str> {
        match &self.phase {
            Phase::AwaitingVersion => None,
            Phase::Observing { version, .. } => Some(version),
            Phase::Invalid { version, .. } => version.as_deref(),
        }
    }

    pub fn fault(&self) -> Option<&str> {
        match &self.phase {
            Phase::Invalid { why, .. } => Some(why),
            _ => None,
        }
    }

    pub fn docs_with_cases(&self) -> &BTreeSet<String> {
        &self.docs_with_cases
    }

    pub fn selecting(&self) -> bool {
        matches!(
            self.phase,
            Phase::Observing {
                stage: Stage::Building,
                ..
            }
        ) && self.binaries.is_empty()
    }

    pub fn built_failed(&self) -> bool {
        matches!(
            self.phase,
            Phase::Observing {
                stage: Stage::BuildFailed,
                ..
            }
        )
    }

    pub fn complete(&self) -> bool {
        matches!(
            self.phase,
            Phase::Observing {
                stage: Stage::Between,
                ..
            }
        ) && !self.marked.is_empty()
            && self
                .binaries
                .keys()
                .all(|path| self.marked.contains(&Program::Binary(path.clone())))
    }

    /// The run must account for every rustdoc invocation that provided the inventory, even when
    /// a package listed zero runnable doctests or the requested selection excludes them.
    pub fn matches_doctests(&self, inventory: &Self) -> bool {
        self.marked
            .iter()
            .filter(|id| matches!(id, Program::Doc(_) | Program::DisabledDoc(_)))
            .eq(inventory
                .marked
                .iter()
                .filter(|id| matches!(id, Program::Doc(_) | Program::DisabledDoc(_))))
    }

    fn case_id(&self, program: &Program, name: &str) -> CaseId {
        let group = match program {
            Program::Binary(path) => self.binaries[path].clone(),
            Program::Doc(package) | Program::DisabledDoc(package) => match self.doc_policy {
                DocPolicy::Cargo => format!("{package}::doctest"),
                DocPolicy::Automatic => format!("{AUTOMATIC_DOCTEST_PREFIX}{package}"),
            },
        };
        CaseId(format!("{group} {name}"))
    }

    pub fn executable_paths(&self) -> std::collections::BTreeSet<std::path::PathBuf> {
        self.binaries
            .keys()
            .chain(&self.helpers)
            .map(std::path::PathBuf::from)
            .collect()
    }

    fn artifact(&mut self, v: &Value) -> Result<(), String> {
        if v.pointer("/profile/test").and_then(Value::as_bool) != Some(true) {
            if let Some(path) = v["executable"].as_str() {
                self.helpers.insert(path.to_owned());
            }
            return Ok(());
        }
        let path = text(&v["executable"])?;
        let package = package(text(&v["package_id"])?)?;
        let name = text(&v["target"]["name"])?;
        let kind = text(&v["target"]["kind"][0])?;
        let id = rust_binary_id(package, name, kind);
        if id.is_empty() {
            return Err("Cargo reported an unknown Rust test target kind".into());
        }
        if self.binaries.insert(path.to_owned(), id).is_some() {
            return Err("Cargo reported the same test artifact twice".into());
        }
        Ok(())
    }
}
