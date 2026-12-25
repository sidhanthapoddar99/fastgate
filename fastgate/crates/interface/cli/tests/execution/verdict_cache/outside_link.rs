//! A tracked link to a folder outside the checkout. Nobody sees an edit there, so a target whose
//! tests reach the link keeps no pass, and every other target keeps its own.

use super::whole::{NOTE, Project};
use crate::common::{commit, git};
use std::os::unix::fs::symlink;

/// A project whose target `t` counts `data` and what `says` adds, with such a link at `link`.
fn project(says: &str, link: &str) -> (Project, tempfile::TempDir) {
    let project = Project::command(&format!(
        "[boundary.code]\npaths = ['note', 'data/**']\n[target.t]\nboundary = 'code'\n\
         runner = 'command'\ncommand = ['sh', 'note']\n{says}"
    ));
    let outside = tempfile::tempdir().expect("a folder outside");
    project.write("other/file", "one");
    project.write("note", NOTE);
    let at = project.root().join(link);
    symlink(outside.path(), at).expect("a link");
    commit(project.root(), "a link out of the checkout");
    (project, outside)
}

#[test]
fn a_link_out_of_the_checkout_costs_only_the_targets_that_reach_it() {
    let (project, _outside) = project("", "other/link");
    project.fresh_once("the link lies beside the boundary");
}

#[test]
fn a_target_that_reaches_a_link_out_of_the_checkout_keeps_no_pass() {
    for (says, link) in [
        ("", "data/link"),
        ("reads = ['other/**']\n", "other/link"),
        ("reads = ['other/link/*.txt']\n", "other/link"),
        // The boundary holds a link inside the checkout that leads on to the one that leaves it.
        ("", "other/link"),
    ] {
        let (project, _outside) = project(says, link);
        if says.is_empty() && link.starts_with("other") {
            symlink("../other", project.root().join("data/inside")).expect("a link");
            commit(project.root(), "a link to the folder of the link");
        }
        for run in ["first", "second"] {
            let report = project
                .fresh(&format!("{run} run, {says}{link}"))
                .to_string();
            assert!(
                report.contains("outside the checkout"),
                "{says}{link}: {report}"
            );
        }
    }
}

/// What a recipe or a `parts` target reads can lie below the path that nothing stands for.
#[test]
fn a_step_or_a_suite_that_reads_below_such_a_path_leaves_the_target_no_pass() {
    let suite = |reads: &str| {
        format!(
            "selection = 'opt-in'\n[target.all]\nrunner = 'parts'\nparts = ['t']\n\
             reads = ['{reads}']\n"
        )
    };
    let recipe_project = Project::yaml(
        &[
            (
                ".fastgate/resources/s.yaml",
                "services:\n  main:\n    run: ['true']\n    reads: ['other/inner/a.txt']\n    \
                 cleanup: ['true']\n",
            ),
            (
                ".fastgate/boundaries/code.yaml",
                "paths: [note, 'data/**']\ncustom:\n  t:\n    type: test\n    run: [sh, note]\n    \
                 reads: [note]\n    resources: [s.main]\n",
            ),
        ],
        "code.t",
    );
    recipe_project.write("other/inner/a.txt", "one");
    git(&recipe_project.root().join("other/inner"), &["init", "-q"]);
    for run in ["first", "second"] {
        let report = recipe_project.fresh(&format!("{run} run, recipe")).to_string();
        assert!(report.contains("is a Git repository"), "{report}");
    }
    for (says, why) in [
        (suite("other/link/*.txt"), "outside the checkout"),
        (suite("other/inner/a.txt"), "is a Git repository"),
    ] {
        let (project, _outside) = project(&says, "other/link");
        project.write("other/inner/a.txt", "one");
        git(&project.root().join("other/inner"), &["init", "-q"]);
        for run in ["first", "second"] {
            let report = project.fresh(&format!("{run} run, {says}")).to_string();
            assert!(report.contains(why), "{says}: {report}");
        }
    }
}

#[test]
fn a_link_out_of_the_checkout_that_nobody_reads_costs_no_pass() {
    let (project, _outside) = project("", "data/link");
    project.write(".fastignore", "/data/link\n");
    commit(project.root(), "nobody reads the link");
    project.fresh_once("the config takes the link out");
}
