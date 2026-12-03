//! Lint and typecheck selection parity: fastgate's check rungs against Studio's own
//! `check_select`, as `ctl gate lint --changed` and `ctl gate typecheck --changed` run it.
//!
//! Each of Studio's CHECK_UNITS lines becomes a fastgate check unit of its rung that `follows` the
//! test targets Studio's `check_target` maps to the unit's target, the mapping written out below,
//! plus Studio's two additions in its checks mode, in [`ADDED`]. Both sides then answer the same
//! cases: one changed file per owner, mixed pairs of them, a path no rule owns, and the full run. A
//! deliberately wrong mapping must make a case differ, so the comparison is known to see one.
//!
//! A unit Studio checks and fastgate does not always fails. Two kinds of extra unit are explained:
//! - When the changes reach Jacquard's web code but none of the targets that also rebuild its Rust
//!   crates, Studio checks only Jacquard's `js` units. fastgate has no such rule, so it checks
//!   every Jacquard unit, a superset. It is taken from Studio's own answer: Jacquard `js` units and
//!   no Jacquard `rs` unit.
//! - A unit whose selected test targets are all ones Studio's test selection did not pick. The test
//!   parity checks must explain each of those targets, so the unit follows an explained extra.

use fastgate_diag::Location;
use fastgate_parity::oracle::{Answer, run_cases, run_checks};
use fastgate_parity::runtime::test_threads;
use fastgate_parity::side::load;
use fastgate_parity::studio::Studio;
use fastgate_select::{
    Changes, Compiled, Fate, Name, Pattern, Plan, Rung, SelectionKind, Target, Why, for_rung, full,
    reach::reach, select, trace,
};
use std::collections::{BTreeMap, BTreeSet};

/// Studio's `check_target`: the check target a test target maps to.
fn check_target(test: &str, check_targets: &BTreeSet<&str>) -> Option<String> {
    let mapped = match test {
        "weaving" | "weaving-source" | "jacquard-frontend" => "jacquard",
        "weaving-evaluator" => "ctl",
        "document-service-db" => "document-service",
        "agent-gateway-db" => "agent-gateway",
        t if check_targets.contains(t) => t,
        _ => return None,
    };
    Some(mapped.to_owned())
}

/// The test targets that make the rung check `target`'s units.
type Mapping = fn(&str, &BTreeSet<&str>) -> Option<String>;

/// What Studio's checks mode adds beyond the mapping, per check target: a group whose reach selects
/// it, and the paths that select it whatever their owner. `ctl` follows the `ctl-typecheck` owner
/// when the `ctl` target itself is not reached; `document-build` follows any change under its
/// folder, and the no-owner fallback, as a default unit.
const ADDED: &[(&str, Option<&str>, Option<&str>)] = &[
    ("ctl", Some("ctl-typecheck"), None),
    (
        "document-build",
        None,
        Some("apps/packages/documents/build/**"),
    ),
];

fn name(n: &str) -> Name {
    Name {
        name: n.to_owned(),
        source: Location::file("check_parity"),
    }
}

/// The unit for one CHECK_UNITS line: what it follows and reads.
fn unit_for(
    target: &str,
    tests: &[String],
    check_targets: &BTreeSet<&str>,
    groups: &BTreeSet<String>,
    rung: Rung,
    map: Mapping,
) -> Option<Target> {
    let mut follows: Vec<Name> = tests
        .iter()
        .filter(|t| map(t, check_targets).as_deref() == Some(target))
        .map(|t| name(t))
        .collect();
    let mut reads = Vec::new();
    for (t, group, glob) in ADDED.iter().filter(|(t, ..)| *t == target) {
        follows.extend(group.filter(|g| groups.contains(*g)).map(name));
        reads.extend(glob.map(|g| Pattern {
            glob: g.to_owned(),
            source: Location::file(t),
        }));
    }
    if follows.is_empty() && reads.is_empty() {
        return None;
    }
    Some(Target {
        rung,
        selection: SelectionKind::Default,
        tier: Default::default(),
        reaches: Vec::new(),
        reads,
        covered_by: Vec::new(),
        follows,
        description: None,
        source: Location::file("check_parity"),
    })
}

fn model_with_units(
    base: &Compiled,
    lines: &BTreeSet<String>,
    rung: Rung,
    map: Mapping,
) -> Compiled {
    let mut model = base.model().clone();
    let check_targets: BTreeSet<&str> = lines.iter().filter_map(|l| l.split(' ').next()).collect();
    let tests: Vec<String> = model
        .targets
        .iter()
        .filter(|(_, t)| t.rung == Rung::Test)
        .map(|(n, _)| n.clone())
        .collect();
    let groups: BTreeSet<String> = model.groups.keys().cloned().collect();
    for line in lines {
        let target = line.split(' ').next().unwrap_or("");
        if let Some(unit) = unit_for(target, &tests, &check_targets, &groups, rung, map) {
            model.targets.insert(line.clone(), unit);
        }
    }
    Compiled::new(model).unwrap_or_else(|f| panic!("the units do not compile: {f:#?}"))
}

/// One changed file per owner, a pair of each two neighbours, a path no rule owns, and the empty
/// case, which is the full run.
fn cases(base: &Compiled, tracked: &[String]) -> Vec<Vec<String>> {
    let mut by_owner: BTreeMap<String, String> = BTreeMap::new();
    for path in tracked {
        let traced = trace(base, path).unwrap_or_else(|fault| panic!("{path}: {fault:?}"));
        if let Fate::Owned { owner, .. } = traced.fate {
            by_owner.entry(owner).or_insert_with(|| path.clone());
        }
    }
    let singles: Vec<String> = by_owner
        .into_iter()
        .map(|(owner, path)| owner_witness(base, &owner, path))
        .collect();
    let mut out: Vec<Vec<String>> = singles.iter().map(|p| vec![p.clone()]).collect();
    out.extend(singles.windows(2).map(|w| w.to_vec()));
    out.push(vec!["fastgate-parity/no-owner.txt".to_owned()]);
    out.push(Vec::new());
    out
}

fn owner_witness(base: &Compiled, owner: &str, path: String) -> String {
    let changes = Changes {
        paths: vec![path.clone()],
        outside: Vec::new(),
    };
    let plan = select(base, &changes).expect("a plan for the owner's representative path");
    let fate = plan.paths.first().map(|t| &t.fate);
    assert!(
        matches!(fate, Some(Fate::Owned { owner: actual, .. }) if actual.as_str() == owner),
        "{path}: the plan did not confirm owner {owner}"
    );
    path
}

/// What fastgate answered for one case: the rung's units, the test targets its test plan runs,
/// and that plan.
struct Answered {
    units: BTreeSet<String>,
    tests: BTreeSet<String>,
    plan: Plan,
    checks: Plan,
}

fn fastgate(compiled: &Compiled, rung: Rung, case: &[String]) -> Answered {
    let plan = if case.is_empty() {
        full(compiled).expect("a full run")
    } else {
        select(
            compiled,
            &Changes {
                paths: case.to_vec(),
                outside: Vec::new(),
            },
        )
        .expect("a plan")
    };
    let tests = plan.run_names().map(String::from).collect();
    let checks = for_rung(compiled, plan.clone(), rung).expect("rung plan");
    let units = checks.run_names().map(String::from).collect();
    Answered {
        units,
        tests,
        plan,
        checks,
    }
}

/// Studio's own answer is web-only for Jacquard: some of its `js` units and none of its `rs` units.
fn jacquard_web_only(want: &BTreeSet<String>) -> bool {
    let jacquard = |kind: &str| {
        want.iter()
            .any(|u| u.starts_with("jacquard ") && u.contains(kind))
    };
    jacquard(" js") && !jacquard(" rs")
}

/// Whether `group` is reached only through the extra test targets: with their own `reaches` cut,
/// no path that reached it reaches it still.
fn only_through(
    compiled: &Compiled,
    plan: &Plan,
    group: &str,
    extra_tests: &BTreeSet<String>,
) -> bool {
    let mut cut = compiled.model().clone();
    for t in extra_tests {
        if let Some(target) = cut.targets.get_mut(t) {
            target.reaches.clear();
        }
    }
    let paths = plan.reached.get(group).cloned().unwrap_or_default();
    let still = plan
        .paths
        .iter()
        .filter(|t| paths.contains(&t.path))
        .any(|t| match &t.fate {
            Fate::Owned { owner, .. } => {
                let r = reach(&cut, owner);
                r.followed.contains_key(group) || r.named.contains(group)
            }
            _ => true,
        });
    !paths.is_empty() && !still
}

/// Whether an extra unit is one of the two explained kinds: every name it follows that the case
/// reached is an extra test target, or a group reached only through those.
fn explained(
    unit: &str,
    compiled: &Compiled,
    want: &BTreeSet<String>,
    got: &Answered,
    extra_tests: &BTreeSet<String>,
) -> bool {
    let Some(selected) = got.checks.run.iter().find(|p| p.name == unit) else {
        return false;
    };
    let jacquard = unit.starts_with("jacquard ") && unit.contains(" rs") && jacquard_web_only(want);
    !selected.reasons.is_empty()
        && selected.reasons.iter().all(|reason| {
            let Why::Follows { name } = &reason.why else {
                return false;
            };
            if jacquard
                && check_target(name, &BTreeSet::from(["jacquard"])).as_deref() == Some("jacquard")
            {
                return true;
            }
            extra_tests.contains(name)
                || (compiled.model().groups.contains_key(name)
                    && only_through(compiled, &got.plan, name, extra_tests))
        })
}

struct Witnesses {
    paths: Vec<Vec<String>>,
    studio_tests: Vec<Answer>,
    workers: usize,
}

impl Witnesses {
    fn new(base: &Compiled, studio: &Studio) -> Self {
        let paths = cases(base, &studio.tracked());
        let workers = test_threads();
        let studio_tests = run_cases(&studio.root, &paths, workers);
        assert_eq!(studio_tests.len(), paths.len(), "one test answer per case");
        Self {
            paths,
            studio_tests,
            workers,
        }
    }
}

/// Each case where the two sides differ beyond the explained extras, with both answers.
fn differences(
    base: &Compiled,
    studio: &Studio,
    witnesses: &Witnesses,
    rung: (&str, Rung),
    map: Mapping,
) -> Vec<String> {
    let cases = &witnesses.paths;
    let oracle = run_checks(&studio.root, rung.0, cases, witnesses.workers);
    assert_eq!(oracle.len(), cases.len(), "one check answer per case");
    let compiled = model_with_units(base, oracle.last().expect("the full run"), rung.1, map);
    let mut out = Vec::new();
    for ((case, want), studio_tests) in cases.iter().zip(&oracle).zip(&witnesses.studio_tests) {
        let got = fastgate(&compiled, rung.1, case);
        let extra_tests: BTreeSet<String> = got
            .tests
            .difference(&studio_tests.targets)
            .cloned()
            .collect();
        let missing: Vec<&String> = want.difference(&got.units).collect();
        let unexplained =
            |u: &&String| case.is_empty() || !explained(u, &compiled, want, &got, &extra_tests);
        let extra: Vec<&String> = got.units.difference(want).filter(unexplained).collect();
        if !missing.is_empty() || !extra.is_empty() {
            out.push(format!(
                "{case:?}: Studio only {missing:?}, fastgate only {extra:?}"
            ));
        }
    }
    out
}

#[test]
fn each_check_rung_selects_the_units_studio_checks() {
    let studio = Studio::locate();
    let base = load(&studio.root);
    let witnesses = Witnesses::new(&base, &studio);
    for rung in [("lint", Rung::Lint), ("typecheck", Rung::Typecheck)] {
        let found = differences(&base, &studio, &witnesses, rung, check_target);
        assert!(
            found.is_empty(),
            "{} against {}:\n{}",
            rung.0,
            studio.described(),
            found.join("\n")
        );
    }
}

#[test]
fn a_wrong_mapping_is_seen() {
    fn wrong(test: &str, check_targets: &BTreeSet<&str>) -> Option<String> {
        if test == "platform-api" {
            return None;
        }
        check_target(test, check_targets)
    }
    let studio = Studio::locate();
    let base = load(&studio.root);
    let witnesses = Witnesses::new(&base, &studio);
    let found = differences(&base, &studio, &witnesses, ("lint", Rung::Lint), wrong);
    assert!(
        !found.is_empty(),
        "a mapping that drops platform-api must differ from Studio"
    );
}

fn direct_model(with_reads: bool) -> Compiled {
    use fastgate_select::model::Group;
    use fastgate_select::{GroupEdges, Model, Rule, RuleAction, RuleOrigin};

    let source = Location::file("fastgate.toml");
    let rule = Rule {
        paths: vec![Pattern {
            glob: "web/**".into(),
            source: source.clone(),
        }],
        except: Vec::new(),
        action: RuleAction::Owner("web-group".into()),
        origin: RuleOrigin::Explicit,
        source: source.clone(),
    };
    let group = Group {
        edges: GroupEdges::Selects(vec![name("web")]),
        description: None,
        source,
    };
    let mut web = unit_for(
        "web",
        &["web".into()],
        &["web"].into(),
        &BTreeSet::new(),
        Rung::Lint,
        check_target,
    )
    .expect("web");
    let mut wrong = web.clone();
    if with_reads {
        wrong.reads.push(Pattern {
            glob: "web/**".into(),
            source: Location::file("fastgate.toml"),
        });
    }
    web.rung = Rung::Test;
    web.follows.clear();
    let model = Model {
        rules: vec![rule],
        groups: [("web-group".into(), group)].into(),
        targets: [("web".into(), web), ("wrong lint".into(), wrong)].into(),
        ..Model::default()
    };
    Compiled::new(model).expect("valid model")
}

#[test]
fn a_wrong_mapping_on_a_direct_test_is_not_excused() {
    let compiled = direct_model(false);
    let got = fastgate(&compiled, Rung::Lint, &["web/main.ts".into()]);
    assert_eq!(got.tests, ["web".to_owned()].into());
    assert!(got.units.contains("wrong lint"));
    assert!(!explained(
        "wrong lint",
        &compiled,
        &BTreeSet::new(),
        &got,
        &BTreeSet::new()
    ));
}

#[test]
fn an_actual_reads_trigger_cannot_hide_behind_an_extra_follower() {
    let compiled = direct_model(true);
    let got = fastgate(&compiled, Rung::Lint, &["web/main.ts".into()]);
    assert!(got.units.contains("wrong lint"));
    assert!(!explained(
        "wrong lint",
        &compiled,
        &BTreeSet::new(),
        &got,
        &["web".into()].into()
    ));
}
