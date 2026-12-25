//! Which files count for a boundary when its `paths` or those of another one change.

use super::Project;

const ONE: &str = "paths: [data/**]\ncustom:\n  \
                   t: { type: test, run: [sh, note], reads: [note] }\n";
const TWO: &str = "paths: [data/part/**]\ncustom:\n  \
                   t: { type: test, run: ['true'], reads: [] }\n";

fn project() -> Project {
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/one.yaml", ONE),
        ("note", "echo ran >> NOTES/log\n"),
        ("data/own", "1"),
        ("data/part/file", "1"),
    ])
}

/// How often the command of `one` ran.
fn ran(project: &Project, what: &str) -> usize {
    let (report, exit) = project.ask(&["run", "one.t"]);
    assert_eq!(exit, 0, "{what}: {report:#}");
    project.noted().len()
}

/// Another boundary takes no file away, so an edit still asks for the checks of both.
#[test]
fn a_file_that_two_boundaries_name_counts_for_both() {
    let project = project();
    let two = ".fastgate/boundaries/two.yaml";
    assert_eq!(ran(&project, "the first run"), 1);
    project.write(two, TWO);
    assert_eq!(ran(&project, "a second boundary with the file"), 0);
    project.write("data/part/file", "2");
    assert_eq!(ran(&project, "the file of both"), 1);
    std::fs::remove_file(project.root().join(two)).expect("removed");
    assert_eq!(ran(&project, "the second boundary is gone"), 0);
}

/// The pass from before the file was left out doesn't answer for what it holds when it is back.
#[test]
fn a_file_that_a_boundary_gets_back_counts_with_its_content_of_now() {
    let project = project();
    let paths = |paths: &str| {
        project.write(
            ".fastgate/boundaries/one.yaml",
            &ONE.replace("data/**", paths),
        );
        project.commit(paths);
    };
    assert_eq!(ran(&project, "the first run"), 1);
    paths("data/**, '!data/part/**'");
    assert_eq!(ran(&project, "a file is left out"), 1);
    project.write("data/part/file", "2");
    assert_eq!(ran(&project, "the file that is left out"), 0);
    paths("data/**");
    assert_eq!(ran(&project, "the file is back"), 1);
}
