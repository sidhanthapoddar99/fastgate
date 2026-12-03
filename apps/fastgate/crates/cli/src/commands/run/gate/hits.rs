//! Build the test rung's read-only credit from the shared ordinary lookup.

use super::{Home, Loaded, Picked, ProjectId, RunId, work};
use crate::commands::run::machine::ordinary_lookup::{Answer, Source, answer};
use crate::frame::spec::Outcome;
use crate::runview::{
    cache::Note,
    output::{Shown, outcome, whole_pass},
};
use fastgate_cache::declared::SelectionMemo;
use fastgate_home::Area;
use fastgate_run::session::Report;
use serde::Serialize;
use std::ffi::OsString;
use std::time::Duration;

#[derive(Serialize)]
struct TimedNote<'a> {
    #[serde(flatten)]
    note: Note<'a>,
    lane: &'static str,
    validate_ms: u64,
}

pub(in crate::commands) fn gate_test_hits(
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    ambient: Vec<(OsString, OsString)>,
) -> Result<Outcome, String> {
    let run = RunId::generate();
    let work = super::machine::Work {
        result_reuse: true,
        ..work(loaded, project, picked, &run)
    };
    let memo = SelectionMemo::default();
    let source = Source::batch(&work, home, &memo, ambient).without_sampling();
    let mut credits = Vec::new();
    for target in &picked.targets {
        if !super::super::ordinary_cache::declared(loaded, target) {
            return Err("the test target does not declare its inputs".into());
        }
        match answer(&source, target) {
            Answer::Hit {
                credit,
                lane,
                validate,
            } if credit.single_pass() => {
                credits.push((credit, lane, validate));
            }
            Answer::Miss { why, sampled: None } => return Err(why),
            Answer::Miss {
                sampled: Some(origin),
                ..
            } => {
                return Err(format!("the test pass from {origin} requires a sample"));
            }
            Answer::Hit { .. } => return Err("the pass is not from a single command".into()),
        }
    }
    let run_dir = home
        .path(Area::Runs)
        .join(project.folder_name())
        .join(run.as_str());
    let timed: Vec<_> = credits
        .iter()
        .map(|(credit, lane, elapsed)| TimedNote {
            note: credit.note(),
            lane,
            validate_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
        })
        .collect();
    let notes: Vec<_> = credits.iter().map(|(credit, _, _)| credit.note()).collect();
    let report = report(picked, &run_dir);
    let outcome = outcome(&Shown {
        cache_notes: &notes,
        explain_cache: true,
        picked,
        report: &report,
        run_id: run.as_str(),
        run_dir: &run_dir,
        max_output: 30,
        quiet: false,
        rerun: work.rerun,
    });
    let mut targets = outcome.parts().1["targets"].clone();
    if let Some(targets) = targets.as_array_mut() {
        for target in targets {
            if let Some(fields) = target.as_object_mut() {
                fields.remove("log");
            }
        }
    }
    Ok(outcome
        .omit_fields(&["run_id", "run_dir", "log"])
        .field("targets", targets)
        .field("cache", timed)
        .field("root", &loaded.root))
}

fn report(picked: &Picked, run_dir: &std::path::Path) -> Report {
    Report {
        no_work: None,
        targets: picked
            .targets
            .iter()
            .map(|target| {
                whole_pass(
                    target,
                    run_dir.join(format!("{target}.log")),
                    Duration::ZERO,
                )
            })
            .collect(),
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}
