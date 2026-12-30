//! What every tab knows beside its answer: the command that gave it, whether more than one project
//! is in it, and what a run or a target of it leads to.

use super::say;
use crate::analysis::Ask;
use crate::cx::Cx;
use crate::model::runs::outcome;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Cell, Goes, More, Row};
use fastgate_analyze::{Read, RunRow};

pub(super) struct Here<'a> {
    pub(super) cx: &'a Cx<'a>,
    /// The words after `fastgate analyze` whose answer the page shows.
    pub(super) words: Vec<String>,
}

impl<'a> Here<'a> {
    pub(super) fn of(cx: &'a Cx<'a>, ask: &Ask) -> Self {
        let words = match ask {
            Ask::Analyze(words) => words.clone(),
            Ask::Code { .. } | Ask::Improve { .. } => Vec::new(),
        };
        Self { cx, words }
    }

    /// Whether the runs are those of this machine, which alone has pages about each of them.
    pub(super) fn is_here(&self) -> bool {
        self.cx.scope.study.export.is_none()
    }

    /// The whole command of the page.
    pub(super) fn command(&self) -> More {
        analyze(self.words.clone())
    }

    /// The command of the page for one target of one project, or for the project where the filter
    /// names no such unit: it takes test targets alone.
    pub(super) fn of_target(&self, project: &str, kind: &str, target: &str) -> More {
        let kept = self.words.iter().filter(|word| *word != "--all-projects");
        let mut words: Vec<String> = kept.cloned().collect();
        let mut say = |name: &str, value: &str| {
            if !self.words.iter().any(|word| word == name) {
                words.extend([name.to_owned(), value.to_owned()]);
            }
        };
        say("--project", project);
        if kind == "test" {
            say("--target", target);
        }
        analyze(words)
    }

    pub(super) fn of_run(&self, run: &RunRow) -> More {
        let mut words = vec!["run".to_owned(), say::id(run).to_owned()];
        if let Some(export) = &self.cx.scope.study.export {
            words.extend(["--from".into(), export.path.to_string_lossy().into_owned()]);
        }
        analyze(words)
    }

    pub(super) fn run(&self, run: &RunRow) -> Goes {
        match self.is_here() {
            true => Goes::Run(run.run_id.clone()),
            false => Goes::Nowhere,
        }
    }

    pub(super) fn target(&self, project: &str, kind: &str, target: &str) -> Goes {
        match self.is_here() {
            true => Goes::Target {
                project: project.to_owned(),
                kind: kind.to_owned(),
                target: target.to_owned(),
            },
            false => Goes::Nowhere,
        }
    }

    pub(super) fn when(&self, ms: i64) -> String {
        crate::say::moment(&self.cx.facts.time, ms)
    }

    pub(super) fn project(&self, id: &str) -> String {
        self.cx.facts.names.project(id)
    }

    /// What one run is, as a row of a list tells it.
    pub(super) fn run_row(&self, run: &RunRow, cells: Vec<Cell>, facts: Vec<Group>) -> Row {
        let of_run = vec![
            Fact::new("Project", self.project(&run.project)),
            Fact::id("Run ID", say::id(run)),
            Fact::new("Started", self.when(run.started_ms)),
            result(run),
        ];
        Row {
            key: format!("ran:{}", run.run_id),
            cells,
            name: say::command(run),
            facts: std::iter::once(of_run).chain(facts).collect(),
            parts: Vec::new(),
            more: self.of_run(run),
            goes: self.run(run),
        }
    }

    /// The runs that were read, and what they do not say.
    pub(super) fn read(&self, read: &Read) -> Vec<Group> {
        let when = |ms: Option<i64>| ms.map(|ms| self.when(ms));
        let first = [
            Some(Fact::new("Runs", say::count(read.runs))),
            Some(Fact::new("Projects", say::count(read.projects.len()))),
            Fact::maybe("First run", when(read.first_ms)),
            Fact::maybe("Last run", when(read.last_ms)),
        ];
        // The core time is lacking by the target, as its own sum says, so that no reader sees two
        // numbers for one thing.
        let lacking = &read.lacking;
        let of_runs = |runs| (runs > 0).then(|| format!("in {}", say::runs(runs)));
        let of_targets = |n| (n > 0).then(|| format!("in {}", say::targets(n)));
        let lacking = [
            Fact::maybe("No stages", of_runs(lacking.stages)),
            Fact::maybe("No core time", of_targets(lacking.core_targets)),
            Fact::maybe("No threads", of_runs(lacking.threads)),
        ];
        vec![
            first.into_iter().flatten().collect(),
            lacking.into_iter().flatten().collect(),
        ]
    }
}

/// `fastgate analyze` with these words after it, which runs in any folder: they name the project.
fn analyze(words: Vec<String>) -> More {
    let program = ["fastgate", "analyze"].map(str::to_owned);
    let words: Vec<String> = program.into_iter().chain(words).collect();
    More::command(&words, None)
}

fn result(run: &RunRow) -> Fact {
    let (sign, word, role) = outcome(run.result);
    Fact::new("Result", format!("{sign} {word}")).colour(role)
}

/// A run's result as a cell.
pub(super) fn result_cell(run: &RunRow) -> Cell {
    let (sign, word, role) = outcome(run.result);
    Cell::new(format!("{sign} {word}")).colour(role)
}
