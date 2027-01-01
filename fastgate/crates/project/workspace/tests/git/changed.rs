//! Changed paths and tracked files, read from real git repos in temporary folders.

use crate::child_tests;
#[cfg(unix)]
use crate::git::common::isolated;
use crate::git::common::{changes, commit, git, hook_index, none, repo, write};
use fastgate_workspace::config::IGNORED;
use fastgate_workspace::git::{Changed, Repo};
use std::fs;
use std::path::Path;

// `env` is a Unix program; the child-side test below checks the same set on every platform.
#[cfg(unix)]
#[test]
fn a_fixture_child_inherits_nothing_from_the_caller() {
    let tmp = tempfile::tempdir().unwrap();
    let out = isolated("env", tmp.path()).output().expect("env runs");
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k.to_string()))
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "HOME", "PATH"]
    );
}

/// What changed in the checkout at `dir` since it left `main`.
fn changed(dir: &Path) -> Changed {
    changes(&Repo::open(dir).unwrap(), "main", none).unwrap()
}

child_tests! {
    fn a_clean_tree_has_no_changed_paths() {
        let tmp = repo(&["a.txt"]);
        let changed = changed(tmp.path());
        assert!(changed.paths.is_empty() && changed.outside.is_empty());
        assert_eq!(changed.base, git(tmp.path(), &["rev-parse", "main"]));
    }

    /// The list says which warnings nobody wants to see. Were it a change, each entry would select
    /// the checks that read the whole project.
    fn the_list_of_ignored_warnings_is_no_change_and_no_file_of_the_project() {
        let tmp = repo(&["sub/proj/a.txt"]);
        let root = tmp.path().join("sub/proj");
        write(&root, IGNORED, "one");
        let r = Repo::open(&root).unwrap();
        let none_of_it = |what: &str| {
            let (changed, inventory) = r.changed_inventory("main", none).unwrap();
            assert!(changed.paths.is_empty() && changed.outside.is_empty(), "{what}: {changed:?}");
            // Whoever commits what Git finds still has to know of it.
            assert_eq!(changed.own_output, [format!("sub/proj/{IGNORED}")], "{what}");
            assert_eq!(inventory.tracked, ["a.txt"], "{what}");
            assert_eq!(r.files().unwrap(), ["a.txt"], "{what}");
        };
        none_of_it("untracked");
        git(tmp.path(), &["add", "-A"]);
        none_of_it("staged");
    }

    fn a_file_named_like_fastgates_own_is_a_change_like_any_other() {
        let tmp = repo(&["app/main.rs"]);
        let root = tmp.path();
        let names = [".fastgate-settings/tool", "app/.fastgate-build-once/run.json",
                     "app/.fastgate-notes.txt", "out/.fastgate-held/lock",
                     "tmp/.fastgate-123/run-1/data/file"];
        for name in names {
            write(root, name, "changed");
        }
        assert_eq!(changed(root).paths, names);
        let mut files = names.to_vec();
        files.push("app/main.rs");
        files.sort_unstable();
        assert_eq!(Repo::open(root).unwrap().files().unwrap(), files);
    }

    fn a_rename_counts_at_both_ends() {
        let tmp = repo(&["old/name.txt"]);
        fs::create_dir_all(tmp.path().join("new")).unwrap();
        git(tmp.path(), &["mv", "old/name.txt", "new/name.txt"]);
        commit(tmp.path());
        let changed = changed(tmp.path());
        assert_eq!(changed.paths, ["new/name.txt", "old/name.txt"]);
    }

    fn a_deletion_counts() {
        let tmp = repo(&["gone.txt", "kept.txt"]);
        fs::remove_file(tmp.path().join("gone.txt")).unwrap();
        let changed = changed(tmp.path());
        assert_eq!(changed.paths, ["gone.txt"]);
    }

    fn committed_staged_unstaged_and_untracked_changes_all_count() {
        let tmp = repo(&["c.txt", "s.txt", "u.txt"]);
        let dir = tmp.path();
        write(dir, "c.txt", "two\n");
        commit(dir);
        write(dir, "s.txt", "two\n");
        git(dir, &["add", "s.txt"]);
        write(dir, "u.txt", "two\n");
        write(dir, "new/file.txt", "new\n");
        let changed = changed(dir);
        assert_eq!(changed.paths, ["c.txt", "new/file.txt", "s.txt", "u.txt"]);
    }

    fn ignored_untracked_files_do_not_count() {
        let tmp = repo(&[".gitignore"]);
        let dir = tmp.path();
        write(dir, ".gitignore", "*.log\n");
        commit(dir);
        write(dir, "debug.log", "x\n");
        write(dir, "Binary/setup.exe", "x\n");
        write(dir, "keep.txt", "x\n");
        let changed = changes(&Repo::open(dir)
            .unwrap(), "main", |p| p.starts_with("Binary/"))
            .unwrap();
        assert_eq!(changed.paths, [".gitignore", "keep.txt"]);
        assert_eq!(changed.skipped_untracked, 1);
    }

    fn a_project_below_the_git_root_sees_its_own_paths_and_the_rest_as_outside() {
        let tmp = repo(&["top.txt", "sub/proj/in.txt"]);
        let dir = tmp.path();
        write(dir, "top.txt", "two\n");
        write(dir, "sub/proj/in.txt", "two\n");
        write(dir, "sub/proj/fresh.txt", "x\n");
        write(dir, "sub/other.txt", "x\n");
        let r = Repo::open(&dir.join("sub/proj")).unwrap();
        assert_eq!(r.prefix, "sub/proj/");
        let changed = changes(&r, "main", |p| p == "fresh.txt").unwrap();
        assert_eq!(changed.paths, ["in.txt"]);
        assert_eq!(changed.outside, ["sub/other.txt", "top.txt"]);
        assert_eq!(r.tracked().unwrap(), ["in.txt"]);
    }

    fn tracked_files_are_listed_relative_to_the_project_root() {
        let tmp = repo(&["b.txt", "a/x.txt"]);
        write(tmp.path(), "untracked.txt", "x\n");
        assert_eq!(
            Repo::open(tmp.path()).unwrap().tracked().unwrap(),
            ["a/x.txt", "b.txt"]
        );
    }

    fn files_are_the_tracked_and_the_untracked_that_are_not_ignored() {
        let tmp = repo(&["b.txt", ".gitignore", "sub/proj/in.txt"]);
        write(tmp.path(), ".gitignore", "*.log\n");
        write(tmp.path(), "fresh.txt", "x\n");
        write(tmp.path(), "noise.log", "x\n");
        write(tmp.path(), "sub/proj/new.txt", "x\n");
        let r = Repo::open(tmp.path()).unwrap();
        assert_eq!(
            r.files().unwrap(),
            [".gitignore", "b.txt", "fresh.txt", "sub/proj/in.txt", "sub/proj/new.txt"]
        );
        let below = Repo::open(&tmp.path().join("sub/proj")).unwrap();
        assert_eq!(below.files().unwrap(), ["in.txt", "new.txt"]);
    }

    fn an_unknown_ref_is_a_usage_error() {
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        for bad in ["no-such-branch", "--output=/tmp/x"] {
            let d = changes(&r, bad, none).unwrap_err();
            assert_eq!(d.code.id, "FG3002", "{bad}: {d}");
            assert_eq!(d.exit_code(), 2);
        }
    }

    fn unrelated_histories_have_no_merge_base() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        git(dir, &["checkout", "-q", "--orphan", "island"]);
        commit(dir);
        let d = changes(&Repo::open(dir).unwrap(), "main", none).unwrap_err();
        assert_eq!(d.code.id, "FG3003");
        assert_eq!(d.exit_code(), 2);
    }

    fn a_folder_outside_git_and_a_git_directory_are_no_work_tree() {
        let plain = tempfile::tempdir().unwrap();
        let tmp = repo(&["a.txt"]);
        for folder in [plain.path().to_path_buf(), tmp.path().join(".git")] {
            let d = Repo::open(&folder).unwrap_err();
            assert_eq!(d.code.id, "FG3001", "{}: {d}", folder.display());
            assert_eq!(d.exit_code(), 2);
        }
    }

    fn the_library_side_runs_with_the_fixture_settings() {
        let mut names: Vec<String> = std::env::vars_os()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["FG_TEST_CHILD", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "HOME", "PATH"]
        );
        assert_eq!(std::env::var("GIT_CONFIG_GLOBAL").unwrap(), "/dev/null");
    }

    // A Windows file name cannot hold a newline.
    #[cfg(unix)]
    fn a_newline_in_the_root_or_the_prefix_stays_in_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().join("repo\ncopy");
        fs::create_dir_all(top.join("sub\nproj")).unwrap();
        git(&top, &["init", "-q"]);
        let r = Repo::open(&top.join("sub\nproj")).unwrap();
        assert_eq!(r.top, fastgate_base::path::canonical(&top).unwrap());
        assert_eq!(r.prefix, "sub\nproj/");
    }

    #[cfg(unix)]
    fn a_ref_lookup_git_cannot_finish_is_a_git_failure_with_its_cause() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = repo(&["a.txt"]);
        let r = Repo::open(tmp.path()).unwrap();
        let objects = tmp.path().join(".git/objects");
        fs::set_permissions(&objects, fs::Permissions::from_mode(0o000)).unwrap();
        let d = r.merge_base("main").unwrap_err();
        fs::set_permissions(&objects, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(d.code.id, "FG3004", "{d}");
        assert_eq!(d.exit_code(), 3);
        assert!(d.cause.contains("exit 128"), "{d}");
    }
}

child_tests! {
    fn reading_the_changes_never_rewrites_the_index() {
        let tmp = repo(&["a.txt"]);
        let d = tmp.path();
        // The same content with a new time: a plain `git diff` refreshes the index's stat data.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let file = fs::File::options().write(true).open(d.join("a.txt")).unwrap();
        file.set_modified(later).unwrap();
        drop(file);
        let before = fs::read(d.join(".git/index")).unwrap();
        let changed = changes(&Repo::open(d).unwrap(), "main", none).unwrap();
        assert!(changed.paths.is_empty(), "{changed:?}");
        assert!(fs::read(d.join(".git/index")).unwrap() == before, "the index was written");
    }

    fn a_same_size_edit_as_old_as_the_index_still_counts() {
        let tmp = repo(&["a.txt"]);
        let d = tmp.path();
        let file = d.join("a.txt");
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        // The same size and time as the index entry: only git's racy check, which reads the
        // content of a file no older than the index, can see the edit.
        write(d, "a.txt", "two\n");
        let set = |path: &Path| {
            let f = fs::File::options().write(true).open(path).unwrap();
            f.set_modified(time).unwrap();
        };
        set(&file);
        set(&d.join(".git/index"));
        // A second later, a copy of the index stamped with the time it was made would be newer
        // than the file, so git would trust the equal stat data and miss the edit. This sets up
        // that condition; it waits for nothing.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let changed = changes(&Repo::open(d).unwrap(), "main", none).unwrap();
        assert_eq!(changed.paths, ["a.txt"]);
    }

    fn a_moved_submodule_counts_even_when_the_config_ignores_submodules() {
        let tmp = repo(&["a.txt"]);
        let d = tmp.path();
        let first = git(d, &["rev-parse", "HEAD"]);
        git(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{first},sub")]);
        git(d, &["commit", "-q", "-m", "a submodule"]);
        git(d, &["branch", "-f", "main", "HEAD"]);
        let second = git(d, &["rev-parse", "HEAD"]);
        git(d, &["update-index", "--cacheinfo", &format!("160000,{second},sub")]);
        git(d, &["config", "diff.ignoreSubmodules", "all"]);
        let changed = changes(&Repo::open(d).unwrap(), "main", none).unwrap();
        assert_eq!(changed.paths, ["sub"]);
    }

    fn a_relative_hook_index_is_read_from_the_top_level_wherever_the_hook_runs() {
        let (tmp, _) = hook_index();
        let d = tmp.path();
        fs::create_dir_all(d.join("sub")).unwrap();
        let inherited = |index: &str| fastgate_workspace::git::Inherited {
            index_file: Some(index.into()),
            cwd: Some(d.join("sub")),
            ..Default::default()
        };
        let hook = Repo::open_with(d, &inherited(".git/next-index-1.lock")).unwrap();
        let changed = changes(&hook, "main", none).unwrap();
        assert_eq!(changed.paths, ["README.md", "api/generated.py"]);
        // The value a plain `git commit` gives its hooks.
        let plain = Repo::open_with(d, &inherited(".git/index")).unwrap();
        assert_eq!(plain.index, Some(fastgate_base::path::canonical(d).unwrap().join(".git/index")));
    }

    fn a_checkout_git_cannot_read_is_a_git_failure_not_a_folder_outside_git() {
        let tmp = repo(&["a.txt"]);
        fs::write(tmp.path().join(".git/HEAD"), "not a ref\n").unwrap();
        let d = Repo::open(tmp.path()).unwrap_err();
        assert_eq!(d.code.id, "FG3004", "{d}");
        assert_eq!(d.exit_code(), 3);
    }

    fn a_staged_file_whose_working_copy_is_gone_still_counts() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        write(dir, "src/new.py", "x\n");
        git(dir, &["add", "src/new.py"]);
        fs::remove_file(dir.join("src/new.py")).unwrap();
        let changed = changed(dir);
        assert_eq!(changed.paths, ["src/new.py"]);
    }
}

// Only Unix file names may hold bytes that are not UTF-8.
#[cfg(unix)]
child_tests! {
    /// A tracked name that is not UTF-8 leaves the changes readable and the tracked names unknown,
    /// so a selection widens instead of stopping.
    fn a_tracked_name_that_is_not_utf8_leaves_the_changes_and_no_names() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        let odd = std::ffi::OsStr::from_bytes(b"odd-\xff.txt");
        git(dir, &["checkout", "-q", "main"]);
        fs::write(dir.join(odd), "x\n").unwrap();
        commit(dir);
        git(dir, &["checkout", "-q", "work"]);
        git(dir, &["merge", "-q", "--ff-only", "main"]);
        write(dir, "a.txt", "two\n");
        let (changed, tracked) = Repo::open(dir).unwrap().changed_tracked("main", none).unwrap();
        assert_eq!(changed.paths, ["a.txt"]);
        assert_eq!(tracked, None);
    }
}

child_tests! {
    /// The selection takes its tracked names from the comparison's copy of the index, in place of
    /// a second `git ls-files`, so the two lists must hold the same names. A sparse checkout that
    /// hides entries is refused before any name is used.
    fn the_comparison_lists_the_tracked_names_git_lists() {
        let tmp = repo(&["a/x.txt", "b/y.txt", "top.txt", "sub/proj/in.txt"]);
        let dir = tmp.path();
        write(dir, "sub/proj/new.txt", "x\n");
        write(dir, "a/x.txt", "two\n");
        let roots = [dir.to_path_buf(), dir.join("sub/proj")];
        // Before any comparison, so that Git lists the names afresh.
        let names = roots.each_ref().map(|root| Repo::open(root).unwrap().tracked().unwrap());
        for (root, names) in roots.iter().zip(names) {
            let r = Repo::open(root).unwrap();
            let (_, tracked) = r.changed_tracked("main", none).unwrap();
            let (_, inventory) = r.changed_inventory("main", none).unwrap();
            assert_eq!(tracked.unwrap(), names, "{}", root.display());
            assert_eq!(inventory.tracked, names, "{}", root.display());
        }
        git(dir, &["sparse-checkout", "set", "--cone", "a"]);
        let r = Repo::open(dir).unwrap();
        // A sparse checkout's skip-worktree entries can hide an edit, so the comparison still
        // answers but names the hidden entry, and a changed-only run selects every target.
        let (changed, _) = r.changed_tracked("main", none).unwrap();
        assert!(changed.hidden.is_some(), "{changed:?}");
    }

    fn a_tracked_file_deleted_but_not_staged_is_not_listed() {
        let tmp = repo(&["a.txt", "gone.txt"]);
        fs::remove_file(tmp.path().join("gone.txt")).unwrap();
        let files = Repo::open(tmp.path()).unwrap().files().unwrap();
        assert_eq!(files, ["a.txt"]);
    }
}
