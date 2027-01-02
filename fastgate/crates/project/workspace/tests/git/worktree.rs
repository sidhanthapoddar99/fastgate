//! Which worktree of this repository a name means, read from real repositories with linked
//! worktrees in temporary folders.

mod parse;

use crate::child_tests;
#[cfg(unix)]
use crate::git::common::{CHILD, in_child};
use crate::git::common::{git, repo};
#[cfg(unix)]
use fastgate_workspace::git::Repo;
use fastgate_workspace::git::Worktree;
#[cfg(unix)]
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// A repo on branch `work`, with `main` at the first commit, and linked worktrees under `slots/`:
/// `slot-1` on branch `topic`, and `same` on a branch Git also names `same`.
fn slots() -> tempfile::TempDir {
    let tmp = repo(&["README.md"]);
    let dir = tmp.path();
    git(
        dir,
        &["worktree", "add", "-q", "-b", "topic", "slots/slot-1"],
    );
    git(dir, &["worktree", "add", "-q", "slots/same"]);
    tmp
}

fn real(path: &Path) -> PathBuf {
    fastgate_base::path::canonical(path).unwrap()
}

fn worktree(from: &Path, name: &str) -> PathBuf {
    Worktree::named(from, name).unwrap_or_else(|why| panic!("`{name}` is no worktree: {why:?}"))
}

/// The code and exit code a refused name gives, with its cause.
fn refused(from: &Path, name: &str) -> (&'static str, u8, String) {
    match Worktree::named(from, name) {
        Ok(path) => panic!("`{name}` resolved to {path:?}"),
        Err(d) => (d.code.id, d.exit_code(), d.cause.clone()),
    }
}

fn commit_of(dir: &Path, name: &str) -> String {
    git(
        dir,
        &["rev-parse", "--verify", &format!("{name}^{{commit}}")],
    )
}

#[cfg(unix)]
#[test]
fn only_a_worktree_beside_another_git_directory_is_linked() {
    let tmp = slots();
    let (dir, more) = (tmp.path(), tempfile::tempdir().unwrap());
    let at = |name: &str| more.path().join(name);
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    git(dir, &["clone", "-q", ".", &text(&at("clone"))]);
    git(dir, &["clone", "-q", "--bare", ".", &text(&at("bare"))]);
    git(&at("bare"), &["worktree", "add", "-q", "../of-bare"]);
    let apart = format!("--separate-git-dir={}", text(&at("git")));
    git(dir, &["clone", "-q", &apart, ".", &text(&at("apart"))]);
    let submodule = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    git(
        &at("clone"),
        &[&submodule[..], &[&text(dir), "sub"]].concat(),
    );
    let sub = at("clone").join("sub");
    git(&sub, &["worktree", "add", "-q", "../../of-sub"]);
    for (root, linked) in [
        (dir.to_owned(), false),
        (dir.join("slots/slot-1"), true),
        (at("clone"), false),
        (at("of-bare"), true),
        (at("apart"), false),
        (sub, false),
        (at("of-sub"), true),
    ] {
        let repo = Repo::open(&root).expect("a checkout");
        assert_eq!(repo.linked().unwrap(), linked, "{}", root.display());
    }
}

child_tests! {
    fn a_name_is_the_branch_or_the_last_parts_of_the_path_of_one_worktree() {
        let tmp = slots();
        let dir = tmp.path();
        let slot = real(&dir.join("slots/slot-1"));
        assert!(slot.is_absolute());
        fs::create_dir_all(slot.join("nested")).unwrap();
        for from in [dir, &slot, &slot.join("nested")] {
            for name in ["slot-1", "slots/slot-1", "topic"] {
                assert_eq!(worktree(from, name), slot, "{name} from {}", from.display());
            }
        }
        // Its folder and its branch have one name, and it is one worktree.
        assert_eq!(worktree(dir, "same"), real(&dir.join("slots/same")));
        assert_eq!(worktree(dir, "work"), real(dir));
        for name in ["nosuch", "main", "slots/none", "./slots/slot-1", "slot-1/..", ""] {
            let (code, exit, cause) = refused(dir, name);
            assert_eq!((code, exit), ("FG3010", 2), "{name}: {cause}");
            assert!(cause.contains("(topic)"), "the worktrees are listed: {cause}");
        }
    }

    fn a_name_that_fits_two_worktrees_is_refused() {
        let tmp = slots();
        let dir = tmp.path();
        git(dir, &["worktree", "add", "-q", "-b", "topic-2", "other/slot-1"]);
        let (code, exit, cause) = refused(dir, "slot-1");
        assert_eq!((code, exit), ("FG3009", 2), "two paths end in the name: {cause}");
        assert_eq!(worktree(dir, "slots/slot-1"), real(&dir.join("slots/slot-1")));
        git(dir, &["worktree", "add", "-q", "--detach", "slots/topic"]);
        let (code, _, cause) = refused(dir, "topic");
        assert_eq!(code, "FG3009", "the branch of one is the folder of another: {cause}");
    }

    fn a_detached_worktree_and_a_path_holding_a_newline_are_listed_exactly() {
        let tmp = slots();
        let dir = tmp.path();
        git(dir, &["worktree", "add", "-q", "--detach", "slots/loose"]);
        // A Windows file name cannot hold a newline, so there the odd worktree has a plain name.
        let odd_name = if cfg!(unix) { "slots/new\nline" } else { "slots/odd" };
        git(dir, &["worktree", "add", "-q", "-b", "odd", odd_name]);
        let listed = Worktree::list(dir).unwrap();
        let find = |path: &Path| {
            let wanted = real(path);
            listed.iter().find(|w| real(&w.path) == wanted).cloned().unwrap()
        };
        let main = find(dir);
        assert_eq!(listed[0], main, "the main worktree comes first");
        assert_eq!(main.branch.as_deref(), Some("refs/heads/work"));
        let loose = find(&dir.join("slots/loose"));
        assert!(loose.detached && loose.branch.is_none() && !loose.bare);
        assert_eq!(loose.head, Some(commit_of(dir, "main")));
        let odd = dir.join(odd_name);
        assert_eq!(find(&odd).branch.as_deref(), Some("refs/heads/odd"));
        assert!(!find(&odd).detached);
        assert_eq!(listed.len(), 5);
        assert_eq!(worktree(dir, "odd"), real(&odd));
        assert_eq!(worktree(dir, "loose"), real(&dir.join("slots/loose")));
    }

    fn a_listed_worktree_whose_folder_is_gone_names_nothing() {
        let tmp = slots();
        let dir = tmp.path();
        fs::remove_dir_all(dir.join("slots/slot-1")).unwrap();
        let (code, exit, cause) = refused(dir, "slot-1");
        assert_eq!((code, exit), ("FG3010", 2), "{cause}");
        assert!(cause.contains("git worktree prune"), "{cause}");
    }

    fn a_folder_outside_git_is_not_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (code, exit, _) = refused(tmp.path(), "main");
        assert_eq!((code, exit), ("FG3001", 2));
    }
}

/// A `git` first on PATH that appends each call's arguments to `FG_GIT_LOG`, when it is set, and
/// runs the real one. A fixture's own git clears the variable, so only the library's calls count.
#[cfg(unix)]
fn recording_git(bin: &Path) {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git is on PATH");
    let script = format!(
        "#!/bin/sh\n[ -n \"$FG_GIT_LOG\" ] && printf '%s\\n' \"$*\" >> \"$FG_GIT_LOG\"\nexec '{}' \"$@\"\n",
        real.display()
    );
    let path = bin.join("git");
    fastgate_base::executable::write_for_test(&path, &script, 0o755);
}

#[cfg(unix)]
fn recorded_calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|call| *call != "rev-parse --local-env-vars")
        .map(String::from)
        .collect()
}

#[cfg(unix)]
fn with_recorded_git(
    name: &str,
    fixture: impl FnOnce() -> tempfile::TempDir,
    record: impl FnOnce(&Path, &Path),
) {
    if std::env::var_os(CHILD).is_some() {
        let dir = PathBuf::from(std::env::var_os("FG_TEST_REPO").unwrap());
        let log = PathBuf::from(std::env::var_os("FG_GIT_LOG").unwrap());
        record(&dir, &log);
        return;
    }
    let tmp = fixture();
    let bin = tempfile::tempdir().unwrap();
    recording_git(bin.path());
    let log = bin.path().join("calls.log");
    let mut path = bin.path().as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let extra: [(&str, &OsStr); 3] = [
        ("FG_TEST_REPO", tmp.path().as_os_str()),
        ("FG_GIT_LOG", log.as_os_str()),
        ("PATH", &path),
    ];
    in_child(name, &extra, || {});
}

#[cfg(unix)]
#[test]
fn opening_an_ordinary_checkout_uses_one_git_query() {
    with_recorded_git(
        "git::worktree::opening_an_ordinary_checkout_uses_one_git_query",
        || repo(&["README.md"]),
        |dir, log| {
            let checkout = Repo::open(dir).expect("a checkout");
            assert_eq!(checkout.top, real(dir));
            assert!(checkout.prefix.is_empty());
            assert_eq!(checkout.git_dir, real(&dir.join(".git")));
            // The common folder comes from the same query.
            assert_eq!(checkout.common_dir().unwrap(), real(&dir.join(".git")));
            let calls = recorded_calls(log);
            assert_eq!(calls.len(), 1, "{calls:?}");
        },
    );
}

#[cfg(unix)]
#[test]
fn git_probes_local_names_only_when_it_inherits_git_variables() {
    if std::env::var_os(CHILD).is_some() {
        fastgate_workspace::git::command(Path::new(".")).expect("git command");
        return;
    }
    let bin = tempfile::tempdir().unwrap();
    recording_git(bin.path());
    let log = bin.path().join("calls.log");
    let mut path = bin.path().as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    for inherited in [false, true] {
        fs::write(&log, "").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .env_clear()
            .env("HOME", bin.path())
            .env("PATH", &path)
            .env(CHILD, "1")
            .env("FG_GIT_LOG", &log);
        if inherited {
            child.env("GIT_TRACE", "0");
        }
        let name = "git::worktree::git_probes_local_names_only_when_it_inherits_git_variables";
        let out = child.args([name, "--exact"]).output().unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{out:?}"
        );
        let expected = if inherited {
            "rev-parse --local-env-vars\n"
        } else {
            ""
        };
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
    }
}
