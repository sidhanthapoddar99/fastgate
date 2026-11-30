//! Steps and `needs`, and `run --changed`, end to end on command targets: a step runs once
//! however many targets need it, a failed step keeps its targets from running, and a run over a
//! change set runs exactly the targets `plan` names for it.

use crate::common;
use crate::common::{Sample, code, git};
use serde_json::Value;

fn names(doc: &Value, key: &str) -> Vec<String> {
    doc[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key}: {doc}"))
        .iter()
        .map(|t| t["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// A config with one step that logs a marker, leaves a staged file and exits `exit`, and two
/// targets that need it, each of which fails unless the step's marker is there and leaves a marker
/// of its own.
fn needing(s: &Sample, exit: u8) -> String {
    let dir = s.dir.path();
    let path = dir.join("steps.toml");
    let target = |t: &str| {
        format!(
            "[target.{t}]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", 'test -f \"$FASTGATE_RUN_DIR/prep.done\" && touch \"{}\"']\nneeds = [\"prep\"]\n",
            dir.join(format!("{t}.done")).display()
        )
    };
    let text = format!(
        "[step.prep]\ncommand = [\"sh\", \"-ec\", 'echo prepared; touch \"$FASTGATE_RUN_DIR/prep.done\"; exit {exit}']\n\n{}\n{}",
        target("a"),
        target("b"),
    );
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

/// Whether target `t` ran and left its marker.
fn ran(s: &Sample, t: &str) -> bool {
    s.dir.path().join(format!("{t}.done")).exists()
}

fn prepare_calls(doc: &Value) -> usize {
    let log = doc["steps"][0]["log"].as_str().unwrap();
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|line| *line == "prepared")
        .count()
}

#[test]
fn a_step_two_targets_need_runs_once_before_them() {
    let s = Sample::new();
    let config = needing(&s, 0);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(prepare_calls(&doc), 1, "{doc}");
    assert_eq!(names(&doc, "steps"), ["prep"]);
    assert_eq!(doc["steps"][0]["passed"], true);
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert!(
        ran(&s, "a") && ran(&s, "b"),
        "both ran after the step: {doc}"
    );
}

#[test]
fn a_failed_step_keeps_every_target_that_needs_it_from_running() {
    let s = Sample::new();
    let config = needing(&s, 7);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(
        prepare_calls(&doc),
        1,
        "a failed step is not tried again: {doc}"
    );
    assert!(!ran(&s, "a") && !ran(&s, "b"), "neither ran: {doc}");
    assert_eq!(doc["steps"][0]["passed"], false);
    for t in doc["targets"].as_array().expect("targets") {
        assert_eq!(t["status"], "not_run", "{doc}");
    }
    let blocked = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "FG6025")
        .count();
    assert_eq!(blocked, 2, "one for each target: {doc}");
}

#[test]
fn run_changed_runs_exactly_the_targets_plan_names() {
    let s = Sample::new();
    let dir = s.dir.path();
    let mark = |t: &str| dir.join(format!("ran-{t}"));
    let config = format!(
        "[[rule]]\npaths = [\"lib/**\"]\nowner = \"lib\"\n\n[group.lib]\nreaches = [\"api\"]\n\n\
         [target.api]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nowns = [\"api/**\"]\n\n\
         [target.web]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nowns = [\"web/**\"]\n",
        mark("api").display(),
        mark("web").display()
    );
    std::fs::write(dir.join("fast-gate.toml"), config).expect("write");
    std::fs::create_dir_all(dir.join("lib")).expect("mkdir");
    std::fs::write(dir.join("lib/a.rs"), "a").expect("write");
    std::fs::write(dir.join(".gitignore"), ".git-fixture-home/\nran-*\n").expect("write");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "project"]);
    std::fs::write(dir.join("lib/a.rs"), "changed").expect("an edit");

    let (plan, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{plan}");
    let (run, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(names(&plan, "targets"), ["api"]);
    assert_eq!(names(&run, "targets"), names(&plan, "targets"));
    assert!(mark("api").exists());
    assert!(
        !mark("web").exists(),
        "a target the change does not reach never runs"
    );
}

#[test]
fn a_step_and_a_target_whose_names_could_meet_keep_their_own_transcripts() {
    let s = Sample::new();
    let path = s.dir.path().join("logs.toml");
    std::fs::write(
        &path,
        "[step.build]\ncommand = [\"echo\", \"from-the-step\"]\n\n\
         [target.step-build]\nrunner = \"command\"\ncommand = [\"echo\", \"from-the-target\"]\nneeds = [\"build\"]\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 0, "{doc}");
    let read = |v: &Value| std::fs::read_to_string(v.as_str().expect("a log")).expect("the log");
    let step = read(&doc["steps"][0]["log"]);
    let target = read(&doc["targets"][0]["log"]);
    assert!(
        step.contains("from-the-step") && !step.contains("from-the-target"),
        "{step}"
    );
    assert!(
        target.contains("from-the-target") && !target.contains("from-the-step"),
        "{target}"
    );
}

#[test]
fn a_later_target_whose_log_cannot_be_made_leaves_the_earlier_result_standing() {
    let s = Sample::new();
    let path = s.dir.path().join("logs.toml");
    // `a` puts a folder where `b`'s log goes, in the newest run folder, its own run's.
    std::fs::write(
        &path,
        "[share]\ncpu = \"1\"\n\n[target.a]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"d=$(ls -td \\\"$FASTGATE_HOME\\\"/runs/*/*/ | head -1); mkdir \\\"${d}b.log\\\"\"]\n\n\
         [target.b]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "a", "b", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["status"], "not_run", "{doc}");
}

#[test]
fn a_step_whose_log_cannot_be_made_says_why_in_place_of_pointing_at_it() {
    let s = Sample::new();
    let path = s.dir.path().join("steplog.toml");
    // `a` puts a folder where the step's log goes, in its own run's folder.
    std::fs::write(
        &path,
        "[step.build]\ncommand = [\"true\"]\n\n\
         [target.a]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"d=$(ls -td \\\"$FASTGATE_HOME\\\"/runs/*/*/ | head -1); mkdir \\\"${d}step.build.log\\\"\"]\n\n\
         [target.b]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"build\"]\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "a", "b", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 3, "{doc}");
    let told = doc["targets"][1].to_string() + &doc["diagnostics"].to_string();
    assert!(
        told.contains("could not be created"),
        "the cause is kept: {doc}"
    );
}

#[test]
fn a_failed_prerequisite_blocks_only_its_dependents() {
    let s = Sample::new();
    let config = needing(&s, 7);
    use std::io::Write;
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(&config)
            .expect("config"),
        "[target.independent]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]",
        s.dir.path().join("independent.done").display()
    )
    .expect("append");
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(prepare_calls(&doc), 1);
    assert!(!ran(&s, "a") && !ran(&s, "b"));
    assert!(ran(&s, "independent"));
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
}

#[test]
fn a_shared_step_output_requires_the_accounts_output_lock() {
    let s = Sample::new();
    let outside = tempfile::tempdir().expect("external root");
    let output = outside.path().join("built");
    let root = s.dir.path();
    std::fs::create_dir(root.join("generated")).expect("glob prefix");
    std::os::unix::fs::symlink(outside.path(), root.join("generated/alias")).expect("shared alias");
    let config = format!(
        "[target.t]\nrunner = \"command\"\ncommand = [\"touch\", \"generated/alias/built\"]\nneeds = [\"prep\"]\n\
         [step.prep]\ncommand = [\"true\"]\noutputs = [\"generated/*/built\"]\n\
         [external.registry]\nroot = {:?}\ntargets = [\"t\"]\n",
        outside.path().to_str().unwrap()
    );
    std::fs::write(s.dir.path().join("fast-gate.toml"), config).expect("config");
    // A different run owns the account lock. Nothing in the external tree may run before it.
    let lock = hold_shared_lock(&s);
    let (blocked, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 3, "{blocked}");
    assert!(!output.exists());
    drop(lock);
    let (passed, out) = s.json(&["run", "t"]);
    if common::guard_off() {
        assert_eq!(code(&out), 3, "{passed}");
        assert!(!output.exists());
    } else {
        assert_eq!(code(&out), 0, "{passed}");
        assert!(output.is_file());
    }
}

#[test]
fn a_command_runs_from_its_configured_working_directory() {
    let s = Sample::new();
    std::fs::create_dir(s.dir.path().join("src")).expect("cwd");
    let config =
        "[target.t]\nrunner = \"command\"\ncwd = \"src\"\ncommand = [\"touch\", \"proof\"]\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), config).expect("config");
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(s.dir.path().join("src/proof").is_file());
}

fn hold_shared_lock(s: &Sample) -> std::fs::File {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let scratch = common::scratch_runtime(s.home.path()).join("fastgate/scratch");
    for dir in [scratch.parent().unwrap(), &scratch] {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(dir)
            .expect("private runtime");
    }
    let lock = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(scratch.join(".shared-outputs.lock"))
        .expect("lock");
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).expect("hold output lock");
    lock
}

#[test]
fn a_declared_shared_input_waits_for_existing_output_ownership() {
    let s = Sample::new();
    let external = tempfile::tempdir().expect("shared tree");
    let input = external.path().join("built");
    std::fs::write(&input, "data").expect("shared input");
    let config = format!(
        "[target.t]\nrunner = \"command\"\ncommand = [\"touch\", \"ran\"]\nneeds = [\"read\"]\n\
         [step.read]\ncommand = [\"cat\", {:?}]\ninputs = [{:?}]\n",
        input.to_str().unwrap(),
        input.to_str().unwrap(),
    );
    std::fs::write(s.dir.path().join("fast-gate.toml"), config).expect("config");
    let lock = hold_shared_lock(&s);
    let (blocked, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 3, "{blocked}");
    assert!(!s.dir.path().join("ran").exists());
    if !common::guard_off() {
        assert!(
            blocked.to_string().contains("could not be locked"),
            "{blocked}"
        );
        drop(lock);
        let (passed, out) = s.json(&["run", "t"]);
        assert_eq!(code(&out), 0, "{passed}");
        assert!(s.dir.path().join("ran").is_file());
    }
}

#[test]
fn a_later_step_cannot_write_through_a_link_planted_during_an_earlier_step() {
    let s = Sample::new();
    let outside = tempfile::tempdir().expect("outside project");
    let config = "[target.t]\nrunner = \"command\"\ncommand = [\"touch\", \"ran\"]\nneeds = [\"link\", \"write\"]\n\
         [step.link]\ncommand = [\"sh\", \"-ec\", 'echo link-ready; until test -e release; do sleep .02; done']\n\
         [step.write]\ncommand = [\"touch\", \"generated/proof\"]\noutputs = [\"generated/proof\"]\n";
    let root = s.dir.path();
    std::fs::write(root.join("fast-gate.toml"), config).expect("config");
    let mut child = s
        .command()
        .args(["run", "t", "--json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/runs");
    let started = super::graph_queue::await_prepare_log(&mut child, &runs, "link", "link-ready");
    let linked =
        started.map(|_| std::os::unix::fs::symlink(outside.path(), root.join("generated")));
    std::fs::write(root.join("release"), []).unwrap();
    let out = child.wait_with_output().unwrap();
    let blocked: Value = serde_json::from_slice(&out.stdout).unwrap();
    linked
        .unwrap_or_else(|| panic!("the first step did not start: {blocked}"))
        .unwrap();
    assert_eq!(code(&out), 3, "{blocked}");
    assert_eq!(blocked["steps"][0]["passed"], true, "{blocked}");
    assert!(blocked.to_string().contains("step path"), "{blocked}");
    assert!(!outside.path().join("proof").exists());
    assert!(!root.join("ran").exists());
}
