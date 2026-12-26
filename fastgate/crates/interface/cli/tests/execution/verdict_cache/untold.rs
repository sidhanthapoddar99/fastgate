//! Commands that exercise a project's graph in an isolated home.

use super::whole::Project;
use crate::common::document;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[track_caller]
pub(super) fn run(project: &Project, args: &[&str], exit: i32) -> Value {
    run_at(&home(project), project, args, exit)
}

/// The same with another home.
#[track_caller]
pub(super) fn run_at(home: &Path, project: &Project, args: &[&str], exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).env("FASTGATE_HOME", home);
    command.args(["run", "--json", project.check]).args(args);
    command.env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"));
    let (report, ended) = document(&command.output().expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

pub(super) fn home(project: &Project) -> PathBuf {
    project.sample.home.path().join("fastgate")
}
