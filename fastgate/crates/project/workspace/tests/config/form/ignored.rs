//! What the lines of `.fastignore` leave out of a project's checks.

use super::Project;
use fastgate_workspace::boundary::{Scope, Tracking};

const API: &str = ".fastgate/boundaries/api.yaml";

fn project(paths: &str, list: &str) -> Project {
    let boundary =
        format!("paths: [{paths}]\ncustom:\n  own: {{ type: test, run: [make], reads: [] }}\n");
    Project::new(&[(API, &boundary), (".fastignore", list)])
}

#[test]
fn the_ignore_list_reads_like_a_gitignore_and_the_last_line_decides() {
    let list = "# notes\n*.log\n!/api/keep.log\n/out/\n!/out/\n/out/*\n!/out/kept/\n/out/kept/big.bin\n/a/{b}/\n";
    let loaded = project("'**', '!api/gen/**'", list).loaded();
    let scope = Scope::new(&loaded.project, "api.own").expect("the boundary is there");
    let counted = |path: &str| scope.matches(path, Tracking::Tracked);
    for path in [
        "api/x.rs",
        "api/keep.log",
        "deep/out/x",
        "out/kept/x",
        "a/b/x",
    ] {
        assert!(counted(path), "{path}");
    }
    for path in [
        "notes.log",
        "api/b.log",
        "out/x",
        "out/kept/big.bin",
        "api/gen/x",
        "a/{b}/x",
    ] {
        assert!(!counted(path), "{path}");
    }
    let first = &loaded.project.ignore[0];
    let line = first.source.location("").and_then(|at| at.line);
    assert_eq!((first.value.as_str(), line), ("*.log", Some(2)));
}

#[test]
fn a_line_that_cannot_be_kept_is_refused_at_its_place() {
    let loaded = project("api/**", "ok\n\na\\\n").load();
    let faults = loaded
        .map(|_| ())
        .expect_err("the last line escapes nothing");
    let codes: Vec<_> = faults.iter().map(|fault| fault.code.id).collect();
    assert_eq!(codes, ["FG2054"]);
    let said = super::texts(&faults);
    assert!(
        said[0].starts_with(".fastignore:3: ") && said[0].contains("backslash"),
        "{said:?}"
    );
}
