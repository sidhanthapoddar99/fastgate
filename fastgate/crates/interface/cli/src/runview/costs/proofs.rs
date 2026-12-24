//! What each target, part and unit of a command worked on, and the scripts that ran for them: the
//! report says how each ended, and the command itself what was asked of each.

use super::{Origin, Rung, rows, rungs};
use crate::runview::{Picked, proof};
use fastgate_analytics::commands::{Proof, Question, StepCost};
use fastgate_lang_rust::runner::asks_doctests;
use fastgate_run::case::CaseId;
use fastgate_run::contract::Filter;
use fastgate_workspace::config::{Config, JobId, RunKind, RustScope};
use serde_json::Value;
use std::time::Duration;

/// A target that a command was to run, or one part of it, and what was asked of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leaf {
    target: String,
    part: Option<String>,
    question: Question,
    needs: Vec<String>,
}

/// Every leaf of the picked targets, without the parts that a filter for one case leaves out.
pub(crate) fn leaves(config: &Config, picked: &Picked, filter: Option<&Filter>) -> Vec<Leaf> {
    let mut found = Vec::new();
    for target in &picked.targets {
        for leaf in config.graph.leaves(target).into_iter().flatten() {
            let part = match &leaf.id {
                JobId::Part { name, .. } => Some(name.as_str()),
                _ => None,
            };
            let Some(filter) = own_filter(part, filter) else {
                continue;
            };
            let name = leaf.id.run_name();
            found.push(Leaf {
                target: target.clone(),
                part: part.map(str::to_owned),
                question: Question {
                    filtered: filter.is_some(),
                    packages: picked.rust_scopes.get(name).map(packages),
                    doctests: match config.runs.get(name).map(|run| &run.kind) {
                        Some(RunKind::Rust(test)) => Some(asks_doctests(test, filter.as_ref())),
                        _ => None,
                    },
                },
                needs: leaf.prepares.clone(),
            });
        }
    }
    found
}

/// The filter as the part sees it. `None` when it names a case of another part.
fn own_filter(part: Option<&str>, filter: Option<&Filter>) -> Option<Option<Filter>> {
    let (Some(part), Some(Filter::Case(id))) = (part, filter) else {
        return Some(filter.cloned());
    };
    let own = id.0.strip_prefix(part)?.strip_prefix("::")?;
    Some(Some(Filter::Case(CaseId(own.to_owned()))))
}

fn packages(scope: &RustScope) -> Vec<String> {
    match scope {
        RustScope::Packages(names) => names.clone(),
        RustScope::Integration { package, test } => vec![format!("{package} --test {test}")],
    }
}

/// One for each leaf and for each unit of the gate's other steps, whatever became of it. A row that
/// the report has and that is no leaf counts too. Of one that the report does not have, the cases
/// that were seen to end still say when the first was red.
pub(super) fn all(
    (tests, steps): (&Value, &[Rung<'_>]),
    origin: &Origin,
    started_ms: i64,
) -> Vec<Proof> {
    let mut found = targets(Proof::TEST, tests, started_ms);
    for leaf in &origin.leaves {
        let is_it = |p: &&mut Proof| p.target == leaf.target && p.part == leaf.part;
        let at = found.iter_mut().find(is_it);
        let red = || (origin.ended).first_red_ms(&leaf.target, leaf.part.as_deref());
        let blank = || Proof {
            kind: Proof::TEST.to_owned(),
            target: leaf.target.clone(),
            part: leaf.part.clone(),
            first_red: red()
                .and_then(|at| i64::try_from(at).ok())
                .map(|at| proof::since(started_ms, at)),
            ..Proof::default()
        };
        let asked = |proof: &mut Proof| {
            proof.question = Some(leaf.question.clone());
            proof.needs = Some(leaf.needs.clone());
        };
        match at {
            Some(proof) => asked(proof),
            None => {
                let mut proof = blank();
                asked(&mut proof);
                found.push(proof);
            }
        }
    }
    for step in rungs::checks(steps) {
        let units = rows(step.details, "units").filter_map(|unit| {
            let name = unit["name"].as_str()?;
            Some(proof::read(step.name, (name, None), unit, started_ms))
        });
        found.extend(units);
        found.extend(targets(step.name, &step.details["commands"], started_ms));
    }
    found
}

/// Those of the targets of one run's report. The parts of a target stand for it.
fn targets(kind: &str, doc: &Value, started_ms: i64) -> Vec<Proof> {
    let mut found = Vec::new();
    for target in rows(doc, "targets") {
        let Some(name) = target["name"].as_str() else {
            continue;
        };
        let mut parts = rows(target, "parts").peekable();
        if parts.peek().is_none() {
            found.push(proof::read(kind, (name, None), target, started_ms));
        }
        for row in parts.filter(|row| row["status"] != "filtered") {
            let part = row["name"].as_str();
            found.push(proof::read(kind, (name, part), row, started_ms));
        }
    }
    found
}

/// The scripts that ran for the targets of the run and of the gate's other steps.
pub(super) fn steps((tests, steps): (&Value, &[Rung<'_>]), started_ms: i64) -> Vec<StepCost> {
    let others = rungs::checks(steps).map(|step| (step.name, &step.details["commands"]));
    let runs = std::iter::once((Proof::TEST, tests)).chain(others);
    let each = |(kind, doc)| rows(doc, "steps").filter_map(move |row| step(kind, row, started_ms));
    runs.flat_map(each).collect()
}

fn step(kind: &str, row: &Value, started_ms: i64) -> Option<StepCost> {
    let wall = Duration::try_from_secs_f64(row["wall_ms"].as_f64()? / 1000.0).ok()?;
    let status = match row["passed"].as_bool()? {
        true => fastgate_analytics::outcome::PASSED,
        false => fastgate_analytics::outcome::FAILED,
    };
    let start = row["started_ms"].as_i64();
    let waited = row["start_wait"]["waited_ms"].as_u64();
    Some(StepCost {
        kind: kind.to_owned(),
        step: row["name"].as_str()?.to_owned(),
        status: status.to_owned(),
        start: start.map(|at| proof::since(started_ms, at)),
        wall,
        start_wait: waited.map(Duration::from_millis),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CONFIG: &str = "[boundary.b]\npaths = ['**']\n\
        [step.gen]\ncommand = ['true']\n[step.own]\ncommand = ['true']\n\
        [target.one]\nboundary = 'b'\nrunner = 'rust'\nselection = 'opt-in'\nneeds = ['own']\n\
        [target.two]\nboundary = 'b'\nrunner = 'rust'\nselection = 'opt-in'\nlib = true\n\
        [target.other]\nboundary = 'b'\nrunner = 'command'\ncommand = ['true']\n\
        [target.all]\nboundary = 'b'\nrunner = 'parts'\nparts = ['one', 'two']\nneeds = ['gen']\n";

    fn asked(filter: Option<&str>, scopes: &[(&str, RustScope)]) -> Vec<Leaf> {
        use fastgate_workspace::config::{Find, LoadOptions, load};
        let root = tempfile::tempdir().expect("temp");
        let file = root.path().join("fastgate.toml");
        fastgate_workspace::config::migrate::write_test_project(&file, CONFIG).expect("config");
        let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("load");
        let names = ["all".into(), "other".into()];
        let mut picked = crate::runview::named(&loaded, &names).expect("picked");
        let scopes = scopes.iter().cloned();
        picked.rust_scopes = scopes.map(|(name, s)| (name.to_owned(), s)).collect();
        let filter = filter.map(|id| Filter::Case(CaseId(id.into())));
        leaves(&loaded.config, &picked, filter.as_ref())
    }

    fn leaf(target: &str, part: Option<&str>, question: Question, needs: &[&str]) -> Leaf {
        Leaf {
            target: target.into(),
            part: part.map(str::to_owned),
            question,
            needs: needs.iter().map(|step| (*step).to_owned()).collect(),
        }
    }

    fn doctests(asked: bool) -> Question {
        Question {
            doctests: Some(asked),
            ..Question::default()
        }
    }

    #[test]
    fn each_leaf_says_what_was_asked_of_it_and_which_scripts_it_needs() {
        let of_one = RustScope::Packages(vec!["core".into()]);
        let of_two = RustScope::Integration {
            package: "core".into(),
            test: "api".into(),
        };
        let one = Question {
            packages: Some(vec!["core".into()]),
            ..doctests(true)
        };
        let two = Question {
            packages: Some(vec!["core --test api".into()]),
            ..doctests(false)
        };
        assert_eq!(
            asked(None, &[("one", of_one), ("two", of_two)]),
            [
                leaf("all", Some("one"), one, &["gen", "own"]),
                leaf("all", Some("two"), two, &["gen"]),
                leaf("other", None, Question::default(), &[]),
            ]
        );
        let filtered = asked(Some("one::core tests::a"), &[]);
        assert_eq!(filtered[0].question.doctests, Some(false), "a named test");
        let names: Vec<_> = filtered.iter().map(|l| l.part.as_deref()).collect();
        assert_eq!(names, [Some("one"), None], "no case of the other part");
        assert!(filtered.iter().all(|leaf| leaf.question.filtered));
    }

    fn red_case(target: &str) -> crate::frame::events::seen::CaseSeen {
        crate::frame::events::seen::CaseSeen {
            target: target.into(),
            part: None,
            case: "a".into(),
            outcome: crate::frame::events::seen::Outcome::Failed,
            ms: None,
            failure: None,
        }
    }

    #[test]
    fn every_target_part_and_unit_has_a_proof_whatever_became_of_it() {
        let proof = |checked: &str| json!({"checked": checked, "first_red_ms": 1_250});
        let tests = json!({
            "targets": [
                {"name": "all", "proof": proof("never read"), "parts": [
                    {"name": "one", "status": "failed", "proof": proof("red")},
                    {"name": "gone", "status": "filtered"},
                ]},
                {"name": "unasked", "status": "passed", "proof": proof("reused")},
            ],
        });
        let lint = json!({
            "units": [{"name": "ruff", "proof": {"work": "00000000000000ff"}}],
            "commands": {
                "targets": [{"name": "own", "status": "passed"}],
                "steps": [{"name": "gen", "passed": false, "started_ms": 900, "wall_ms": 5.0}],
            },
        });
        let rungs = [Rung {
            name: "lint",
            status: "passed",
            elapsed: Duration::ZERO,
            details: &lint,
            writes: Err("a test".into()),
        }];
        let dir = tempfile::tempdir().expect("temp");
        let mut origin = crate::runview::costs::tests::origin(dir.path());
        origin.leaves = vec![
            leaf("all", Some("one"), doctests(true), &["gen"]),
            leaf("never", None, Question::default(), &[]),
            leaf("cut", None, Question::default(), &[]),
        ];
        origin.ended.saw(&red_case("cut"), 1_400);
        origin.ended.saw(&red_case("unasked"), 1_400);
        let found = all((&tests, &rungs), &origin, 1_000);
        let names: Vec<_> = (found.iter())
            .map(|p| (p.kind.as_str(), p.target.as_str(), p.part.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("test", "all", Some("one")),
                ("test", "unasked", None),
                ("test", "never", None),
                ("test", "cut", None),
                ("lint", "ruff", None),
                ("lint", "own", None),
            ]
        );
        assert_eq!(found[0].first_red, Some(Duration::from_millis(250)));
        assert_eq!(found[0].question, Some(doctests(true)));
        assert_eq!(found[0].needs, Some(vec!["gen".to_owned()]));
        assert_eq!((&found[1].question, &found[1].needs), (&None, &None));
        assert_eq!(found[2].checked, None, "it never started");
        assert_eq!(found[2].needs, Some(Vec::new()));
        assert_eq!(
            found[1].first_red,
            Some(Duration::from_millis(250)),
            "as reported"
        );
        assert_eq!(found[2].first_red, None);
        assert_eq!(
            found[3].first_red,
            Some(Duration::from_millis(400)),
            "as seen"
        );
        assert_eq!(found[4].work, Some(255));

        let ran = steps((&tests, &rungs), 1_000);
        assert_eq!(ran.len(), 1);
        assert_eq!(
            (ran[0].kind.as_str(), ran[0].status.as_str()),
            ("lint", "failed")
        );
        assert_eq!(
            ran[0].start,
            Some(Duration::ZERO),
            "never before the command"
        );
    }
}
