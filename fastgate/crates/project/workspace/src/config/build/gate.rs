//! `[gate] without` and `[gate.without-paths]`: the rungs and the paths a project leaves
//! unchecked on purpose, checked against its units.

use crate::config::de::Sourced;
use crate::config::keys::gate::{GateRung, WithoutPathsSection};
use crate::select::matcher::PatternSet;
use crate::select::{Model, Pattern};
use fastgate_diag::{Diagnostic, codes};

/// The rungs `[gate] without` names, each once. A listed rung that has a unit is a fault, because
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
        if let Some((name, _)) = unit {
            faults.push(entry.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without` names {}, but the target `{name}` is a {} unit; remove one of the two",
                    rung.name(),
                    rung.name()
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

/// `[gate.without-paths]` compiled: per rung, the globs whose changed sources need no pass there.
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

/// Compiles each rung's globs with the selection glob rules. A glob with no literal character,
/// such as `**` or `*`, is refused, because it waives a whole rung, which `[gate] without` says
/// on purpose. A rung that `[gate] without` already leaves out takes no paths, because the two
/// would say the same thing twice.
pub(super) fn without_paths(
    section: &WithoutPathsSection,
    without: &[GateRung],
    faults: &mut Vec<Diagnostic>,
) -> WithoutPaths {
    let mut compiled = WithoutPaths::default();
    for rung in GateRung::ALL {
        let globs = section.of(rung);
        let Some(first) = globs.first() else {
            continue;
        };
        if without.contains(&rung) {
            faults.push(first.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without-paths.{0}` waives paths on the {0} rung, which `gate.without` \
                     already leaves out; remove one of the two",
                    rung.name()
                ),
            ));
            continue;
        }
        let mut ok = true;
        for glob in globs {
            let why = if catch_all(&glob.value) {
                format!(
                    "`{}` matches every path; name the rung in `gate.without` to leave the whole \
                     {} rung out",
                    glob.value,
                    rung.name()
                )
            } else if glob.value.starts_with('!') {
                format!(
                    "`{}` reads as a negation, which `gate.without-paths` does not take; list only \
                     the paths to leave unchecked",
                    glob.value
                )
            } else {
                continue;
            };
            ok = false;
            faults.push(glob.diagnostic(&codes::config::BAD_VALUE, why));
        }
        let patterns = super::rules::patterns(globs, faults);
        let what = format!("`gate.without-paths.{}`", rung.name());
        let set = PatternSet::new(&patterns, &what, faults).filter(|_| ok);
        match rung {
            GateRung::Lint => compiled.lint = set,
            GateRung::Typecheck => compiled.typecheck = set,
        }
    }
    compiled
}

/// Whether a glob holds no literal character, so it matches paths of every folder and name.
fn catch_all(glob: &str) -> bool {
    glob.split('/')
        .all(|part| part.chars().all(|c| matches!(c, '*' | '?')))
}
