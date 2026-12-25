//! `after`: a check starts its tests once another one has ended, and never waits for one that does
//! not run.

use super::Project;

const NOTE: &str = "echo \"start $1\" >> NOTES/log\nsleep 0.4\n\
                    if [ \"$1\" = first ] && [ -e NOTES/red ]; then exit 1; fi\n\
                    echo \"end $1\" >> NOTES/log\n";

fn check(name: &str, after: &str) -> String {
    format!(
        "paths: [data/{name}]\ncustom:\n  \
         run: {{ type: test, run: [sh, note, {name}], reads: [note]{after} }}\n"
    )
}

/// What a run shows, the data that changes before it, the checks that it asks for, the lines that
/// they note, and its exit code.
type Step<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a [&'a str], i32);

#[test]
fn a_check_waits_for_the_end_of_another_one_that_runs() {
    // By its name alone, `again` would go before `first`.
    let again = ".fastgate/boundaries/again.yaml";
    let project = Project::new(&[
        ("note", NOTE),
        ("data/first", "0"),
        ("data/again", "0"),
        (".fastgate/fastgate.yaml", "checks: { fail-fast: true }\n"),
        (".fastgate/boundaries/first.yaml", &check("first", "")),
        (again, &check("again", ", after: [first.run]")),
    ]);
    let all = ["again.run", "first.run"];
    let red = project.notes.join("red");
    let both = ["start first", "end first", "start again", "end again"];
    let steps: [Step<'_>; 7] = [
        ("both run", &[], &all, &both, 0),
        ("the first has its pass", &["again"], &all, &both[2..], 0),
        (
            "only the later one is asked for",
            &["again", "first"],
            &all[..1],
            &both[2..],
            0,
        ),
        ("the first is red", &["again", "red"], &all, &both[..1], 1),
        (
            "the first is red and nothing stops",
            &["again", "red", "go on"],
            &all,
            &["start first", "start again", "end again"],
            1,
        ),
        ("both are green again", &["again"], &all, &both, 0),
        ("the line is gone", &["line"], &all, &[], 0),
    ];
    for (count, (what, change, names, noted, exit)) in steps.into_iter().enumerate() {
        let _ = std::fs::remove_file(&red);
        let mut words = vec!["run"];
        for change in change {
            match *change {
                "red" => std::fs::write(&red, "").expect("a file"),
                "go on" => words.push("--no-fail-fast"),
                "line" => {
                    project.write(again, &check("again", ""));
                    project.commit("the order is gone");
                }
                data => project.write(&format!("data/{data}"), &count.to_string()),
            }
        }
        words.extend(names);
        let (report, got) = project.ask(&words);
        assert_eq!(
            (project.noted(), got),
            (noted.iter().map(|at| (*at).to_owned()).collect(), exit),
            "{what}: {report:#}"
        );
    }
}

const SLOW: &str = r#"#[test]
fn ends_after_the_other_one_was_built() {
    use std::{fs, path::Path, thread::sleep, time::{Duration, Instant}};
    let notes = Path::new("NOTES");
    let late = Instant::now() + Duration::from_secs(60);
    while !notes.join("built").exists() {
        assert!(Instant::now() < late, "the other one does not build meanwhile");
        sleep(Duration::from_millis(20));
    }
    // Long enough for a test that does not wait.
    sleep(Duration::from_secs(1));
    fs::write(notes.join("ended"), "").unwrap();
}
"#;
const QUICK: &str = "#[test]\nfn finds_the_end_of_the_other_one() {\n    \
                     assert!(std::path::Path::new(\"NOTES/ended\").exists());\n}\n\
                     /// ```\n/// assert!(std::path::Path::new(\"NOTES/ended\").exists());\n/// ```\n\
                     pub fn documented() {}\n";

#[test]
fn a_rust_group_builds_before_its_turn_and_tests_in_its_turn() {
    let package = |name: &str| {
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n")
    };
    let boundary = |name: &str, more: &str| {
        format!(
            "language: rust\npaths: [{name}/**]\nlint: false\nformat: false\ntypecheck: false\n\
             case-limit: 2m\ntest:\n  unit: {{ {more} }}\n"
        )
    };
    let lock = |name: &str| {
        format!("version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n")
    };
    // By its name alone, `quick` would go before `slow`.
    let project = Project::new(&[
        ("slow/Cargo.toml", &package("slow")),
        ("slow/Cargo.lock", &lock("slow")),
        ("slow/src/lib.rs", SLOW),
        ("quick/Cargo.toml", &package("quick")),
        ("quick/Cargo.lock", &lock("quick")),
        (
            "quick/build.rs",
            "fn main() {\n    std::fs::write(\"NOTES/built\", \"\").unwrap();\n}\n",
        ),
        ("quick/src/lib.rs", QUICK),
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/slow.yaml", &boundary("slow", "")),
        (
            ".fastgate/boundaries/quick.yaml",
            &boundary("quick", "after: [slow.unit]"),
        ),
    ]);
    let (report, exit) = project.ask(&["run", "quick.unit", "slow.unit"]);
    assert_eq!(exit, 0, "{report:#}");
}
