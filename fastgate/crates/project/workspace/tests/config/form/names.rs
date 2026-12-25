//! `only`, `except` and `flags` of a group of Rust tests.

use super::Project;

fn unit(group: &str) -> Project {
    let boundary =
        format!("language: rust\npaths: [src/**]\nlint: false\ntest:\n  unit: {group}\n");
    let manifest = "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n";
    Project::new(&[
        ("Cargo.toml", manifest),
        ("src/lib.rs", ""),
        (".fastgate/boundaries/app.yaml", &boundary),
    ])
}

#[test]
fn a_choice_or_a_flag_that_cannot_be_meant_is_a_fault() {
    for (group, why) in [
        ("{ except: [\"\"] }", "every name holds an empty text"),
        ("{ except: [\"api:::\"] }", "a module is a path"),
        (
            "{ programs: [doc], except: [\"api::\"] }",
            "a doctest is in no module here",
        ),
        ("{ flags: [api] }", "`only` picks tests by their names"),
        ("{ flags: [--skip=slow] }", "`except` leaves tests out"),
        ("{ flags: [--ignored] }", "`ignored` says which"),
        (
            "{ flags: [--test-threads=1] }",
            "`parallel: false` runs one",
        ),
        ("{ flags: [--format=json] }", "it reads the result of each"),
    ] {
        let faults = unit(group).faults();
        assert!(
            faults.len() == 1 && faults[0].contains(why),
            "{group}: {faults:?}"
        );
    }
}
