use super::run_with_sample_rate;
use crate::common::{Sample, code};
use std::{fs, path::Path};

const PASS: &str = r#"<testsuite><testcase name="example" time="0.01"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>"#;
const FAIL: &str =
    r#"<testsuite><testcase name="example" time="0.01"><failure/></testcase></testsuite>"#;

#[test]
#[ignore = "requires the user systemd manager"]
fn junit_cache_rechecks_the_retained_report_and_report_inputs() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.t]
runner = "command"
junit = true
cache-inputs = "declared"
command = ["/bin/sh", "-c", 'cp test.xml "$FASTGATE_JUNIT" && ! grep -q failure test.xml']
owns = ["test.xml"]
"#,
    )
    .unwrap();
    fs::write(root.join("test.xml"), PASS).unwrap();
    let (prime, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{prime}");
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    let (hit, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");

    let kept = Path::new(prime["run_dir"].as_str().unwrap()).join("t/report.json");
    fs::write(kept, "corrupt").unwrap();
    let (rechecked, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{rechecked}");
    assert_eq!(rechecked["cache"][0]["decision"], "miss", "{rechecked}");

    fs::write(root.join("test.xml"), FAIL).unwrap();
    let (changed, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 1, "{changed}");
    assert_eq!(changed["targets"][0]["status"], "failed", "{changed}");
}
