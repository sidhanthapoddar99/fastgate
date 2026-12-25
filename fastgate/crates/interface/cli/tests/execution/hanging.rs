//! A test that hangs is named while its run or its gate goes on, in the command's own output and in
//! the queue, and in the report of one that is stopped. It is never stopped or failed for it.

use crate::common::{self, FIXED_QUEUE, LIGHT_JOBS, Sample, busy, code, fixture};
use fastgate_base::test_wait::until;
use serde_json::Value;
use std::process::Command;

const LIMIT: &str = "with no usual time yet and a limit of 1m00s";

/// One target of two test files, and a command that is a test by itself. Nothing has a history, so
/// a tenth of the limit counts, and ten seconds at least.
fn project() -> Sample {
    let api = "\
paths: ['**']
custom:
  files: { type: test, each: ['*.spec'], run: [sh, '{file}'], reads: [], limit: 60s }
  whole: { type: test, run: [sleep, '300'], reads: [] }
";
    let s = Sample::with_config(&[
        ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
        ("boundaries/api.yaml", api),
    ]);
    s.write("hangs.spec", "touch began; sleep 300\n");
    s.write("quick.spec", "exit 0\n");
    common::commit(s.dir.path(), "two test files");
    s
}

/// A crate with one test that hangs. fastgate starts each test of Rust itself.
fn rust_project() -> Sample {
    let api = "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
               limit: 60s\ntest: { unit: {} }\n";
    let s = Sample::with_config(&[("boundaries/api.yaml", api)]);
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
    until("the queue names the test", || {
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

/// Gives fastgate the words `args` until the queue names the test that `hangs`, and stops it. Gives
/// what it printed and the tests that its report says ran until the stop.
fn stopped(s: &Sample, args: &[&str], hangs: (&str, &str)) -> (String, Vec<String>) {
    let mut run = busy::piped(s.kept_command().args(args).envs([FIXED_QUEUE, LIGHT_JOBS]));
    let began = s.dir.path().join("began");
    let mut over = false;
    until("the test runs", || {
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
    let mut shown = common::stdout(&out);
    assert_eq!(code(&out), 130, "{shown}{}", common::stderr(&out));
    if args[0] == "gate" {
        // Its errors stand on stderr.
        shown.push_str(&common::stderr(&out));
    }
    let ran = |line: &str| {
        let test = line.strip_prefix("  = note: ran until the stop: ")?;
        Some(test.to_owned())
    };
    let ran = shown.lines().filter_map(ran).collect();
    (shown, ran)
}

/// A project, the words that run targets of it, and the target and the test that hangs.
type Hangs = (
    fn() -> Sample,
    &'static [&'static str],
    (&'static str, &'static str),
);

/// The lines by which `shown` says what the command `name` does while it goes on.
fn progress<'s>(shown: &'s str, name: &str) -> Vec<&'s str> {
    let begins = format!("fastgate {name}: ");
    let said = |line: &&str| line.starts_with(&begins) || line.starts_with("… ");
    shown.lines().filter(said).collect()
}

/// A run of one target has a worker, and one of more has a worker for each and one above them. A
/// gate has one above those.
#[test]
fn a_test_that_hangs_is_named_by_the_run_the_queue_and_the_report_of_a_stopped_run() {
    let (file, case) = (("api.files", "hangs.spec"), ("api.unit", "fixture hangs"));
    let mut runs: Vec<Hangs> = vec![
        (project, &["run", "api.files"], file),
        (project, &["run", "api.files", "api.whole"], file),
        (rust_project, &["run", "api.unit"], case),
    ];
    if !common::guard_off() {
        runs.push((project, &["gate", "--all"], file));
    }
    let ended: Vec<_> = std::thread::scope(|scope| {
        let started = runs
            .iter()
            .map(|(project, args, hangs)| scope.spawn(move || stopped(&project(), args, *hangs)));
        let started: Vec<_> = started.collect();
        let ended = started.into_iter();
        ended
            .map(|run| run.join().expect("a stopped run"))
            .collect()
    });
    for ((_, args, (target, test)), (shown, ran)) in runs.iter().zip(&ended) {
        let said = format!("fastgate {}: {target}: {test} has run 1", args[0]);
        let lines: Vec<_> = shown.lines().filter(|l| l.starts_with(&said)).collect();
        assert_eq!(lines.len(), 1, "once, not each second: {shown}");
        assert!(lines[0].ends_with(LIMIT), "{shown}");
        let begins = format!("{target}: {test}, for 1");
        let named = ran.iter().find(|line| line.starts_with(&begins));
        assert!(named.is_some_and(|line| line.ends_with(LIMIT)), "{shown}");
        let targets = if args[0] == "gate" { 2 } else { args.len() - 1 };
        assert_eq!(ran.len(), targets, "{shown}");
    }
    for (shown, both) in ended.iter().skip(1).step_by(2) {
        let whole = both.iter().any(|l| l.starts_with("api.whole, for 1"));
        assert!(whole, "{shown}");
    }
    if let Some((gate, _)) = ended.get(3) {
        let of_a_run = progress(&ended[1].0, "run").len();
        let own = progress(gate, "gate");
        assert!(own.len() <= of_a_run, "{own:#?}");
        let begins = "fastgate gate: 2 checks with tests · ";
        assert!(own[0].starts_with(begins), "{own:#?}");
    }
}
