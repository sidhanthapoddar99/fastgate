//! What the public lists of known vulnerabilities say of each project's packages.

use fastgate_vulnerabilities as found;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vulnerabilities {
    /// Every project with a lockfile that was checked here, the one checked last first. Each has
    /// the answer the lists give now, not the one its last check gave.
    pub projects: Vec<ProjectVulnerabilities>,
    /// The lists on this machine.
    pub lists: Vec<VulnerabilityList>,
    /// After how many days a list is read again by itself. Zero: never.
    pub refresh_days: u32,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VulnerabilityList {
    /// `Rust`, or another name a person knows the packages by.
    pub language: String,
    /// `None` when it was never read.
    pub refreshed_ms: Option<u64>,
    /// Why the last refresh failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectVulnerabilities {
    pub project: String,
    /// The checkout that was checked last.
    pub root: String,
    /// When its lockfiles were read last.
    pub checked_ms: u64,
    pub verdict: PackageVerdict,
    /// The least severity that makes its gate red. `None`: no finding does.
    pub fail_on: Option<Severity>,
    /// The worst first.
    pub findings: Vec<KnownVulnerability>,
    /// What to do about open findings, the most urgent first.
    #[serde(default)]
    pub steps: Vec<WhatToDo>,
    /// What could not be checked, so nobody knows.
    pub unknown: Vec<NotKnown>,
    pub lockfiles: u64,
    pub packages: u64,
    /// The lockfiles and manifests the project leaves out.
    pub excluded: Vec<String>,
    /// What no check looks at, each in a few words.
    pub not_checked: Vec<String>,
}

/// One change in one lockfile, or what still has no fix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhatToDo {
    pub act: PackageAction,
    pub language: String,
    pub lockfile: String,
    /// Run in the lockfile's folder, when one command does it.
    pub command: Option<String>,
    /// The package the project names that has to move, when known.
    pub parent: Option<String>,
    pub packages: Vec<AffectedPackage>,
    /// Open findings this step is about. Waiting ends none of them.
    pub findings: usize,
    /// The worst known severity among them.
    pub severity: Option<Severity>,
    pub development: bool,
    pub red: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackageAction {
    Remove,
    Update,
    Raise,
    Wait,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AffectedPackage {
    pub package: String,
    pub version: String,
    /// The first known version without the findings this step is about.
    pub to: Option<String>,
    pub by: Option<String>,
}

/// One package with one finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnownVulnerability {
    pub package: String,
    pub version: String,
    pub kind: FindingKind,
    /// `None` when no source gives one.
    pub severity: Option<Severity>,
    /// The record's own IDs, then its other names.
    pub ids: Vec<String>,
    pub title: String,
    /// The first version without it, when one is known.
    pub fixed: Option<String>,
    pub development: bool,
    /// The package the project names itself that brings this one in.
    pub by: Option<String>,
    /// False when nobody can say whether this version is affected.
    pub certain: bool,
    pub language: String,
    pub lockfile: String,
    /// It makes the project's gate red.
    pub red: bool,
    pub accepted: Option<AcceptedFinding>,
}

/// The project's own entry for a finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcceptedFinding {
    pub reason: String,
    /// The day from which it counts again.
    pub until: String,
    /// That day has come, so it counts.
    pub over: bool,
}

/// Something that could not be checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotKnown {
    /// The file it is about, or `None` for a list.
    pub path: Option<String>,
    pub why: String,
    /// What settles it.
    pub settle: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    /// The package is unmaintained or unsound, or its authors give another notice.
    Notice,
    Vulnerability,
    Malware,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackageVerdict {
    /// Everything was checked and nothing is red. Findings may still be there.
    Passed,
    /// A finding is as bad as the project allows or worse.
    Red,
    /// Something could not be checked.
    Unknown,
}

impl KnownVulnerability {
    /// A vulnerability or malware that the project does not accept now.
    pub fn open(&self) -> bool {
        self.kind != FindingKind::Notice && self.accepted.as_ref().is_none_or(|a| a.over)
    }
}

impl ProjectVulnerabilities {
    pub fn open(&self) -> impl Iterator<Item = &KnownVulnerability> {
        self.findings.iter().filter(|finding| finding.open())
    }
}

impl From<found::List> for VulnerabilityList {
    fn from(list: found::List) -> Self {
        Self {
            language: list.language.to_string(),
            refreshed_ms: list.refreshed_ms,
            error: list.error,
        }
    }
}

impl From<found::Seen> for ProjectVulnerabilities {
    fn from(seen: found::Seen) -> Self {
        // Every field is named, so a field added to the report fails to build here.
        let found::Report {
            verdict,
            fail_on,
            findings,
            steps,
            unknown,
            lockfiles,
            lists: _,
            excluded,
            not_checked,
        } = seen.report;
        Self {
            project: seen.project,
            root: seen.root.display().to_string(),
            checked_ms: seen.checked_ms,
            verdict: match verdict {
                found::Verdict::Passed => PackageVerdict::Passed,
                found::Verdict::Red => PackageVerdict::Red,
                found::Verdict::Unknown => PackageVerdict::Unknown,
            },
            fail_on: fail_on.map(Severity::from),
            // `not_checked` names the loose versions, which are no findings.
            findings: (findings.into_iter())
                .filter(|finding| !finding.is_loose())
                .map(KnownVulnerability::from)
                .collect(),
            steps: steps.into_iter().map(WhatToDo::from).collect(),
            unknown: unknown.into_iter().map(NotKnown::from).collect(),
            lockfiles: lockfiles.len() as u64,
            packages: lockfiles.iter().map(|file| file.packages as u64).sum(),
            excluded,
            not_checked,
        }
    }
}

impl From<found::Step> for WhatToDo {
    fn from(step: found::Step) -> Self {
        let found::Step {
            act,
            language,
            lockfile,
            command,
            parent,
            packages,
            findings,
            severity,
            development,
            red,
        } = step;
        Self {
            act: match act {
                found::Act::Remove => PackageAction::Remove,
                found::Act::Update => PackageAction::Update,
                found::Act::Raise => PackageAction::Raise,
                found::Act::Wait => PackageAction::Wait,
            },
            language: language.to_string(),
            lockfile,
            command,
            parent,
            packages: packages.into_iter().map(AffectedPackage::from).collect(),
            findings,
            severity: severity.map(Severity::from),
            development,
            red,
        }
    }
}

impl From<found::Affected> for AffectedPackage {
    fn from(affected: found::Affected) -> Self {
        let found::Affected {
            package,
            version,
            to,
            by,
        } = affected;
        Self {
            package,
            version,
            to,
            by,
        }
    }
}

impl From<found::Finding> for KnownVulnerability {
    fn from(finding: found::Finding) -> Self {
        let version = finding.version();
        let found::Finding {
            found,
            language,
            lockfile,
            red,
            accepted,
        } = finding;
        Self {
            package: found.package,
            version,
            kind: match found.kind {
                found::Kind::Notice => FindingKind::Notice,
                found::Kind::Vulnerability => FindingKind::Vulnerability,
                found::Kind::Malware => FindingKind::Malware,
            },
            severity: found.severity.map(Severity::from),
            ids: found.ids,
            title: found.title,
            fixed: found.fixed,
            development: found.development,
            by: found.by,
            certain: found.certain,
            language: language.to_string(),
            lockfile,
            red,
            accepted: accepted.map(|accept| AcceptedFinding {
                reason: accept.reason,
                until: accept.until,
                over: accept.over,
            }),
        }
    }
}

impl From<found::Unknown> for NotKnown {
    fn from(unknown: found::Unknown) -> Self {
        Self {
            path: unknown.path,
            why: unknown.why,
            settle: unknown.settle,
        }
    }
}

impl From<found::Severity> for Severity {
    fn from(severity: found::Severity) -> Self {
        match severity {
            found::Severity::Low => Self::Low,
            found::Severity::Medium => Self::Medium,
            found::Severity::High => Self::High,
            found::Severity::Critical => Self::Critical,
        }
    }
}

impl Severity {
    pub fn word(self) -> &'static str {
        found::Severity::from(self).word()
    }
}

impl From<Severity> for found::Severity {
    fn from(severity: Severity) -> Self {
        match severity {
            Severity::Low => Self::Low,
            Severity::Medium => Self::Medium,
            Severity::High => Self::High,
            Severity::Critical => Self::Critical,
        }
    }
}
