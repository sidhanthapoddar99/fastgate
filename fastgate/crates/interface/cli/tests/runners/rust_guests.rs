//! Suites can hold every thread of the run and sleep. A few Rust tests then run beside them as guests,
//! at a low priority, and a guest that does not pass runs again on a thread of its own.

use super::rust_pool::{boundary, log, workspace_of};
use crate::common::{fixture, target};

/// The boundary of the Rust tests and of four suites, of which those that run sleep until each file in
/// `waits` is there. They fail without them, so they are red when no Rust test runs beside them.
fn config(waits: &[&str]) -> String {
    let there: Vec<String> = waits.iter().map(|file| format!("[ -e {file} ]")).collect();
    let until = there.join(" && ");
    let suites = SUITES.map(|name| {
        format!(
            "  {name}:\n    type: test\n    parallel: false\n    run: [sh, -c, \
             'n=0; until {until}; do n=$((n+1)); [ $n -lt 1200 ] || exit 1; sleep 0.05; done; \
             touch ended']\n"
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
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(name)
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
    let all = || ["a", "b", "picky", "y", "z"].iter().all(|name| file(name).exists());
    for _ in 0..1200 {
        if guest || all() { return; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("no case ran beside this one");
}
"#;

/// The helpers, for a run that starts at the priority of this process: a guest gives way by ten steps
/// more, and 19 is the lowest there is.
fn helpers() -> String {
    let own = rustix::process::getpriority_process(None).expect("the own priority");
    HELPERS.replace("LOW", &(own + 10).min(19).to_string())
}

/// `picky` fails at a low priority, so it is red as a guest and green on a thread of its own, which it
/// gets once `a` or a suite has ended. The others go on beside the suites meanwhile.
#[test]
fn a_guest_that_does_not_pass_runs_again_on_a_thread_of_its_own() {
    let cases = format!(
        "{}
#[test] fn a() {{ beside(\"a\"); }}
#[test] fn b() {{ beside(\"b\"); }}
#[test] fn picky() {{
    std::fs::write(file(\"picky\"), \"\").unwrap();
    assert!(!low());
}}
#[test] fn y() {{ beside(\"y\"); }}
#[test] fn z() {{ beside(\"z\"); }}
",
        helpers()
    );
    let config = config(&["a", "b", "picky", "y", "z"]);
    let sample = workspace_of(&[("boundaries/rust.yaml", &config)], &[("cases", &cases)]);
    sample.machine("cpu=4");
    let suites = SUITES.map(|name| format!("rust.{name}"));
    let (doc, exit) = fixture::run_json(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &[
            &["run"][..],
            &suites.each_ref().map(String::as_str),
            &["rust.cases", "--json", "--no-fail-fast"],
        ]
        .concat(),
        &[
            crate::common::FIXED_QUEUE,
            crate::common::RUN_MEMORY,
            ("FG_TEST_BUSY_CORES", "0.5 0.5"),
        ],
    );
    let rust = target(&doc, "rust.cases");
    assert_eq!(exit, 0, "{doc}\n{}", log(rust));
    assert_eq!(rust["cases"]["passed"], 5, "{doc}");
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
    assert_eq!(
        cause.matches('`').count(),
        4,
        "the check and one test: {cause}"
    );
}
