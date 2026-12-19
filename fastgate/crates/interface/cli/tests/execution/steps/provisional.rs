//! A pass found before a shared step cannot settle its consumer until the step retires.
use super::*;
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

fn consumers() -> Sample {
    let s = Sample::new();
    let mut config = String::from(
        "[boundary.suite]\npaths=['prepare','check']\n[step.setup]\ncommand=['sh','prepare']\ninputs=['prepare']\ntimeout='15s'\n",
    );
    for name in ["a", "b"] {
        config.push_str(&format!(
            "[target.{name}]\nboundary='suite'\nrunner='command'\ncommand=['sh','check','{name}']\ncache-inputs='declared'\nreads=['check','{name}']\nneeds=['setup']\n"
        ));
        s.write(name, "old");
    }
    common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    s.write(".gitignore", ".git-fixture-home/\n/a\n");
    s.write(
        "prepare",
        r#"set -e
echo setup >> .git/steps
test ! -e "$FASTGATE_RUN_DIR/ready"
test ! -f .git/fail-step
if test -p .git/barrier && test ! -e .git/released; then
    touch .git/released
    echo waiting
    read token < .git/barrier
fi
touch "$FASTGATE_RUN_DIR/ready"
"#,
    );
    s.write(
        "check",
        r#"set -e
test -f "$FASTGATE_RUN_DIR/ready"
cat "$1" >> ".git/ran-$1"
"#,
    );
    common::commit(s.dir.path(), "shared consumers");
    s
}

#[test]
fn a_provisional_hit_runs_after_shared_preparation_changes_its_input() {
    let s = consumers();
    let root = s.dir.path();
    let run = || {
        let (doc, out) = s.json_env(&["run", "--cache"], &[common::FIXED_QUEUE]);
        assert!(out.status.success(), "{doc}");
        doc
    };
    assert_eq!(names(&run(), "steps"), ["setup"]);
    assert!(names(&run(), "steps").is_empty());
    let ran = || fs::read_to_string(root.join(".git/ran-a")).unwrap();
    assert_eq!(ran(), "old");

    // Only b misses. The editor changes a while its shared step is in flight.
    s.write("b", "new");
    let barrier = root.join(".git/barrier");
    assert!(
        Command::new("mkfifo")
            .arg(&barrier)
            .status()
            .unwrap()
            .success()
    );
    let mut release = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&barrier)
        .unwrap();
    let mut child = s
        .command()
        .env(common::FIXED_QUEUE.0, common::FIXED_QUEUE.1)
        .args(["run", "--json", "--cache"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/logs");
    super::super::graph_queue::await_prepare_log(&mut child, &runs, "setup", "waiting")
        .expect("the peer started preparation");
    assert_eq!(ran(), "old");
    s.write("a", "new");
    release.write_all(b"go\n").unwrap();
    let result = common::assert_json_exit(&child.wait_with_output().unwrap(), 0);
    fs::remove_file(barrier).unwrap();
    assert_eq!(ran(), "oldnew", "{result}");
    assert!(result["targets"][0]["reused"].is_null(), "{result}");
    assert!(names(&run(), "steps").is_empty());
    assert_eq!(
        fs::read_to_string(root.join(".git/steps")).unwrap(),
        "setup\nsetup\nsetup\n"
    );
}

#[test]
fn a_provisional_hit_does_not_skip_a_failed_shared_step() {
    let s = consumers();
    let run = || {
        s.json_env(
            &["run", "--cache", "--no-fail-fast"],
            &[common::FIXED_QUEUE],
        )
    };
    let (first, out) = run();
    assert!(out.status.success(), "{first}");
    s.write("b", "new");
    s.write(".git/fail-step", "fail");
    let (blocked, out) = run();
    assert_eq!(code(&out), 3, "{blocked}");
    assert_eq!(names(&blocked, "steps"), ["setup"]);
    for name in ["a", "b"] {
        let target = common::target(&blocked, name);
        assert!(target["reused"].is_null(), "{blocked}");
        assert_ne!(target["status"], "passed", "{blocked}");
    }
}
