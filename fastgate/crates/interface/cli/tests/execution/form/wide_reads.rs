//! A glob in `reads` over a folder that holds an environment of Python, as each project of Python
//! has one: Git ignores it, and its links lead to a Python outside the checkout.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};
use std::os::unix::fs::symlink;

#[test]
fn a_wide_read_keeps_its_pass_beside_an_environment_and_sees_each_edit() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             wide: { type: test, run: [sh, api/wide.sh], reads: [app/**] }\n  \
             named: { type: test, run: [sh, api/named.sh], \
             reads: [app/**, app/.venv/share/word] }\n",
        ),
        (".gitignore", ".venv\nlocal\n"),
        ("api/wide.sh", "! cat app/word app/local | grep -qvx ok\n"),
        ("api/named.sh", "grep -qx ok app/.venv/share/word\n"),
        ("app/word", "ok\n"),
        ("app/local", "ok\n"),
        ("app/.venv/pyvenv.cfg", "version = 3.14.0\n"),
        ("app/.venv/share/word", "ok\n"),
    ]);
    let outside = tempfile::tempdir().expect("a folder");
    let python = outside.path().join("python");
    std::fs::write(&python, "a program").expect("written");
    let programs = project.root().join("app/.venv/bin");
    std::fs::create_dir(&programs).expect("a folder");
    symlink(python, programs.join("python")).expect("a link");
    symlink("python", programs.join("python3.14")).expect("a link");
    let red: &[&str] = &["api.wide"];
    each_edit_is_seen(
        &project,
        &[
            ("a file that Git lists", "app/word", "bad\n", red),
            ("a file that Git ignores", "app/local", "bad\n", red),
            (
                "a named file",
                "app/.venv/share/word",
                "bad\n",
                &["api.named"],
            ),
        ],
    );
    let (report, _) = project.ask(&["run", "--all"]);
    for target in report["targets"].as_array().expect("targets") {
        assert_eq!(target["cache"]["state"], "reused", "{target:#}");
    }
}
