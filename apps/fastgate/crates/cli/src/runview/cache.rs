//! Explain reuse decisions without printing input values.

#[cfg(test)]
mod protected_tests;
#[cfg(test)]
mod tests;

use super::Picked;
use clap::ArgMatches;
use fastgate_config::{Run, RunKind};
use fastgate_diag::{Diagnostic, codes::home};
use fastgate_run::{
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

/// The reason `--no-cache`, or its alias `--rerun`, gives.
pub const BY_REQUEST: &str = "reuse was bypassed by request";
/// The reason `CTL_MERGE=1` gives.
pub const LANDING: &str = "landing checks use the full selection";
/// The note of a target that no cache decision reached while reuse was on.
pub const NOT_ELIGIBLE: &str = "the target was not eligible for reuse in this run";

/// Whether the caller is `ctl merge` landing a branch, which checks the full selection fresh.
pub fn landing() -> bool {
    std::env::var_os("CTL_MERGE").is_some_and(|value| value == "1")
}

pub fn bypass(m: &ArgMatches) -> Option<&'static str> {
    if m.get_flag("no-cache") {
        Some(BY_REQUEST)
    } else if m.contains_id("case") || m.contains_id("filter") {
        Some("the run selects individual cases")
    } else if landing() {
        Some(LANDING)
    } else {
        None
    }
}

/// Why a run that nothing bypassed still reuses no pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    Guard,
    WarmVerify,
    WarmCredit,
    NoCheckout,
    CheckoutBusy,
    InsideHolder,
    Serial,
    Enclosed,
}

impl Off {
    /// The first reason whose condition holds, in the order given, or `None` when reuse is on.
    pub fn first<const N: usize>(conditions: [(bool, Self); N]) -> Option<Self> {
        conditions
            .into_iter()
            .find_map(|(holds, off)| holds.then_some(off))
    }

    pub fn why(self) -> &'static str {
        match self {
            Self::Guard => "reuse needs the memory guard, and FASTGATE_GUARD is off",
            Self::WarmVerify => "--verify-warm-tools compares fresh runs, so reuse is off",
            Self::WarmCredit => "--use-warm-tools credits warm verdicts instead, so reuse is off",
            Self::NoCheckout => "the project is not in a Git checkout, so reuse is off",
            Self::CheckoutBusy => "another process holds this checkout, so reuse could not lock it",
            Self::InsideHolder => {
                "a process this run runs inside holds the checkout, so this run reuses no pass"
            }
            Self::Serial => "this selection runs serially, which reuses no pass",
            Self::Enclosed => "a run inside another run's grant reuses no pass",
        }
    }
}

/// Each target's note before any cache decision: bypassed with its reason, unkeyable with why
/// reuse is `off`, or, while reuse is on, not eligible until a decision replaces it.
pub fn notes<'a>(
    m: &ArgMatches,
    picked: &'a Picked,
    runs: &BTreeMap<String, Run>,
    off: Option<Off>,
) -> Vec<Note<'a>> {
    notes_with(bypass(m), m, picked, runs, off)
}

/// As [`notes`], with the bypass reason the caller decided: a gate names its own, such as
/// `--delta-git`, where the run it starts only sees `--no-cache`.
pub fn notes_with<'a>(
    bypass: Option<&'static str>,
    m: &ArgMatches,
    picked: &'a Picked,
    runs: &BTreeMap<String, Run>,
    off: Option<Off>,
) -> Vec<Note<'a>> {
    let reason = off.map_or(NOT_ELIGIBLE, Off::why);
    explained(bypass, m, picked, runs, |_| Cow::Borrowed(reason))
}

/// As [`notes`], with each target's own reason, for a run in which no target's settings allow
/// reuse.
pub fn notes_each<'a>(
    m: &ArgMatches,
    picked: &'a Picked,
    runs: &BTreeMap<String, Run>,
    reason: impl Fn(&str) -> String,
) -> Vec<Note<'a>> {
    explained(bypass(m), m, picked, runs, |target| {
        Cow::Owned(reason(target))
    })
}

fn explained<'a>(
    bypass: Option<&'static str>,
    m: &ArgMatches,
    picked: &'a Picked,
    runs: &BTreeMap<String, Run>,
    reason: impl Fn(&str) -> Cow<'static, str>,
) -> Vec<Note<'a>> {
    picked
        .targets
        .iter()
        .map(|target| {
            let (decision, why) = bypass.map_or_else(
                || (Decision::Unkeyable, reason(target)),
                |why| (Decision::Bypassed, Cow::Borrowed(why)),
            );
            let why = match detail(m, target, runs) {
                Some(detail) => Cow::Owned(format!("{why}. {detail}")),
                None => why,
            };
            Note {
                target,
                decision,
                why,
            }
        })
        .collect()
}

/// What `--why` adds after a target's reason whatever its decision: where each of its Go parts
/// keeps its build cache and whether Go trims paths. `None` when the run did not ask why or the
/// target has no Go part.
pub fn detail(m: &ArgMatches, target: &str, runs: &BTreeMap<String, Run>) -> Option<String> {
    if !m.get_flag("why") {
        return None;
    }
    let sources = go_sources(target, runs);
    (!sources.is_empty()).then(|| sources.join(". "))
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
