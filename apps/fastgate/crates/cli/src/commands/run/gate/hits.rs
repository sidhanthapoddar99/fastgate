//! Build the test rung from passes verified before admission.

use super::{Home, Loaded, Picked, ProjectId, RunId, work};
use crate::commands::run::{
    machine::{
        ordinary_lookup::{Answer, Credit, Source, answer},
        tree,
    },
    ordinary_cache::{LANE, keyed_environment, tree_keyed_environment},
};
use crate::frame::spec::Outcome;
use crate::runview::{
    cache::Note,
    output::{Shown, outcome, whole_pass},
};
use fastgate_cache::declared::SelectionMemo;
use fastgate_home::Area;
use fastgate_run::session::Report;
use serde::Serialize;
use std::time::Duration;
use std::{collections::BTreeMap, ffi::OsString};

#[derive(Serialize)]
struct TimedNote<'a> {
    #[serde(flatten)]
    note: Note<'a>,
    lane: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    lane_detail: Option<String>,
    validate_ms: u64,
}

pub(in crate::commands) struct TestCredit {
    pub(in crate::commands) outcome: Outcome,
    pub(in crate::commands) tree_recipes:
        BTreeMap<String, Vec<crate::commands::worktree_cache::Recipe>>,
    pub(in crate::commands) speculative_origins: Vec<String>,
}

impl TestCredit {
    pub(in crate::commands) fn ordinary(outcome: Outcome) -> Self {
        Self {
            outcome,
            tree_recipes: BTreeMap::new(),
            speculative_origins: Vec::new(),
        }
    }
}

pub(in crate::commands) fn gate_test_hits(
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    ambient: Vec<(OsString, OsString)>,
) -> Result<TestCredit, String> {
    if let Some(why) = picked
        .targets
        .iter()
        .find_map(|target| loaded.fresh_test_reason(target))
    {
        return Err(why.into());
    }
    let run = RunId::generate();
    let tree = tree::enabled(loaded);
    let work = super::machine::Work {
        result_reuse: true,
        trace_undeclared: tree,
        ..work(loaded, project, picked, &run)
    };
    let memo = SelectionMemo::default();
    let ambient = if tree {
        tree_keyed_environment(ambient.into_iter(), true).collect()
    } else {
        keyed_environment(ambient.into_iter(), true).collect()
    };
    let source = Source::batch(&work, home, &memo, ambient).without_sampling();
    if tree {
        return tree_credit(&source);
    }
    ordinary_credit(&source, loaded, picked, home, project, &run, work.rerun)
}

fn tree_credit(source: &Source<'_, '_>) -> Result<TestCredit, String> {
    let credits = tree::batch(source)?;
    let mut tree_recipes = BTreeMap::new();
    let mut notes = Vec::with_capacity(credits.len());
    for credit in &credits {
        let (target, key, elapsed, lane) = credit
            .tree_credit()
            .ok_or("missing tree recipe for a test pass")?;
        tree_recipes.insert(target.to_owned(), key.to_vec());
        notes.push(TimedNote {
            note: credit.note(),
            lane: if lane.is_strict() {
                lane.to_string()
            } else {
                LANE.to_owned()
            },
            lane_detail: Some(lane.to_string()),
            validate_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
        });
    }
    let outcome = without_run_paths(tree::batch_outcome(source, &credits)).field("cache", notes);
    let speculative_origins = credits
        .iter()
        .flat_map(Credit::speculative_origins)
        .map(str::to_owned)
        .collect();
    Ok(TestCredit {
        outcome,
        tree_recipes,
        speculative_origins,
    })
}

fn ordinary_credit(
    source: &Source<'_, '_>,
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    run: &RunId,
    rerun: &str,
) -> Result<TestCredit, String> {
    let mut credits = Vec::new();
    for target in &picked.targets {
        if !super::super::ordinary_cache::declared(loaded, target) {
            return Err("the test target does not declare its inputs".into());
        }
        match answer(source, target) {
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
            lane: (*lane).to_owned(),
            lane_detail: None,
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
        rerun,
    });
    Ok(TestCredit::ordinary(
        without_run_paths(outcome)
            .field("cache", timed)
            .field("root", &loaded.root),
    ))
}

fn without_run_paths(outcome: Outcome) -> Outcome {
    let mut targets = outcome.parts().1["targets"].clone();
    if let Some(targets) = targets.as_array_mut() {
        for target in targets {
            if let Some(fields) = target.as_object_mut() {
                fields.remove("log");
            }
        }
    }
    outcome
        .omit_fields(&["run_id", "run_dir", "log"])
        .field("targets", targets)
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
