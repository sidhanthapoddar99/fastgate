//! What the command line left out of a run, so that nobody takes a narrowed run for a full pass.

use super::{Picked, covered, verdict};
use crate::selection::asked::{Asked, Cases, Names};
use crate::selection::step::{Step, listed};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{SelectionKind, Target};
use serde::{Deserialize, Serialize};

/// The most names that the line gives.
const SHOWN: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Narrowed {
    /// What narrowed it: `names`, or a flag without its dashes.
    by: Vec<String>,
    /// The kinds of check that the project has and the run did not take.
    kinds: Vec<String>,
    /// The checks that the changes do not reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unreached: Option<Unreached>,
    line: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Unreached {
    pub(crate) checks: usize,
    pub(crate) of: usize,
}

impl Narrowed {
    /// `unreached` counts the checks that the changes do not reach, where a run knows them.
    pub(crate) fn of(asked: &Asked, loaded: &Loaded, unreached: Option<Unreached>) -> Option<Self> {
        let kinds: Vec<&str> = match &asked.names {
            Some(_) => Vec::new(),
            None => left_kinds(asked, loaded),
        };
        let flags = [
            (asked.names.is_some(), "names"),
            (asked.only && !kinds.is_empty(), "only"),
            (asked.cases == Cases::Filter, "filter"),
            (asked.cases == Cases::Case, "case"),
            (asked.since.is_some(), "delta"),
        ];
        let by: Vec<String> = flags
            .into_iter()
            .filter(|(narrows, _)| *narrows)
            .map(|(_, name)| name.to_owned())
            .collect();
        if by.is_empty() {
            return None;
        }
        let unreached = unreached.filter(|_| asked.since.is_some());
        let named = asked.names.as_ref().map(|names| but(asked, loaded, names));
        let left = (!kinds.is_empty()).then(|| match asked.only {
            true => format!("{} ({})", listed(&kinds), asked.only_flag()),
            false => listed(&kinds),
        });
        let cases = asked.cases.flag();
        let cases = cases.map(|flag| format!("the cases outside `{flag}`"));
        let since = asked.since.as_deref();
        let since = since.map(|since| match unreached {
            Some(Unreached { checks, of }) if checks > 0 => {
                format!("{checks} of {of} checks, which the changes since {since} do not reach")
            }
            _ => format!("what the changes since {since} do not reach"),
        });
        let parts = [named, left, cases, since].into_iter().flatten();
        let parts: Vec<String> = parts.collect();
        Some(Self {
            by,
            kinds: kinds.into_iter().map(str::to_owned).collect(),
            unreached,
            line: verdict::single_line(&format!("not checked: {}", parts.join("; "))),
        })
    }
}

/// `every check but api.unit`, or with a boundary `every check but those of api`.
fn but(asked: &Asked, loaded: &Loaded, names: &Names) -> String {
    let of = match asked.only {
        true => {
            let words: Vec<_> = asked.steps.iter().map(|step| step.word()).collect();
            format!("{} of ", listed(&words))
        }
        false => "those of ".to_owned(),
    };
    if names.typed.len() > SHOWN {
        return format!("every check but the {} named", names.typed.len());
    }
    let shown = names
        .typed
        .iter()
        .map(|word| match loaded.project.boundary.contains_key(word) {
            true => format!("{of}{word}"),
            false => word.clone(),
        });
    let shown: Vec<String> = shown.collect();
    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    format!("every check but {}", listed(&shown))
}

/// The kinds that the run does not take. fastgate has checks of its own beside the project's, so
/// every project has the last kind.
fn left_kinds(asked: &Asked, loaded: &Loaded) -> Vec<&'static str> {
    let targets = &loaded.config.model.targets;
    let has = |step: Step| {
        let on = |target: &Target| {
            Step::of(target.rung) == step && target.selection != SelectionKind::OptIn
        };
        step == Step::Check || targets.values().any(on)
    };
    let left = Step::ALL
        .into_iter()
        .filter(|step| !asked.steps.contains(step));
    left.filter(|step| has(*step)).map(Step::word).collect()
}

/// Names each check that `picked` does not run, with why, and what the command line narrowed.
pub(super) fn tell(loaded: &Loaded, asked: &Asked, picked: &mut Picked) {
    picked.left_out = left_out(loaded, asked);
    (picked.left_out).retain(|(name, _)| !picked.targets.contains(name));
    // A case has another ID under a target with parts than in the part itself, so the choice of
    // one case leaves every target that may hold it.
    if asked.cases != Cases::Case && (asked.names.is_some() || asked.since.is_none()) {
        covered::leave_out(loaded, picked);
    }
    let unreached = asked.since.as_ref().map(|_| {
        let on = asked.steps.iter().flat_map(|step| asked.on(loaded, *step));
        let of = on.count();
        let checks = of.saturating_sub(picked.targets.len());
        Unreached { checks, of }
    });
    picked.narrowed = Narrowed::of(asked, loaded, unreached);
}

/// Each check of the project, with why a run leaves it out when it does not run.
pub(crate) fn left_out(loaded: &Loaded, asked: &Asked) -> Vec<(String, String)> {
    let every = loaded.config.model.targets.iter();
    every
        .map(|(name, target)| (name.clone(), why(asked, name, target).to_owned()))
        .collect()
}

/// Why a run leaves out the check `name`: no change reaches it, or the run does not take it.
pub(crate) fn why(asked: &Asked, name: &str, target: &Target) -> &'static str {
    let step = Step::of(target.rung);
    if asked.takes(step, name, target) {
        "the changes do not reach it"
    } else if asked.names.is_some() {
        "not named"
    } else if !asked.steps.contains(&step) {
        "the run takes no check of its kind"
    } else {
        "`when: asked`: runs only by name or with `fastgate run --all`"
    }
}

#[cfg(test)]
mod tests;
