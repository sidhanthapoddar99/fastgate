//! Suites can hold every thread of the run and sleep. A few Rust tests then run beside them as guests,
//! at a low priority, and a guest that does not pass runs again on a thread of its own.

use super::rust_pool::{boundary, log, workspace_of};
use crate::common::{Sample, assert_reused, commit, document, target};
use serde_json::Value;

/// The boundary of the Rust tests and of four suites, of which those that run sleep until each file in
/// `waits` is there. They fail without them, so they are red when no Rust test runs beside them.
fn config(marks: &str, waits: &[&str]) -> String {
    let there: Vec<String> = waits
        .iter()
        .map(|file| format!("[ -e \"{marks}/{file}\" ]"))
        .collect();
    let until = there.join(" && ");
    let suites = SUITES.map(|name| {
        format!(
            "  {name}:\n    type: test\n    parallel: false\n    run: [sh, -c, \
             'n=0; until {until}; do n=$((n+1)); [ $n -lt 1200 ] || exit 1; sleep 0.05; done; \
             touch \"{marks}/ended\"']\n"
        )
    });
    let cases = boundary("cases: { packages: [cases] }");
    format!("{cases}custom:\n{}", suites.concat())
}

const SUITES: [&str; 4] = ["one", "two", "three", "four"];

/// What a case knows of itself: its priority, and whether a suite has ended. The one that got the
/// thread which the suites leave to the Rust tests keeps it until each other case has begun, so those
/// can only be guests.
const HELPERS: &str = r#"
fn file(name: &str) -> std::path::PathBuf {
    std::path::Path::new("MARKS").join(name)
}
fn low() -> bool {
    let me = std::process::id().to_string();
    let ps = std::process::Command::new("ps").args(["-o", "nice=", "-p", &me]).output().unwrap();
    String::from_utf8(ps.stdout).unwrap().trim() == "LOW"
}
fn beside(name: &str) {
    let guest = low();
    assert!(!guest || !file("ended").exists());
    std::fs::write(file(name), "").unwrap();
    let all = || ["a", "b", "c", "d", "picky"].iter().all(|name| file(name).exists());
    for _ in 0..1200 {
        if guest || all() { return; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("no case ran beside this one");
}
"#;

/// The helpers, for a run that starts at the priority of this process: a guest gives way by ten steps
/// more, and 19 is the lowest there is.
fn helpers(marks: &str) -> String {
    let own = rustix::process::getpriority_process(None).expect("the own priority");
    HELPERS
        .replace("LOW", &(own + 10).min(19).to_string())
        .replace("MARKS", marks)
}

fn run(sample: &Sample) -> Value {
    let mut command = sample.kept_command();
    command
        .envs([crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY])
        .env("FG_TEST_BUSY_CORES", "0.5 0.5")
        .arg("run")
        .args(SUITES.map(|name| format!("rust.{name}")))
        .args(["rust.cases", "--json", "--no-fail-fast"]);
    let (doc, exit) = document(&command.output().expect("run"));
    assert_eq!(exit, 0, "{doc}");
    doc
}

/// `picky` fails at a low priority, so it is red as a guest and green on a thread of its own, which it
/// gets once `a` or a suite has ended. It goes last so nothing waits for another guest during retry.
#[test]
fn a_guest_that_does_not_pass_runs_again_on_a_thread_of_its_own() {
    let marks = tempfile::tempdir().unwrap();
    let path = marks.path().to_str().unwrap();
    let cases = format!(
        "{}
#[test] fn a() {{ beside(\"a\"); }}
#[test] fn b() {{ beside(\"b\"); }}
#[test] fn c() {{ beside(\"c\"); }}
#[test] fn d() {{ beside(\"d\"); }}
#[test] fn picky() {{
    std::fs::write(file(\"picky\"), \"\").unwrap();
    assert!(!low());
}}
",
        helpers(path)
    );
    let config = config(path, &["a", "b", "c", "d", "picky"]);
    let sample = workspace_of(&[("boundaries/rust.yaml", &config)], &[("cases", &cases)]);
    sample.write(".gitignore", "/target\n");
    commit(sample.dir.path(), "a workspace");
    sample.machine("cpu=4");
    let first = run(&sample);
    assert_eq!(
        target(&first, "rust.cases")["cases"]["passed"],
        5,
        "{first}"
    );
    warns_about_picky(&first);

    let rust = target(&first, "rust.cases");
    assert!(
        log(rust).contains("runs without extra tests until"),
        "{first}"
    );
    assert_reused(&run(&sample), &["rust.cases"]);
    check_restriction(&sample, &config);
}

fn check_restriction(sample: &Sample, config: &str) {
    let why = || {
        let output = sample
            .kept_command()
            .args(["why", "rust.cases", "--json"])
            .output()
            .unwrap();
        let (doc, status) = document(&output);
        assert_eq!(status, 0, "{doc}");
        doc["own_slots"].clone()
    };
    let note = why();
    let text = note.as_str().unwrap();
    assert!(text.contains("No extra tests"), "{text}");
    assert!(text.contains("ends on"), "{text}");
    let changed = config.replace("packages: [cases]", "packages: [cases], parallel: false");
    sample.config(&[("boundaries/rust.yaml", &changed)]);
    assert_eq!(why(), Value::Null);
}

fn warns_about_picky(doc: &Value) {
    let said = doc["diagnostics"].as_array().expect("the diagnostics");
    let causes: Vec<&str> = (said.iter())
        .filter(|one| one["code"] == "FG6016")
        .map(|one| one["cause"].as_str().expect("a cause"))
        .collect();
    let [cause] = causes.as_slice() else {
        panic!("not one warning: {doc}");
    };
    assert!(
        cause.contains("::picky`") || cause.contains(" picky`"),
        "{cause}"
    );
    assert!(cause.contains("set `at-once` in its service"), "{cause}");
    assert_eq!(cause.matches('`').count(), 6, "{cause}");
}

/// Four ordinary cases wait for the fifth launch. The first fails on its first call and can
/// fail again on either the probe or the fresh run. Count the calls outside the checkout.
fn overlap(command: [&str; 2], fail_on: &[u8], exit: i32, attempts: usize, rounds: usize) {
    let marks = tempfile::tempdir().unwrap();
    let sample = overlapping_cases(marks.path(), fail_on, 0);
    let doc = run_fresh(&sample, command, exit);
    let calls = |name| std::fs::read(marks.path().join(name)).unwrap()[0] as usize;
    assert_eq!((calls("a"), calls("e")), (attempts, rounds), "{doc}");
    if rounds == 2 {
        assert!(doc["diagnostics"].to_string().contains("FG6016"), "{doc}");
    }
}

fn overlapping_cases(marks: &std::path::Path, fail_on: &[u8], wait_ms: u64) -> Sample {
    let cases = format!(
        r#"
fn run(name: &str) -> u8 {{
    marks::mark_and_wait(name, 5);
    let path = std::path::Path::new({:?}).join(name);
    let count = std::fs::read(&path).map_or(1, |v| v[0] + 1);
    if count > 1 {{ std::thread::sleep(std::time::Duration::from_millis({wait_ms})); }}
    std::fs::write(path, [count]).unwrap();
    count
}}
#[test] fn a() {{ assert!(!{fail_on:?}.contains(&run("a"))); }}
#[test] fn b() {{ run("b"); }}
#[test] fn c() {{ run("c"); }}
#[test] fn d() {{ run("d"); }}
#[test] fn e() {{ run("e"); }}
"#,
        marks
    );
    super::rust_pool::workspace("cases: { packages: [cases] }", &[("cases", &cases)])
}

fn run_fresh(sample: &Sample, command: [&str; 2], exit: i32) -> Value {
    sample.write(".gitignore", "/target\n/case-marks\n");
    commit(sample.dir.path(), "a workspace");
    sample.machine("cpu=4");
    let output = sample
        .kept_command()
        .envs([crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY])
        .env("FG_TEST_BUSY_CORES", "0.5 0.5")
        .args(command)
        .args(["--json", "--no-cache"])
        .output()
        .unwrap();
    let (doc, status) = document(&output);
    assert_eq!(status, exit, "{doc}");
    doc
}

#[test]
fn an_ordinary_failure_beside_extra_cases_needs_a_fresh_run_after_recovery() {
    overlap(["run", "rust.cases"], &[1], 0, 3, 2);
    overlap(["run", "rust.cases"], &[1, 3], 1, 3, 2);
}

#[test]
fn a_second_failure_stands_without_another_round() {
    overlap(["run", "rust.cases"], &[1, 2], 1, 2, 1);
}

#[test]
fn an_extra_case_leaves_one_group_receipt_but_a_pass_does_not_restrict_the_next_run() {
    let marks = tempfile::tempdir().unwrap();
    let sample = overlapping_cases(marks.path(), &[], 0);
    let doc = run_fresh(&sample, ["run", "rust.cases"], 0);
    let dir = doc["run_dir"].as_str().unwrap();
    let receipts: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".extra-"))
        .map(|entry| std::fs::read_to_string(entry.path()).unwrap())
        .collect();
    assert_eq!(receipts, ["rust.cases"]);
    let why = sample
        .kept_command()
        .args(["why", "rust.cases", "--json"])
        .output()
        .unwrap();
    let (doc, status) = document(&why);
    assert_eq!(status, 0, "{doc}");
    assert_eq!(doc["own_slots"], Value::Null);
}

/// Leave enough idle time in the repeat to admit a fifth case if the restriction was lost.
#[test]
fn a_read_only_cache_cannot_break_or_widen_the_confirming_round() {
    use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    for command in [["run", "rust.cases"], ["gate", "--all"]] {
        let marks = tempfile::tempdir().unwrap();
        let sample = overlapping_cases(marks.path(), &[1], 750);
        let git = sample.dir.path().join(".git").canonicalize().unwrap();
        let project = ProjectId::from_git_common_dir(&git);
        let home = Home::open(&Located {
            path: sample.home.path().join("fastgate"),
            source: Source::Variable,
        })
        .unwrap();
        let (cache, _) = home.cache_dir(CacheShare::Builds, &project).unwrap();
        fs::set_permissions(&cache, Permissions::from_mode(0o500)).unwrap();
        let doc = run_fresh(&sample, command, 0);
        fs::set_permissions(&cache, Permissions::from_mode(0o700)).unwrap();
        assert!(
            doc["diagnostics"]
                .to_string()
                .contains("could not be saved"),
            "{doc}"
        );
        let tests = if command[0] == "gate" {
            &doc["rungs"][2]["details"]
        } else {
            &doc
        };
        let text = log(target(tests, "rust.cases"));
        assert!(text.contains("5 cases with 4 workers"), "{text}");
        assert_eq!(fs::read(marks.path().join("a")).unwrap(), [3]);
        assert_eq!(fs::read(marks.path().join("e")).unwrap(), [2]);
    }
}

#[test]
fn a_gate_takes_only_the_fresh_result_and_never_repeats_a_real_failure() {
    overlap(["gate", "--all"], &[1], 0, 3, 2);
    overlap(["gate", "--all"], &[1, 3], 1, 3, 2);
    overlap(["gate", "--all"], &[1, 2], 1, 2, 1);
}

/// A first read fills a cold key and fails. Each call records the state it found.
/// A kept service can only start the new run cold if its owner supplied a refresh.
#[test]
fn only_a_fresh_service_exposes_the_first_read_bug_on_repeat() {
    for service in [Service::Background, Service::Refresh, Service::Kept] {
        let fresh = !matches!(service, Service::Kept);
        let marks = tempfile::tempdir().unwrap();
        let root = marks.path();
        let cfg = boundary("cases: { packages: [cases], resources: [local.reader] }");
        let service = reader(root, service);
        let sample = workspace_of(
            &[
                ("boundaries/rust.yaml", &cfg),
                ("resources/local.yaml", &service),
            ],
            &[("cases", READER)],
        );
        let doc = run_fresh(&sample, ["run", "rust.cases"], i32::from(fresh));
        let trace = std::fs::read_to_string(root.join("trace")).unwrap();
        assert_eq!(trace, if fresh { "010" } else { "011" }, "{doc}");
        let warning = doc["diagnostics"].to_string();
        assert!(
            warning.contains("FG6016") && warning.contains("first_read"),
            "{doc}"
        );
    }
}

#[derive(Debug, Clone, Copy)]
enum Service {
    Background,
    Refresh,
    Kept,
}

fn reader(root: &std::path::Path, service: Service) -> String {
    let reset = r#"[sh, -c, 'printf 0 > "$PLACE/key"']"#;
    let setup = match service {
        Service::Background => {
            format!("run:\n      - {reset}\n      - {{ run: [sleep, '600'], background: true }}")
        }
        Service::Refresh => format!("run: {reset}\n    refresh: {reset}"),
        Service::Kept => format!("run: {reset}"),
    };
    format!(
        "services:\n  reader:\n    env: {{ PLACE: '{}' }}\n    export: [PLACE]\n    reads: []\n    {setup}\n    ready: ['true']\n",
        root.display()
    )
}

const READER: &str = r#"
#[test] fn first_read() {
    use std::io::Write;
    marks::mark_and_wait("a", 5);
    let root = std::path::PathBuf::from(std::env::var_os("PLACE").unwrap());
    let old = std::fs::read(root.join("key")).unwrap();
    std::fs::write(root.join("key"), b"1").unwrap();
    let mut trace = std::fs::OpenOptions::new().create(true).append(true).open(root.join("trace")).unwrap();
    trace.write_all(&old).unwrap();
    assert_eq!(old, b"1");
}
#[test] fn b() { marks::mark_and_wait("b", 5); }
#[test] fn c() { marks::mark_and_wait("c", 5); }
#[test] fn d() { marks::mark_and_wait("d", 5); }
#[test] fn e() { marks::mark_and_wait("e", 5); }
"#;
