//! `writes`: the files a command writes again during its run, each named exactly or by a glob.

use crate::config::form::Project;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Changes, select};

/// Two boundaries, each with one command. `own.unit` writes `value` again.
fn project(value: Option<&str>) -> Project {
    // A text of JSON is one of YAML too, and keeps every character.
    let quoted = value.map(|value| serde_json::to_string(value).expect("a string"));
    let writes = quoted.map_or_else(String::new, |text| format!("    writes: [{text}]\n"));
    let boundary = |folder: &str, more: &str| {
        format!(
            "paths: ['{folder}/**']\ncustom:\n  unit:\n    type: test\n    run: [make]\n    \
             reads: []\n{more}"
        )
    };
    Project::new(&[
        (".fastgate/boundaries/own.yaml", &boundary("a", &writes)),
        (".fastgate/boundaries/other.yaml", &boundary("b", "")),
    ])
}

/// The names of the checks that a change of `path` selects.
fn selected(loaded: &Loaded, path: &str) -> Vec<String> {
    let changes = Changes {
        paths: vec![path.to_owned()],
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes).expect("selection succeeds");
    let mut names: Vec<_> = plan.run_names().map(str::to_owned).collect();
    names.sort();
    names
}

#[test]
fn an_edit_of_a_file_that_a_command_writes_selects_the_command() {
    // The file lies in the other boundary, and its edit still selects the command that writes it.
    let loaded = project(Some("b/data.txt")).loaded();
    assert_eq!(selected(&loaded, "b/data.txt"), ["other.unit", "own.unit"]);
    let loaded = project(None).loaded();
    assert_eq!(selected(&loaded, "b/data.txt"), ["other.unit"]);
}

#[test]
fn an_entry_of_writes_is_a_file_or_a_glob_of_the_project() {
    for (glob, path) in [
        ("b/*.txt", "b/a.txt"),
        ("b/**", "b/c/a.txt"),
        ("b/**/data.txt", "b/c/data.txt"),
        ("b/data?.txt", "b/data1.txt"),
        ("b/[ab].txt", "b/a.txt"),
        ("b/{a,b}.txt", "b/b.txt"),
    ] {
        let loaded = project(Some(glob)).loaded();
        assert_eq!(
            selected(&loaded, path),
            ["other.unit", "own.unit"],
            "{glob}"
        );
    }
}

#[test]
fn an_entry_of_writes_outside_the_project_or_with_an_exception_is_refused() {
    for bad in [
        "/abs/data.txt",
        "~/data.txt",
        "C:/data.txt",
        "b\\data.txt",
        "../data.txt",
        "b/../data.txt",
        "./b/data.txt",
        "b//data.txt",
        "b//",
        "",
        "b/da\u{7}ta.txt",
        "!b/data.txt",
        "b/a**",
    ] {
        let faults = project(Some(bad)).load().map(|_| ()).expect_err(bad);
        let says = |fault: &fastgate_diag::Diagnostic| {
            let line = fault.location.as_ref().and_then(|at| at.line);
            (fault.code.id, line) == ("FG2013", Some(7))
                && fault
                    .cause
                    .contains("entry is a file or a glob relative to the project root")
        };
        assert!(faults.iter().any(says), "{bad:?}: {faults:#?}");
    }
}
