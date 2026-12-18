//! What a `--git` name means: a worktree of this repository, a local branch or a commit, read from
//! real repositories with linked worktrees in temporary folders.

mod parse;

use crate::child_tests;
#[cfg(unix)]
use crate::git::common::{CHILD, in_child};
use crate::git::common::{commit, git, repo, write};
#[cfg(unix)]
use fastgate_workspace::git::Repo;
use fastgate_workspace::git::{Target, Worktree};
#[cfg(unix)]
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// A repo on branch `work`, with `main` and a tag `v1` at the first commit, and linked worktrees
/// under `slots/`: `slot-1` on branch `topic`, and `same` on a branch Git also names `same`.
fn slots() -> tempfile::TempDir {
    let tmp = repo(&["README.md"]);
    let dir = tmp.path();
    git(dir, &["tag", "v1", "main"]);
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
    match Target::resolve(from, name) {
        Ok(Target::Worktree(path)) => path,
        other => panic!("`{name}` is not a worktree: {other:?}"),
    }
}

/// The code and exit code a refused name gives, with its cause.
fn refused(from: &Path, name: &str) -> (&'static str, u8, String) {
    match Target::resolve(from, name) {
        Ok(target) => panic!("`{name}` resolved to {target:?}"),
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
    fn a_bare_worktree_name_resolves_to_its_canonical_absolute_path() {
        let tmp = slots();
        let dir = tmp.path();
        let slot = real(&dir.join("slots/slot-1"));
        assert!(slot.is_absolute());
        assert_eq!(worktree(dir, "slot-1"), slot);
        assert_eq!(worktree(dir, "slots/slot-1"), slot, "the last parts of its path");
        assert_eq!(worktree(&slot, "slot-1"), slot, "from inside the worktree itself");
        fs::create_dir_all(slot.join("nested")).unwrap();
        assert_eq!(worktree(&slot.join("nested"), "slot-1"), slot, "from a folder below");
        assert_eq!(worktree(dir, "./slots/slot-1"), slot);
        assert_eq!(worktree(&slot, "."), slot);
        assert_eq!(worktree(&slot.join("nested"), ".."), slot);
        assert_eq!(worktree(&slot, "../same/../slot-1"), slot);
        assert_eq!(worktree(dir, slot.to_str().unwrap()), slot);
        #[cfg(unix)]
        {
            let alias = dir.join("alias");
            std::os::unix::fs::symlink(dir.join("slots"), &alias).unwrap();
            let through = alias.join("slot-1");
            assert_eq!(worktree(dir, through.to_str().unwrap()), slot, "a link is resolved");
        }
        assert_eq!(worktree(dir, &format!("worktree:{}", dir.display())), real(dir));
    }

    fn the_branch_commit_and_worktree_prefixes_say_which_kind_is_meant() {
        let tmp = slots();
        let dir = tmp.path();
        let first = commit_of(dir, "main");
        assert_eq!(worktree(dir, "worktree:same"), real(&dir.join("slots/same")));
        assert_eq!(worktree(dir, "worktree:./slots/same"), real(&dir.join("slots/same")));
        let branch = |name: &str| Target::Branch {
            reference: format!("refs/heads/{name}"),
            commit: first.clone(),
        };
        assert_eq!(Target::resolve(dir, "branch:same").unwrap(), branch("same"));
        assert_eq!(Target::resolve(dir, "branch:topic").unwrap(), branch("topic"));
        assert_eq!(Target::resolve(dir, "topic").unwrap(), branch("topic"));
        let short = &first[..12];
        for name in ["commit:v1", "v1", &format!("commit:{short}"), short, "commit:HEAD"] {
            assert_eq!(Target::resolve(dir, name).unwrap(), Target::Commit(first.clone()), "{name}");
        }
        for name in [
            "worktree:topic",
            "worktree:",
            "branch:slot-1",
            "branch:nosuch",
            "branch:topic^0",
            "branch:topic~0",
            "branch:",
            "commit:nosuch",
            "commit:",
            "nosuch",
            "slots/none",
        ] {
            let (code, exit, cause) = refused(dir, name);
            assert_eq!((code, exit), ("FG3010", 2), "{name}: {cause}");
        }
    }

    fn a_name_that_is_both_a_worktree_and_a_branch_is_refused() {
        let tmp = slots();
        let dir = tmp.path();
        let (code, exit, cause) = refused(dir, "same");
        assert_eq!((code, exit), ("FG3009", 2), "{cause}");
        assert!(cause.contains("worktree:same") && cause.contains("branch:same"), "{cause}");
        git(dir, &["worktree", "add", "-q", "-b", "topic-2", "other/slot-1"]);
        let (code, _, cause) = refused(dir, "slot-1");
        assert_eq!(code, "FG3009", "two worktrees end in the name: {cause}");
        assert_eq!(worktree(dir, "slots/slot-1"), real(&dir.join("slots/slot-1")));
        write(dir, "README.md", "two\n");
        commit(dir);
        git(dir, &["tag", "topic"]);
        let (code, _, cause) = refused(dir, "topic");
        assert_eq!(code, "FG3009", "a branch and a tag at other commits: {cause}");
        let topic = Target::resolve(dir, "branch:topic").unwrap();
        assert!(matches!(topic, Target::Branch { commit, .. } if commit == commit_of(dir, "main")));
        git(dir, &["tag", "slot-2"]);
        git(dir, &["worktree", "add", "-q", "--detach", "slots/slot-2"]);
        let (code, _, cause) = refused(dir, "slot-2");
        assert_eq!(code, "FG3009", "a worktree and a tag: {cause}");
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
        assert_eq!(worktree(dir, odd.to_str().unwrap()), real(&odd));
        assert_eq!(worktree(dir, "loose"), real(&dir.join("slots/loose")));
    }

    fn a_work_tree_outside_this_repositorys_list_is_refused() {
        let tmp = slots();
        let dir = tmp.path();
        let other = repo(&["a.txt"]);
        let foreign = other.path().to_str().unwrap();
        git(dir, &["init", "-q", "nested"]);
        fs::create_dir_all(dir.join("slots/slot-1/sub")).unwrap();
        fs::create_dir_all(dir.join("plain")).unwrap();
        for name in [
            foreign,
            &format!("worktree:{foreign}"),
            "./nested",
            "./slots/slot-1/sub",
            "./plain",
        ] {
            let (code, exit, cause) = refused(dir, name);
            assert_eq!((code, exit), ("FG3011", 2), "{name}: {cause}");
        }
        let (code, exit, _) = refused(dir, "./slots/none");
        assert_eq!((code, exit), ("FG3010", 2), "a path to nothing names nothing");
        let (code, _, _) = refused(other.path(), "slot-1");
        assert_eq!(code, "FG3010", "another repository's resolver knows no such worktree");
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
    fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// In the child: every form of name resolves with at most two Git processes, not counting the
/// one-time listing of Git's own repository variables.
#[cfg(unix)]
fn count_git_processes(dir: &Path, log: &Path) {
    for name in [
        "slot-1",
        "same",
        "topic",
        "v1",
        "nosuch",
        "./slots/slot-1",
        "worktree:slot-1",
        "branch:topic",
        "commit:v1",
    ] {
        fs::write(log, "").unwrap();
        let _ = Target::resolve(dir, name);
        let calls = recorded_calls(log);
        assert!(!calls.is_empty(), "{name}: the recording git was not used");
        assert!(
            calls.len() <= 2,
            "{name} ran {} Git processes: {calls:?}",
            calls.len()
        );
    }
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
fn the_resolver_runs_at_most_two_git_processes() {
    with_recorded_git(
        "git::worktree::the_resolver_runs_at_most_two_git_processes",
        slots,
        count_git_processes,
    );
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
