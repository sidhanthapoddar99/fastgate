//! What a command leaves beside its costs: what each target, part and unit worked on, the scripts
//! that ran for them, their cases and the files that changed. A run that was stopped leaves it too.

use crate::common::interrupt::interrupt_when;
use crate::common::{Sample, code, commit};
use fastgate_analytics::commands::{Kept, Proof, case_mark, records};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Two checks sharing a recipe, one with three JUnit cases that turns red while `red` is there,
/// in the checkout or where no key sees it.
const GEN: &str = "run: [sh, -c, ': > gen.out']\nreads: []\nwrites: [gen.out]\n";
const BOUNDARY: &str = "\
paths: ['**']
custom:
  cases:
    type: test
    run: [sh, cases.sh]
    report: junit
    reads: []
    recipes: [gen]
  plain:
    type: test
    run: ['true']
    reads: []
    recipes: [gen]
";

const CASES: &str = r#"
bad=; { test -e red || test -e .git/red; } && bad='<failure message="no"/>'
one() { echo "<testcase classname=\"s\" name=\"$1\" time=\"0.01\">$2</testcase>"; }
{ echo '<testsuites><testsuite name="s">'; one a; one b "$bad"; one c
  echo '</testsuite></testsuites>'; } > "$FASTGATE_JUNIT"
test -z "$bad"
"#;

fn sample() -> Sample {
    let sample =
        Sample::with_config(&[("recipes/gen.yaml", GEN), ("boundaries/all.yaml", BOUNDARY)]);
    let root = sample.dir.path();
    fs::write(root.join(".gitignore"), "/gen.out\n").expect("gitignore");
    fs::write(root.join("cases.sh"), CASES).expect("script");
    fs::write(root.join("read.txt"), "one").expect("a file");
    commit(root, "all");
    sample
}

/// What the newest command left.
fn newest(sample: &Sample) -> Kept {
    let reader = sample.history();
    let id: String = reader
        .connection()
        .query_row(
            "SELECT id FROM command_run ORDER BY started_ms DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("a command");
    records(&reader, &id).expect("read").expect("a record")
}

fn proof<'a>(kept: &'a Kept, name: &str) -> &'a Proof {
    let target = format!("all.{name}");
    let of = |proof: &&Proof| proof.target == target && proof.part.is_none();
    let mut all = kept.records.proofs.iter();
    all.find(of)
        .unwrap_or_else(|| panic!("no {target}: {kept:?}"))
}

fn marks(names: &[&str]) -> BTreeSet<u64> {
    names.iter().map(|name| case_mark(name)).collect()
}

/// What the newest command left, after a run that ends with `exit`.
fn run(sample: &Sample, exit: i32) -> Kept {
    let (doc, out) = sample.json(&["run", "--only", "tests", "--json", "--no-fail-fast"]);
    assert_eq!(code(&out), exit, "{doc}");
    newest(sample)
}

/// Whether the list is whole, its cases and those that are not proved.
type Seen = (bool, BTreeSet<u64>, BTreeSet<u64>);

fn listed(kept: &Kept, name: &str) -> Option<Seen> {
    let target = format!("all.{name}");
    let mut all = kept.cases.iter();
    let found = all.find(|cases| cases.target == target && cases.part.is_none());
    found.map(|c| (c.whole, c.cases.clone(), c.unproved.clone()))
}

#[test]
fn each_part_keeps_what_was_asked_of_it_its_script_and_its_cases() {
    let kept = run(&sample(), 0);
    for check in ["cases", "plain"] {
        let proof = proof(&kept, check);
        assert_eq!(proof.kind, Proof::TEST);
        assert_eq!(proof.needs, Some(vec!["gen".to_owned()]));
        let filtered = proof.question.as_ref().map(|asked| asked.filtered);
        assert_eq!((filtered, proof.first_red), (Some(false), None));
    }
    let [step] = kept.records.steps.as_slice() else {
        panic!("{kept:?}");
    };
    assert_eq!(
        (step.step.as_str(), step.status.as_str()),
        ("gen", "passed")
    );
    assert!(step.start.is_some(), "{step:?}");
    let green = (true, marks(&["s a", "s b", "s c"]), marks(&[]));
    assert_eq!(listed(&kept, "cases"), Some(green), "{kept:?}");
}

#[test]
fn a_pass_that_answers_says_so_and_leaves_the_cases_to_the_run_it_is_from() {
    let sample = sample();
    run(&sample, 0);
    let kept = run(&sample, 0);
    let cases = proof(&kept, "cases");
    assert_eq!(cases.checked.as_deref(), Some(Proof::REUSED));
    assert_eq!(kept.cases, []);
    let changed = kept.records.changed.expect("git answered");
    assert_eq!((changed.count, changed.names), (0, Vec::new()));
}

/// The numbers by which a later look finds two runs of the same work. One check is red and then
/// green. The other two are answered by then.
#[test]
fn two_runs_over_the_same_files_keep_the_same_numbers_whatever_became_of_them() {
    let sample = sample();
    let root = sample.dir.path();
    let alone = format!("{BOUNDARY}  alone:\n    type: test\n    run: ['true']\n    reads: []\n");
    sample.config(&[("recipes/gen.yaml", GEN), ("boundaries/all.yaml", &alone)]);
    commit(root, "one more");
    let red = root.join(".git/red");
    fs::write(&red, "").expect("the mark");
    let first = run(&sample, 1);
    fs::remove_file(red).expect("removed");
    let second = run(&sample, 0);
    let mut works = BTreeSet::new();
    for (name, before, after) in [
        ("all.cases", Proof::RED, Proof::STORED),
        ("all.plain", Proof::STORED, Proof::REUSED),
        ("all.alone", Proof::STORED, Proof::REUSED),
    ] {
        let of = |kept: &Kept| {
            let mut all = kept.records.proofs.iter();
            let found = all.find(|proof| proof.target == name && proof.part.is_none());
            found
                .cloned()
                .unwrap_or_else(|| panic!("no {name}: {kept:?}"))
        };
        let (first, second) = (of(&first), of(&second));
        let checked = [&first, &second].map(|proof| proof.checked.as_deref());
        assert_eq!(checked, [Some(before), Some(after)], "{name}");
        assert!(second.work.is_some() && second.evidence.is_some());
        assert_eq!(
            (first.work, first.evidence),
            (second.work, second.evidence),
            "{name}"
        );
        works.insert(second.work);
    }
    assert_eq!(works.len(), 3, "each has a work of its own");
}

#[test]
fn a_red_run_keeps_when_it_was_sure_which_case_it_was_and_what_was_saved() {
    let sample = sample();
    run(&sample, 0);
    fs::write(sample.dir.path().join("red"), "").expect("the mark");
    fs::write(sample.dir.path().join("read.txt"), "two").expect("an edit");
    let kept = run(&sample, 1);
    let cases = proof(&kept, "cases");
    assert_eq!(cases.checked.as_deref(), Some(Proof::RED));
    assert!(cases.first_red.is_some());
    assert_eq!(proof(&kept, "plain").first_red, None);
    assert_eq!(listed(&kept, "cases").map(|c| c.2), Some(marks(&["s b"])));
    let changed = kept.records.changed.expect("git answered");
    assert_eq!(changed.names, ["read.txt"], "Git does not know the other");
}

#[test]
fn a_stopped_run_keeps_what_was_asked_and_the_cases_that_ended() {
    let api = "\
paths: ['**']
custom:
  held:
    type: test
    each: [held/*.txt]
    run: [sh, '{file}']
    reads: []
    parallel: false
  never: { type: test, run: ['true'], reads: [], recipes: [slow] }
";
    let sample = Sample::with_config(&[
        ("recipes/slow.yaml", "run: [sleep, '30']\n"),
        ("boundaries/api.yaml", api),
    ]);
    let root = sample.dir.path();
    fs::create_dir(root.join("held")).expect("folder");
    fs::write(root.join("held/a.txt"), "exit 0\n").expect("script");
    let ready = root.join("ready");
    let waits = format!("touch '{}'\nsleep 600\n", ready.display());
    fs::write(root.join("held/b.txt"), waits).expect("script");
    commit(root, "held");
    let mut run = sample.command();
    run.args(["run", "--only", "tests", "--json"]);
    let out = interrupt_when(&mut run, || Path::new(&ready).exists());
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    let kept = newest(&sample);
    let asked: BTreeSet<&str> = (kept.records.proofs.iter())
        .map(|proof| proof.target.as_str())
        .collect();
    assert_eq!(asked, BTreeSet::from(["api.held", "api.never"]), "{kept:?}");
    let [held] = kept.cases.as_slice() else {
        panic!("{kept:?}");
    };
    assert!(held.cases.contains(&case_mark("held/a.txt")), "{held:?}");
    assert!(!held.whole, "nobody knows whether these are all");
}
