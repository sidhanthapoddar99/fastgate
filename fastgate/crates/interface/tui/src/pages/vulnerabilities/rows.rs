//! Each project's sum, or one project's steps, findings and what could not be checked in it.

use super::{keys, steps};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Item, RowKey, Sort, Val};
use fastgate_status::{
    FindingKind, KnownVulnerability, NotKnown, PackageVerdict, ProjectVulnerabilities, Severity,
    Vulnerabilities, WhatToDo,
};

pub(super) enum Row {
    Key(Box<keys::Key>),
    Project(Box<Project>),
    Step(Box<WhatToDo>),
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
    pub(super) first: Option<String>,
    pub(super) unknown: Vec<NotKnown>,
    /// Findings that are accepted or only a notice.
    pub(super) aside: usize,
    /// Names of which nobody knows, because their file gives no whole version.
    pub(super) loose: Vec<String>,
    /// `1,204 packages in 2 lockfiles`.
    pub(super) looked: String,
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

/// What was held against the lists: `1,204 packages in 2 lockfiles and 28 steps in 4 CI files`.
pub(super) fn looked(seen: &ProjectVulnerabilities) -> String {
    let packages = format!(
        "{} in {}",
        fmt::count(seen.packages, "package", "packages"),
        fmt::count(seen.lockfiles, "lockfile", "lockfiles")
    );
    if seen.ci_files == 0 {
        return packages;
    }
    let steps = format!(
        "{} in {}",
        fmt::count(seen.ci_steps, "step", "steps"),
        fmt::count(seen.ci_files, "CI file", "CI files")
    );
    match seen.lockfiles {
        0 => steps,
        _ => format!("{packages} and {steps}"),
    }
}

fn loose(seen: &ProjectVulnerabilities) -> Vec<String> {
    let loose = seen.findings.iter().filter(|f| f.open_and_loose());
    let mut names: Vec<_> = loose
        .map(|f| format!("{} {}", f.package, f.version))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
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
            first: seen.steps.first().map(|s| steps::first(cx, s)),
            unknown: seen.unknown.clone(),
            aside: (seen.findings.iter())
                .filter(|f| !f.open() && !f.open_and_loose())
                .count(),
            loose: loose(seen),
            looked: looked(seen),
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

    fn item(&self) -> Item {
        let first = self.first.as_deref().unwrap_or_default();
        let find = format!("{} {} {first}", self.name, self.open.words());
        Item {
            key: RowKey::opens(&self.id),
            group: 1,
            find: find.to_lowercase(),
            vals: vec![
                Val::Text(self.name.clone()),
                Val::Num(self.open.all() as u64),
                Val::Num(u64::try_from(self.checked_ms).unwrap_or(0)),
            ],
        }
    }
}

/// The project the page shows alone, or every one.
pub(super) fn of(cx: &Cx<'_>, all: &Vulnerabilities) -> Vec<Row> {
    if cx.scope.project().is_none() {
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
    let mut rows = Vec::with_capacity(one.steps.len() + one.findings.len() + one.unknown.len());
    rows.extend(one.steps.iter().cloned().map(|s| Row::Step(Box::new(s))));
    // Within Findings, what is open stands first, then what nobody knows, then what is set aside.
    let (open, aside): (Vec<_>, Vec<_>) = one.findings.iter().partition(|f| f.open());
    let finding = |f: &&KnownVulnerability| Row::Finding(Box::new((*f).clone()));
    rows.extend(open.iter().map(finding));
    rows.extend(one.unknown.iter().cloned().map(Row::Unknown));
    rows.extend(aside.iter().map(finding));
    rows
}

/// The keys and the steps keep their order for every sort of the packages below.
pub(super) fn ordered(at: usize, sorts: &[Sort]) -> Vec<Val> {
    let rank = at as u64;
    let value = |sort: &Sort| match sort.largest_first {
        true => Val::Num(u64::MAX - rank),
        false => Val::Num(rank),
    };
    sorts.iter().map(value).collect()
}

pub(super) fn item(at: usize, row: &Row, sorts: &[Sort]) -> Item {
    let (key, find, vals) = match row {
        Row::Key(key) => return key.item(at, sorts),
        Row::Project(p) => return p.item(),
        Row::Step(step) => return steps::item(at, step),
        Row::Finding(f) => finding(f),
        Row::Unknown(u) => (
            format!("unknown:{at}"),
            format!(
                "unknown {} {}",
                u.path.as_deref().unwrap_or_default(),
                u.why
            ),
            vec![
                Val::Missing,
                Val::Missing,
                u.path.clone().map_or(Val::Missing, Val::Text),
            ],
        ),
    };
    Item {
        key: RowKey(key),
        group: 2,
        find: find.to_lowercase(),
        vals,
    }
}

/// The row's identity, searchable text and sort values.
fn finding(f: &KnownVulnerability) -> (String, String, Vec<Val>) {
    // One lockfile can hold a package twice, in two versions.
    let key = format!(
        "finding:{}\u{1f}{}\u{1f}{}\u{1f}{}",
        f.lockfile,
        f.package,
        f.version,
        f.ids.first().map_or("", String::as_str)
    );
    let find = [
        &f.package,
        &f.version,
        shown(f),
        &f.title,
        &f.lockfile,
        &f.ids.join(" "),
    ]
    .join(" ");
    let vals = vec![
        Val::Text(f.package.clone()),
        Val::Num(rank(f)),
        Val::Text(f.lockfile.clone()),
    ];
    (key, find, vals)
}

/// The project in view, when it was checked.
pub(super) fn one<'a>(cx: &Cx<'_>, all: &'a Vulnerabilities) -> Option<&'a ProjectVulnerabilities> {
    let id = cx.scope.project()?;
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
fn rank(finding: &KnownVulnerability) -> u64 {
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
