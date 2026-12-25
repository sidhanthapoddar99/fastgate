//! What a key gives to the tests it stands beside, and what no key can change.

use super::{Project, texts};
use fastgate_workspace::config::RunKind;

const API: &str = ".fastgate/boundaries/api.yaml";

/// A Rust package with one group of tests that has these keys.
fn rust(group: &str) -> Project {
    let text = format!("paths: [api/**]\nlanguage: rust\ntest:\n  unit: {{ {group} }}\n");
    Project::new(&[
        (API, &text),
        (
            "api/Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("api/src/lib.rs", ""),
    ])
}

#[test]
fn whole_modules_are_named_once_and_none_inside_another() {
    let loaded = rust("only: [\"db::user::\", \"archive::\"]").loaded();
    let RunKind::Rust(settings) = &loaded.config.runs["api.unit"].kind else {
        panic!("a Rust check");
    };
    assert_eq!(settings.case_prefixes, ["archive::", "db::user::"]);
    for twice in [
        "only: [\"api::\", \"api::\"]",
        "only: [\"api::read::\", \"api::\"]",
    ] {
        let faults = rust(twice).faults();
        let told = faults
            .iter()
            .any(|fault| fault.contains("must be distinct"));
        assert!(told, "{twice}: {faults:?}");
    }
}

/// The queue grants the threads, so a number in the config would claim more than the run has.
#[test]
fn the_granted_threads_are_no_variable_of_the_config() {
    let env = "env: { FASTGATE_LEASE_THREADS: \"9\" }";
    let own = format!("{env}\ncustom: {{ t: {{ type: test, run: [\"true\"] }} }}\n");
    let custom = Project::new(&[(API, &format!("paths: [\"**\"]\n{own}"))]);
    for project in [custom, rust(env)] {
        let faults = project.load().map(|_| ()).expect_err(env);
        let faults = texts(&faults);
        let told = |fault: &String| fault.contains("comes from the queue grant");
        assert!(faults.iter().any(told), "{faults:?}");
    }
}

#[test]
fn a_relative_log_folder_of_the_computer_lies_in_each_project() {
    let project = rust("").home(&[("fastgate.yaml", "log: { enabled: true, dir: logs/runs }\n")]);
    let loaded = project.loaded();
    assert!(loaded.config.log.enabled);
    assert_eq!(loaded.config.log.dir, Some(loaded.root.join("logs/runs")));
}

/// A command that names the variable with its number of threads can use several. A word of the
/// config still decides, because the script alone knows better, and only that word counts in a pass.
#[test]
fn a_command_that_names_its_threads_needs_no_word() {
    let shell = "run: [sh, -c, 'make -j\"$FASTGATE_LEASE_THREADS\"']";
    let named = "env: { MAKEFLAGS: \"-j$FASTGATE_LEASE_THREADS\" }";
    for (keys, parallel, counted) in [
        ("run: [make]", false, None),
        ("run: [make]\n    parallel: true", true, Some(true)),
        (shell, true, None),
        (&format!("run: [make]\n    {named}"), true, None),
        (&format!("{shell}\n    parallel: false"), false, Some(false)),
    ] {
        let text = format!("paths: [\"**\"]\ncustom:\n  cmd:\n    type: test\n    {keys}\n");
        let loaded = Project::new(&[(API, &text)]).loaded();
        let run = &loaded.config.runs["api.cmd"];
        assert_eq!(run.kind.parallel(), parallel, "{keys}");
        assert_eq!(run.settings.run.parallel, counted, "{keys}");
    }
}
