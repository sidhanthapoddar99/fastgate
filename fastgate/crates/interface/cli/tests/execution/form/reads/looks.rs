//! `looks` names paths that a test looks for. What comes to such a place or goes from it runs the
//! tests again, also behind a link that stays as it is.

use super::{READS_DATA, boundary, breaks_a, kept, project_with, ran, run};

/// The boundary leaves out what the tests look for, so only `looks` counts it.
fn looking(path: &str) -> String {
    let group = format!("programs: [lib], reads: [data/**], looks: [{path}]");
    boundary("[crates/**, Cargo.toml, Cargo.lock]", &group)
}

/// A test that passes while there is something at `path`, or while there is nothing.
fn test(path: &str, there: bool) -> String {
    let exists = format!("std::path::Path::new(&format!(\"{{root}}/{path}\")).exists()");
    format!("{READS_DATA}\n    assert_eq!({exists}, {there});")
}

#[test]
fn a_file_that_comes_to_a_looked_for_place_runs_the_tests() {
    let project = project_with(&looking("tools/config.yaml"), |project| {
        project.package("a", "", &test("tools/config.yaml", false));
    });
    ran(&project);
    kept(&project);
    project.write("tools/other.yaml", "beside it\n");
    kept(&project);
    project.write("tools/config.yaml", "x\n");
    breaks_a(&project);
    project.remove("tools/config.yaml");
    kept(&project);
}

/// The link stays, and what it leads to comes and goes.
#[test]
fn a_link_among_the_looks_counts_by_what_is_behind_it() {
    let project = project_with(&looking(".insta.yaml"), |project| {
        project.write("config/insta.yaml", "x\n");
        project.link(".insta.yaml", "config/insta.yaml");
        project.package("a", "", &test(".insta.yaml", true));
    });
    ran(&project);
    project.remove("config/insta.yaml");
    breaks_a(&project);
    project.write("config/insta.yaml", "x\n");
    let (exit, report, _) = run(&project);
    assert_eq!(exit, 0, "{report:#}");
    project.link(".insta.yaml", "config/none.yaml");
    breaks_a(&project);
}

#[test]
fn a_custom_looks_ignores_content_edits_runs_on_rename_and_gives_no_fg4014_for_a_folder() {
    use super::super::Project;
    use crate::common::target;
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "{}\n"),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  t:\n    type: test\n    run: ['true']\n    reads: []\n    looks: ['marker.txt', 'docs_dir']\n",
        ),
        ("app/code.txt", "1\n"),
        ("marker.txt", "v1\n"),
        ("docs_dir/a.txt", "d1\n"),
    ]);
    let (doc, exit) = project.ask(&["check"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        !doc["diagnostics"].to_string().contains("FG4014"),
        "a folder in `looks` must not trigger FG4014: {doc}"
    );

    let (doc, exit) = project.ask(&["run", "app.t"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "fresh", "{doc}");

    // Content edit in a looked-for file or inside a looked-for folder keeps the pass and is not selected.
    project.write("marker.txt", "v2\n");
    let (plan, exit) = project.ask(&["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(plan["targets"].as_array().unwrap().len(), 0, "{plan}");
    let (doc, exit) = project.ask(&["run", "app.t"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "reused", "{doc}");

    project.write("docs_dir/a.txt", "d2\n");
    let (doc, exit) = project.ask(&["run", "app.t"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "reused", "{doc}");

    // Renaming (removing) the looked-for file selects and reruns the check.
    project.remove("marker.txt");
    project.write("marker2.txt", "v2\n");
    let (plan, exit) = project.ask(&["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan}");
    let names: Vec<_> = plan["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, ["app.t"], "{plan}");
    let (doc, exit) = project.ask(&["run", "app.t"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "fresh", "{doc}");
}
