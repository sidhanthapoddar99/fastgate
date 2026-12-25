//! A run that is under way tells how long it usually takes. A narrowed run, one with `--filter` or
//! `--case`, is held against the runs with the same filter alone.

use super::start_room::{go, held};
use crate::common::{self, FIXED_QUEUE, Sample, code};
use fastgate_base::test_wait::until;
use serde_json::Value;

/// The row of a run with `args` while it is held, which then runs to its end.
fn row(s: &Sample, args: &[&str]) -> Value {
    for left in ["held", "go"] {
        let _ = std::fs::remove_file(s.dir.path().join(left));
    }
    let (run, _) = held(s, args);
    let mut row = Value::Null;
    until("the run tells its target", || {
        let (doc, _) = s.json_env(&["status", "--machine"], &[FIXED_QUEUE]);
        common::conforms(s, &["status"], &doc);
        row = doc["status"]["queue"]["running"][0].clone();
        row["targets"].is_array()
    });
    go(s);
    let out = run.wait_with_output().expect("the run ends");
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    row
}

#[test]
fn a_run_with_a_filter_tells_the_usual_time_of_the_same_filter_or_none() {
    let s = Sample::new();
    common::write(s.dir.path(), ".fastgate/fastgate.yaml", "");
    common::write(
        s.dir.path(),
        ".fastgate/recipes/held.yaml",
        "reads: []\nrun: [sh, -c, 'touch held; until [ -e go ]; do sleep 0.02; done']\n",
    );
    common::write(
        s.dir.path(),
        ".fastgate/boundaries/fixture.yaml",
        "paths: ['**']\ncustom:\n  slow:\n    type: test\n    recipes: [held]\n    \
         run: [sh, -c, 'if [ -e full ]; then sleep 1; fi']\n",
    );
    s.write("full", "");
    let full = ["run", "fixture.slow", "--no-cache"];
    let narrowed = ["run", "fixture.slow", "--no-cache", "--filter", "low"];
    assert!(row(&s, &full)["usual_ms"].is_null(), "no run before it");
    std::fs::remove_file(s.dir.path().join("full")).expect("the mark");

    let first = row(&s, &narrowed);
    assert_eq!(first["filter"], "--filter low", "{first}");
    assert!(
        first["usual_ms"].is_null(),
        "only the whole target: {first}"
    );
    let second = row(&s, &narrowed);
    assert_eq!(second["targets"][0]["tests"], 1, "{second}");
    let whole = row(&s, &full);
    assert!(whole.get("filter").is_none(), "{whole}");
    assert!(
        whole["usual_ms"].as_u64().is_some_and(|ms| ms >= 1_000),
        "the time of the whole target: {whole}"
    );
    // The whole target slept a second longer than the narrowed run.
    let narrowed = second["usual_ms"].as_u64();
    assert!(
        narrowed.is_some() && narrowed < whole["usual_ms"].as_u64(),
        "the time of the same filter: {second}"
    );
}
