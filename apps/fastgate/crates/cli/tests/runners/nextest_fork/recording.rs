use super::{TARGET, project, run_output, run_with};
use serde_json::Value;
use std::{fs, path::Path};

const RECORD: &[(&str, &str)] = &[
    ("FG_RUST_CASE_RECORDING", "1"),
    ("FG_TEST_RUST_CASE_RECEIPT", "1"),
];

#[test]
fn records_case_inputs_and_refuses_another_cases_output_and_an_oversized_log() {
    let sample = project(
        r#"
        use std::{fs, io::Write};
        #[test]
        fn a_reads_first() {
            assert_eq!(fs::read("first.txt").unwrap(), b"first");
            fs::File::create_new("generated.txt").unwrap().write_all(b"peer").unwrap();
        }
        #[test]
        fn b_reads_second() {
            assert_eq!(fs::read("second.txt").unwrap(), b"second");
        }
        #[test]
        fn c_reads_peer() {
            assert_eq!(fs::read("generated.txt").unwrap(), b"peer");
        }
        #[test]
        fn d_overflows() {
            for _ in 0..5500 {
                assert_eq!(fs::read("second.txt").unwrap(), b"second");
            }
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(dir.join("first.txt"), "first").unwrap();
    fs::write(dir.join("second.txt"), "second").unwrap();
    fs::write(dir.join("fastgate.toml"), format!("{TARGET}threads = 1\n")).unwrap();
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "case fixtures"]);

    let doc = run_with(&sample, 0, RECORD);
    assert_eq!(doc["targets"][0]["cases"]["passed"], 4);
    let wire = receipt(&doc);
    let cases = wire["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2, "{wire}");
    assert_case(&cases[0], "a_reads_first", "first.txt", "second.txt");
    assert_case(&cases[1], "b_reads_second", "second.txt", "first.txt");
    assert!(wire["producer"]["questions"].as_array().unwrap().iter().any(|q| {
        q["act"] == "exec"
            && q["path"].as_str().is_some_and(|path| path.contains("/deps/fork_fixture-"))
    }));
}

#[test]
fn recording_preserves_case_timeout_and_leak_attribution() {
    let sample = project(
        r#"
        #[test]
        fn a_times_out() {
            loop { std::thread::park(); }
        }
        #[test]
        fn b_leaks_a_child() {
            std::process::Command::new("/bin/sleep").arg("600").spawn().unwrap();
        }
        #[test]
        fn c_passes() {
            assert_eq!(std::fs::read("fixture.txt").unwrap(), b"fixture");
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(dir.join("fixture.txt"), "fixture").unwrap();
    fs::write(
        dir.join("fastgate.toml"),
        format!("{}threads = 1\n", TARGET.replace("30s", "500ms")),
    )
    .unwrap();
    fs::create_dir(dir.join(".config")).unwrap();
    fs::write(
        dir.join(".config/nextest.toml"),
        "[profile.default]\nleak-timeout = { period = '100ms', result = 'fail' }\n",
    )
    .unwrap();

    let run = |env| -> Value {
        let output = run_output(&sample, env);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|why| {
            panic!("{why}: {}", crate::common::stderr(&output));
        })
    };
    let baseline = run(&[]);
    let recorded = run(RECORD);
    for doc in [&baseline, &recorded] {
        assert_eq!(doc["cases"]["selected"], 3, "{doc}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc}");
        let failed = doc["failures"].as_array().unwrap();
        assert_eq!(failed.len(), 2, "{doc}");
        assert!(failed.iter().any(|row| row["case"] == "fork-fixture a_times_out"
            && row["why"] == "timed_out"));
        let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert!(log.contains("b_leaks_a_child: leaked a descendant or output handle"));
    }
    let wire = receipt(&recorded);
    assert!(wire["cases"].as_array().unwrap().iter().all(|case| {
        case["id"].as_str().unwrap().ends_with("c_passes")
    }));
}

fn receipt(run: &Value) -> Value {
    let path = Path::new(run["targets"][0]["log"].as_str().unwrap());
    let log = fs::read_to_string(path).unwrap();
    let bytes = fs::read(path.with_extension("cases.json"))
        .unwrap_or_else(|why| panic!("missing case evidence: {why}\n{log}"));
    serde_json::from_slice(&bytes).unwrap()
}

fn assert_case(case: &Value, id: &str, own: &str, other: &str) {
    assert!(case["id"].as_str().unwrap().ends_with(id), "{case}");
    let questions = case["observation"]["questions"].as_array().unwrap();
    let read = |name: &str| {
        questions.iter().any(|q| {
            q["act"] == "open"
                && q["path"].as_str().is_some_and(|path| Path::new(path).ends_with(name))
        })
    };
    assert!(read(own));
    assert!(!read(other));
    assert!(
        case["facts"].as_array().unwrap().iter().any(|fact| fact[0] == "NEXTEST_RUN_ID")
    );
}
