//! JUnit evidence and publication across multiple selected test targets.

use super::{
    Sample, TARGET, assert_read_only_hit, guard_off, run, sample, sealed_pass_keys, settle_inputs,
    store, target_hit, until_hit,
};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::DirBuilderExt;

const JUNIT_SCRATCH: &str = "scratch-runtime";

const JUNIT_TARGET: &str = r#"[target.t]
runner = "command"
junit = true
cache-inputs = "declared"
owns = ["test.xml"]
command = ["/bin/sh", "-c", 'read -r xml < test.xml && printf "%s\n" "$xml" > "$FASTGATE_JUNIT"']
"#;

fn junit_sample(testcase: &str) -> Sample {
    let s = sample(JUNIT_TARGET);
    // The private queue selector is masked. Keep the report's fixture runtime out of the
    // textual prefix of that selector, even though the two directories are siblings.
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(s.home.path().join(JUNIT_SCRATCH))
        .unwrap();
    let report = format!("<testsuite tests=\"1\">{testcase}</testsuite>\n");
    fs::write(s.dir.path().join("test.xml"), report).unwrap();
    s
}

fn junit_run(s: &Sample) -> Value {
    let scratch = s.home.path().join(JUNIT_SCRATCH);
    run(s, &[], &[("FG_TEST_RUNTIME", scratch.to_str().unwrap())], 0)
}

#[test]
fn a_tree_junit_pass_with_known_zero_retries_warms() {
    if guard_off() {
        return;
    }
    let s = junit_sample(
        r#"<testcase name="works" time="0.01"><properties><property name="fastgate.retries" value="0"/></properties></testcase>"#,
    );
    settle_inputs(&s, &[]);
    let first = junit_run(&s);
    assert_eq!(first["targets"][0]["cases"]["passed"], 1, "{first}");
    let hit = until_hit(&s, &[], || junit_run(&s), target_hit);
    assert_eq!(hit["targets"][0]["cases"]["passed"], 1, "{hit}");
    assert_eq!(sealed_pass_keys(&s, &store(&s).unwrap()).len(), 1, "{hit}");
}

#[test]
fn a_tree_junit_pass_without_retry_proof_cannot_be_reused() {
    if guard_off() {
        return;
    }
    let s = junit_sample(r#"<testcase name="works" time="0.01"/>"#);
    settle_inputs(&s, &[]);
    for _ in 0..3 {
        let fresh = junit_run(&s);
        assert_eq!(fresh["targets"][0]["cases"]["passed"], 1, "{fresh}");
        let note = &fresh["cache"][0];
        assert_eq!(note["decision"], "unkeyable", "{fresh}");
        assert!(
            note["why"].as_str().unwrap().contains("zero retries"),
            "{fresh}"
        );
    }
    assert!(store(&s).is_none_or(|store| sealed_pass_keys(&s, &store).is_empty()));
}

#[test]
fn two_independent_tree_targets_share_each_invocations_segment() {
    if guard_off() {
        return;
    }
    let second = r#"[target.u]
runner = "command"
command = ["/bin/sh", "-c", 'read -r input < other.txt && test "$input" = other']
"#;
    let s = sample(&format!("{TARGET}\n{second}"));
    fs::write(s.dir.path().join("other.txt"), "other\n").unwrap();
    settle_inputs(&s, &[]);
    let learned = run(&s, &["u"], &[], 0);
    assert_eq!(learned["cases"]["passed"], 2, "{learned}");
    let tree = store(&s).unwrap();
    assert_eq!(tree.segments().unwrap().len(), 1, "{learned}");
    assert!(sealed_pass_keys(&s, &tree).is_empty(), "{learned}");

    settle_inputs(&s, &[]);
    let published = run(&s, &["u"], &[], 0);
    assert_eq!(published["cases"]["passed"], 2, "{published}");
    let tree = store(&s).unwrap();
    assert_eq!(tree.segments().unwrap().len(), 2, "{published}");
    let passes = sealed_pass_keys(&s, &tree);
    assert_eq!(passes.len(), 2, "{published}");
    assert_ne!(passes[0], passes[1], "{published}");

    settle_inputs(&s, &[]);
    let cached = assert_read_only_hit(&s, || run(&s, &["u"], &[], 0), both_targets_hit);
    assert_eq!(cached["cases"]["passed"], 2, "{cached}");
}

fn both_targets_hit(doc: &Value) -> bool {
    doc["cache"].as_array().is_some_and(|notes| {
        notes.len() == 2
            && ["t", "u"].into_iter().all(|target| {
                notes
                    .iter()
                    .any(|note| note["target"] == target && note["decision"] == "hit")
            })
    })
}
