//! What `run` and `times` share beyond selection: which targets a run takes and which it leaves
//! out, the project's home folder and ID, the slow-first order from history, the timings a run
//! records, and the run's output.

pub mod failures;
pub mod output;
pub mod progress;

use crate::frame::spec::Failure;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_home::{Home, ProjectId};
use fast_gate_run::CaseId;
use fast_gate_select::{Plan, SelectionKind};
use std::collections::BTreeMap;

/// How many of a target's slowest known cases start first.
pub const SLOW_FIRST: usize = 100;

/// The targets a run takes, and those it leaves out with the reason.
pub struct Picked {
    pub targets: Vec<String>,
    pub header: String,
    pub left_out: Vec<(String, String)>,
    /// The exit a run takes with no target to run: 0 when every changed path was ignored, 3 when
    /// nothing changed.
    pub early_exit: Option<u8>,
    pub base: Option<String>,
}

/// The targets named on the command line, each checked against the config.
pub fn named(loaded: &Loaded, names: &[String]) -> Result<Picked, Failure> {
    let known: Vec<String> = loaded.config.model.targets.keys().cloned().collect();
    let mut faults = Vec::new();
    for n in names.iter().filter(|n| !known.contains(n)) {
        let mut d = Diagnostic::error(&code::UNKNOWN_TARGET, format!("no target is named `{n}`"));
        if let Some(close) = crate::frame::suggest::closest(n, &known) {
            d = d.note(format!("closest: {close}"));
        }
        faults.push(d);
    }
    if !faults.is_empty() {
        return Err(Failure(faults));
    }
    let left_out = known
        .iter()
        .filter(|k| !names.contains(k))
        .map(|k| (k.clone(), "not named".to_owned()))
        .collect();
    Ok(Picked {
        targets: names.to_vec(),
        header: format!("{} named target(s)", names.len()),
        left_out,
        early_exit: None,
        base: None,
    })
}

/// The targets a plan runs, and every other target with why selection left it out.
pub fn from_plan(loaded: &Loaded, plan: &Plan, header: String, base: Option<String>) -> Picked {
    let targets: Vec<String> = plan.run_names().map(str::to_owned).collect();
    let mut left_out = Vec::new();
    for (name, t) in &loaded.config.model.targets {
        if targets.contains(name) {
            continue;
        }
        let why = if let Some(c) = plan.covered.iter().find(|c| &c.target.name == name) {
            format!("covered by {}", c.by)
        } else {
            match t.selection {
                SelectionKind::OptIn => "opt-in: runs only by name".to_owned(),
                SelectionKind::Affected if base.is_none() => {
                    "affected: runs only when changes reach it".to_owned()
                }
                _ => "the changes do not reach it".to_owned(),
            }
        };
        left_out.push((name.clone(), why));
    }
    Picked {
        targets,
        header,
        left_out,
        early_exit: plan.outcome.run_exit(),
        base,
    }
}

/// The open home and the project's ID: `project.id`, or else the repository's shared git folder,
/// so every worktree of a repository shares one history.
pub fn home_and_project(loaded: &Loaded) -> Result<(Home, ProjectId), Failure> {
    let located = fast_gate_home::locate()?;
    let home = Home::open(&located)?;
    let id = match &loaded.config.project_id {
        Some(id) => ProjectId::explicit(id)?,
        None => {
            let repo = fast_gate_git::Repo::open(&loaded.root)?;
            ProjectId::from_git_common_dir(&repo.common_dir()?)
        }
    };
    Ok((home, id))
}

/// Each target's slowest known cases, slowest first, with nextest priorities from 100 down.
pub fn priorities(
    home: &Home,
    project: &ProjectId,
    targets: &[String],
) -> fast_gate_diag::Result<BTreeMap<String, Vec<(CaseId, i32)>>> {
    let mut out = BTreeMap::new();
    let Some(reader) = fast_gate_timings::open_reader(home)? else {
        return Ok(out);
    };
    for t in targets {
        let mut cases = fast_gate_timings::case_stats(&reader, project.as_str(), Some(t))?;
        cases.sort_by(|a, b| b.stats.p95_ms.total_cmp(&a.stats.p95_ms));
        let top: Vec<(CaseId, i32)> = cases
            .into_iter()
            .take(SLOW_FIRST)
            .zip((1..=100).rev())
            .map(|(c, p)| (CaseId(c.case_id), p))
            .collect();
        if !top.is_empty() {
            out.insert(t.clone(), top);
        }
    }
    Ok(out)
}
