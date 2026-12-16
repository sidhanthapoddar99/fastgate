//! The listing a process keeps of a checkout: kept by the comparison, taken while the index is the
//! same file, whichever process read it, and never kept when an entry's flag can hide an edit.

use crate::child_tests;
use crate::git::common::{git, none, repo, write};
use fastgate_workspace::git::{LsFiles, Repo};
use std::path::Path;

/// What `git ls-files -z` prints for the checkout, sorted.
fn listed(dir: &Path, words: &[&str]) -> Vec<String> {
    let out = git(dir, &[&["ls-files", "-z"], words].concat());
    let mut names: Vec<String> = out
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(Into::into)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// `value` as another process receives it: written and read back as JSON.
fn carried<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

child_tests! {
    fn the_comparison_keeps_what_git_lists_while_the_index_is_the_same_file() {
        let tmp = repo(&["a.txt", "b/c.txt"]);
        let dir = tmp.path();
        write(dir, "b/new.txt", "x\n");
        let r = Repo::open(dir).unwrap();
        assert!(r.kept_listing().is_none(), "a new process keeps nothing");
        r.changed_tracked("main", none).unwrap();
        assert!(r.kept_listing().is_some());
        let all = listed(dir, &["--cached", "--others", "--exclude-standard"]);
        assert_eq!(r.first_candidates().unwrap(), all);
        assert_eq!(r.tracked().unwrap(), listed(dir, &[]));
        git(dir, &["add", "b/new.txt"]);
        assert!(r.kept_listing().is_none(), "a new index is listed again");
        assert_eq!(r.tracked().unwrap(), listed(dir, &[]));
    }

    fn a_file_that_came_after_the_listing_is_only_in_a_new_one() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        r.changed_tracked("main", none).unwrap();
        write(dir, "later.txt", "x\n");
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"]);
        assert_eq!(r.file_candidates().unwrap(), ["a.txt", "later.txt"]);
    }

    fn a_subfolder_takes_the_names_below_it_from_the_listing() {
        let tmp = repo(&["top.txt", "sub/proj/in.txt"]);
        let dir = tmp.path();
        write(dir, "sub/proj/new.txt", "x\n");
        Repo::open(dir).unwrap().changed_tracked("main", none).unwrap();
        let r = Repo::open(&dir.join("sub/proj")).unwrap();
        assert!(r.kept_listing().is_some());
        assert_eq!(r.first_candidates().unwrap(), ["in.txt", "new.txt"]);
        assert_eq!(r.tracked().unwrap(), ["in.txt"]);
    }

    fn an_entry_flagged_skip_worktree_keeps_no_listing() {
        let tmp = repo(&["a.txt", "b.txt"]);
        let dir = tmp.path();
        git(dir, &["update-index", "--skip-worktree", "a.txt"]);
        let r = Repo::open(dir).unwrap();
        let (changed, _) = r.changed_tracked("main", none).unwrap();
        assert!(changed.hidden.is_some(), "{changed:?}");
        assert!(r.kept_listing().is_none());
    }

    fn an_entry_flagged_assume_unchanged_keeps_no_listing() {
        let tmp = repo(&["a.txt", "b.txt"]);
        let dir = tmp.path();
        git(dir, &["update-index", "--assume-unchanged", "b.txt"]);
        let r = Repo::open(dir).unwrap();
        let (changed, _) = r.changed_tracked("main", none).unwrap();
        assert!(changed.hidden.is_some(), "{changed:?}");
        assert!(r.kept_listing().is_none());
    }

    fn a_listing_read_in_another_process_is_taken_only_while_the_index_is_its_file() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        let listed = LsFiles {
            tracked: git(dir, &["ls-files", "-z", "-v", "-s"]).into_bytes(),
            untracked: Vec::new(),
        };
        let (read_from, listed) = carried(&(r.index_identity(), listed));
        r.keep_listing(read_from.clone(), listed);
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"]);
        write(dir, "b.txt", "x\n");
        git(dir, &["add", "b.txt"]);
        assert!(r.kept_listing().is_none(), "a new index is listed again");
        let stale = LsFiles { tracked: Vec::new(), untracked: Vec::new() };
        r.keep_listing(read_from, stale);
        assert!(r.kept_listing().is_none(), "a listing of an older index is never taken");
        assert_eq!(r.first_candidates().unwrap(), ["a.txt", "b.txt"]);
    }

    fn a_kept_open_is_the_open_of_the_same_folder() {
        let tmp = repo(&["a.txt", "sub/b.txt"]);
        let dir = tmp.path();
        let kept = Repo::open_kept(&dir.join("sub")).unwrap();
        assert_eq!(kept, Repo::open(&dir.join("sub")).unwrap());
        assert_eq!(Repo::open_kept(&dir.join("sub")).unwrap(), kept);
        assert_eq!(Repo::open_kept(dir).unwrap(), Repo::open(dir).unwrap());
    }
}
