//! One Cargo transcript: the build, each wrapped harness, and the cases it accounted for.

mod suite;
#[cfg(test)]
mod tests;

use crate::case::{CaseId, CaseResult, rust_binary_id};
use fast_gate_config::project::RunIgnored;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use suite::{Output, Suite};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Program {
    Binary(String),
    Doc(String),
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Building,
    BuildFailed,
    Between,
    Named(Program),
    Active(Program, Suite),
    Closed(Program),
    Invalid,
}

enum Event<'a> {
    Built(bool),
    Marker(Program, bool),
    Open(Suite),
    Output(&'a Value),
    Close(&'a Value),
    DocClosed(&'a str),
}

pub(super) enum Line {
    Log,
    Protocol,
    Case(CaseResult),
}

#[derive(Default)]
pub(super) struct Trace {
    phase: Phase,
    binaries: BTreeMap<String, String>,
    marked: BTreeSet<Program>,
    pub rows: BTreeMap<CaseId, CaseResult>,
    pub listed: BTreeMap<CaseId, Program>,
    pub version: Option<String>,
    pub fault: Option<String>,
}

impl Trace {
    pub fn read(
        &mut self,
        line: &str,
        listing: bool,
        ignores: RunIgnored,
        pick: Option<&Program>,
    ) -> Line {
        match self.event(line, listing, ignores, pick) {
            Ok(line) => line,
            Err(why) => {
                self.phase = Phase::Invalid;
                self.fault.get_or_insert(why);
                Line::Protocol
            }
        }
    }

    fn event(
        &mut self,
        line: &str,
        listing: bool,
        ignores: RunIgnored,
        pick: Option<&Program>,
    ) -> Result<Line, String> {
        if let Some(version) = line.strip_prefix("fast-gate-cargo-version ") {
            if !version.starts_with("cargo ") || self.version.replace(version.to_owned()).is_some()
            {
                return Err("Cargo's version observation was invalid or duplicated".into());
            }
            return Ok(Line::Protocol);
        }
        if !line.trim_start().starts_with('{') {
            return Ok(Line::Log);
        }
        let value: Value =
            serde_json::from_str(line).map_err(|_| "malformed Cargo or libtest JSON")?;
        if matches!(self.phase, Phase::Invalid) {
            return Ok(Line::Protocol);
        }
        let event = match value.get("reason").and_then(Value::as_str) {
            Some("compiler-artifact") => {
                self.artifact(&value)?;
                return Ok(Line::Protocol);
            }
            Some("build-finished") => Event::Built(
                value["success"]
                    .as_bool()
                    .ok_or("Cargo's build outcome was absent")?,
            ),
            Some("build-script-executed") => return Ok(Line::Protocol),
            Some(_) => return Ok(Line::Log),
            None => match program(&value)? {
                Some((program, selected)) => Event::Marker(program, selected),
                None => {
                    if let Some(package) = value.get("fast_gate_doctests_end") {
                        Event::DocClosed(text(package)?)
                    } else {
                        match suite::event(&value, listing)? {
                            suite::Event::Open(suite) => Event::Open(suite),
                            suite::Event::Output => Event::Output(&value),
                            suite::Event::Close => Event::Close(&value),
                            suite::Event::Other => return Ok(Line::Log),
                        }
                    }
                }
            },
        };
        self.advance(event, ignores, pick)
    }

    fn advance(
        &mut self,
        event: Event<'_>,
        ignores: RunIgnored,
        pick: Option<&Program>,
    ) -> Result<Line, String> {
        let from = std::mem::replace(&mut self.phase, Phase::Invalid);
        let (next, line) = match (from, event) {
            (Phase::Building, Event::Built(success)) => (
                if success {
                    Phase::Between
                } else {
                    Phase::BuildFailed
                },
                Line::Protocol,
            ),
            (
                Phase::Between | Phase::Closed(Program::Binary(_)),
                Event::Marker(program, selected),
            ) => (self.mark(program, selected, pick)?, Line::Protocol),
            (
                Phase::Named(program) | Phase::Closed(program @ Program::Doc(_)),
                Event::Open(suite),
            ) => (Phase::Active(program, suite), Line::Protocol),
            (Phase::Active(program, mut suite), Event::Output(v)) => {
                let id = self.case_id(&program, suite::name(v)?);
                let line = self.record(&program, id, suite.read(v)?, ignores)?;
                (Phase::Active(program, suite), line)
            }
            (Phase::Active(program, suite), Event::Close(v)) => {
                suite.close(v)?;
                (Phase::Closed(program), Line::Protocol)
            }
            (Phase::Closed(Program::Doc(name)), Event::DocClosed(package)) if name == package => {
                (Phase::Between, Line::Protocol)
            }
            _ => return Err("Cargo or libtest reported an event out of order".into()),
        };
        self.phase = next;
        Ok(line)
    }

    fn mark(
        &mut self,
        program: Program,
        selected: bool,
        pick: Option<&Program>,
    ) -> Result<Phase, String> {
        if selected != pick.is_none_or(|p| p == &program) {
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
            Phase::Named(program)
        } else {
            Phase::Between
        })
    }

    fn record(
        &mut self,
        program: &Program,
        id: CaseId,
        result: Output,
        ignores: RunIgnored,
    ) -> Result<Line, String> {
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
                let include = match ignores {
                    RunIgnored::Default => !ignored,
                    RunIgnored::Only => ignored,
                    RunIgnored::All => true,
                };
                if include && self.listed.insert(id, program.clone()).is_some() {
                    return Err("libtest listed one case twice".into());
                }
                Ok(Line::Protocol)
            }
        }
    }

    pub fn built_failed(&self) -> bool {
        matches!(self.phase, Phase::BuildFailed)
    }

    pub fn complete(&self) -> bool {
        matches!(
            self.phase,
            Phase::Closed(Program::Binary(_)) | Phase::Between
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
            .filter(|id| matches!(id, Program::Doc(_)))
            .eq(inventory
                .marked
                .iter()
                .filter(|id| matches!(id, Program::Doc(_))))
    }

    fn case_id(&self, program: &Program, name: &str) -> CaseId {
        let group = match program {
            Program::Binary(path) => self.binaries[path].clone(),
            Program::Doc(package) => format!("{package}::doctest"),
        };
        CaseId(format!("{group} {name}"))
    }

    fn artifact(&mut self, v: &Value) -> Result<(), String> {
        if !matches!(self.phase, Phase::Building) {
            return Err("Cargo reported a build artifact after it finished building".into());
        }
        if v.pointer("/profile/test").and_then(Value::as_bool) != Some(true) {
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

fn program(value: &Value) -> Result<Option<(Program, bool)>, String> {
    let source = if let Some(path) = value.get("fast_gate_binary") {
        Program::Binary(text(path)?.to_owned())
    } else if let Some(package) = value.get("fast_gate_doctests") {
        Program::Doc(text(package)?.to_owned())
    } else {
        return Ok(None);
    };
    let selected = value["selected"]
        .as_bool()
        .ok_or("a wrapper marker had no selection")?;
    Ok(Some((source, selected)))
}

fn package(spec: &str) -> Result<&str, String> {
    let (path, fragment) = spec
        .rsplit_once('#')
        .ok_or("Cargo sent an incomplete package ID")?;
    if let Some((name, _version)) = fragment.split_once('@') {
        return Ok(name);
    }
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Cargo's package ID had no package name".into())
}

fn text(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Cargo or its wrapper omitted a required name".into())
}
