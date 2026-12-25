//! Where a check starts, which manifest and build folder it has, and what its `reads` can name.

use crate::config::form::Project;
use fastgate_workspace::config::RunKind;
#[cfg(unix)]
use std::os::unix::fs::symlink;

const OWN: &str = ".fastgate/boundaries/own.yaml";
const CARGO: &str = "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const RUST: &str = "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
     test: { unit: {} }\n";

/// A project with one command of its own that has this `line`, on line 6 of its file.
fn command(line: &str) -> Project {
    let own =
        format!("paths: ['**']\ncustom:\n  t:\n    type: test\n    run: [make]\n    {line}\n");
    Project::new(&[(OWN, &own)])
}

#[test]
fn variables_and_named_home_syntax_do_not_become_folders_or_inputs() {
    let place = format!("{OWN}:6: ");
    for (value, says) in [
        ("$HOME/work", "variables are not allowed in a path"),
        ("~other/work", "use ~ or ~/ for the user's own home"),
    ] {
        let faults = command(&format!("root: '{value}'")).faults();
        let told = |fault: &String| fault.starts_with(&place) && fault.contains(says);
        assert!(faults.iter().any(told), "{value}: {faults:?}");
    }
    for value in ["~/outside/**", "/outside/**", "../outside/**"] {
        let project = command(&format!("reads: ['{value}']"));
        let faults = project.load().map(|_| ()).expect_err(value);
        let told = faults.iter().any(|fault| fault.code.id == "FG4001");
        assert!(told, "{value}: {faults:?}");
    }
}

/// A path that names its outside place itself hides nothing, and a link does.
#[cfg(unix)]
#[test]
fn a_command_can_start_outside_the_project_only_where_its_root_says_so() {
    let outside = tempfile::tempdir().expect("outside");
    let folder = fastgate_base::path::canonical(outside.path()).expect("a real path");
    let named = command(&format!("root: '{}'", folder.display())).loaded();
    assert_eq!(named.config.runs["own.t"].cwd.as_deref(), Some(&*folder));

    let linked = command("root: linked");
    symlink(outside.path(), linked.root.path().join("linked")).expect("link outside");
    let faults = linked.faults();
    let place = format!("{OWN}:6: ");
    let told = |fault: &String| fault.starts_with(&place) && fault.contains("outside the project");
    assert!(faults.iter().any(told), "{faults:?}");
}

#[test]
fn the_build_folder_of_rust_can_be_the_project_itself() {
    let project = Project::new(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "#[test]\nfn works() {}\n"),
        (OWN, RUST),
        (".fastgate/languages/rust.yaml", "target-dir: .\n"),
    ]);
    let loaded = project.loaded();
    let RunKind::Rust(settings) = &loaded.config.runs["own.unit"].kind else {
        panic!("expected the Rust tests");
    };
    assert_eq!(settings.build.target_dir.as_deref(), Some("."));
}

#[cfg(unix)]
#[test]
fn a_manifest_that_is_a_link_out_of_the_project_is_refused() {
    let outside = tempfile::tempdir().expect("outside");
    let manifest = outside.path().join("Cargo.toml");
    std::fs::write(&manifest, CARGO).expect("manifest");
    let project = Project::new(&[("src/lib.rs", "#[test]\nfn works() {}\n"), (OWN, RUST)]);
    symlink(&manifest, project.root.path().join("Cargo.toml")).expect("link outside");
    let faults = project.faults();
    let told = |fault: &String| fault.starts_with(OWN) && fault.contains("outside the project");
    assert!(faults.iter().any(told), "{faults:?}");
}
