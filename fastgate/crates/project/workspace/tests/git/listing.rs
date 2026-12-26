//! The listing a process keeps of a checkout: kept by the comparison, taken while the index is the
//! same file, whichever process read it, and never kept when an entry's flag can hide an edit.

use crate::child_tests;
use crate::git::common::{git, none, repo, write};
use fastgate_workspace::git::{ForLook, LsFiles, Repo};
use std::path::Path;
use std::time::{Duration, Instant};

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
            ..LsFiles::default()
        };
        let (read_from, listed) = carried(&(r.index_identity(), listed));
        r.keep_listing(read_from.clone(), listed);
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"]);
        write(dir, "b.txt", "x\n");
        git(dir, &["add", "b.txt"]);
        assert!(r.kept_listing().is_none(), "a new index is listed again");
        let stale = LsFiles::default();
        r.keep_listing(read_from, stale);
        assert!(r.kept_listing().is_none(), "a listing of an older index is never taken");
        assert_eq!(r.first_candidates().unwrap(), ["a.txt", "b.txt"]);
    }

    fn a_reader_lists_once_and_the_next_reader_takes_that_listing() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"]);
        write(dir, "later.txt", "x\n");
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"], "taken from the first listing");
        assert!(r.kept_listing().is_some());
    }

    fn the_tracked_names_come_from_the_one_listing_that_the_first_look_takes() {
        let tmp = repo(&["a.txt", "sub/b.txt"]);
        let dir = tmp.path();
        write(dir, "sub/new.txt", "x\n");
        let r = Repo::open(&dir.join("sub")).unwrap();
        assert_eq!(r.first_tracked().unwrap(), ["b.txt"]);
        let kept = r.kept_listing().expect("the listing it read from");
        let until = Instant::now() + Duration::from_secs(60);
        let ForLook::Taken(taken) = r.listing_for_look(until) else {
            panic!("the first look asks Git again");
        };
        assert!(std::sync::Arc::ptr_eq(&kept, &taken));
    }

    fn a_folder_git_names_whole_is_listed_with_its_files() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        write(dir, "new/inner/b.txt", "x\n");
        let listed = Repo::open(dir).unwrap().listing().unwrap();
        assert_eq!(listed.folders, b"new/\0");
        assert_eq!(listed.untracked, b"new/inner/b.txt\0");
        assert!(listed.tracked.ends_with(b"\ta.txt\0"), "{listed:?}");
    }

    fn the_first_look_takes_a_readers_listing_and_the_next_look_lists_anew() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        let read = r.listing().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let ForLook::Taken(taken) = r.listing_for_look(until) else {
            panic!("the first look takes the reader's listing");
        };
        assert!(std::sync::Arc::ptr_eq(&read, &taken));
        assert!(matches!(r.listing_for_look(until), ForLook::Own(_)));
    }

    fn a_reader_that_comes_while_a_look_lists_takes_the_looks_listing() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let ForLook::Own(turn) = r.listing_for_look(until) else {
            panic!("nothing was listed yet");
        };
        let reader = {
            let dir = dir.to_owned();
            std::thread::spawn(move || Repo::open(&dir).unwrap().first_candidates().unwrap())
        };
        let seen = LsFiles {
            untracked: b"seen-by-the-look.txt\0".to_vec(),
            ..LsFiles::default()
        };
        turn.keep(seen);
        assert_eq!(reader.join().unwrap(), ["seen-by-the-look.txt"]);
    }

    fn a_look_waits_for_another_listing_only_until_its_time() {
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let ForLook::Own(_turn) = r.listing_for_look(until) else {
            panic!("nothing was listed yet");
        };
        assert!(matches!(r.listing_for_look(Instant::now()), ForLook::Late));
    }

    fn a_reader_keeps_no_listing_where_a_sparse_checkout_skips_a_file() {
        let tmp = repo(&["a.txt", "b.txt"]);
        let dir = tmp.path();
        git(dir, &["update-index", "--skip-worktree", "a.txt"]);
        let r = Repo::open(dir).unwrap();
        assert_eq!(r.first_candidates().unwrap(), ["a.txt", "b.txt"]);
        assert!(r.kept_listing().is_none());
        let until = Instant::now() + Duration::from_secs(60);
        assert!(matches!(r.listing_for_look(until), ForLook::Own(_)));
    }

    fn a_listing_that_began_earlier_never_replaces_one_that_began_later() {
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        let (early, late) = (r.reading(), r.reading());
        let named = |name: &str| LsFiles {
            untracked: format!("{name}\0").into_bytes(),
            ..LsFiles::default()
        };
        r.keep_look(late, named("late.txt"));
        r.keep_look(early, named("early.txt"));
        assert_eq!(r.first_candidates().unwrap(), ["late.txt"]);
        r.keep_listing(r.index_identity(), named("carried.txt"));
        assert_eq!(r.first_candidates().unwrap(), ["late.txt"], "a carried one is the oldest");
    }

    fn a_listing_whose_index_changed_after_it_began_is_never_kept() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        let began = r.reading();
        write(dir, "b.txt", "x\n");
        git(dir, &["add", "b.txt"]);
        let now = r.listing().unwrap();
        r.keep_look(began, LsFiles::default());
        let kept = r.kept_listing().expect("the listing of the index as it is");
        assert!(std::sync::Arc::ptr_eq(&kept, &now), "the older index evicts nothing");
    }

    fn a_carried_listing_with_an_entry_a_flag_hides_is_never_kept() {
        let tmp = repo(&["a.txt", "b.txt"]);
        let dir = tmp.path();
        git(dir, &["update-index", "--skip-worktree", "a.txt"]);
        let r = Repo::open(dir).unwrap();
        let tracked = git(dir, &["-c", "core.sparseCheckout=false", "ls-files", "-z", "-v", "-s"]);
        let listed = LsFiles {
            tracked: tracked.into_bytes(),
            ..LsFiles::default()
        };
        r.keep_listing(r.index_identity(), listed);
        assert!(r.kept_listing().is_none());
    }

    fn a_kept_open_is_the_open_of_the_same_folder() {
        let tmp = repo(&["a.txt", "sub/b.txt"]);
        let dir = tmp.path();
        let kept = Repo::open_kept(&dir.join("sub")).unwrap();
        assert_eq!(kept, Repo::open(&dir.join("sub")).unwrap());
        assert_eq!(Repo::open_kept(&dir.join("sub")).unwrap(), kept);
        assert_eq!(Repo::open_kept(dir).unwrap(), Repo::open(dir).unwrap());
    }

    fn a_listing_made_now_sees_every_file_and_serves_the_readers_after_it() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        r.listing().unwrap();
        write(dir, "later.txt", "x\n");
        assert_eq!(r.first_candidates().unwrap(), ["a.txt"]);
        r.list_now().unwrap();
        assert_eq!(r.first_candidates().unwrap(), ["a.txt", "later.txt"]);
    }

    fn a_look_starts_from_the_look_before_it_only_when_that_is_offered() {
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        r.offer_listing();
        let until = Instant::now() + Duration::from_secs(60);
        let ForLook::Own(turn) = r.listing_for_look(until) else {
            panic!("nothing was listed yet");
        };
        let looked = turn.keep(LsFiles::default());
        r.offer_listing();
        let ForLook::Taken(taken) = r.listing_for_look(until) else {
            panic!("the look before it was offered");
        };
        assert!(std::sync::Arc::ptr_eq(&looked, &taken));
        assert!(matches!(r.listing_for_look(until), ForLook::Own(_)));
    }

    fn a_program_that_started_since_a_look_keeps_its_listing_from_the_next_one() {
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let look = || match r.listing_for_look(until) {
            ForLook::Taken(taken) => taken.tracked.len(),
            _ => 0,
        };
        let listed = r.list_now().unwrap().tracked.len();
        assert_eq!([look(), look()], [listed, 0], "one look takes it");
        r.offer_listing();
        assert_eq!(look(), listed, "nothing started but Git's own questions");
        let mut touch = std::process::Command::new("touch");
        fastgate_base::launch::status(touch.arg(tmp.path().join("new.txt"))).unwrap();
        r.offer_listing();
        assert_eq!(look(), 0, "the program may have made a file");
        r.list_now().unwrap();
        assert_eq!([look(), look()], [listed, 0]);
        r.offer_listing();
        assert_eq!(look(), listed, "nothing started since the new listing");
        write(tmp.path(), "by-hand.txt", "x\n");
        let sees = || {
            r.list_again().unwrap();
            let files = r.first_candidates().unwrap();
            files.iter().any(|name| name == "by-hand.txt")
        };
        assert!(!sees(), "nothing started, so Git is not asked again");
        let mut touch = std::process::Command::new("touch");
        fastgate_base::launch::status(touch.arg(tmp.path().join("new.txt"))).unwrap();
        assert!(sees());
    }

    fn the_index_entries_are_those_git_prints() {
        let tmp = repo(&["a.txt", "b/c.txt"]);
        let dir = tmp.path();
        let r = Repo::open(dir).unwrap();
        let printed = || git(dir, &["ls-files", "--stage", "-v", "-z"]).into_bytes();
        assert_eq!(r.index_entries().unwrap(), printed());
        write(dir, "a.txt", "changed\n");
        git(dir, &["add", "a.txt"]);
        assert_eq!(r.index_entries().unwrap(), printed(), "the index is another file");
        git(dir, &["update-index", "--skip-worktree", "a.txt"]);
        assert_eq!(r.index_entries().unwrap(), printed(), "with its flag");
    }

    fn a_comparison_from_the_listing_finds_every_change_git_does() {
        let tmp = repo(&["a.txt", "b.txt", "c.txt"]);
        let dir = tmp.path();
        write(dir, "new.txt", "x\n");
        let r = Repo::open(dir).unwrap();
        let head = r.head().unwrap().unwrap();
        r.list_now().unwrap();
        // The tracked files are compared again, so an edit after the listing is seen.
        write(dir, "a.txt", "edited\n");
        let changed = r.changed_since_listed(&head, none).unwrap();
        assert_eq!(changed.paths, ["a.txt", "new.txt"]);
        assert_eq!(changed.paths, r.changed_since(&head, none).unwrap().paths);
        // Another index is listed again, with the untracked files of that moment.
        git(dir, &["rm", "-q", "--cached", "b.txt"]);
        write(dir, "late.txt", "x\n");
        let changed = r.changed_since_listed(&head, none).unwrap();
        assert_eq!(changed.paths, ["a.txt", "b.txt", "late.txt", "new.txt"]);
    }

    fn own_output_excludes_only_untracked_candidates() {
        let tmp = repo(&["tracked.txt"]);
        let dir = tmp.path();
        write(dir, "untracked.txt", "");
        let tracked_id = fastgate_base::fs::file::id_at(&dir.join("tracked.txt")).unwrap();
        let untracked_id = fastgate_base::fs::file::id_at(&dir.join("untracked.txt")).unwrap();
        fastgate_base::fs::own_output::keep(vec![tracked_id, untracked_id]);
        let r = Repo::open(dir).unwrap();
        assert_eq!(r.first_candidates().unwrap(), ["tracked.txt"]);
        assert_eq!(
            r.first_checkout_candidates().unwrap().unwrap(),
            ["tracked.txt"]
        );
        assert_eq!(r.file_candidates().unwrap(), ["tracked.txt"]);
    }
}
