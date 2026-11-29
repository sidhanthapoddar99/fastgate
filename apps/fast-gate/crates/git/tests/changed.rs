//! Changed paths and tracked files, read from real git repos in temporary folders.

use fast_gate_git::Repo;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

/// A child with a cleared environment: only PATH, a HOME of its own and no user or system git
/// config. Inside a git hook the caller's GIT_DIR, GIT_WORK_TREE and GIT_INDEX_FILE are set, and a
/// fixture that inherited them would commit into the caller's repository.
fn isolated(program: impl AsRef<OsStr>, home: &Path) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    c
}

/// Set in the child [`in_child`] starts, so the test body runs there and not in the caller.
const CHILD: &str = "FG_TEST_CHILD";

/// Runs `body` in a child of this test binary, isolated as a fixture's git is, with `extra`
/// variables added. The library reads the process's own environment and the user's git config, so
/// only a child keeps a global excludes file or a calling hook's GIT_DIR away from it.
fn in_child(name: &str, extra: &[(&str, &OsStr)], body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let out = isolated(std::env::current_exe().unwrap(), home.path())
        .env(CHILD, "1")
        .envs(extra.iter().copied())
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "the child for {name} failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Tests whose body runs in an isolated child.
macro_rules! child_tests {
    ($(fn $name:ident() $body:block)*) => {
        $(
            #[test]
            fn $name() {
                in_child(stringify!($name), &[], || $body);
            }
        )*
    };
}

/// Runs git in `dir` as an isolated child, and fails the test when git fails.
fn git(dir: &Path, args: &[&str]) -> String {
    git_env(dir, args, &[])
}

/// As [`git`], with `env` added, such as a hook's `GIT_INDEX_FILE`.
fn git_env(dir: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> String {
    let out = isolated("git", dir)
        .envs(env.iter().copied())
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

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

fn write(dir: &Path, path: &str, text: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// A repo with one commit on `main` holding these files, and HEAD on branch `work`.
fn repo(files: &[&str]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    for f in files {
        write(dir, f, "one\n");
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "start"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    tmp
}

fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "change"]);
}

fn none(_: &str) -> bool {
    false
}

child_tests! {
    fn a_clean_tree_has_no_changed_paths() {
        let tmp = repo(&["a.txt"]);
        let changed = Repo::open(tmp.path())
            .unwrap()
            .changed("main", none)
            .unwrap();
        assert!(changed.paths.is_empty() && changed.outside.is_empty());
        assert_eq!(changed.base, git(tmp.path(), &["rev-parse", "main"]));
    }

    fn a_rename_counts_at_both_ends() {
        let tmp = repo(&["old/name.txt"]);
        fs::create_dir_all(tmp.path().join("new")).unwrap();
        git(tmp.path(), &["mv", "old/name.txt", "new/name.txt"]);
        commit(tmp.path());
        let changed = Repo::open(tmp.path())
            .unwrap()
            .changed("main", none)
            .unwrap();
        assert_eq!(changed.paths, ["new/name.txt", "old/name.txt"]);
    }

    fn a_deletion_counts() {
        let tmp = repo(&["gone.txt", "kept.txt"]);
        fs::remove_file(tmp.path().join("gone.txt")).unwrap();
        let changed = Repo::open(tmp.path())
            .unwrap()
            .changed("main", none)
            .unwrap();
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
        let changed = Repo::open(dir).unwrap().changed("main", none).unwrap();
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
        let changed = Repo::open(dir)
            .unwrap()
            .changed("main", |p| p.starts_with("Binary/"))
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
        let changed = r.changed("main", |p| p == "fresh.txt").unwrap();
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
            let d = r.changed(bad, none).unwrap_err();
            assert_eq!(d.code.id, "FG3002", "{bad}: {d}");
            assert_eq!(d.exit_code(), 2);
        }
    }

    fn unrelated_histories_have_no_merge_base() {
        let tmp = repo(&["a.txt"]);
        let dir = tmp.path();
        git(dir, &["checkout", "-q", "--orphan", "island"]);
        commit(dir);
        let d = Repo::open(dir).unwrap().changed("main", none).unwrap_err();
        assert_eq!(d.code.id, "FG3003");
        assert_eq!(d.exit_code(), 2);
    }

    fn a_folder_outside_git_is_not_a_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let d = Repo::open(tmp.path()).unwrap_err();
        assert_eq!(d.code.id, "FG3001", "{d}");
        assert_eq!(d.exit_code(), 2);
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

    fn a_newline_in_the_root_or_the_prefix_stays_in_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().join("repo\ncopy");
        fs::create_dir_all(top.join("sub\nproj")).unwrap();
        git(&top, &["init", "-q"]);
        let r = Repo::open(&top.join("sub\nproj")).unwrap();
        assert_eq!(r.top, top.canonicalize().unwrap());
        assert_eq!(r.prefix, "sub\nproj/");
    }

    fn a_git_directory_is_not_a_work_tree() {
        let tmp = repo(&["a.txt"]);
        let d = Repo::open(&tmp.path().join(".git")).unwrap_err();
        assert_eq!(d.code.id, "FG3001", "{d}");
        assert_eq!(d.exit_code(), 2);
    }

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
        let changed = Repo::open(d).unwrap().changed("main", none).unwrap();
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
        let changed = Repo::open(d).unwrap().changed("main", none).unwrap();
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
        let changed = Repo::open(d).unwrap().changed("main", none).unwrap();
        assert_eq!(changed.paths, ["sub"]);
    }

    fn a_relative_hook_index_is_read_from_the_top_level_wherever_the_hook_runs() {
        let (tmp, _) = hook_index();
        let d = tmp.path();
        fs::create_dir_all(d.join("sub")).unwrap();
        let inherited = |index: &str| fast_gate_git::Inherited {
            index_file: Some(index.into()),
            cwd: Some(d.join("sub")),
            ..Default::default()
        };
        let hook = Repo::open_with(d, &inherited(".git/next-index-1.lock")).unwrap();
        let changed = hook.changed("main", none).unwrap();
        assert_eq!(changed.paths, ["README.md", "api/generated.py"]);
        // The value a plain `git commit` gives its hooks.
        let plain = Repo::open_with(d, &inherited(".git/index")).unwrap();
        assert_eq!(plain.index, Some(d.canonicalize().unwrap().join(".git/index")));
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
        let changed = Repo::open(dir).unwrap().changed("main", none).unwrap();
        assert_eq!(changed.paths, ["src/new.py"]);
    }
}

/// A repo whose hook index holds a force-added file that the checkout's own index lacks and that
/// is ignored, so neither the working tree diff nor the untracked list can see it.
fn hook_index() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = repo(&["README.md"]);
    let dir = tmp.path();
    fs::write(dir.join(".git/info/exclude"), "generated.py\n").unwrap();
    write(dir, "README.md", "two\n");
    write(dir, "api/generated.py", "x\n");
    let index = dir.join(".git/next-index-1.lock");
    fs::copy(dir.join(".git/index"), &index).unwrap();
    git_env(
        dir,
        &["add", "-f", "api/generated.py", "README.md"],
        &[("GIT_INDEX_FILE", index.as_os_str())],
    );
    (tmp, index)
}

#[test]
fn a_hooks_own_index_is_read_when_it_belongs_to_this_checkout() {
    const NAME: &str = "a_hooks_own_index_is_read_when_it_belongs_to_this_checkout";
    if std::env::var_os(CHILD).is_some() {
        let dir = Path::new(&std::env::var_os("FG_TEST_REPO").unwrap()).to_path_buf();
        let changed = Repo::open(&dir).unwrap().changed("main", none).unwrap();
        assert_eq!(changed.paths, ["README.md", "api/generated.py"]);
        return;
    }
    let (tmp, index) = hook_index();
    in_child(
        NAME,
        &[
            ("FG_TEST_REPO", tmp.path().as_os_str()),
            ("GIT_INDEX_FILE", index.as_os_str()),
        ],
        || {},
    );
    // Without the hook's index the file is invisible, which is what the test above guards.
    let plain = Repo::open_with(tmp.path(), &fast_gate_git::Inherited::default()).unwrap();
    assert_eq!(plain.changed("main", none).unwrap().paths, ["README.md"]);
}

#[test]
fn a_git_variable_naming_another_checkout_stops_with_exit_3() {
    const NAME: &str = "a_git_variable_naming_another_checkout_stops_with_exit_3";
    if std::env::var_os(CHILD).is_some() {
        let dir = Path::new(&std::env::var_os("FG_TEST_REPO").unwrap()).to_path_buf();
        let opened = Repo::open(&dir);
        match std::env::var("FG_TEST_EXPECT").unwrap().as_str() {
            "foreign" => {
                let d = opened.unwrap_err();
                assert_eq!(d.code.id, "FG3006", "{d}");
                assert_eq!(d.exit_code(), 3);
            }
            _ => assert!(opened.is_ok(), "{opened:?}"),
        }
        return;
    }
    let mine = repo(&["a.txt"]);
    let other = repo(&["a.txt"]);
    let m = mine.path();
    let o = other.path();
    let cases: [(&str, std::path::PathBuf, &str); 6] = [
        ("GIT_DIR", o.join(".git"), "foreign"),
        ("GIT_WORK_TREE", o.to_path_buf(), "foreign"),
        ("GIT_INDEX_FILE", o.join(".git/index"), "foreign"),
        (
            "GIT_INDEX_FILE",
            std::env::temp_dir().join("an-index"),
            "foreign",
        ),
        ("GIT_DIR", m.join(".git"), "ours"),
        ("GIT_WORK_TREE", m.to_path_buf(), "ours"),
    ];
    for (var, value, expect) in &cases {
        in_child(
            NAME,
            &[
                ("FG_TEST_REPO", m.as_os_str()),
                ("FG_TEST_EXPECT", OsStr::new(expect)),
                (var, value.as_os_str()),
            ],
            || {},
        );
    }
}

#[test]
fn config_passed_by_environment_reaches_git() {
    const NAME: &str = "config_passed_by_environment_reaches_git";
    if std::env::var_os(CHILD).is_some() {
        let dir = Path::new(&std::env::var_os("FG_TEST_REPO").unwrap()).to_path_buf();
        let changed = Repo::open(&dir).unwrap().changed("main", none).unwrap();
        assert_eq!(
            changed.paths,
            ["new.txt"],
            "the excludes file from the environment applies"
        );
        return;
    }
    let tmp = repo(&["a.txt"]);
    write(tmp.path(), "new.txt", "x\n");
    write(tmp.path(), "secret.txt", "x\n");
    let excludes = tempfile::NamedTempFile::new().unwrap();
    fs::write(excludes.path(), "secret.txt\n").unwrap();
    in_child(
        NAME,
        &[
            ("FG_TEST_REPO", tmp.path().as_os_str()),
            ("GIT_CONFIG_COUNT", OsStr::new("1")),
            ("GIT_CONFIG_KEY_0", OsStr::new("core.excludesFile")),
            ("GIT_CONFIG_VALUE_0", excludes.path().as_os_str()),
        ],
        || {},
    );
}
