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
