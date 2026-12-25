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
