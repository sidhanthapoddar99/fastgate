//! Steps and `needs`, and `run --changed`, end to end on command targets: a step runs once
//! however many targets need it, a failed step keeps its targets from running, and a run over a
//! change set runs exactly the targets `plan` names for it.

use crate::common;
use crate::common::{Sample, code, git, write};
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
    crate::common::write_project(&path, text).expect("write");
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
fn run_changed_runs_exactly_the_targets_plan_names() {
    let s = Sample::new();
    let dir = s.dir.path();
    let mark = |t: &str| dir.join(format!("ran-{t}"));
    let config = format!(
        "[[rule]]\npaths = [\"lib/**\"]\nowner = \"lib\"\n\n[group.lib]\nreaches = [\"api\"]\n\n\
         [boundary.lane-api]\npaths = [\"api/**\"]\n[target.api]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nboundary = 'lane-api'\n\n\
         [boundary.lane-web]\npaths = [\"web/**\"]\n[target.web]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\nboundary = 'lane-web'\n",
        mark("api").display(),
        mark("web").display()
    );
    crate::common::write_project(dir.join("fastgate.toml"), config).expect("write");
    write(dir, "lib/a.rs", "a");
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
    crate::common::write_project(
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
    crate::common::write_project(
        &path,
        "[share]\ncpu = \"1\"\n\n[target.a]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"d=$(ls -td \\\"$FASTGATE_HOME\\\"/logs/*/*/ | head -1); mkdir \\\"${d}b.log\\\"\"]\n\n\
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
    // A prior step occupies the next step's log before either consumer can run.
    crate::common::write_project(&path, r#"
[step.prime]
command = ["sh", "-ec", 'd=$(ls -td "$FASTGATE_HOME"/logs/*/*/ | head -1); mkdir "${d}step.build.log"']
[step.build]
command = ["true"]
[target.a]
runner = "command"
command = ["true"]
needs = ["prime", "build"]
[target.b]
runner = "command"
command = ["true"]
needs = ["prime", "build"]
"#)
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
    let independent = format!(
        "[target.independent]\nrunner = \"command\"\ncommand = [\"touch\", \"{}\"]\n",
        s.dir.path().join("independent.done").display()
    );
    let text = crate::common::project_text(&config).expect("config");
    crate::common::write_project(&config, text + &independent).expect("append");
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(
        prepare_calls(&doc),
        1,
        "a failed step is not tried again: {doc}"
    );
    assert_eq!(doc["steps"][0]["passed"], false);
    assert!(!ran(&s, "a") && !ran(&s, "b"), "neither ran: {doc}");
    assert!(ran(&s, "independent"));
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    for t in doc["targets"].as_array().expect("targets") {
        let blocked = t["name"] != "independent";
        assert_eq!(t["status"] == "not_run", blocked, "{doc}");
    }
    let blocked = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "FG6025")
        .count();
    assert_eq!(blocked, 2, "one for each blocked target: {doc}");
    // A person reads the script's failure once, with its log.
    let said = "`prep` failed, so 2 targets did not run; see ";
    let reason = doc["verdict"]["reason"].as_str().expect("reason");
    let log = reason.strip_prefix(said).expect(reason);
    assert!(std::path::Path::new(log).is_file(), "{log}");
    let plain = s.run(&["run", "--config", &config]);
    for out in [plain, s.run(&["last", "--config", &config])] {
        let text = common::stdout(&out) + &common::stderr(&out);
        assert!(text.contains(said), "{text}");
        assert!(!text.contains("did not run: step"), "{text}");
    }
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
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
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
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(s.dir.path().join("src/proof").is_file());
}

fn hold_shared_lock(s: &Sample) -> fastgate_base::fs::flock::FileLock {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let scratch = s.scratch();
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
    fastgate_base::fs::flock::FileLock::exclusive(lock).expect("hold output lock")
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
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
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
    crate::common::write_project(root.join("fastgate.toml"), config).expect("config");
    let mut child = s
        .command()
        .args(["run", "t", "--json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = s.home.path().join("fastgate/logs");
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

/// The reader cannot succeed until the writer runs, and neither may run before prep.
mod cargo_hint;
mod ignored_parents;
mod made_cwd;
mod made_languages;
mod one_after_another;
mod preparation;
mod provisional;
mod rewritten;
mod timeout;

/// The width variables a child of the run left in `file`: its threads, then Cargo's jobs.
fn widths(s: &Sample, file: &str) -> String {
    std::fs::read_to_string(s.dir.path().join(file)).unwrap_or_default()
}

/// The shell words that write the child's width variables to `file` in the sample.
fn writes_widths(s: &Sample, file: &str) -> String {
    format!(
        "printf \"%s %s\" \"$FASTGATE_LEASE_THREADS\" \"$CARGO_BUILD_JOBS\" > \"{}\";",
        s.dir.path().join(file).display()
    )
}

/// A target that needs no step starts while the shared step still runs, and the targets that need
/// it start only after it. The step waits on a FIFO that only the independent target writes, so it
/// ends only if that target started beside it; otherwise both run out of time. On three threads
/// the step holds two and the target the one left, and each child's width variables say so.
#[cfg(unix)]
#[test]
fn a_target_with_no_needs_runs_beside_the_shared_step() {
    let s = Sample::new();
    let config = needing(&s, 0);
    let fifo = s.dir.path().join("handoff");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    let text = crate::common::project_text(&config).expect("config");
    let text = text
        .replace("[step.prep]\n", "[step.prep]\ntimeout = \"30s\"\n")
        .replace(
            "echo prepared;",
            &format!(
                "{} read line < \"{}\"; echo prepared;",
                writes_widths(&s, "step-widths"),
                fifo.display()
            ),
        );
    let independent = format!(
        "\n[target.independent]\nrunner = \"command\"\ntimeout = \"30s\"\ncommand = [\"sh\", \"-c\", '{} echo go > \"{}\"']\n",
        writes_widths(&s, "independent-widths"),
        fifo.display()
    );
    let share = "[share]\ncpu = \"3\"\n\n";
    crate::common::write_project(&config, format!("{share}{text}{independent}")).expect("append");
    let (doc, out) = s.json_env(&["run", "--config", &config], &[crate::common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
    assert!(
        ran(&s, "a") && ran(&s, "b"),
        "both ran after the step: {doc}"
    );
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert_eq!(widths(&s, "step-widths"), "2 2", "{doc}");
    assert_eq!(widths(&s, "independent-widths"), "1 1", "{doc}");
}

/// A step two targets share that runs past its time limit is killed alone: a target beside it,
/// which ends only once the step's process is gone, still passes. The step records its process,
/// marks that it saw the target start beside it, and waits on a FIFO that nobody writes.
#[cfg(unix)]
#[test]
fn a_shared_step_past_its_limit_leaves_the_target_beside_it_running() {
    let s = Sample::new();
    let dir = s.dir.path();
    let fifo = dir.join("never");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.expect("mkfifo").success());
    let pid = dir.join("step.pid");
    let (started, saw) = (dir.join("peer.started"), dir.join("step.saw-peer"));
    let done = dir.join("peer.done");
    let config = dir.join("steps.toml");
    let text = format!(
        "[share]\ncpu = \"3\"\n\n[step.prep]\ntimeout = \"5s\"\n\
         command = [\"sh\", \"-c\", 'echo $$ > \"{pid}\"; until [ -e \"{started}\" ]; do sleep 0.05; done; \
         touch \"{saw}\"; read line < \"{fifo}\"']\n\n\
         [target.a]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"prep\"]\n\n\
         [target.b]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"prep\"]\n\n\
         [target.peer]\nrunner = \"command\"\ntimeout = \"60s\"\n\
         command = [\"sh\", \"-c\", 'touch \"{started}\"; until [ -s \"{pid}\" ]; do sleep 0.05; done; \
         while kill -0 \"$(cat \"{pid}\")\" 2>/dev/null; do sleep 0.05; done; touch \"{done}\"']\n",
        pid = pid.display(),
        fifo = fifo.display(),
        started = started.display(),
        saw = saw.display(),
        done = done.display(),
    );
    crate::common::write_project(&config, text).expect("config");
    let config = config.to_str().expect("UTF-8");
    let (doc, _) = s.json_env(&["run", "--config", config], &[crate::common::FIXED_QUEUE]);
    assert_eq!(doc["steps"][0]["passed"], false, "{doc}");
    assert_eq!(
        crate::common::target(&doc, "peer")["status"],
        "passed",
        "{doc}"
    );
    assert!(
        saw.exists(),
        "the target did not start beside the step: {doc}"
    );
    assert!(done.exists(), "the step's kill reached the target: {doc}");
}

/// With no target that can run beside them, the shared steps hold the whole lease, and their
/// width variables say so. The run's two targets ask for two threads of the three.
#[test]
fn the_shared_steps_hold_every_thread_when_no_target_can_run_beside_them() {
    let s = Sample::new();
    let config = needing(&s, 0);
    let text = crate::common::project_text(&config).expect("config");
    let text = text.replace(
        "echo prepared;",
        &format!("{} echo prepared;", writes_widths(&s, "step-widths")),
    );
    crate::common::write_project(&config, format!("[share]\ncpu = \"3\"\n\n{text}"))
        .expect("share");
    let (doc, out) = s.json_env(&["run", "--config", &config], &[crate::common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(widths(&s, "step-widths"), "2 2", "{doc}");
}

/// A panic in the shared steps' supervisor ends the run as one that could not run, with no target
/// running and with one that would otherwise wait until it is stopped.
#[cfg(unix)]
#[test]
fn a_panic_in_the_steps_supervisor_ends_the_run() {
    for peer in [false, true] {
        let s = Sample::new();
        let config = needing(&s, 0);
        let mut text = crate::common::project_text(&config).expect("config");
        if peer {
            let fifo = s.dir.path().join("never");
            let made = std::process::Command::new("mkfifo").arg(&fifo).status();
            assert!(made.expect("mkfifo").success());
            text += &format!(
                "\n[target.peer]\nrunner = \"command\"\ntimeout = \"60s\"\ncommand = [\"sh\", \"-c\", 'read line < \"{}\"']\n",
                fifo.display()
            );
        }
        crate::common::write_project(&config, format!("[share]\ncpu = \"3\"\n\n{text}"))
            .expect("share");
        let child = s
            .command()
            .args(["run", "--config", &config, "--json"])
            .envs([crate::common::FIXED_QUEUE, ("FG_TEST_PANIC_IN_STEPS", "1")])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("fastgate");
        let out = crate::common::interrupt::output_within(
            child,
            std::time::Duration::from_secs(30),
            "the run kept waiting after its steps' supervisor panicked",
        );
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
        assert_eq!(code(&out), 3, "peer {peer}: {doc}");
        assert_eq!(doc["ok"], false, "peer {peer}: {doc}");
    }
}

/// A target fails while the first of two shared steps still runs. Under fail-fast the run stops
/// that step at once and never starts the second, which would leave a mark; without fail-fast the
/// first step goes on once the target failed, and the second runs. The first step waits on a FIFO
/// that the failing target writes only without fail-fast, so under fail-fast only a stop ends it
/// before its limit.
#[cfg(unix)]
#[test]
fn fail_fast_stops_the_shared_steps_and_starts_no_later_one() {
    for fail_fast in [true, false] {
        let s = Sample::new();
        let dir = s.dir.path();
        let fifo = dir.join("never");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.expect("mkfifo").success());
        let first = format!("read line < \"{}\"", fifo.display());
        let peer = if fail_fast {
            "exit 1".to_owned()
        } else {
            format!("echo failed > \"{}\"; exit 1", fifo.display())
        };
        let config = dir.join("steps.toml");
        let target = |t: &str| {
            format!(
                "[target.{t}]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"one\", \"two\"]\n"
            )
        };
        let text = format!(
            "[share]\ncpu = \"3\"\n\n[step.one]\ntimeout = \"60s\"\ncommand = [\"sh\", \"-c\", '{first}']\n\n\
             [step.two]\ncommand = [\"touch\", \"{}\"]\n\n{}\n{}\n\
             [target.peer]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", '{peer}']\n",
            dir.join("second-ran").display(),
            target("a"),
            target("b"),
        );
        crate::common::write_project(&config, text).expect("config");
        let mut args = vec!["run", "--config", config.to_str().unwrap(), "--json"];
        if !fail_fast {
            args.push("--no-fail-fast");
        }
        let child = s
            .command()
            .args(&args)
            .envs([crate::common::FIXED_QUEUE])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("fastgate");
        let out = crate::common::interrupt::output_within(
            child,
            std::time::Duration::from_secs(40),
            "the run waited for a shared step after a failure stopped it",
        );
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
        assert_eq!(code(&out), 1, "fail-fast {fail_fast}: {doc}");
        assert_eq!(
            dir.join("second-ran").exists(),
            !fail_fast,
            "fail-fast {fail_fast}: {doc}"
        );
    }
}

/// Replaces each first text of `changes` in the config of `s` and commits it.
fn configure(s: &Sample, changes: &[(&str, &str)]) {
    let path = s.dir.path().join("fastgate.toml");
    let mut text = common::project_text(&path).unwrap();
    for (from, to) in changes {
        assert!(text.contains(from), "{from}: {text}");
        text = text.replace(from, to);
    }
    common::write_project(&path, text).unwrap();
    common::commit(s.dir.path(), "another config");
}
