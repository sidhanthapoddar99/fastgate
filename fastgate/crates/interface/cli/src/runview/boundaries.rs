//! A command-line scope is a union of exact target names and the automatic test targets in each
//! named boundary. Groups with `when: asked` stay out of a boundary's name and are named in one
//! line, so they start only by their full name or with `--all`. A change set can narrow that
//! union, never expand it.

use super::{Failure, Picked, from_changed, named};
use crate::selection::unseen::Sight;
use fastgate_diag::{Diagnostic, codes::run::UNKNOWN_TARGET};
use fastgate_workspace::config::{Loaded, RunKind};
use fastgate_workspace::select::{Rung, SelectionKind};
use std::collections::BTreeSet;

pub(super) fn explicit(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    names: &[String],
    (changed, sight): (Option<&str>, Sight<'_>),
) -> Result<(Picked, Vec<String>), Failure> {
    let mut selected = Vec::new();
    let mut typed = Vec::new();
    let mut skipped_asked = Vec::new();
    for name in names {
        if !loaded.project.boundary.contains_key(name) {
            selected.push(name.clone());
            typed.push(name.clone());
            continue;
        }
        let (auto, asked) = boundary_targets(loaded, name);
        if auto.is_empty() {
            return Err(no_automatic_tests(name, &asked));
        }
        selected.extend(auto);
        skipped_asked.extend(asked);
    }
    let mut scope = named(loaded, &selected)?;
    let typed = if typed.is_empty() {
        Vec::new()
    } else {
        named(loaded, &typed)?.targets
    };
    skipped_asked.retain(|target| !scope.targets.contains(target));
    skipped_asked.sort();
    skipped_asked.dedup();
    let Some(base) = changed else {
        scope.asked = skipped_asked;
        return Ok((scope, typed));
    };
    let made = crate::commands::plan::changed(
        loaded,
        base,
        Rung::Test,
        opened.repo()?,
        (Some(&scope.targets), sight),
    )?;
    let mut picked = from_changed(loaded, made);
    picked.asked.retain(|target| skipped_asked.contains(target));
    Ok((picked, typed))
}

fn boundary_targets(loaded: &Loaded, name: &str) -> (Vec<String>, Vec<String>) {
    let is_opt_in = |target: &str| {
        loaded
            .config
            .model
            .targets
            .get(target)
            .is_some_and(|t| t.selection == SelectionKind::OptIn)
    };
    let (mut part_of_auto, mut part_of_any) = (BTreeSet::new(), BTreeSet::new());
    for (run_name, run) in &loaded.config.runs {
        if let RunKind::Parts(parts) = &run.kind {
            for part in parts {
                part_of_any.insert(part.as_str());
                if !is_opt_in(run_name) {
                    part_of_auto.insert(part.as_str());
                }
            }
        }
    }
    let (mut auto, mut asked) = (Vec::new(), Vec::new());
    for target in loaded.config.runs.keys() {
        if crate::selection::boundaries::of(loaded, target) != Some(name) {
            continue;
        }
        if is_opt_in(target) && !part_of_auto.contains(target.as_str()) {
            if !part_of_any.contains(target.as_str()) {
                asked.push(target.clone());
            }
        } else {
            auto.push(target.clone());
        }
    }
    (auto, asked)
}

fn no_automatic_tests(name: &str, asked: &[String]) -> Failure {
    if asked.is_empty() {
        let cause = format!("boundary `{name}` has no tests");
        return Diagnostic::error(&UNKNOWN_TARGET, cause).into();
    }
    let cause = format!(
        "boundary `{name}` has only `when: asked` checks: {}",
        asked.join(", ")
    );
    let note = format!(
        "run one by name, such as `fastgate run {}`, or run everything with `fastgate run --all`",
        asked[0]
    );
    Diagnostic::error(&UNKNOWN_TARGET, cause).note(note).into()
}
