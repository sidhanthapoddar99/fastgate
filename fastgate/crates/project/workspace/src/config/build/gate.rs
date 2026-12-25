//! `gate.without` and `except`: the rungs and the paths that a project leaves unchecked on purpose,
//! checked against its units.

use crate::config::de::Sourced;
use crate::config::keys::gate::{GateRung, WithoutPathsSection};
use crate::select::matcher::PatternSet;
use crate::select::{Model, Pattern, Rung};
use fastgate_diag::{Diagnostic, codes};

/// The rungs `gate.without` names, each once. A listed rung that has a unit is a fault, because
/// the gate would then run a unit the project says it does not have.
pub(super) fn without(
    listed: &[Sourced<GateRung>],
    model: &Model,
    faults: &mut Vec<Diagnostic>,
) -> Vec<GateRung> {
    let mut rungs = Vec::new();
    for entry in listed {
        let rung = entry.value;
        let unit = model
            .targets
            .iter()
            .find(|(_, target)| rung.units().contains(&target.rung));
        if let Some((name, target)) = unit {
            let also = match target.rung {
                Rung::Format => ", and a format check counts as lint",
                _ => "",
            };
            faults.push(entry.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without` says that the project has no `{}`, but it has the check \
                     `{name}`{also}; remove one of the two",
                    rung.name(),
                ),
            ));
        }
        if !rungs.contains(&rung) {
            rungs.push(rung);
        }
    }
    rungs.sort();
    rungs
}

/// Per rung, the globs whose changed sources need no pass there.
#[derive(Debug, Clone, Default)]
pub struct WithoutPaths {
    lint: Option<PatternSet>,
    typecheck: Option<PatternSet>,
}

impl PartialEq for WithoutPaths {
    fn eq(&self, other: &Self) -> bool {
        GateRung::ALL
            .into_iter()
            .all(|rung| self.patterns(rung) == other.patterns(rung))
    }
}

impl WithoutPaths {
    fn set(&self, rung: GateRung) -> Option<&PatternSet> {
        match rung {
            GateRung::Lint => self.lint.as_ref(),
            GateRung::Typecheck => self.typecheck.as_ref(),
        }
    }

    fn compile(&mut self, rung: GateRung, globs: &[Sourced<String>], faults: &mut Vec<Diagnostic>) {
        let patterns = super::rules::patterns(globs, faults);
        let what = format!("the paths that {} leaves out", rung.name());
        let set = PatternSet::new(&patterns, &what, faults);
        match rung {
            GateRung::Lint => self.lint = set,
            GateRung::Typecheck => self.typecheck = set,
        }
    }

    /// The globs for `rung`, in written order.
    pub fn patterns(&self, rung: GateRung) -> &[Pattern] {
        self.set(rung).map_or(&[], PatternSet::patterns)
    }

    /// The first glob for `rung` that matches `path`, the rule that waives it.
    pub fn waives(&self, rung: GateRung, path: &str) -> Option<&Pattern> {
        self.set(rung)?.first_match(path)
    }

    /// The index of every glob for `rung` that matches `path`, in written order.
    pub fn matching(&self, rung: GateRung, path: &str) -> Vec<usize> {
        self.set(rung)
            .map_or_else(Vec::new, |set| set.matching(path))
    }

    pub fn is_empty(&self) -> bool {
        GateRung::ALL
            .into_iter()
            .all(|rung| self.patterns(rung).is_empty())
    }
}

/// Compiles the globs of each rung that no check looks at. A rung that `without` already leaves out
/// needs none.
pub(super) fn unchecked(
    section: &WithoutPathsSection,
    without: &[GateRung],
    faults: &mut Vec<Diagnostic>,
) -> WithoutPaths {
    let mut compiled = WithoutPaths::default();
    for rung in GateRung::ALL {
        let globs = section.of(rung);
        if !globs.is_empty() && !without.contains(&rung) {
            compiled.compile(rung, globs, faults);
        }
    }
    compiled
}
