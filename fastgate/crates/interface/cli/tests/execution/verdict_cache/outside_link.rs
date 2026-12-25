//! A tracked link to a folder outside the checkout. Nobody sees an edit there, so a target whose
//! tests reach the link keeps no pass, and every other target keeps its own.

use super::whole::{CUSTOM, NOTE, Project};
use crate::common::{commit, git};
use std::os::unix::fs::symlink;

/// A project whose check counts `data` and the files `reads`, with such a link at `link`.
fn project(reads: &str, link: &str) -> (Project, tempfile::TempDir) {
    let app = CUSTOM.replace("'**'", "note, 'data/**'");
    let project = Project::custom(&app.replace("reads: []", &format!("reads: [{reads}]")));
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
    for (reads, link) in [
        ("", "data/link"),
        ("'other/**'", "other/link"),
        ("'other/link/*.txt'", "other/link"),
        // The boundary holds a link inside the checkout that leads on to the one that leaves it.
        ("", "other/link"),
    ] {
        let (project, _outside) = project(reads, link);
        if reads.is_empty() && link.starts_with("other") {
            symlink("../other", project.root().join("data/inside")).expect("a link");
            commit(project.root(), "a link to the folder of the link");
        }
        for run in ["first", "second"] {
            let report = project
                .fresh(&format!("{run} run, {reads} {link}"))
                .to_string();
            assert!(
                report.contains("outside the checkout"),
                "{reads} {link}: {report}"
            );
        }
    }
}

/// The files of another repository below the checkout are not this one's.
#[test]
fn a_target_that_reads_a_file_of_a_repository_inside_the_checkout_keeps_no_pass() {
    let (project, _outside) = project("other/inner/a.txt", "other/link");
    project.write("other/inner/a.txt", "one");
    git(&project.root().join("other/inner"), &["init", "-q"]);
    for run in ["first", "second"] {
        let report = project.fresh(&format!("{run} run")).to_string();
        assert!(report.contains("is a Git repository"), "{report}");
    }
}

#[test]
fn a_link_out_of_the_checkout_that_nobody_reads_costs_no_pass() {
    let (project, _outside) = project("", "data/link");
    project.write(".fastignore", "/data/link\n");
    commit(project.root(), "nobody reads the link");
    project.fresh_once("the config takes the link out");
}
