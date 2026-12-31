//! Groups open findings by what a person can do about them.

mod command;

use crate::check::Match;
use crate::language::Language;
use crate::list::Kind;
use crate::named::Named;
use crate::report::Finding;
use crate::severity::Severity;
use crate::version;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashMap;

/// What a person does about open findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub act: Act,
    pub language: Language,
    /// The lockfile it is about, as in a finding.
    pub lockfile: String,
    /// Ends the findings, run in the lockfile's folder. `None` where no one command does.
    pub command: Option<String>,
    /// For `raise`: the package the project names itself that has to move. `None` where the
    /// lockfile does not say, and for every other act.
    pub parent: Option<String>,
    /// The packages with the findings, the worst first.
    pub packages: Vec<Affected>,
    /// How many open findings it is about. `wait` ends none of them.
    pub findings: usize,
    /// The worst of them. `None` when no source gives any of them one.
    pub severity: Option<Severity>,
    /// Only development needs every one of the packages.
    pub development: bool,
    /// One of the findings makes a gate red.
    pub red: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Act {
    /// The package was published to do harm.
    Remove,
    /// The fix is near enough that most ranges allow it.
    Update,
    /// The fix is a larger step than most ranges allow.
    Raise,
    /// No fixed version is known.
    Wait,
}

/// One version of a package, and the first version without the findings the step is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Affected {
    pub package: String,
    pub version: String,
    pub to: Option<String>,
    /// The package the project names itself that brings it in.
    pub by: Option<String>,
    #[serde(flatten)]
    pub named: Named,
}

/// The findings are already worst first. Keep that order for each step's packages, even when
/// a later finding of the same version raises the fix it needs.
pub(crate) fn of(findings: &[Finding]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut groups = HashMap::new();
    let mut packages = HashMap::new();
    for finding in findings {
        let found = &finding.found;
        if !found.certain || !finding.open() {
            continue;
        }
        let act = Act::of(finding);
        let key = (&finding.lockfile, act, act.target(found));
        let group = *groups.entry(key).or_insert_with(|| {
            steps.push(Step::new(act, finding));
            steps.len() - 1
        });
        let step = &mut steps[group];
        let key = (group, &found.package, &found.version);
        let at = *packages.entry(key).or_insert_with(|| {
            step.packages.push(Affected {
                package: found.package.clone(),
                version: found.version.clone(),
                to: None,
                by: found.by.clone(),
                named: found.named.clone(),
            });
            step.packages.len() - 1
        });
        step.add(finding, at);
    }
    for step in &mut steps {
        if step.act == Act::Update {
            step.command = command::update(&step.lockfile, &step.packages);
        }
    }
    steps.sort_by(|a, b| order(a).cmp(&order(b)));
    steps
}

impl Act {
    fn of(finding: &Finding) -> Self {
        let found = &finding.found;
        match found.fixed.as_deref() {
            _ if found.kind == Kind::Malware => Self::Remove,
            None => Self::Wait,
            Some(to)
                if finding.language.has_ranges()
                    && version::near(finding.language, &found.version, to) =>
            {
                Self::Update
            }
            Some(_) => Self::Raise,
        }
    }

    /// Which package and version distinguish steps of this act in one lockfile.
    fn target(self, found: &Match) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Update => None,
            Self::Raise => Some((found.by.as_deref().unwrap_or(&found.package), None)),
            Self::Remove | Self::Wait => Some((&found.package, Some(&found.version))),
        }
    }
}

impl Step {
    fn new(act: Act, finding: &Finding) -> Self {
        Self {
            act,
            language: finding.language,
            lockfile: finding.lockfile.clone(),
            command: None,
            parent: None,
            packages: Vec::new(),
            findings: 0,
            severity: None,
            development: true,
            red: false,
        }
    }

    fn add(&mut self, finding: &Finding, at: usize) {
        let found = &finding.found;
        self.findings += 1;
        self.red |= finding.red;
        self.development &= found.development;
        self.severity = self.severity.max(found.severity);
        if self.act == Act::Raise && self.parent.is_none() {
            self.parent.clone_from(&found.by);
        }
        if let Some(fixed) = &found.fixed {
            keep_latest(&mut self.packages[at].to, self.language, fixed);
        }
    }
}

fn keep_latest(to: &mut Option<String>, language: Language, fixed: &str) {
    *to = Some(match to.take() {
        None => fixed.to_owned(),
        Some(old) => version::later(language, old, fixed.to_owned()),
    });
}

fn order(step: &Step) -> impl Ord + '_ {
    let first = &step.packages[0];
    (
        !step.red,
        step.act != Act::Remove,
        step.development,
        Reverse((step.severity, step.findings)),
        step.act == Act::Wait,
        &step.lockfile,
        step.parent.as_ref().unwrap_or(&first.package),
        &first.version,
    )
}

#[cfg(test)]
mod tests;
