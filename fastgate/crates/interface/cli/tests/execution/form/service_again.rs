//! Whether the next run finds the service of an earlier one, or starts one of its own.

use super::Project;
use crate::common::{document, git};
use std::path::Path;

const SCRIPT: &str = "case $1 in\n\
    start) echo start >> NOTES/log; : > made; : > \"NOTES/up.$NAME\" ;;\n\
    ready) [ -e \"NOTES/up.$NAME\" ] ;;\n\
    end) echo end >> NOTES/log; rm -f \"NOTES/up.$NAME\" ;;\n\
    esac\n";

fn project(more: &str) -> Project {
    let service = format!(
        "services:\n  s:\n    request: {{ NAME: name }}\n    run: [sh, svc, start]\n    \
         ready: [sh, svc, ready]\n    cleanup: [sh, svc, end]\n    reads: []\n    \
         export: [NAME]\n{more}"
    );
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/resources/db.yaml", &service),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: ['true'], reads: [], resources: [db] }\n",
        ),
        ("api/code", "1"),
        ("svc", SCRIPT),
        (".gitignore", "made\n"),
    ])
}

/// What the service did in one run of the checkout `root`.
fn ran(project: &Project, root: &Path, words: &[&str]) -> Vec<String> {
    let mut command = project.sample.kept_command();
    command.current_dir(root).args(["run", "api.t", "--json"]);
    let (report, exit) = document(&command.args(words).output().expect("the binary runs"));
    assert_eq!(exit, 0, "{report:#}");
    project.noted()
}

#[test]
fn a_service_that_no_longer_answers_is_ended_and_started_anew() {
    let project = project("");
    let ran = |words: &[&str]| ran(&project, project.root(), words);
    let nothing = Vec::<String>::new();
    assert_eq!(ran(&[]), ["start"]);
    assert_eq!(ran(&["--no-cache"]), nothing, "it is still on");
    for file in std::fs::read_dir(&project.notes).expect("the notes") {
        std::fs::remove_file(file.expect("a file").path()).expect("removed");
    }
    assert_eq!(ran(&[]), nothing, "the pass answers, so nobody asks it");
    assert_eq!(ran(&["--no-cache"]), ["end", "start"]);
}

/// The files that it made lie in one of them only.
#[test]
fn a_service_that_makes_files_in_its_checkout_is_not_shared_between_worktrees() {
    for (more, second) in [("", &[][..]), ("    writes: [made]\n", &["start"])] {
        let project = project(more);
        let place = tempfile::tempdir().expect("a folder");
        let peer = place.path().join("peer");
        let words = ["worktree", "add", "-q", "--detach"];
        git(
            project.root(),
            &[&words[..], &[peer.to_str().expect("text")]].concat(),
        );
        assert_eq!(ran(&project, project.root(), &[]), ["start"]);
        assert_eq!(ran(&project, &peer, &["--no-cache"]), second, "{more}");
        assert_eq!(
            ran(&project, project.root(), &["--no-cache"]),
            Vec::<String>::new()
        );
    }
}
