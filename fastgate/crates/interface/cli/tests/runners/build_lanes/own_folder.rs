//! Runs of one checkout that builds in its own folder, whose lock Cargo gives to one of them at a time.

use super::{Lab, Report, commit, until, write};
use crate::common::{conforms, project_text};
use serde_json::Value;
use std::fs;
use std::process::{Child, Command, Stdio};

/// A run of both takes two threads, so a second one finds some free.
const TWICE: [&str; 4] = ["run", "app", "again", "--no-cache"];

fn start(mut run: Command) -> Child {
    run.stdout(Stdio::piped()).stderr(Stdio::null());
    run.spawn().expect("fastgate")
}

#[test]
fn a_second_run_of_a_checkout_waits_for_the_first_ones_build_without_threads() {
    let Some(lab) = Lab::silent() else { return };
    let root = lab.first();
    let config = project_text(root.join("fastgate.toml")).expect("config");
    let app = config.lines().find(|line| line.starts_with("target.app ="));
    let app = app
        .expect("the target")
        .replace("target.app", "target.again");
    write(root, "fastgate.toml", &format!("{app}\n{config}"));
    commit(root);
    write(lab.more.path(), "slow", "");
    let first = start(lab.command(root, &TWICE));
    until("the first build", || lab.outside_builds() == 1);
    let second = start(lab.command(root, &TWICE));
    let queue = || Report::of(&mut lab.command(root, &["queue"])).doc;
    let mut seen = Value::Null;
    until("the wait", || {
        seen = queue();
        seen["queue"]["waiting"][0]["reason"]["kind"] == "builds"
    });
    let holds = |run: &&Value| run["threads"].as_u64() > Some(0);
    let running = seen["queue"]["running"].as_array().expect("runs");
    assert_eq!(running.iter().filter(holds).count(), 1, "{seen}");
    conforms(&lab.sample, &["queue"], &seen);
    fs::remove_file(lab.more.path().join("slow")).expect("slow");
    for run in [first, second] {
        let report = Report::from(&run.wait_with_output().expect("fastgate"));
        assert_eq!(report.exit, 0, "{report:?}");
        for target in report.doc["targets"].as_array().expect("targets") {
            assert_eq!(target["build_placement"], "disk", "{report:?}");
        }
    }
    assert_eq!(lab.outside_builds(), 1, "both use one build");
}
