//! A language that one gate rung checks and the other does not, so `fastgate gate` cannot pass after
//! an edit to a file of that language.

use crate::commands::native_check::Kind;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::lint::{ONE_RUNG, WAIVER_MATCHES_NOTHING};
use fastgate_workspace::check::{Language, Tool, Unit};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::select::Rung;
use std::fmt::Write as _;

/// A native unit that covers its language's files on one gate rung.
struct Covers<'a> {
    name: &'a str,
    rung: GateRung,
    language: Language,
    unit: &'a Unit,
}

/// One warning for each native lint or typecheck unit whose language and folder no unit on the
/// other rung checks, and that does not answer for the other rung itself, while the gate runs that rung and the unit's folder holds a tracked file of
/// the language.
pub(super) fn warnings(loaded: &Loaded, tracked: &[String]) -> Vec<Diagnostic> {
    let covers: Vec<Covers<'_>> = loaded
        .config
        .checks
        .iter()
        .filter_map(|(name, check)| {
            let rung = match loaded.config.model.targets[name].rung {
                Rung::Lint => GateRung::Lint,
                Rung::Typecheck => GateRung::Typecheck,
                _ => return None,
            };
            let language = check.unit.tool.language()?;
            Some(Covers {
                name,
                rung,
                language,
                unit: &check.unit,
            })
        })
        .collect();
    covers
        .iter()
        .filter_map(|one| {
            let other = match one.rung {
                GateRung::Lint => GateRung::Typecheck,
                GateRung::Typecheck => GateRung::Lint,
            };
            // A unit that answers for the other rung too, as lint Clippy answers for typecheck,
            // needs no partner there.
            let lends = crate::commands::native_check::coverage::lends(
                loaded,
                one.name,
                match other {
                    GateRung::Lint => Kind::Lint,
                    GateRung::Typecheck => Kind::Typecheck,
                },
            );
            let answered = lends
                || covers.iter().any(|by| {
                    by.rung == other
                        && by.language == one.language
                        && overlap(&one.unit.root, &by.unit.root)
                });
            // A file the other rung leaves unchecked on purpose needs no unit there.
            let without = &loaded.config.gate_without_paths;
            let holds = || {
                tracked.iter().any(|path| {
                    Language::of_path(path) == Some(one.language)
                        && one.unit.from_root(path).is_some()
                        && without.waives(other, path).is_none()
                })
            };
            let runs = !loaded.config.gate_without.contains(&other);
            (runs && !answered && holds()).then(|| warning(loaded, one, other))
        })
        .collect()
}

/// One warning per `[gate.without-paths]` glob that no tracked file matches, at the glob, because
/// such a glob is stale or misspelled and waives nothing it was meant to.
pub(super) fn stale_waivers(loaded: &Loaded, tracked: &[String]) -> Vec<Diagnostic> {
    let without = &loaded.config.gate_without_paths;
    GateRung::ALL
        .into_iter()
        .flat_map(|rung| {
            let patterns = without.patterns(rung);
            let mut matched = vec![false; patterns.len()];
            for path in tracked {
                if matched.iter().all(|seen| *seen) {
                    break;
                }
                for i in without.matching(rung, path) {
                    matched[i] = true;
                }
            }
            (patterns.iter().zip(matched))
                .filter(|(_, seen)| !seen)
                .map(move |(pattern, _)| {
                    let why = format!(
                        "the `gate.without-paths.{}` glob `{}` matches no tracked file",
                        rung.name(),
                        pattern.glob
                    );
                    Diagnostic::warning(&WAIVER_MATCHES_NOTHING, why).at(pattern.source.clone())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Whether one folder holds the other, so a unit in one checks files of the other.
fn overlap(one: &str, other: &str) -> bool {
    let within = |inner: &str, outer: &str| {
        outer.is_empty()
            || inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    within(one, other) || within(other, one)
}

fn warning(loaded: &Loaded, one: &Covers<'_>, missing: GateRung) -> Diagnostic {
    let language = one.language.name();
    let cause = format!(
        "`{}` checks {language} on the {} rung, but no unit checks it on the {} rung, so \
         `fastgate gate` cannot pass after an edit to a {language} file in its folder",
        one.name,
        one.rung.name(),
        missing.name(),
    );
    Diagnostic::warning(&ONE_RUNG, cause)
        .at(loaded.config.model.targets[one.name].source.clone())
        .note(format!(
            "add this unit beside `{}`, or name the {} rung in `[gate] without`:\n{}",
            one.name,
            missing.name(),
            table(loaded, one, missing)
        ))
}

/// The unit to add beside the one-rung unit, in its boundary's file, which names no boundary: the
/// unit's folder, launcher and follows, with the usual tool of the missing rung. The executable
/// keeps its folder, and the version is copied only for the same tool.
fn table(loaded: &Loaded, one: &Covers<'_>, missing: GateRung) -> String {
    let (unit, rung) = (one.unit, missing.name());
    let tool = Tool::usual(one.language, missing);
    let same = tool == unit.tool;
    let base = one.name.strip_suffix(unit.tool.name());
    let new = match base.and_then(|base| base.strip_suffix('-')) {
        Some(base) if !same => format!("{base}-{}", tool.name()),
        _ => format!("{}-{rung}", one.name),
    };
    let mut out = format!("[target.{new}]\n");
    let written = loaded
        .project
        .target
        .get(one.name)
        .map(|target| &target.value);
    let _ = writeln!(out, "runner = {:?}\nrung = {rung:?}", tool.name());
    if !unit.root.is_empty() {
        let _ = writeln!(out, "root = {:?}", unit.root);
    }
    if !unit.launcher.is_empty() {
        let _ = writeln!(out, "launcher = {:?}", unit.launcher);
    }
    if let Some(executable) = &unit.executable {
        let path = match executable.rsplit_once('/') {
            _ if same => executable.clone(),
            Some((folder, _)) => format!("{folder}/{}", tool.executable()),
            None => tool.executable().to_owned(),
        };
        let _ = writeln!(out, "executable = {path:?}");
    }
    if same {
        let _ = writeln!(out, "version = {:?}", unit.version);
    } else {
        let program = tool.executable();
        let _ = writeln!(out, "version = \"…\"  # what `{program} --version` prints");
    }
    let follows = written.map_or(&[][..], |target| &target.follows[..]);
    if !follows.is_empty() {
        let names: Vec<_> = follows.iter().map(|name| &name.value).collect();
        let _ = writeln!(out, "follows = {names:?}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::overlap;

    #[test]
    fn folders_overlap_when_one_holds_the_other() {
        assert!(overlap("api", "api"));
        assert!(overlap("", "api"));
        assert!(overlap("api/src", "api"));
        assert!(overlap("api", "api/src"));
        assert!(!overlap("api", "api2"));
        assert!(!overlap("api", "web"));
    }
}
