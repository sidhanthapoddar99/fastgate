//! A test that hangs is named while its run goes on, in the run's own output and in the queue, and
//! in the report of a run that is stopped. It is never stopped or failed for it.

use crate::common::{self, FIXED_QUEUE, LIGHT_JOBS, Sample, busy, code, fixture};
use serde_json::Value;
use std::process::Command;

const LIMIT: &str = "with no usual time yet and a limit of 1m00s";

/// One target of two test files, and a command that is a test by itself. Nothing has a history, so
/// a tenth of the limit counts, and ten seconds at least.
fn project() -> Sample {
    let s = Sample::new();
    s.write(
        "fastgate.toml",
        &common::bounded(
            "[target.files]\nrunner = 'command'\ntimeout = '60s'\n\
             per-file = { files = ['*.spec'], command = ['sh', '{file}'] }\n\
             [target.whole]\nrunner = 'command'\ncommand = ['sleep', '300']\n",
        ),
    );
    s.write("hangs.spec", "touch began; sleep 300\n");
    s.write("quick.spec", "exit 0\n");
    common::commit(s.dir.path(), "two test files");
    s
}

/// A crate with one test that hangs. fastgate starts each test of Rust itself.
fn rust_project() -> Sample {
    let s = Sample::new();
    s.write(
        "fastgate.toml",
        &common::bounded("[target.rust]\nrunner = 'rust'\ntimeout = '60s'\n"),
    );
    s.write(
        "Cargo.toml",
        "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    s.write(".gitignore", "/target\n/began\n");
    s.write(
        "src/lib.rs",
        "#[test]\nfn quick() {}\n#[test]\nfn hangs() {\n    \
         std::fs::write(\"began\", \"\").unwrap();\n    \
         std::thread::sleep(std::time::Duration::from_secs(300));\n}\n",
    );
    fixture::lock(s.dir.path(), "fixture");
    common::commit(s.dir.path(), "a crate");
    s
}

/// What the queue says of the `test` that hangs, once it does.
fn told_by_the_queue(s: &Sample, (target, test): (&str, &str)) {
    let mut late = Value::Null;
    busy::until("the queue names the test", || {
        let (doc, out) = s.json_env(&["queue"], &[FIXED_QUEUE]);
        late = doc["queue"]["running"][0]["targets"][0]["late"].clone();
        if late.is_array() {
            assert_eq!(code(&out), 0, "{doc}");
            common::conforms(s, &["queue"], &doc);
        }
        late.is_array()
    });
    assert_eq!(late.as_array().map(Vec::len), Some(1), "{late}");
    assert_eq!(late[0]["test"], test, "{late}");
    assert_eq!(late[0]["cap_ms"], 60_000, "{late}");
    let told = common::stdout(&s.run_env(&["queue"], &[FIXED_QUEUE]));
    let said = format!(", {target}: {test} has run 1");
    assert!(told.contains(&said), "{told}");
}

/// Runs `targets` until the queue names the test that `hangs`, and stops the run. Gives what it
/// printed and the tests that its report says ran until the stop.
fn stopped(s: &Sample, targets: &[&str], hangs: (&str, &str)) -> (String, Vec<String>) {
    let args = [&["run"], targets].concat();
    let mut run = busy::piped(s.kept_command().args(args).envs([FIXED_QUEUE, LIGHT_JOBS]));
    let began = s.dir.path().join("began");
    let mut over = false;
    busy::until("the test runs", || {
        over = run.try_wait().expect("the run").is_some();
        over || began.exists()
    });
    if over {
        let out = run.wait_with_output().expect("what it printed");
        panic!("{}{}", common::stdout(&out), common::stderr(&out));
    }
    told_by_the_queue(s, hangs);
    Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .status()
        .expect("kill runs");
    let out = run.wait_with_output().expect("the run ends");
    let shown = common::stdout(&out);
    assert_eq!(code(&out), 130, "{shown}{}", common::stderr(&out));
    let ran = |line: &str| {
        let test = line.strip_prefix("  = note: ran until the stop: ")?;
        Some(test.to_owned())
    };
    let ran = shown.lines().filter_map(ran).collect();
    (shown, ran)
}

/// A project, the targets of it that run, and the target and the test that hangs.
type Hangs = (
    fn() -> Sample,
    &'static [&'static str],
    (&'static str, &'static str),
);

/// A run of one target has a worker, and one of more has a worker for each and one above them.
#[test]
fn a_test_that_hangs_is_named_by_the_run_the_queue_and_the_report_of_a_stopped_run() {
    let (file, case) = (("files", "hangs.spec"), ("rust", "fixture hangs"));
    let runs: [Hangs; 3] = [
        (project, &["files"], file),
        (project, &["files", "whole"], file),
        (rust_project, &["rust"], case),
    ];
    let ended = std::thread::scope(|scope| {
        runs.map(|(project, targets, hangs)| {
            scope.spawn(move || stopped(&project(), targets, hangs))
        })
        .map(|run| run.join().expect("a stopped run"))
    });
    for ((_, targets, (target, test)), (shown, ran)) in runs.iter().zip(&ended) {
        let said = format!("fastgate run: {target}: {test} has run 1");
        let lines: Vec<_> = shown.lines().filter(|l| l.starts_with(&said)).collect();
        assert_eq!(lines.len(), 1, "once, not each second: {shown}");
        assert!(lines[0].ends_with(LIMIT), "{shown}");
        let begins = format!("{target}: {test}, for 1");
        let named = ran.iter().find(|line| line.starts_with(&begins));
        assert!(named.is_some_and(|line| line.ends_with(LIMIT)), "{shown}");
        assert_eq!(ran.len(), targets.len(), "{shown}");
    }
    let (shown, both) = &ended[1];
    assert!(
        both.iter().any(|l| l.starts_with("whole, for 1")),
        "{shown}"
    );
}
