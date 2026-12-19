//! A run looks at its stored passes before it asks the queue. While another run holds the whole
//! machine, a run whose targets all have a pass ends at once and writes no ticket, and one with
//! some passes asks for what is left alone. What the first look settled stays settled, and speaks
//! for the content of that moment. What it did not settle is looked up again after the wait.

mod busy;
mod gates;
mod metadata;

use super::super::Fixture;
use super::{NAMES, assert_only_ran, counted, executions, run_all, workspace};
use crate::common::{Sample, assert_json_exit, assert_reused, commit, target, write};
use busy::{Busy, piped};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;

const RUN: [&str; 5] = ["run", "--json", "alpha", "beta", "gamma"];

/// How many requests the sample's queue has numbered.
fn tickets(project: &Sample) -> String {
    let seq = project.runtime().join("fastgate/queue/v5/seq");
    fs::read_to_string(seq).unwrap()
}

/// Ends `run`, which must need no grant: the machine stays held while it runs.
#[track_caller]
fn at_once(run: Child) -> Value {
    let output = crate::common::interrupt::output_within(
        run,
        std::time::Duration::from_secs(20),
        "the run did not end while the machine was held",
    );
    assert_json_exit(&output, 0)
}

/// The files of the passes stored in the fastgate home `home`.
fn passes(home: &Path) -> Vec<PathBuf> {
    let mut folders = vec![home.join("cache")];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name().to_string_lossy().starts_with("pass-") {
                found.push(entry.path());
            }
        }
    }
    found
}

fn source(root: &Path, name: &str) -> PathBuf {
    root.join(name).join("src/lib.rs")
}

/// Gives crate `name` another comment, and so content that no pass was stored for.
fn edit(project: &Sample, name: &str, comment: &str) {
    let text = format!("{}// {comment}\n", counted(name));
    fs::write(source(project.dir.path(), name), text).unwrap();
}

/// The starter has no lease or funding. A shadow run sends the same targets to workers
/// with both, so their keys must find the very passes the starter used.
#[test]
fn the_first_look_and_the_workers_match_the_same_pass_for_each_target() {
    let project = workspace();
    run_all(&project, &[]);
    let before = tickets(&project);
    let lookup = super::fully_reused(&project, &[]);
    assert_eq!(tickets(&project), before, "{lookup}");

    let ran = executions(&project).len();
    let (exit, workers) = super::run_in_shell(&project, &["--cache-shadow"], &[]);
    assert_eq!(exit, 0, "{workers}");
    assert_only_ran(&workers, &executions(&project)[ran..], &NAMES);
    for name in NAMES {
        let reused = &target(&lookup, name)["reused"];
        let shadow = &target(&workers, name)["shadow"];
        assert_eq!(shadow["would_reuse"], true, "{name}: {workers}");
        assert_eq!(shadow["origin"], reused["origin"], "{name}: {workers}");
    }
}

#[test]
fn a_fully_reused_run_ends_while_another_run_holds_the_machine() {
    let project = workspace();
    run_all(&project, &[]);
    let busy = Busy::new(&project);
    let before = tickets(&project);
    // A granted run gets a temp folder of its own, so the one its caller names is in no key.
    let temp = tempfile::tempdir().unwrap();
    let mut run = project.kept_command();
    let report = at_once(piped(run.args(RUN).env("TMPDIR", temp.path())));
    assert_eq!(tickets(&project), before, "{report}");
    assert_reused(&report, &NAMES);
    assert_eq!(report["width"], 0, "{report}");
    assert_eq!(report["next"], serde_json::json!([]), "{report}");
    crate::common::conforms(&project, &["run"], &report);
    for name in NAMES {
        let row = target(&report, name);
        let log = fs::read_to_string(row["log"].as_str().unwrap()).unwrap();
        let origin = row["reused"]["origin"].as_str().unwrap();
        assert!(log.contains(origin), "{origin}: {log}");
    }
    busy.free();
    assert_eq!(executions(&project).len(), 3);

    // The run is kept like any other.
    let run = report["run_id"].as_str().unwrap();
    let why = ["why", "beta", "--run", run, "--json"];
    let why = assert_json_exit(&project.kept_command().args(why).output().unwrap(), 0);
    let note = &why["explanation"]["cache"];
    assert_eq!(note["state"], "reused", "{why}");
}

#[test]
fn a_run_asks_only_for_the_targets_that_no_pass_answers() {
    let project = workspace();
    run_all(&project, &[]);
    edit(&project, "alpha", "edited");
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&RUN, &[]);
    let alone = ["run", "--json", "--no-cache", "alpha"];
    let (alone, only_alpha) = busy.waiting(&alone, &[]);
    assert_eq!(ticket["who"]["target"], "run:target:alpha:rust", "{ticket}");
    for part in ["target", "ask"] {
        let (asked, expected) = (&ticket["who"][part], &only_alpha["who"][part]);
        assert_eq!(asked, expected, "{ticket}\n{only_alpha}");
    }
    assert_eq!(ticket["ask"], only_alpha["ask"], "{ticket}\n{only_alpha}");
    busy.free();
    let before = 3;
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_json_exit(&alone.wait_with_output().unwrap(), 0);
    assert_eq!(executions(&project)[before..], ["alpha", "alpha"]);
    assert_reused(&report, &["beta", "gamma"]);
    let names = report["targets"].as_array().unwrap().iter();
    assert!(names.map(|row| &row["name"]).eq(NAMES), "{report}");
    assert!(target(&report, "alpha")["reused"].is_null(), "{report}");
}

#[test]
fn a_run_that_no_pass_answers_asks_for_what_a_fresh_one_asks() {
    let project = workspace();
    run_all(&project, &[]);
    for name in NAMES {
        edit(&project, name, "edited");
    }
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&RUN, &[]);
    let mut fresh = RUN.to_vec();
    fresh.push("--no-cache");
    let (other, expected) = busy.waiting(&fresh, &[]);
    assert_eq!(ticket["who"]["target"], "run:targets", "{ticket}");
    assert_eq!(ticket["ask"], expected["ask"], "{ticket}\n{expected}");
    busy.free();
    for run in [run, other] {
        assert_json_exit(&run.wait_with_output().unwrap(), 0);
    }
    assert_eq!(executions(&project).len(), 9);
}

#[test]
fn an_edit_during_the_wait_reaches_what_still_runs_and_takes_back_a_reused_pass() {
    let project = workspace();
    run_all(&project, &[]);
    edit(&project, "alpha", "edited");
    edit(&project, "gamma", "edited");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&RUN, &[]);
    // Alpha and gamma run what is there. Beta was answered for the files as the first look read
    // them, which are gone when the others end, so the run does not count that pass.
    edit(&project, "beta", "edited while the run waits");
    let newest = counted("alpha").replace("b\"alpha\\n\"", "b\"newest\\n\"");
    fs::write(source(project.dir.path(), "alpha"), newest).unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 3);
    let mut ran = executions(&project)[3..].to_vec();
    ran.sort_unstable();
    assert_eq!(ran, ["gamma", "newest"], "{report}");
    assert_eq!(target(&report, "beta")["status"], "not_run", "{report}");
    let said = report["diagnostics"].as_array().unwrap();
    assert!(said.iter().any(|said| said["code"] == "FG6036"), "{report}");
    // Beta's new content was never checked, so nothing answers for it.
    let before = executions(&project).len();
    let next = run_all(&project, &[]);
    assert_only_ran(&next, &executions(&project)[before..], &["beta"]);
}

#[test]
fn a_pass_that_another_checkout_stores_during_the_wait_is_reused_after_it() {
    let fixture = Fixture::new();
    fixture.commit_inputs();
    fixture.prime();
    let other = tempfile::tempdir().unwrap();
    let slot = other.path().join("slot");
    fixture.git(&["worktree", "add", "--detach", slot.to_str().unwrap()]);
    for folder in [fixture.root(), &slot] {
        write(folder, "shared.in", "edited in both");
    }
    // The other checkout runs first, and its pass is put in place while this run waits, because
    // one machine cannot be both held and free for it.
    let home = fixture.sample.home.path().join("fastgate");
    let known = passes(&home);
    let run = ["run", "--cache", "--json", "t"];
    let stored = fixture.command("one").current_dir(&slot).args(run).output();
    let stored = assert_json_exit(&stored.unwrap(), 0);
    assert!(target(&stored, "t")["reused"].is_null(), "{stored}");
    let mut new = passes(&home);
    new.retain(|pass| !known.contains(pass));
    let [new] = new.as_slice() else {
        panic!("one new pass: {new:?}");
    };
    let aside = other.path().join("pass");
    fs::copy(new, &aside).unwrap();
    fs::remove_file(new).unwrap();
    let busy = Busy::new(&fixture.sample);
    let (run, _) = busy.waiting_for(fixture.command("one").args(run));
    fs::copy(aside, new).unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_reused(&report, &["t"]);
    assert_eq!(fixture.count(), 1, "{report}");
}

#[test]
fn a_target_drawn_for_a_sample_by_the_first_look_runs_fresh_after_the_wait() {
    let project = workspace();
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().unwrap())];
    run_all(&project, &env);
    // Beta alone is another build than beta in a group, so it has a pass of its own.
    let one = ["run", "--json", "beta"];
    let alone = project.kept_command().args(one).envs(env).output();
    assert_json_exit(&alone.unwrap(), 0);
    fs::write(&draw, "").unwrap();
    let busy = Busy::new(&project);
    let (all, _) = busy.waiting(&RUN, &env);
    let (one, _) = busy.waiting(&one, &env);
    // Only the first look drew them: the worker's own decision would draw nothing now.
    fs::remove_file(&draw).unwrap();
    busy.free();
    for (run, names) in [(all, NAMES.as_slice()), (one, &["beta"])] {
        let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
        for name in names {
            let row = target(&report, name);
            assert_eq!(row["cache"]["state"], "sampled", "{name}: {report}");
            assert!(row["reused"].is_null(), "{name}: {report}");
        }
    }
}

/// Each command's key holds the threads it declares, whatever the run as a whole was granted.
#[test]
fn command_targets_are_answered_before_the_queue_too() {
    let project = Sample::new();
    let root = project.dir.path();
    let junit = r#"<testsuite name="s"><testcase name="one" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>"#;
    write(root, "report.xml", junit);
    let target = |name: &str, threads: u32| {
        format!(
            "[target.{name}]\nrunner = 'command'\njunit = true\nthreads = {threads}\n\
             command = ['sh', '-c', 'cp report.xml \"$FASTGATE_JUNIT\"']\n\
             cache-inputs = 'declared'\npath-independent = true\nreads = ['report.xml']\n"
        )
    };
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(target("one", 1) + &target("two", 2)),
    );
    commit(root, "command fixture");
    let words = ["run", "--cache", "--json", "one", "two"];
    let run = || assert_json_exit(&project.kept_command().args(words).output().unwrap(), 0);
    run();
    assert_reused(&run(), &["one", "two"]);
    let busy = Busy::new(&project);
    let before = tickets(&project);
    let report = at_once(piped(project.kept_command().args(words)));
    assert_eq!(tickets(&project), before, "{report}");
    assert_reused(&report, &["one", "two"]);
    busy.free();
}

/// A run inside another run's grant takes its share of that grant first, as its worker expects.
#[test]
fn a_run_inside_another_grant_still_asks_for_its_share() {
    if crate::common::guard_off() {
        return;
    }
    let project = workspace();
    run_all(&project, &[]);
    let kept = tempfile::tempdir().unwrap();
    let report = kept.path().join("report");
    // How far the queue counts for one grant in which `inner` runs.
    let counted = |inner: &str| {
        let count = || tickets(&project).trim().parse::<u64>().unwrap();
        let before = count();
        let grant = ["queue", "exec", "--threads", "2", "--memory", "1GiB"];
        let out = project
            .kept_command()
            .args(grant)
            .args(["--", "sh", "-c", inner, env!("CARGO_BIN_EXE_fastgate")])
            .arg(&report)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        count() - before
    };
    let alone = counted("true");
    let nested = "env -u FASTGATE_LEASE \"$0\" run --json alpha beta gamma > \"$1\"";
    assert_eq!(counted(nested), 2 * alone);
    let report: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
    assert_reused(&report, &NAMES);
}

#[test]
fn a_report_larger_than_both_small_pipes_finishes_without_waiting_for_space() {
    // Set the capacities in the writer before it prints. An account under
    // load can have much smaller pipes than the same test gets on its own.
    let writer = r#"
import fcntl, json, sys
for fd in (1, 2):
    size = fcntl.fcntl(fd, fcntl.F_SETPIPE_SZ, 4096)
    assert size < 131072
sys.stderr.write('e' * 131072)
sys.stderr.flush()
print(json.dumps({'payload':'x' * 131072}))
"#;
    let child =
        piped(std::process::Command::new("/usr/bin/python3").args(["-I", "-S", "-c", writer]));
    let report = at_once(child);
    assert_eq!(report["payload"].as_str().unwrap().len(), 131072);
}
