//! Judges what a check showed by the project's rules, as one document every reader shares: the
//! command, a run, a gate and the live view.

use crate::check::{Checked, Match, Outcome};
use crate::language::Language;
use crate::list::{Every, Kind, ListState};
use crate::severity::Severity;
use crate::steps::{self, Step};
use crate::version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What a person runs when a list is missing or old.
pub const REFRESH: &str = "fastgate vulnerabilities refresh";

/// The project's rules and this machine's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// The least severity that makes a gate red. `None`: no finding does.
    pub fail_on: Option<Severity>,
    /// Whether a finding that only development needs can be red.
    pub development: bool,
    pub accept: Vec<Accept>,
    /// This machine's, so it is not kept with a project's rules.
    #[serde(skip)]
    pub every: Every,
}

/// A finding the project accepts for a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accept {
    /// Any of the finding's IDs.
    pub id: String,
    /// The one package it is accepted for, or every package.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    pub reason: String,
    /// The day from which it counts again.
    pub until: String,
    /// That day has come.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub over: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            fail_on: None,
            development: true,
            accept: Vec::new(),
            every: Every::default(),
        }
    }
}

/// What the check says of the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// Everything was checked, and nothing in it is red. Findings may still be there.
    Passed,
    /// A finding is as bad as the project allows or worse.
    Red,
    /// Something could not be checked, so nobody knows.
    Unknown,
}

/// One finding with its place in the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    #[serde(flatten)]
    pub found: Match,
    pub language: Language,
    pub lockfile: String,
    /// It makes a gate red.
    pub red: bool,
    /// The project's own entry for it, also one whose day has come.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Accept>,
}

/// What stopped a part of the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum About {
    /// This machine checks no project.
    Off,
    /// The check itself could not run, so nothing was checked.
    Everything,
    /// The list of a language is missing or old.
    List,
    /// A lockfile that could not be read.
    Lockfile,
    /// A manifest with no lockfile.
    Manifest,
    /// A finding that nobody can judge.
    Finding,
}

/// Something that could not be checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unknown {
    pub about: About,
    /// The file it is about, or `None` for a list and for everything.
    pub path: Option<String>,
    pub language: Option<Language>,
    pub why: String,
    /// What settles it.
    pub settle: String,
}

/// One list, as far as a person cares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub language: Language,
    pub refreshed_ms: Option<u64>,
    /// Why the last refresh failed.
    pub error: Option<String>,
}

impl From<(Language, ListState)> for List {
    fn from((language, state): (Language, ListState)) -> Self {
        Self {
            language,
            refreshed_ms: state.refreshed_ms,
            error: state.error,
        }
    }
}

/// One lockfile that was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Read {
    pub path: String,
    pub language: Language,
    pub packages: usize,
}

/// The whole answer about a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub verdict: Verdict,
    pub fail_on: Option<Severity>,
    /// The worst first.
    pub findings: Vec<Finding>,
    /// What to do, the most urgent first.
    pub steps: Vec<Step>,
    pub unknown: Vec<Unknown>,
    pub lockfiles: Vec<Read>,
    pub lists: Vec<List>,
    /// Lockfiles and manifests the project leaves out.
    pub excluded: Vec<String>,
    /// What no check looked at, each in a few words.
    pub not_checked: Vec<String>,
}

impl Finding {
    /// A vulnerability or malware that the project does not accept now.
    pub fn open(&self) -> bool {
        self.stands() && !self.is_unsure()
    }

    fn stands(&self) -> bool {
        self.found.kind != Kind::Notice && self.accepted.as_ref().is_none_or(|accept| accept.over)
    }

    /// One the project does not accept, whose file gives no whole version, such as `v4`, and only
    /// some of those it can mean are affected. Only an edit of the file could settle it, so it
    /// counts for no gate.
    pub fn is_loose(&self) -> bool {
        self.stands() && self.is_unsure()
    }

    fn is_unsure(&self) -> bool {
        !self.found.certain && self.stands_for().is_some()
    }

    fn stands_for(&self) -> Option<String> {
        version::stands_for(self.language, &self.found.version)
    }

    /// The version with what it stands for: `v4 (every 4.x)`.
    pub fn version(&self) -> String {
        let version = &self.found.version;
        match self.stands_for() {
            Some(all) => format!("{version} ({all})"),
            None => version.clone(),
        }
    }
}

impl Report {
    /// Judges `checked` at the time `now`.
    pub fn new(checked: Checked, policy: &Policy, now: u64) -> Self {
        let mut unknown = lists_unknown(&checked, policy, now);
        let mut not_checked = not_checked(&checked);
        let (mut findings, mut lockfiles) = (Vec::new(), Vec::new());
        for lockfile in checked.lockfiles {
            let (path, language) = (lockfile.path, lockfile.language);
            match lockfile.outcome {
                // The list's own line says it.
                Outcome::NoList => {}
                Outcome::Unknown(why) => unknown.push(Unknown {
                    about: About::Lockfile,
                    settle: format!("repair it, or leave `{path}` out with `exclude`"),
                    path: Some(path),
                    language: Some(language),
                    why,
                }),
                Outcome::Read {
                    packages, matches, ..
                } => {
                    for found in matches {
                        findings.push(judged(found, language, &path, policy));
                    }
                    lockfiles.push(Read {
                        path,
                        language,
                        packages,
                    });
                }
            }
        }
        for (path, language) in checked.without_lockfile {
            unknown.push(Unknown {
                about: About::Manifest,
                settle: format!("commit its lockfile, or leave `{path}` out with `exclude`"),
                path: Some(path),
                language: Some(language),
                why: "it has no lockfile in Git, so its exact versions are not known".to_owned(),
            });
        }
        unknown.extend(
            findings
                .iter()
                .filter_map(|finding| undecided(finding, policy)),
        );
        findings.sort_by_key(order);
        let steps = steps::of(&findings);
        let loose = loose(&findings);
        if !loose.is_empty() {
            let named = Vec::from_iter(loose).join(", ");
            not_checked.push(format!("{named}: only some of these versions are affected"));
        }
        let verdict = if findings.iter().any(|finding| finding.red) {
            Verdict::Red
        } else if unknown.is_empty() {
            Verdict::Passed
        } else {
            Verdict::Unknown
        };
        Self {
            verdict,
            fail_on: policy.fail_on,
            findings,
            steps,
            unknown,
            lockfiles,
            lists: checked.lists.into_iter().map(List::from).collect(),
            excluded: checked.excluded,
            not_checked,
        }
    }

    /// The answer when the check could not begin, for the reason `why`.
    pub fn nothing(policy: &Policy, about: About, why: String, settle: String) -> Self {
        let mut report = Self::new(Checked::default(), policy, 0);
        report.verdict = Verdict::Unknown;
        report.unknown.push(Unknown {
            about,
            path: None,
            language: None,
            why,
            settle,
        });
        report
    }

    /// The findings that count: neither accepted nor only a notice.
    pub fn open(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|finding| finding.open())
    }

    /// Each package or step with a loose version that is affected only in part.
    pub fn loose(&self) -> BTreeSet<String> {
        loose(&self.findings)
    }

    /// How many open findings there are of each severity, the worst first. `None` is a finding
    /// nobody gave a severity.
    pub fn counts(&self) -> Vec<(Option<Severity>, usize)> {
        let words = [
            Some(Severity::Critical),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ];
        let count = |severity| {
            let of = self
                .open()
                .filter(|finding| finding.found.severity == severity);
            (severity, of.count())
        };
        words
            .into_iter()
            .map(count)
            .filter(|(_, count)| *count > 0)
            .collect()
    }
}

fn loose(findings: &[Finding]) -> BTreeSet<String> {
    let loose = findings.iter().filter(|one| one.is_loose());
    loose
        .map(|one| format!("{} {}", one.found.package, one.version()))
        .collect()
}

/// The worst first, then by name.
fn order(finding: &Finding) -> impl Ord + use<> {
    let found = &finding.found;
    (
        std::cmp::Reverse((finding.red, finding.open(), found.severity)),
        found.package.clone(),
        found.version.clone(),
        found.ids.first().cloned(),
        finding.lockfile.clone(),
    )
}

/// Whether the project's rule is about this finding at all.
fn counts(finding: &Finding, policy: &Policy) -> bool {
    finding.open() && (policy.development || !finding.found.development)
}

fn judged(found: Match, language: Language, lockfile: &str, policy: &Policy) -> Finding {
    let ours = |accept: &&Accept| {
        found
            .ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&accept.id))
            && (accept.package.as_ref())
                .is_none_or(|package| language.name(package) == language.name(&found.package))
    };
    // Of two entries for one finding, the one that still holds counts.
    let accepted = (policy.accept.iter().filter(ours)).min_by_key(|accept| accept.over);
    let mut finding = Finding {
        accepted: accepted.cloned(),
        language,
        lockfile: lockfile.to_owned(),
        red: false,
        found,
    };
    let bad = match (policy.fail_on, finding.found.severity) {
        (Some(least), Some(severity)) => severity >= least,
        _ => false,
    };
    finding.red = bad && finding.found.certain && counts(&finding, policy);
    finding
}

/// A finding nobody can judge: whether the version is affected, or, for a project with a rule, how
/// bad it is.
fn undecided(finding: &Finding, policy: &Policy) -> Option<Unknown> {
    let found = &finding.found;
    let why = match (found.certain, found.severity, policy.fail_on) {
        (false, ..) => "nobody can say whether this version is affected",
        (true, None, Some(_)) => "no source gives its severity",
        _ => return None,
    };
    let id = found.ids.first()?;
    counts(finding, policy).then(|| Unknown {
        about: About::Finding,
        path: Some(finding.lockfile.clone()),
        language: Some(finding.language),
        why: format!("{} {} has {id}, and {why}", found.package, found.version),
        settle: format!("accept {id} with a reason and an end date"),
    })
}

fn lists_unknown(checked: &Checked, policy: &Policy, now: u64) -> Vec<Unknown> {
    let mut unknown = Vec::new();
    for (language, state) in &checked.lists {
        let failed = match &state.error {
            Some(error) => format!("; the last refresh failed: {error}"),
            None => String::new(),
        };
        let why = match state.refreshed_ms {
            None => format!("the list for {language} was never read here{failed}"),
            Some(at) if policy.every.too_old(at, now) => {
                let days = now.saturating_sub(at) / (24 * 60 * 60 * 1000);
                format!("the list for {language} is {days} days old{failed}")
            }
            Some(_) => continue,
        };
        unknown.push(Unknown {
            about: About::List,
            path: None,
            language: Some(*language),
            why,
            settle: format!("run `{REFRESH}`"),
        });
    }
    unknown
}

fn not_checked(checked: &Checked) -> Vec<String> {
    let mut not = checked.unread.clone();
    let elsewhere: usize = (checked.lockfiles.iter())
        .map(|lockfile| match lockfile.outcome {
            Outcome::Read { elsewhere, .. } => elsewhere,
            _ => 0,
        })
        .sum();
    if checked.of_others > 0 {
        let noun = match checked.of_others {
            1 => "lockfile",
            _ => "lockfiles",
        };
        not.push(format!(
            "{} {noun} in `vendor` or `node_modules`, which belong to other projects",
            checked.of_others
        ));
    }
    if elsewhere > 0 {
        let noun = if elsewhere == 1 {
            "package"
        } else {
            "packages"
        };
        not.push(format!(
            "{elsewhere} {noun} from Git, a folder or a private registry"
        ));
    }
    for (language, state) in &checked.lists {
        if *language == Language::Go {
            not.push(
                "Go's standard library, because go.mod does not name the Go that builds".to_owned(),
            );
        }
        if *language == Language::Npm && !state.malware {
            not.push("npm's history of malicious packages, which is off by default".to_owned());
        }
        if state.unread > 0 {
            not.push(format!(
                "{} records for {language} that could not be read",
                state.unread
            ));
        }
    }
    not
}

#[cfg(test)]
mod tests;
