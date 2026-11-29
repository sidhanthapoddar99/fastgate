//! fast-gate's selection over Studio's fast-gate.toml.

use crate::oracle::{Answer, Status};
use fast_gate_config::{Find, LoadOptions};
use fast_gate_select::{Changes, Compiled, Outcome, Plan, Reason, Why, select};
use std::path::Path;

/// Loads and validates the checkout's fast-gate.toml with no global config, variables or flags.
pub fn load(studio: &Path) -> Compiled {
    load_file(&studio.join("fast-gate.toml"))
}

/// Loads and validates one fast-gate.toml.
pub fn load_file(file: &Path) -> Compiled {
    let options = LoadOptions::files_only(Find::File(file.to_path_buf()));
    let loaded = match fast_gate_config::load(&options) {
        Ok(l) => l,
        Err(faults) => panic!("Studio's fast-gate.toml does not load: {faults:#?}"),
    };
    match Compiled::new(loaded.config.model) {
        Ok(c) => c,
        Err(faults) => panic!("Studio's fast-gate.toml is invalid: {faults:#?}"),
    }
}

pub fn status(outcome: Outcome) -> Status {
    match outcome {
        Outcome::Selected | Outcome::FullRun => Status::Selected,
        Outcome::Unowned => Status::Unowned,
        Outcome::NoTargetReached => Status::NoReach,
        Outcome::AllIgnored => Status::Docs,
        Outcome::NothingChanged => Status::Empty,
    }
}

/// fast-gate's plan for these changes, and its answer in the oracle's words: the targets that run.
pub fn answer(compiled: &Compiled, changes: &Changes) -> (Answer, Plan) {
    let plan = match select(compiled, changes) {
        Ok(p) => p,
        Err(faults) => panic!("selection failed for {:?}: {faults:#?}", changes.paths),
    };
    let answer = Answer {
        status: status(plan.outcome),
        targets: plan.run_names().map(String::from).collect(),
    };
    (answer, plan)
}

/// One reason as a line: the path, the rule and the steps to the target.
pub fn describe(reason: &Reason) -> String {
    let path = reason.path.as_deref().unwrap_or("-");
    let rule = |r: &fast_gate_select::RuleRef| {
        let line = r
            .pattern
            .source
            .line
            .map_or(String::new(), |l| format!(":{l}"));
        format!(
            "rule {} `{}` (fast-gate.toml{line})",
            r.index, r.pattern.glob
        )
    };
    match &reason.why {
        Why::Reads { pattern } => format!("{path}: reads `{}`", pattern.glob),
        Why::Owner {
            rule: r,
            owner,
            via,
        }
        | Why::Selects {
            rule: r,
            owner,
            via,
        } => {
            let kind = if matches!(reason.why, Why::Selects { .. }) {
                "selects"
            } else {
                "reaches"
            };
            format!("{path}: {} → {owner} {kind} {}", rule(r), via.join(" → "))
        }
        other => format!("{path}: {other:?}"),
    }
}
