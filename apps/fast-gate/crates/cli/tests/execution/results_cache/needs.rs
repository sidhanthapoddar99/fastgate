use super::run_with_sample_rate;
use crate::common::{Sample, code};
use std::fs;

#[test]
#[ignore = "requires the user systemd manager"]
fn dependency_cache_requires_matching_inputs_for_every_prepare_step() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(
        root.join("fast-gate.toml"), r#"
[step.first]
command = ["/bin/sh", "-c", 'cp first.txt "$FASTGATE_RUN_DIR/first"']
inputs = ["first.txt"]

[step.second]
command = ["/bin/sh", "-c", 'cp second.txt "$FASTGATE_RUN_DIR/second"']
inputs = ["second.txt"]

[target.t]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", 'test "$(cat "$FASTGATE_RUN_DIR/first" "$FASTGATE_RUN_DIR/second")" = green']
needs = ["first", "second"]
"#).unwrap();
    fs::write(root.join("first.txt"), "gr").unwrap();
    fs::write(root.join("second.txt"), "een").unwrap();
    let (prime, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{prime}");
    assert_eq!(prime["steps"].as_array().unwrap().len(), 2, "{prime}");
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    let (hit, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");
    assert!(hit["steps"].as_array().unwrap().is_empty(), "{hit}");

    fs::write(root.join("second.txt"), "ay").unwrap();
    let (changed, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 1, "{changed}");
    assert_eq!(changed["steps"].as_array().unwrap().len(), 2, "{changed}");
    assert_eq!(changed["targets"][0]["status"], "failed", "{changed}");
}
