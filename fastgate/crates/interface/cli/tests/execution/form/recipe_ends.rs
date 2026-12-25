//! The end of a block of a recipe: `cleanup` runs however the block ended, and a program that it
//! left behind is a fault.

use super::Project;
use serde_json::Value;
use std::path::Path;

/// A project with one check behind the block `made`, whose command is `script`.
fn project(script: &str, options: &str) -> Project {
    let recipe = format!(
        "request: {{ PLACE: folder }}\nrun: [sh, seed/make]\ncleanup: [sh, seed/clean]\n\
         reads: [seed/**]\nwrites: [made]\n{options}"
    );
    Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "gate: { without: [lint, typecheck] }\n",
        ),
        (".fastgate/recipes/made.yaml", &recipe),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [test, -f, made], reads: [made], recipes: [made] }\n",
        ),
        ("api/code", "1"),
        (
            "seed/make",
            &format!("echo \"begin $PLACE\" >> NOTES/log\necho x > made\n{script}\n"),
        ),
        ("seed/clean", "echo \"clean $PLACE\" >> NOTES/log\n"),
    ])
}

/// Each time the block began, its cleanup came after it with the same folder.
fn cleaned_up(project: &Project, times: usize, report: &Value) {
    let noted = project.noted();
    assert_eq!(noted.len(), 2 * times, "{noted:?}: {report:#}");
    for lines in noted.chunks(2) {
        let place = lines[0].strip_prefix("begin ").expect("a start");
        assert_eq!(lines[1], format!("clean {place}"), "{noted:?}");
        assert!(!Path::new(place).exists(), "{place} is still there");
    }
}

#[test]
fn a_block_past_its_limit_is_stopped_and_cleaned_up() {
    let project = project("sleep 120", "limit: 1s\n");
    let (report, exit) = project.ask(&["run", "api.t"]);
    assert_eq!(exit, 3, "{report:#}");
    let said = report["diagnostics"].to_string();
    assert!(said.contains("it ran past its limit of 1s"), "{report:#}");
    cleaned_up(&project, 1, &report);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{cleaned_up, project};
    use crate::common::busy::until_beside;
    use rustix::process::{Pid, Signal, kill_process};
    use std::process::Stdio;

    /// Ctrl-C ends everything at once, so the next run cleans up before the block begins again.
    #[test]
    fn the_run_after_ctrl_c_cleans_up_what_the_block_left() {
        let project = project("[ -e NOTES/again ] || sleep 120", "");
        let mut command = project.sample.kept_command();
        let command = command.args(["run", "api.t"]).stdin(Stdio::null());
        let mut run = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let run = run.as_mut().expect("the binary runs");
        until_beside(run, "the block", || project.notes.join("log").exists());
        kill_process(Pid::from_child(run), Signal::INT).expect("Ctrl-C");
        assert!(!run.wait().expect("its end").success());
        project.write(".git/notes/again", "");
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{report:#}");
        cleaned_up(&project, 2, &report);
    }

    #[test]
    fn a_program_that_a_block_left_behind_is_a_fault() {
        let project = project("sleep 120 &", "");
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 3, "{report:#}");
        let said = report["diagnostics"].to_string();
        let why = "`sh` ended and left something behind (FG6031)";
        assert!(said.contains(why), "{report:#}");
        cleaned_up(&project, 1, &report);
    }
}
