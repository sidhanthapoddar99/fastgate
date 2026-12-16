//! The git variables a calling process passes down: a hook's own index, a variable that names
//! another checkout, and config given through the environment.

use crate::git::common::{CHILD, changes, hook_index, in_child, none, repo, write};
use fastgate_workspace::git::Repo;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

#[test]
fn a_hooks_own_index_is_read_when_it_belongs_to_this_checkout() {
    const NAME: &str =
        "git::environment::a_hooks_own_index_is_read_when_it_belongs_to_this_checkout";
    if std::env::var_os(CHILD).is_some() {
        let dir = Path::new(&std::env::var_os("FG_TEST_REPO").unwrap()).to_path_buf();
        let changed = changes(&Repo::open(&dir).unwrap(), "main", none).unwrap();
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
    let plain =
        Repo::open_with(tmp.path(), &fastgate_workspace::git::Inherited::default()).unwrap();
    assert_eq!(changes(&plain, "main", none).unwrap().paths, ["README.md"]);
}

/// In the child: the repo opens, or fails with FG3006 and exit 3 when the variable is foreign.
fn open_as_expected() {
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
}

#[test]
fn a_git_variable_naming_another_checkout_stops_with_exit_3() {
    const NAME: &str = "git::environment::a_git_variable_naming_another_checkout_stops_with_exit_3";
    if std::env::var_os(CHILD).is_some() {
        return open_as_expected();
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
    const NAME: &str = "git::environment::config_passed_by_environment_reaches_git";
    if std::env::var_os(CHILD).is_some() {
        let dir = Path::new(&std::env::var_os("FG_TEST_REPO").unwrap()).to_path_buf();
        let changed = changes(&Repo::open(&dir).unwrap(), "main", none).unwrap();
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
