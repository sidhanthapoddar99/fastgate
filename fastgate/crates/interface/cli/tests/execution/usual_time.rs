//! A run that is under way tells how long it usually takes. A narrowed run, one with `--filter` or
//! `--case`, is held against the runs with the same filter alone.

use super::start_room::{HELD, go, held};
use crate::common::busy::until_beside;
use crate::common::{self, FIXED_QUEUE, Sample, code};
use serde_json::Value;

/// A check that is slow while the file `full` is there, after the recipe [`HELD`].
const ALL: &str = "\
paths: ['**']
custom:
  slow:
    type: test
    run: [sh, -c, 'if [ -e full ]; then sleep 1; fi']
    recipes: [held]
";
/// The row of a run with `args` while it is held, which then runs to its end.
fn row(s: &Sample, args: &[&str]) -> Value {
    for left in ["held", "go"] {
        let _ = std::fs::remove_file(s.dir.path().join(left));
    }
    let (mut run, _) = held(s, args);
    let mut row = Value::Null;
    until_beside(&mut run, "the run tells its check", || {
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
    let s = Sample::with_config(&[HELD, ("boundaries/all.yaml", ALL)]);
    s.write("full", "");
    let full = ["run", "all.slow", "--no-cache"];
    let narrowed = ["run", "all.slow", "--no-cache", "--filter", "low"];
    assert!(row(&s, &full)["usual_ms"].is_null(), "no run before it");
    std::fs::remove_file(s.dir.path().join("full")).expect("the mark");

    let first = row(&s, &narrowed);
    assert_eq!(first["filter"], "--filter low", "{first}");
    assert!(first["usual_ms"].is_null(), "only the whole check: {first}");
    let second = row(&s, &narrowed);
    assert_eq!(second["targets"][0]["tests"], 1, "{second}");
    let whole = row(&s, &full);
    assert!(whole.get("filter").is_none(), "{whole}");
    assert!(
        whole["usual_ms"].as_u64().is_some_and(|ms| ms >= 1_000),
        "the time of the whole check: {whole}"
    );
    // The whole check slept a second longer than the narrowed run.
    let narrowed = second["usual_ms"].as_u64();
    assert!(
        narrowed.is_some() && narrowed < whole["usual_ms"].as_u64(),
        "the time of the same filter: {second}"
    );
}
