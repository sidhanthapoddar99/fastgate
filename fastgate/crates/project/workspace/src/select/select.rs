//! Selection: changed paths in, a plan with reasons out. Pure, so every case is a plain-data test.
//!
//! Every matching boundary selects its members and users. Explicit reads
//! also select a target directly, even if the file itself is ignored.
//! Changes outside the project or its boundaries add no test targets.
//!
//! The plan is the test plan: a check unit, of the lint, format or typecheck rung, never takes part,
//! so adding one can never change which tests run. The plan keeps every name the paths reached, and
//! each check rung's plan is built from that by [`crate::select::rung::for_rung`].

use crate::boundary::Tracking;
use crate::select::compiled::Compiled;
use crate::select::hand::{Reasons, takes};
use crate::select::matcher::RuleHit;
use crate::select::model::{Model, Rung};
use crate::select::plan::{Changes, Fate, Outcome, PathTrace, Place, Plan, Reason, RuleRef, Why};
use crate::select::reach::{Reach, default_targets, reach};
use crate::select::rung::planned;
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The plan for these changes, or the config faults that make one impossible.
pub fn select(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
    let traces = traces(compiled, changes)?;
    let Picked { reasons, reached } = pick(model, &traces);
    let outcome = if traces.is_empty() {
        Outcome::NothingChanged
    } else if !reasons
        .keys()
        .any(|name| takes(model, (Rung::Test, None))(name))
    {
        Outcome::AllIgnored
    } else {
        Outcome::Selected
    };
    Ok(built(
        model,
        (outcome, Rung::Test),
        reasons,
        traces,
        reached,
    ))
}

/// The plan when Git's list of changes cannot narrow the run, for `reason`, such as a tracked
/// symlink that can redirect any input: every automatic target on the requested rung, also one
/// that only changes select.
pub fn every_automatic(
    compiled: &Compiled,
    changes: &Changes,
    rung: Rung,
    reason: Reason,
) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
    let mut paths = traces(compiled, changes)?;
    for path in &mut paths {
        path.keep_rung(model, rung);
    }
    let picked = model
        .targets
        .iter()
        .filter(|(_, target)| target.rung == rung)
        .map(|(name, _)| (name.clone(), vec![reason.clone()]))
        .collect();
    Ok(built(
        model,
        (Outcome::Selected, rung),
        picked,
        paths,
        BTreeMap::new(),
    ))
}

/// Each changed path's trace, inside the root first, then those outside it.
fn traces(compiled: &Compiled, changes: &Changes) -> Result<Vec<PathTrace>, Vec<Diagnostic>> {
    let mut traces = Vec::new();
    let mut faults = Vec::new();
    for path in &changes.paths {
        match trace_with(
            compiled,
            path,
            changes.tracking(path),
            !changes.is_content_only(path),
        ) {
            Ok(t) => traces.push(t),
            Err(d) => faults.push(*d),
        }
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    traces.extend(changes.outside.iter().map(|path| PathTrace {
        path: path.clone(),
        fate: Fate::OutsideRoot,
        also_owned: Vec::new(),
        readers: Vec::new(),
    }));
    Ok(traces)
}

/// The full run: every target that runs by itself, with no change set. If tests exist, at least one
/// must be among them.
pub fn full(compiled: &Compiled) -> fastgate_diag::Result<Plan> {
    let why = vec![Reason {
        path: None,
        why: Why::FullRun,
    }];
    let model = compiled.model();
    let picked: BTreeMap<_, _> = default_targets(model)
        .map(|name| (name.to_owned(), why.clone()))
        .collect();
    if picked.is_empty() && model.has_tests() {
        return Err(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            "the project has no test that runs without being asked for",
        )
        .boxed());
    }
    Ok(Plan {
        full_run: why,
        ..built(
            model,
            (Outcome::FullRun, Rung::Test),
            picked,
            Vec::new(),
            BTreeMap::new(),
        )
    })
}

/// What one path selects on its own, and why. A path outside the project reaches no boundary.
pub fn explain(compiled: &Compiled, place: &Place) -> Result<Plan, Vec<Diagnostic>> {
    let changes = match place {
        Place::Inside(path) => Changes {
            paths: vec![path.clone()],
            ..Changes::default()
        },
        Place::Outside(path) => Changes {
            outside: vec![path.clone()],
            ..Changes::default()
        },
    };
    select(compiled, &changes)
}

/// All boundaries that hold one path, and its declared readers. The built-in list applies to the
/// path as `tracking` says.
pub fn trace(
    compiled: &Compiled,
    path: &str,
    tracking: Tracking,
) -> fastgate_diag::Result<PathTrace> {
    trace_with(compiled, path, tracking, true)
}

fn trace_with(
    compiled: &Compiled,
    path: &str,
    tracking: Tracking,
    structural: bool,
) -> fastgate_diag::Result<PathTrace> {
    let mut readers: Vec<_> = compiled
        .readers(path)
        .map(|(name, p)| (name.to_string(), p.clone()))
        .collect();
    if structural {
        for (name, p) in compiled.looks(path) {
            if !readers.iter().any(|(known, _)| known == name) {
                readers.push((name.to_string(), p.clone()));
            }
        }
        readers.sort_by(|a, b| a.0.cmp(&b.0));
    }
    let hits = compiled.rules().hits(path);
    let counted = match compiled.ignores(path, tracking) {
        true => &[][..],
        false => &hits[..],
    };
    let mut owners = counted.iter().map(|hit| {
        let owner = &compiled.model().rules[hit.rule].boundary;
        (rule_ref(hit), owner.clone())
    });
    let fate = if crate::config::is_config_file(std::path::Path::new(path)) {
        Fate::Config
    } else {
        match (owners.next(), hits.first()) {
            (Some((rule, owner)), _) => Fate::Owned { rule, owner },
            (None, Some(hit)) => Fate::Ignored {
                rule: rule_ref(hit),
            },
            (None, None) => Fate::Unowned,
        }
    };
    Ok(PathTrace {
        path: path.to_string(),
        fate,
        also_owned: owners.collect(),
        readers,
    })
}

fn rule_ref(hit: &RuleHit<'_>) -> RuleRef {
    RuleRef {
        index: hit.rule,
        pattern: hit.pattern.clone(),
    }
}

/// The rules whose boundaries count the path, by index, as [`trace`] finds them. The key of a
/// target asks this too, so that it holds every file whose change selects the target.
/// [`Compiled::leads`] says which rules lead to a target.
pub fn deciding_rules(compiled: &Compiled, path: &str, tracking: Tracking) -> Vec<usize> {
    let hits = compiled.rules().hits(path);
    match hits.is_empty() || compiled.ignores(path, tracking) {
        true => Vec::new(),
        false => hits.into_iter().map(|hit| hit.rule).collect(),
    }
}

/// The plan that runs `all` that a run of `rung` takes.
fn built(
    model: &Model,
    (outcome, rung): (Outcome, Rung),
    all: Reasons,
    paths: Vec<PathTrace>,
    reached: BTreeMap<String, BTreeSet<String>>,
) -> Plan {
    let takes = takes(model, (rung, None));
    let (picked, by_name) = all.into_iter().partition(|(name, _)| takes(name));
    Plan {
        outcome,
        run: planned(picked),
        by_name,
        full_run: Vec::new(),
        paths,
        reached,
        led: BTreeSet::new(),
        cargo_checks: BTreeMap::new(),
    }
}

/// What the paths select: each test target with its reasons, also one that runs by name alone, and
/// every name each path reached.
struct Picked {
    reasons: Reasons,
    reached: BTreeMap<String, BTreeSet<String>>,
}

/// The test targets the paths read or reach, each with its reasons.
fn pick(model: &Model, traces: &[PathTrace]) -> Picked {
    let mut picked = Picked {
        reasons: BTreeMap::new(),
        reached: BTreeMap::new(),
    };
    let mut reaches: HashMap<&str, Reach> = HashMap::new();
    for t in traces {
        let mut found = read_reasons(model, t);
        let mut names: Vec<String> = test_readers(model, t).map(|(n, _)| n.clone()).collect();
        let first = match &t.fate {
            Fate::Owned { rule, owner } => Some((rule, owner)),
            _ => None,
        };
        for (rule, owner) in first
            .into_iter()
            .chain(t.also_owned.iter().map(|(r, o)| (r, o)))
        {
            let r = reaches
                .entry(owner.as_str())
                .or_insert_with(|| reach(model, owner));
            found.extend(owner_reasons(model, r, rule, owner, &t.path));
            names.extend(r.names().map(str::to_owned));
        }
        for name in names {
            picked
                .reached
                .entry(name)
                .or_default()
                .insert(t.path.clone());
        }
        found.retain(|(name, _)| model.targets[name].rung == Rung::Test);
        for (name, reason) in found {
            picked.reasons.entry(name).or_default().push(reason);
        }
    }
    picked
}

fn test_readers<'a>(
    model: &'a Model,
    t: &'a PathTrace,
) -> impl Iterator<Item = &'a (String, crate::select::Pattern)> {
    t.readers
        .iter()
        .filter(|(name, _)| model.targets[name].rung == Rung::Test)
}

/// Each target that reads the path.
fn read_reasons(model: &Model, t: &PathTrace) -> Vec<(String, Reason)> {
    test_readers(model, t)
        .map(|(target, pattern)| {
            let why = Why::Reads {
                pattern: pattern.clone(),
            };
            let path = Some(t.path.clone());
            (target.clone(), Reason { path, why })
        })
        .collect()
}

/// Each target that the boundary reaches, with its chain.
fn owner_reasons(
    model: &Model,
    r: &Reach,
    rule: &RuleRef,
    owner: &str,
    path: &str,
) -> Vec<(String, Reason)> {
    r.names()
        .filter(|name| model.targets.contains_key(*name))
        .map(|name| {
            let why = Why::Owner {
                rule: rule.clone(),
                owner: owner.to_string(),
                via: r.chain(name),
            };
            let path = Some(path.to_string());
            (name.to_owned(), Reason { path, why })
        })
        .collect()
}
