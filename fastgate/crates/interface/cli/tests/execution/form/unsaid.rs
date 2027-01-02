//! A command of the project's own that doesn't say what it reads.

use super::Project;

/// Nobody knows what it opens, so no pass answers for it. Its neighbour names its files.
#[test]
fn a_command_without_reads_runs_each_time() {
    let check = |name: &str, reads: &str| {
        format!("  {name}: {{ type: test, run: [sh, api/note, {name}]{reads} }}\n")
    };
    let boundary = format!(
        "paths: [api/**]\ncustom:\n{}{}",
        check("silent", ""),
        check("said", ", reads: [data]")
    );
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", &boundary),
        ("api/note", "cat data > /dev/null\necho $1 >> NOTES/log\n"),
        ("data", "1"),
    ]);
    for (change, expected) in [
        (None, &["said", "silent"][..]),
        (None, &["silent"]),
        (Some("2"), &["said", "silent"]),
    ] {
        if let Some(text) = change {
            project.write("data", text);
        }
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        let mut ran = project.noted();
        ran.sort();
        assert_eq!(ran, expected, "{change:?}: {report:#}");
    }
}

/// `fastgate why` names missing `reads` rather than claiming `reuse: false`, while an explicit
/// `reuse: false` keeps its own explanation.
#[test]
fn why_names_missing_reads_instead_of_reuse_false() {
    let boundary = "paths: [api/**]\ncustom:\n  \
                    silent: { type: test, run: [sh, api/ok] }\n  \
                    explicit: { type: test, run: [sh, api/ok], reuse: false }\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", boundary),
        ("api/ok", "exit 0\n"),
    ]);
    let (report, exit) = project.ask(&["run", "--only", "tests"]);
    assert_eq!(exit, 0, "{report:#}");
    let (why_silent, exit) = project.ask(&["why", "api.silent"]);
    assert_eq!(exit, 0, "{why_silent:#}");
    let reason = why_silent["explanation"]["cache"]["why"]
        .as_str()
        .unwrap_or("");
    assert!(
        reason.contains("no `reads`") && !reason.contains("reuse: false"),
        "expected missing reads reason, got: {why_silent:#}"
    );
    let (why_explicit, exit) = project.ask(&["why", "api.explicit"]);
    assert_eq!(exit, 0, "{why_explicit:#}");
    let reason = why_explicit["explanation"]["cache"]["why"]
        .as_str()
        .unwrap_or("");
    assert!(
        reason.contains("reuse: false"),
        "expected reuse: false reason, got: {why_explicit:#}"
    );
}
