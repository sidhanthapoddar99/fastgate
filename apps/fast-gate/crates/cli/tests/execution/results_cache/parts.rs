use super::run_with_sample_rate;
use crate::common::{Sample, code};
use std::fs;

#[test]
#[ignore = "requires the user systemd manager"]
fn parts_cache_requires_a_pass_for_every_part() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(
        root.join("fast-gate.toml"),
        r#"
[target.t]
runner = "parts"
parts = ["one", "two"]
[target.one]
runner = "command"
selection = "opt-in"
cache-inputs = "declared"
junit = true
command = ["/bin/sh", "-c", 'cp one.txt "$FASTGATE_JUNIT"']
owns = ["one.txt"]
[target.two]
runner = "command"
selection = "opt-in"
cache-inputs = "declared"
command = ["/bin/sh", "-c", 'test "$(/usr/bin/cat two.txt)" = green']
owns = ["two.txt"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("one.txt"),
        r#"<testsuite><testcase name="example" time="0.01"/></testsuite>"#,
    )
    .unwrap();
    fs::write(root.join("two.txt"), "green").unwrap();

    let (prime, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{prime}");
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");

    let (hit, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");
    assert_eq!(hit["targets"][0]["parts"][0]["cases"]["passed"], 1, "{hit}");
    assert_eq!(hit["targets"][0]["parts"][1]["cases"]["passed"], 1, "{hit}");

    let (bypassed, out) = fixture.json_env(
        &["run", "--no-cache", "t"],
        &[("FASTGATE_GUARD", "required"), crate::common::LIGHT_JOBS],
    );
    assert_eq!(code(&out), 0, "{bypassed}");
    assert_eq!(bypassed["cache"][0]["decision"], "bypassed", "{bypassed}");

    fs::write(root.join("two.txt"), "red").unwrap();
    let (changed, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 1, "{changed}");
    assert_ne!(changed["cache"][0]["decision"], "hit", "{changed}");
    assert_eq!(
        changed["targets"][0]["parts"][1]["status"], "failed",
        "{changed}"
    );
}
