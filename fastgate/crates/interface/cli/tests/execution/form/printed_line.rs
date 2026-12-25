//! The line that `check --reads` prints for a file that no pass counts.

use super::Project;

/// A boundary `api` with one command. The command opens a doc by a name that nobody can read from
/// its script.
fn project() -> Project {
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", &boundary("")),
        ("api/code", "1"),
        ("api/README.md", "one"),
        (
            "tools/test.sh",
            "cat api/README.m? > /dev/null\necho ran >> NOTES/log\n",
        ),
    ])
}

fn boundary(reads: &str) -> String {
    format!(
        "paths: [api/**]\ncustom:\n  t:\n    type: test\n    run: [sh, tools/test.sh]\n    reads: [{reads}]\n"
    )
}

/// A doc counts nowhere by itself, also one of the test's own boundary. Once the printed line
/// stands in the file that the report names, an edit to the doc starts the test again.
#[test]
fn the_printed_line_counts_a_doc_that_a_test_opens() {
    let project = project();
    let (report, exit) = project.ask(&["check", "--reads", "api.t"]);
    assert_eq!(exit, 0, "{report:#}");
    let lines = report["reads"]["lines"].as_array().expect("the lines");
    let [line] = lines.as_slice() else {
        panic!("one line: {report:#}");
    };
    let doc = "\"api/README.md\"";
    assert_eq!(line["line"], format!("reads: [{doc}]"), "{report:#}");
    assert_eq!(line["file"], ".fastgate/boundaries/api.yaml", "{report:#}");
    assert_eq!(line["section"], "custom.t", "{report:#}");

    project.write(".fastgate/boundaries/api.yaml", &boundary(doc));
    project.commit("the printed line");
    project.noted();
    for (what, ran) in [("the first run", 1), ("nothing changed", 0)] {
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(
            (exit, project.noted().len()),
            (0, ran),
            "{what}: {report:#}"
        );
    }
    project.write("api/README.md", "two");
    let (report, exit) = project.ask(&["run", "api.t"]);
    assert_eq!((exit, project.noted().len()), (0, 1), "{report:#}");
}
