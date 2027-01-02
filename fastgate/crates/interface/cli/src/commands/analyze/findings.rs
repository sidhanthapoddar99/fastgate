//! What is worth doing, at the end of `fastgate analyze`: each finding with the command that shows
//! more of it, and the time of the temporary projects, which are left out.

use super::args::{Asked, text};
use super::many::days;
use super::page::{Page, count};
use super::source::{Kind, Source};
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_analytics::commands::Command;
use fastgate_analyze::{Finding, Next, Read};
use fastgate_base::format::duration;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) enum View {
    Summary,
    Improve,
}

#[derive(Debug, Serialize)]
pub(super) struct Told {
    #[serde(skip)]
    pub(super) writes: Vec<fastgate_analyze::WriteAdvice>,
    #[serde(skip)]
    pub(super) rebuilds: Vec<fastgate_analyze::RebuildAdvice>,
    #[serde(skip)]
    pub(super) misses: Vec<fastgate_analyze::MissAdvice>,
    #[serde(skip)]
    pub(super) ram: Vec<fastgate_analyze::RamAdvice>,
    pub(super) first: Vec<Row>,
    pub(super) more: usize,
    /// `None` when the answer is about one project, or its source does not say where projects lie.
    pub(super) temporary: Option<Temporary>,
}

#[derive(Debug, Serialize)]
pub(super) struct Row {
    #[serde(flatten)]
    pub(super) finding: Finding,
    /// The command that shows more, as an argument vector.
    pub(super) next: Vec<String>,
}

/// The projects in folders for temporary files. Nobody makes one of them faster, so no finding is
/// about them.
#[derive(Debug, Default, Serialize)]
pub(super) struct Temporary {
    pub(super) projects: usize,
    pub(super) runs: usize,
    pub(super) time_ms: u64,
}

impl Told {
    pub(super) fn of(
        source: &Source,
        asked: &Asked,
        read: &Read,
        (m, view): (&ArgMatches, View),
    ) -> Result<Self, Failure> {
        let several = read.projects.len() > 1;
        let temporary = match (source.told.kind, several) {
            (Kind::Store, true) => Some(temporary()?),
            // An export hides the folders, and a project that was asked for counts wherever it is.
            _ => None,
        };
        let is_kept = |run: &&Command| {
            let left_out = temporary.as_ref().is_some_and(|t| t.contains(&run.project));
            !left_out
        };
        let (runs, left_out): (Vec<&Command>, Vec<&Command>) = asked.runs.iter().partition(is_kept);
        let days = days(read)?;
        let (found, writes, rebuilds, misses, ram) = match view {
            View::Summary => (
                fastgate_analyze::findings(&runs, &days, fastgate_analyze::MOST),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
            View::Improve => (
                fastgate_analyze::for_improve(&runs, &days),
                fastgate_analyze::recurring_writes(&runs),
                fastgate_analyze::recurring_builds(&runs),
                fastgate_analyze::recurring_misses(&runs),
                fastgate_analyze::ram_advice(&runs, &days, budget_of(source.told.kind)),
            ),
        };
        let next = Shown {
            export: matches!(source.told.kind, Kind::Export).then_some(&source.told.path),
            named: several || text(m, "project").is_some(),
            m,
        };
        let row = |finding: Finding| Row {
            next: next.command(&finding),
            finding,
        };
        Ok(Self {
            writes,
            rebuilds,
            misses,
            ram,
            first: found.first.into_iter().map(row).collect(),
            more: found.more,
            temporary: temporary.map(|_| Temporary::of(&left_out)),
        })
    }

    pub(super) fn write(&self, page: &mut Page) {
        page.part(match self.first.is_empty() {
            true => "What is worth doing: no rule found time that a change could win back",
            false => "What is worth doing, the most hours first",
        });
        for (nth, row) in self.first.iter().enumerate() {
            let finding = &row.finding;
            page.line(format!("  {}. {}", nth + 1, finding.message));
            page.line(format!("     evidence: {}", finding.evidence));
            page.line(format!("     {}: {}", finding.sure.word(), finding.why));
            if finding.counted_before_ms > 0 {
                let before = duration(finding.counted_before_ms);
                page.line(format!(
                    "     counted twice: up to {before} of it can be in the findings above too"
                ));
            }
            page.line(format!("     more: {}", row.next.join(" ")));
        }
        if self.more > 0 {
            page.line(format!(
                "  {} with fewer hours. Only red and green checks appear below a hundredth of the time of the runs",
                count(self.more, "more finding")
            ));
        }
        if let Some(left_out) = self.temporary.as_ref().filter(|t| t.runs > 0) {
            page.line(format!(
                "  left out: {} in folders for temporary files, with {} of {}",
                count(left_out.projects, "project"),
                count(left_out.runs, "run"),
                duration(left_out.time_ms)
            ));
        }
    }
}

/// The RAM cache limit that the runs of this source had to do with.
fn budget_of(kind: Kind) -> Option<fastgate_analyze::RamBudget> {
    match kind {
        Kind::Store => crate::commands::doctor::ram_budget_now(),
        // Another computer wrote the export, and it does not say what that one is set to.
        Kind::Export => None,
    }
}

fn temporary() -> Result<BTreeSet<String>, Failure> {
    let home = fastgate_store::Home::existing(&fastgate_store::locate()?)?;
    let found = home.map(|home| fastgate_projects::temporary(&home));
    Ok(found.transpose()?.unwrap_or_default())
}

impl Temporary {
    fn of(runs: &[&Command]) -> Self {
        let projects: BTreeSet<&str> = runs.iter().map(|run| run.project.as_str()).collect();
        let time: std::time::Duration = runs.iter().map(|run| run.whole).sum();
        Self {
            projects: projects.len(),
            runs: runs.len(),
            time_ms: u64::try_from(time.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// What the command of a finding needs so that it reads the same runs.
struct Shown<'a> {
    export: Option<&'a std::path::PathBuf>,
    /// Whether the project of this folder is not known to be the one of the finding.
    named: bool,
    m: &'a ArgMatches,
}

impl Shown<'_> {
    fn command(&self, finding: &Finding) -> Vec<String> {
        let one_run = |run: &String| vec!["run".to_owned(), run.clone()];
        let analyze = match &finding.next {
            Next::Target { project, target } => {
                let named = self.named || *project != finding.project;
                self.many(
                    vec!["--target".into(), target.clone()],
                    named.then_some(project),
                )
            }
            Next::Trend(target) => {
                let named = self.named.then_some(&finding.project);
                self.many(vec!["trend".into(), target.clone()], named)
            }
            Next::Run(run) => one_run(run),
            Next::Why { .. } if finding.rule == fastgate_analyze::Rule::UnopenedRecipe => {
                self.many(vec!["reuse".into()], self.named.then_some(&finding.project))
            }
            // A run report is available only with this machine's own project.
            Next::Why { target, run } if self.export.is_none() && !self.named => {
                let words = ["fastgate", "why", target, "--run", run];
                return words.map(str::to_owned).to_vec();
            }
            Next::Why { run, .. } => one_run(run),
        };
        let mut words = vec!["fastgate".to_owned(), "analyze".to_owned()];
        words.extend(analyze);
        if let Some(path) = self.export {
            words.extend(["--from".to_owned(), path.display().to_string()]);
        }
        words
    }

    /// The runs of a project in the time that was asked for.
    fn many(&self, mut words: Vec<String>, project: Option<&String>) -> Vec<String> {
        for name in ["since", "until"] {
            if let Some(asked) = text(self.m, name) {
                words.extend([format!("--{name}"), asked]);
            }
        }
        if let Some(project) = project {
            words.extend(["--project".to_owned(), project.clone()]);
        }
        words
    }
}
