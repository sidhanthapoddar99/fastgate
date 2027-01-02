use super::fixture;
use crate::common::{Sample, code};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::{fs, os::unix::fs::symlink};

#[test]
fn an_unopened_fifo_and_its_alias_keep_fresh_lint_verdicts() {
    let sample = fixture();
    let root = sample.dir.path();
    pipe(&sample);
    symlink("unrelated-control", root.join("control-alias")).unwrap();
    for (input, exit, status) in [("clean\n", 0, "passed"), ("bad\n# changed\n", 1, "failed")] {
        fs::write(root.join("app/b.py"), input).unwrap();
        let (doc, output) = sample.json(&["run", "python.lint"]);
        assert_eq!(code(&output), exit, "{doc}");
        assert_eq!(doc["targets"][0]["status"], status, "{doc}");
    }
}

fn pipe(sample: &Sample) {
    let root = sample.dir.path();
    let exclude = root.join(".git/info/exclude");
    let previous = fs::read_to_string(&exclude).unwrap();
    fs::write(exclude, previous + "unrelated-control\ncontrol-alias\n").unwrap();
    mkfifoat(CWD, root.join("unrelated-control"), Mode::RUSR | Mode::WUSR).unwrap();
}
