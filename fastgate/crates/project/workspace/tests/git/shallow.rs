//! Merge bases in a clone whose history was cut at a depth.

use crate::child_tests;
use crate::git::common::{changes, commit, git, none, write};
use fastgate_workspace::git::Repo;
use std::path::Path;

/// An origin whose `main` runs root, fork, two, three, and whose `side` adds one commit to the fork,
/// cloned `depth` commits deep with both branches. At depth 3 the clone holds the fork but not the
/// root, so it is still shallow.
fn shallow_clone(depth: u32) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    write(&origin, "root.txt", "root\n");
    commit(&origin);
    write(&origin, "a.txt", "one\n");
    commit(&origin);
    git(&origin, &["branch", "side"]);
    for text in ["two\n", "three\n"] {
        write(&origin, "a.txt", text);
        commit(&origin);
    }
    git(&origin, &["checkout", "-q", "side"]);
    write(&origin, "b.txt", "side\n");
    commit(&origin);
    git(&origin, &["checkout", "-q", "main"]);
    let url = format!("file://{}", origin.display());
    let depth = format!("--depth={depth}");
    let args = ["clone", "-q", &depth, "--no-single-branch", &url, "clone"];
    git(tmp.path(), &args);
    let clone = tmp.path().join("clone");
    (tmp, clone)
}

fn shallow(dir: &Path) -> bool {
    Repo::open(dir).unwrap().is_shallow().unwrap()
}

child_tests! {
    fn a_shallow_clone_cut_above_the_merge_base_cannot_know_the_changes() {
        let (_tmp, clone) = shallow_clone(1);
        assert!(shallow(&clone));
        let d = changes(&Repo::open(&clone).unwrap(), "origin/side", none).unwrap_err();
        assert_eq!(d.code.id, "FG3012", "{d}");
        assert_eq!(d.exit_code(), 3, "missing history is could-not-run, not a usage error");
        assert_eq!(d.next_command(), Some("git fetch --unshallow"));
        assert!(d.notes.iter().any(|note| note.contains("git fetch --deepen=<n>")), "{d:?}");
    }

    fn a_shallow_clone_that_holds_the_merge_base_selects_from_it() {
        let (_tmp, clone) = shallow_clone(3);
        assert!(shallow(&clone));
        let changed = changes(&Repo::open(&clone).unwrap(), "origin/side", none).unwrap();
        assert_eq!(changed.paths, ["a.txt"]);
    }

    fn an_unfetched_ref_in_a_shallow_clone_says_the_clone_is_shallow() {
        let (_tmp, clone) = shallow_clone(1);
        let d = changes(&Repo::open(&clone).unwrap(), "no-such-branch", none).unwrap_err();
        assert_eq!(d.code.id, "FG3002", "{d}");
        assert!(d.notes.iter().any(|note| note.contains("shallow")), "{d:?}");
    }

    fn a_full_clone_is_not_shallow_and_its_unknown_ref_has_no_note() {
        let (_tmp, clone) = shallow_clone(1);
        git(&clone, &["fetch", "-q", "--unshallow"]);
        assert!(!shallow(&clone));
        let repo = Repo::open(&clone).unwrap();
        assert_eq!(changes(&repo, "origin/side", none).unwrap().paths, ["a.txt"]);
        let d = changes(&repo, "no-such-branch", none).unwrap_err();
        assert_eq!(d.code.id, "FG3002", "{d}");
        assert!(d.notes.is_empty(), "{d:?}");
    }
}
