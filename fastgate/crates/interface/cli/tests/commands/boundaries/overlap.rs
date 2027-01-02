//! What happens where two checks can do the same work: a group over two projects runs one part for
//! each of them, and two checks of one boundary can start the same command.

use super::{holds_only, selected, warning};
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, code, commit, document};
use serde_json::Value;

const APP: &str = "\
language: rust
paths: [one/**, two/**, lib/**]
lint: false
format: false
typecheck: false
test: { unit: {} }
";
const LIB: &str = "\
paths: [lib/**]
custom:
  small: { type: test, run: [sh, lib/small.sh], reads: [] }
";
/// Beside `small`, a check of the same command.
const AGAIN: &str = "  again: { type: test, run: [sh, lib/small.sh], reads: []";

/// Two boundaries that both own `lib/`. The tests of `app` are in two Cargo packages with no
/// workspace around them, so its group has a part for each.
fn overlap(more: &[(&str, &str)]) -> Sample {
    let config = [("boundaries/app.yaml", APP), ("boundaries/lib.yaml", LIB)];
    let sample = Sample::with_config(&[&config[..], more].concat());
    let root = sample.dir.path();
    sample.write(".gitignore", "target\n");
    for name in ["one", "two"] {
        write_crate(root, name, "", "#[test]\nfn works() {}\n");
        generate_lockfile(&root.join(name));
    }
    sample.write("lib/small.sh", "exit 0\n");
    commit(root, "two boundaries that overlap");
    sample
}

/// A run with the Cargo of this machine, which the parts need. Every check judges its cases again.
#[track_caller]
fn built(sample: &Sample, args: &[&str]) -> Value {
    let mut command = sample.kept_command();
    let out = command.args(args).args(["--no-cache", "--json"]).output();
    let (doc, exit) = document(&out.expect("the binary runs"));
    assert_eq!(exit, 0, "{args:?}: {doc}");
    doc
}

fn left_out<'a>(doc: &'a Value, name: &str) -> &'a str {
    let mut rows = doc["left_out"].as_array().unwrap().iter();
    let row = rows.find(|row| row["target"] == name);
    row.unwrap_or_else(|| panic!("{name} ran: {doc}"))["why"]
        .as_str()
        .unwrap()
}

#[test]
fn a_boundary_and_all_run_each_part_once() {
    let sample = overlap(&[]);
    for args in [
        &["run", "--all", "--only", "tests"][..],
        &["run", "app", "lib"],
    ] {
        let doc = built(&sample, args);
        holds_only(&doc, &["app.unit", "lib.small"]);
        for name in ["app.unit-one", "app.unit-two"] {
            assert_eq!(
                left_out(&doc, name),
                "covered by app.unit",
                "{args:?}: {doc}"
            );
        }
        assert_eq!(doc["cases"]["selected"], 3, "{doc}");
    }
    selected(&sample, &["run", "lib"], &["lib.small"]);
}

#[test]
fn a_part_typed_by_name_runs_unless_the_check_that_holds_it_runs() {
    let sample = overlap(&[]);
    let both = built(&sample, &["run", "app.unit-one", "app.unit"]);
    holds_only(&both, &["app.unit"]);
    holds_only(&built(&sample, &["run", "app.unit-one"]), &["app.unit-one"]);
}

#[test]
fn a_changed_boundary_runs_each_part_once() {
    let sample = overlap(&[]);
    sample.write("one/src/lib.rs", "#[test]\nfn still_works() {}\n");
    let doc = built(&sample, &["run", "app", "--changed", "HEAD"]);
    holds_only(&doc, &["app.unit"]);
    assert_eq!(
        left_out(&doc, "app.unit-one"),
        "covered by app.unit",
        "{doc}"
    );
}

#[test]
fn one_case_is_looked_for_in_the_part_and_in_the_check_that_holds_it() {
    let sample = overlap(&[]);
    let ran = |case: &str| {
        let doc = built(&sample, &["run", "app", "--case", case]);
        assert_eq!(doc["cases"]["selected"], 1, "{case}: {doc}");
        let rows = doc["targets"].as_array().unwrap().clone();
        let hit = rows.iter().find(|row| row["cases"]["selected"] == 1);
        hit.unwrap()["name"].as_str().unwrap().to_owned()
    };
    assert_eq!(ran("one works"), "app.unit-one");
    assert_eq!(ran("app.unit-one::one works"), "app.unit");
}

/// `lib` with a second check of the command of the first. `more` ends its settings.
fn again(more: &str) -> String {
    format!("{LIB}{AGAIN}{more} }}\n")
}

#[test]
fn a_case_that_two_checks_judge_is_counted_as_overlap() {
    let lib = again("");
    let sample = overlap(&[("boundaries/lib.yaml", &lib)]);
    let both = ["lib.again", "lib.small"];
    let doc = selected(&sample, &["run", "lib", "--no-cache"], &both);
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    assert_eq!(doc["cases"]["overlap"], 1, "{doc}");
    let rows = doc["targets"].as_array().unwrap();
    let of = |name: &str| &rows.iter().find(|row| row["name"] == name).unwrap()["cases"];
    assert!(of("lib.again").get("overlap").is_none(), "{doc}");
    assert_eq!(of("lib.small")["overlap"], 1, "{doc}");
    let out = sample.run(&["run", "lib", "--no-cache", "--agent"]);
    let said = crate::common::stdout(&out);
    assert!(said.contains("2 cases, 1 overlap"), "{said}");
    // A pass that is reused judges nothing, so nothing is judged twice.
    selected(&sample, &["run", "lib"], &both);
    let doc = selected(&sample, &["run", "lib"], &both);
    assert!(doc["cases"].get("overlap").is_none(), "{doc}");
}

#[test]
fn check_names_two_checks_that_run_the_same_tests() {
    let found = |more: &[(&str, &str)]| {
        let sample = overlap(more);
        let (doc, out) = sample.json(&["check"]);
        assert_eq!(code(&out), 0, "{doc}");
        warning(&doc, "FG4023").then(|| doc.to_string())
    };
    assert_eq!(found(&[]), None);
    let said = found(&[("boundaries/lib.yaml", &again(""))]).expect("a warning");
    assert!(
        said.contains("`lib.small` runs the same tests as `lib.again`"),
        "{said}"
    );
    assert!(said.contains("give each its own tests with"), "{said}");
    let other = again(", env: { MODE: b }");
    assert_eq!(found(&[("boundaries/lib.yaml", &other)]), None);
    // A part runs inside the check that holds it, so the warning names that one too.
    let part = APP.replace("[one/**, two/**, lib/**]", "[one/**]");
    let said = found(&[("boundaries/part.yaml", &part)]).expect("a warning");
    assert!(
        said.contains("`part.unit` runs the same tests as `app.unit-one`, a part of `app.unit`,"),
        "{said}"
    );
}

#[test]
fn a_plan_names_every_boundary_that_owns_a_path() {
    let sample = overlap(&[]);
    let (doc, out) = sample.json(&["plan", "--explain", "lib/small.sh"]);
    assert_eq!(code(&out), 0, "{doc}");
    let path = &doc["paths"][0];
    let owners = [&path["owner"], &path["also_owned"][0]["owner"]];
    assert!(
        owners.contains(&&Value::from("app")) && owners.contains(&&Value::from("lib")),
        "{doc}"
    );
    assert_eq!(path["also_owned"][0]["rule"]["glob"], "lib/**", "{doc}");
    let (doc, _) = sample.json(&["plan", "--explain", "one/src/lib.rs"]);
    assert_eq!(
        doc["paths"][0]["also_owned"],
        serde_json::json!([]),
        "{doc}"
    );
}
