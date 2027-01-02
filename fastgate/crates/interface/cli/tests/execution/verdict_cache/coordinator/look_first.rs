//! A run looks at its stored passes before it asks the queue. While another run holds the whole
//! machine, a run whose checks all have a pass ends at once and writes no ticket, and one with
//! some passes asks for what is left alone. What the first look settled stays settled, and speaks
//! for the content of that moment. What it did not settle is looked up again after the wait.

mod gates;
mod metadata;

use super::super::{CHECK, Fixture};
use super::{CRATES, NAMES, counted, executions, run_all, workspace, workspace_with};
use crate::common::busy::{Busy, Running, piped, tickets};
use crate::common::{Sample, assert_json_exit, assert_reused, commit, target, write};
use fastgate_base::test_wait::HUNG;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const RUN: [&str; 5] = ["run", "--json", NAMES[0], NAMES[1], NAMES[2]];

/// Ends `run`, which must need no grant: the machine stays held while it runs.
#[track_caller]
fn at_once(run: Running) -> Value {
    let output = crate::common::interrupt::output_within(
        run,
        HUNG,
        "the run did not end while the machine was held",
    );
    assert_json_exit(&output, 0)
}

/// What `ticket` asks for, without the most memory it may grow to. That is what the machine had free
/// at that moment, and other work moves it between two tickets.
fn asked(ticket: &Value) -> Value {
    let mut ask = ticket["ask"].clone();
    if let Some(grow) = ask["grow"].as_object_mut() {
        grow.remove("most");
    }
    ask
}

fn source(root: &Path, name: &str) -> PathBuf {
    root.join(name).join("src/lib.rs")
}

/// Gives crate `name` another comment, and so content that no pass was stored for.
fn edit(project: &Sample, name: &str, comment: &str) {
    let text = format!("{}// {comment}\n", counted(name));
    fs::write(source(project.dir.path(), name), text).unwrap();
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
    let why = ["why", "beta.unit", "--run", run, "--json"];
    let why = assert_json_exit(&project.kept_command().args(why).output().unwrap(), 0);
    let note = &why["explanation"]["cache"];
    assert_eq!(note["state"], "reused", "{why}");
}

#[test]
fn a_run_asks_only_for_the_checks_that_no_pass_answers() {
    let project = workspace();
    run_all(&project, &[]);
    edit(&project, "alpha", "edited");
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&RUN, &[]);
    let alone = ["run", "--json", "--no-cache", "alpha.unit"];
    let (alone, only_alpha) = busy.waiting(&alone, &[]);
    assert_eq!(
        ticket["who"]["target"], "run:target:alpha.unit:rust",
        "{ticket}"
    );
    for part in ["target", "ask"] {
        let (asked, expected) = (&ticket["who"][part], &only_alpha["who"][part]);
        assert_eq!(asked, expected, "{ticket}\n{only_alpha}");
    }
    assert_eq!(asked(&ticket), asked(&only_alpha), "{ticket}\n{only_alpha}");
    busy.free();
    let before = 3;
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_json_exit(&alone.wait_with_output().unwrap(), 0);
    assert_eq!(executions(&project)[before..], ["alpha.unit", "alpha.unit"]);
    assert_reused(&report, &["beta.unit", "gamma.unit"]);
    let names = report["targets"].as_array().unwrap().iter();
    assert!(names.map(|row| &row["name"]).eq(NAMES), "{report}");
    assert!(
        target(&report, "alpha.unit")["reused"].is_null(),
        "{report}"
    );

    // One that no pass answers asks for what a fresh one asks.
    for name in CRATES {
        edit(&project, name, "edited again");
    }
    let before = executions(&project).len();
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&RUN, &[]);
    let fresh = [&RUN[..], &["--no-cache"]].concat();
    let (other, expected) = busy.waiting(&fresh, &[]);
    assert_eq!(ticket["who"]["target"], "run:targets", "{ticket}");
    assert_eq!(asked(&ticket), asked(&expected), "{ticket}\n{expected}");
    busy.free();
    for run in [run, other] {
        assert_json_exit(&run.wait_with_output().unwrap(), 0);
    }
    assert_eq!(executions(&project).len(), before + 6);
}

#[test]
fn an_edit_during_the_wait_reaches_what_still_runs_and_a_reused_check() {
    let project = workspace();
    run_all(&project, &[]);
    edit(&project, "alpha", "edited");
    edit(&project, "gamma", "edited");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&RUN, &[]);
    // Alpha and gamma run what is there. Beta was answered for the files as the first look read
    // them, which are gone when the others end, so the run does not count that pass and starts beta.
    edit(&project, "beta", "edited while the run waits");
    let newest = counted("alpha").replace("b\"alpha.unit\\n\"", "b\"newest\\n\"");
    fs::write(source(project.dir.path(), "alpha"), newest).unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    let mut ran = executions(&project)[3..].to_vec();
    assert_eq!(ran.pop().as_deref(), Some("beta.unit"), "{report}");
    ran.sort_unstable();
    assert_eq!(ran, ["gamma.unit", "newest"], "{report}");
    assert!(target(&report, "beta.unit")["reused"].is_null(), "{report}");
    let said = report["diagnostics"].as_array().unwrap();
    assert!(said.iter().any(|said| said["code"] == "FG6036"), "{report}");
    let before = executions(&project).len();
    run_all(&project, &[]);
    assert_eq!(executions(&project).len(), before, "each one was checked");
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
    let run = ["run", "--cache", "--json", CHECK];
    let stored = fixture.command("one").current_dir(&slot).args(run).output();
    let stored = assert_json_exit(&stored.unwrap(), 0);
    assert!(target(&stored, CHECK)["reused"].is_null(), "{stored}");
    let graph = home.join("run-graphs");
    let aside = home.join("aside");
    fs::rename(&graph, &aside).unwrap();
    let busy = Busy::new(&fixture.sample);
    let (run, _) = busy.waiting_for(fixture.command("one").args(run));
    fs::rename(aside, graph).unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_reused(&report, &[CHECK]);
    assert_eq!(fixture.count(), 1, "{report}");
}

#[test]
fn a_check_drawn_for_a_sample_by_the_first_look_runs_fresh_after_the_wait() {
    // Gamma's profile is its own, so it builds alone in each run and one pass answers both.
    let project = workspace_with(|name| match name {
        "gamma" => "    build-type: release\n".to_owned(),
        _ => String::new(),
    });
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().unwrap())];
    run_all(&project, &env);
    let one = ["run", "--json", "gamma.unit"];
    // Starting a whole check retires its previous pass. Let each fresh
    // comparison finish before the next look needs the pass it publishes.
    for (args, names) in [(&RUN[..], NAMES.as_slice()), (&one[..], &["gamma.unit"])] {
        fs::write(&draw, "").unwrap();
        let busy = Busy::new(&project);
        let (run, _) = busy.waiting(args, &env);
        // Only the first look drew them. The worker would draw nothing now.
        fs::remove_file(&draw).unwrap();
        busy.free();
        let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
        for name in names {
            let row = target(&report, name);
            assert_eq!(row["cache"]["state"], "sampled", "{name}: {report}");
            assert!(row["cache"]["origin"].is_string(), "{name}: {report}");
            assert!(row["reused"].is_null(), "{name}: {report}");
        }
    }
    let ran = executions(&project);
    assert_eq!(ran.iter().filter(|name| *name == "gamma.unit").count(), 3);
}

/// Each command's key holds the word it declares, whatever the run as a whole was granted.
#[test]
fn commands_are_answered_before_the_queue_too() {
    let project = Sample::new();
    let root = project.dir.path();
    let junit = r#"<testsuite name="s"><testcase name="one" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>"#;
    write(root, "report.xml", junit);
    let check = |name: &str, parallel: bool| {
        format!(
            "  {name}:\n    type: test\n    parallel: {parallel}\n    report: junit\n    \
             run: [sh, -c, 'cp report.xml \"$FASTGATE_JUNIT\"']\n    reads: [report.xml]\n"
        )
    };
    let copies = check("one", false) + &check("two", true);
    let copies = format!("paths: ['**']\ncustom:\n{copies}");
    project.config(&[("boundaries/copies.yaml", &copies)]);
    commit(root, "command fixture");
    let names = ["copies.one", "copies.two"];
    let words = ["run", "--cache", "--json", names[0], names[1]];
    let run = || assert_json_exit(&project.kept_command().args(words).output().unwrap(), 0);
    run();
    assert_reused(&run(), &names);
    let busy = Busy::new(&project);
    let before = tickets(&project);
    let report = at_once(piped(project.kept_command().args(words)));
    assert_eq!(tickets(&project), before, "{report}");
    assert_reused(&report, &names);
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
    let names = NAMES.join(" ");
    let nested = format!("env -u FASTGATE_LEASE \"$0\" run --json {names} > \"$1\"");
    assert_eq!(counted(&nested), 2 * alone);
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

#[test]
fn a_run_that_waited_checks_the_current_edit_under_the_same_grant() {
    let project = workspace();
    let root = project.dir.path();
    edit(&project, "alpha", "before");
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(
        &["run", "--only", "tests", "--json", "--changed", "HEAD"],
        &[("FG_TEST_COLD_MEMORY_MIB", "2048")],
    );
    fs::write(source(root, "alpha"), counted("alpha")).unwrap();
    edit(&project, "beta", "while waiting");
    fs::write(root.join(".git/fail-beta"), "").unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 1);
    assert_eq!(report["run_id"], ticket["run"], "{report}");
    assert_eq!(
        tickets(&project).trim().parse::<u64>().unwrap(),
        ticket["seq"].as_u64().unwrap() + 1
    );
    assert_eq!(executions(&project), ["beta.unit"]);
    assert_eq!(report["targets"].as_array().unwrap().len(), 1, "{report}");
    let id = report["run_id"].as_str().unwrap();
    let why = ["why", "beta.unit", "--run", id, "--json"];
    let kept = assert_json_exit(&project.kept_command().args(why).output().unwrap(), 0);
    assert_eq!(kept["explanation"]["selection"]["selected"], true, "{kept}");
}

#[test]
fn a_run_that_waited_and_has_no_change_left_reports_the_same_as_a_new_run() {
    let project = workspace();
    let args = ["run", "--only", "tests", "--json", "--changed", "HEAD"];
    edit(&project, "alpha", "before");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&args, &[]);
    fs::write(source(project.dir.path(), "alpha"), counted("alpha")).unwrap();
    busy.free();
    let waited = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    let fresh = assert_json_exit(&project.kept_command().args(args).output().unwrap(), 0);
    assert_eq!(fresh["no_work"], "nothing_changed", "{fresh}");
    assert_eq!(waited["no_work"], "nothing_changed", "{waited}");
    assert!(executions(&project).is_empty());
}

#[test]
fn a_run_that_waited_uses_the_new_default_group() {
    let project = Sample::new();
    let configure = |group: &str| {
        let text = format!(
            "paths: ['**']\ncustom:\n  {group}: {{ type: test, run: [touch, {group}], reads: [] }}\n"
        );
        project.config(&[("boundaries/app.yaml", &text)]);
    };
    configure("old");
    let root = project.dir.path();
    commit(root, "one group");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&["run", "--only", "tests", "--json"], &[]);
    configure("new");
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert!(root.join("new").exists(), "{report}");
    assert!(!root.join("old").exists(), "{report}");
}

#[test]
fn a_run_that_waited_asks_again_if_it_now_needs_a_build_lane() {
    let project = workspace();
    let root = project.dir.path();
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&["run", "alpha.unit", "--json"], &[]);
    write(
        root,
        ".fastgate/languages/rust.yaml",
        "share-builds: true\n",
    );
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_eq!(executions(&project), ["alpha.unit"], "{report}");
    let last = tickets(&project).trim().parse::<u64>().unwrap();
    assert!(last > ticket["seq"].as_u64().unwrap() + 1, "{report}");
}
