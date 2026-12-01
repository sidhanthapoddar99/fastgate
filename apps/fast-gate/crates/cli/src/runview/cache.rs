//! Explain reuse decisions without printing input values.

#[cfg(test)]
mod protected_tests;

use super::Picked;
use clap::ArgMatches;
use fast_gate_config::{Run, RunKind};
use fast_gate_diag::{Diagnostic, codes::home};
use fast_gate_run::{
    folder::Folder,
    go_test::{cache::Source, trimpath::Trimpath},
};
use serde::Serialize;
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Serialize)]
pub struct Note<'a> {
    pub target: &'a str,
    pub decision: Decision,
    pub why: Cow<'a, str>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Bypassed,
    Unkeyable,
    Hit,
    Miss,
}

pub fn bypass(m: &ArgMatches) -> Option<&'static str> {
    if m.get_flag("no-cache") {
        Some("reuse was bypassed by request")
    } else if m.contains_id("case") || m.contains_id("filter") {
        Some("the run selects individual cases")
    } else if std::env::var_os("CTL_MERGE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        Some("landing checks use the full selection")
    } else {
        None
    }
}

pub fn notes<'a>(
    m: &ArgMatches,
    picked: &'a Picked,
    runs: &BTreeMap<String, Run>,
) -> Vec<Note<'a>> {
    let bypass = bypass(m);
    picked
        .targets
        .iter()
        .map(|target| {
            let reason = match runs.get(target).map(|run| &run.kind) {
                Some(RunKind::Nextest(_)) => "this runner has no reusable whole-command verdict",
                _ => "ordinary results caching was unavailable for this run",
            };
            let (decision, why) = bypass.map_or((Decision::Unkeyable, reason), |why| {
                (Decision::Bypassed, why)
            });
            let why = if m.get_flag("why") {
                let sources = go_sources(target, runs);
                if sources.is_empty() {
                    Cow::Borrowed(why)
                } else {
                    Cow::Owned(format!("{why}. {}", sources.join(". ")))
                }
            } else {
                Cow::Borrowed(why)
            };
            Note {
                target,
                decision,
                why,
            }
        })
        .collect()
}

fn go_sources(target: &str, runs: &BTreeMap<String, Run>) -> Vec<String> {
    let Some(run) = runs.get(target) else {
        return Vec::new();
    };
    match &run.kind {
        RunKind::Go(go) => vec![format!(
            "{target}: {}. {}",
            Source::of(&run.env).reason(),
            Trimpath::of(go.trimpath, &run.env).reason()
        )],
        RunKind::Parts(parts) => parts
            .iter()
            .flat_map(|part| go_sources(part, runs))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn retain(folder: &Folder, notes: &[impl Serialize]) -> Option<Diagnostic> {
    let saved = serde_json::to_vec(notes)
        .map_err(|e| e.to_string())
        .and_then(|bytes| folder.replace("cache.json", &bytes));
    saved
        .err()
        .map(|why| Diagnostic::warning(&home::HOME_IO, why))
}
