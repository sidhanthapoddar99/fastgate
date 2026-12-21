//! The rows: each project's sum, or one project's findings and what could not be checked in it.

use crate::cx::Cx;
use fastgate_status::{
    FindingKind, KnownVulnerability, NotKnown, PackageVerdict, ProjectVulnerabilities, Severity,
    Vulnerabilities,
};

pub(super) enum Row {
    Project(Box<Project>),
    Finding(Box<KnownVulnerability>),
    Unknown(NotKnown),
}

/// One project in the list of all.
pub(super) struct Project {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) root: String,
    pub(super) checked_ms: i64,
    pub(super) verdict: PackageVerdict,
    pub(super) fail_on: Option<Severity>,
    pub(super) open: Counts,
    /// The first of the worst.
    pub(super) worst: Option<KnownVulnerability>,
    pub(super) unknown: Vec<NotKnown>,
    /// Findings that are accepted or only a notice.
    pub(super) aside: usize,
    pub(super) lockfiles: u64,
    pub(super) packages: u64,
    pub(super) excluded: Vec<String>,
    pub(super) not_checked: Vec<String>,
}

/// How many open findings there are of each severity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Counts {
    pub(super) critical: usize,
    pub(super) high: usize,
    pub(super) medium: usize,
    pub(super) low: usize,
    /// Of no known severity.
    pub(super) unrated: usize,
}

impl Counts {
    pub(super) fn of<'a>(findings: impl Iterator<Item = &'a KnownVulnerability>) -> Self {
        findings.fold(Self::default(), |mut counts, finding| {
            *match finding.severity {
                Some(Severity::Critical) => &mut counts.critical,
                Some(Severity::High) => &mut counts.high,
                Some(Severity::Medium) => &mut counts.medium,
                Some(Severity::Low) => &mut counts.low,
                None => &mut counts.unrated,
            } += 1;
            counts
        })
    }

    pub(super) fn all(self) -> usize {
        self.critical + self.high + self.medium + self.low + self.unrated
    }

    /// `2 critical, 5 high`, the worst first.
    pub(super) fn words(self) -> String {
        let each = [
            (self.critical, "critical"),
            (self.high, "high"),
            (self.medium, "medium"),
            (self.low, "low"),
            (self.unrated, "of unknown severity"),
        ];
        let some = each.iter().filter(|(n, _)| *n > 0);
        let some: Vec<String> = some.map(|(n, word)| format!("{n} {word}")).collect();
        some.join(", ")
    }
}

impl Project {
    fn of(cx: &Cx<'_>, seen: &ProjectVulnerabilities) -> Self {
        let open = Counts::of(seen.open());
        Self {
            id: seen.project.clone(),
            name: cx.facts.names.project(&seen.project),
            root: seen.root.clone(),
            checked_ms: seen.checked_ms as i64,
            verdict: seen.verdict,
            fail_on: seen.fail_on,
            open,
            worst: seen.open().next().cloned(),
            unknown: seen.unknown.clone(),
            aside: seen.findings.len() - open.all(),
            lockfiles: seen.lockfiles,
            packages: seen.packages,
            excluded: seen.excluded.clone(),
            not_checked: seen.not_checked.clone(),
        }
    }

    /// What needs a person first: a red gate, then the worst findings, then what nobody knows.
    fn order(&self) -> impl Ord + use<> {
        let Counts {
            critical,
            high,
            medium,
            low,
            unrated,
        } = self.open;
        let red = self.verdict == PackageVerdict::Red;
        let bad = [critical, high, medium, low, unrated, self.unknown.len()];
        (std::cmp::Reverse((red, bad)), self.name.clone())
    }
}

/// The project the page shows alone, or every one.
pub(super) fn of(cx: &Cx<'_>, all: &Vulnerabilities) -> Vec<Row> {
    if cx.scope.project.is_none() {
        let mut projects: Vec<_> = all.projects.iter().map(|p| Project::of(cx, p)).collect();
        projects.sort_by_cached_key(Project::order);
        return projects
            .into_iter()
            .map(|p| Row::Project(Box::new(p)))
            .collect();
    }
    let Some(one) = one(cx, all) else {
        return Vec::new();
    };
    // What is open stands first, then what nobody knows, then what the project set aside.
    let (open, aside): (Vec<_>, Vec<_>) = one.findings.iter().partition(|f| f.open());
    let finding = |f: &&KnownVulnerability| Row::Finding(Box::new((*f).clone()));
    let mut rows: Vec<Row> = open.iter().map(finding).collect();
    rows.extend(one.unknown.iter().cloned().map(Row::Unknown));
    rows.extend(aside.iter().map(finding));
    rows
}

/// The project in view, when it was checked.
pub(super) fn one<'a>(cx: &Cx<'_>, all: &'a Vulnerabilities) -> Option<&'a ProjectVulnerabilities> {
    let id = cx.scope.project.as_deref()?;
    all.projects.iter().find(|p| p.project == id)
}

/// `high`, or what stands in its place, so no finding without a severity reads as harmless.
pub(super) fn word(finding: &KnownVulnerability) -> &'static str {
    match (finding.kind, finding.certain, finding.severity) {
        (FindingKind::Notice, ..) => "notice",
        (FindingKind::Malware, ..) => "malware",
        (FindingKind::Vulnerability, true, Some(severity)) => severity.word(),
        (FindingKind::Vulnerability, ..) => crate::fmt::UNKNOWN,
    }
}

/// The word in the severity column: an accepted finding says so instead.
pub(super) fn shown(finding: &KnownVulnerability) -> &'static str {
    match finding.accepted.as_ref().filter(|a| !a.over) {
        Some(_) => "accepted",
        None => word(finding),
    }
}

/// The order of the severity column: what counts first, by its severity, then the rest.
pub(super) fn rank(finding: &KnownVulnerability) -> u64 {
    let severity = finding.severity.filter(|_| finding.certain);
    match (finding.open(), severity) {
        (true, Some(severity)) => 2 + severity as u64,
        (true, None) => 1,
        (false, _) => 0,
    }
}

/// How many open findings the menu says need a look: of high severity or worse, and malware.
pub(super) fn high(finding: &KnownVulnerability) -> bool {
    finding.kind == FindingKind::Malware || finding.severity >= Some(Severity::High)
}
