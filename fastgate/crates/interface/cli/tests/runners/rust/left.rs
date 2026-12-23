//! A case that leaves a process running holds its place until fastgate kills that process, long
//! after the case's own time has ended. Every view names the process and the wait.

use super::{project, run_output};
use crate::common::{LIGHT_JOBS, fixture, stdout};
use serde_json::Value;

const SECRET: &str = "fixture-sentinel-417";
const VARS: [(&str, &str); 2] = [("API_TOKEN", SECRET), ("FG_TEST_SHORT_RETIREMENT", "1")];

#[test]
fn a_report_names_what_a_case_left_running_and_the_wait_for_it() {
    let sample = project(
        r#"
        fn leave() {
            let quiet = std::process::Stdio::null;
            std::process::Command::new("sh")
                .args(["-c", "sleep 600; :", "helper", "fixture-sentinel-417"])
                .stdin(quiet()).stdout(quiet()).stderr(quiet())
                .spawn().unwrap();
        }
        #[test] fn ends_well() {}
        #[test] fn leaves() { leave(); }
        #[test] fn leaves_and_fails() { leave(); panic!("its own fault"); }
        "#,
    );
    let out = run_output(&sample, &VARS);
    let text = stdout(&out);
    let doc: Value = serde_json::from_str(&text).expect("a report");
    assert!(!text.contains(SECRET), "{text}");
    let command = "sh -c sleep 600; : helper [redacted]";
    let failures = doc["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 2, "{doc}");
    for failure in failures {
        let left = &failure["left_running"];
        assert_eq!(left["command"], command, "{failure}");
        let waited = left["waited_ms"].as_u64().expect("a wait");
        assert!((500..60_000).contains(&waited), "{failure}");
        let line = format!("for `{command}`, which the case left running");
        let log = std::fs::read_to_string(failure["log"].as_str().unwrap()).unwrap();
        assert_eq!(log.matches(&line).count(), 2, "{log}");
        assert!(!log.contains(SECRET), "{log}");
    }
    let of = |name: &str| {
        let own = |f: &&Value| f["case"].as_str().is_some_and(|case| case.ends_with(name));
        failures.iter().find(own).expect(name)
    };
    let killed = "the test left processes running and fastgate killed them";
    assert_eq!(of(" leaves")["cause"][0], killed, "{doc}");
    assert_eq!(of("_fails")["cause"][0], "its own fault", "{doc}");

    let words = ["run", "--no-fail-fast", "--no-cache", "rust"];
    let vars = [&[LIGHT_JOBS], &VARS[..]].concat();
    let home = sample.home.path().join("fastgate");
    let told = stdout(&fixture::run(sample.dir.path(), &home, &words, &vars));
    let line = "  fastgate waited ";
    assert_eq!(told.matches(line).count(), 2, "{told}");
    assert!(told.contains(&format!("for `{command}`")), "{told}");
}
