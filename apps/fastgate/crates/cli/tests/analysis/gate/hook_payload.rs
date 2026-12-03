//! The hook's own time, reported beside its log. The lane worker's path is reached here; the
//! scope payload's path has its tests beside its code, because only the supervisor's all-hit gate
//! starts it.

use super::{CONFIG, fixture, gate, git, guard_off};
use std::fs;

#[test]
fn the_check_rung_reports_the_hooks_time_within_its_own() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!("gate-check = [\"sh\", \"-c\", \"sleep 0.3\"]\n{CONFIG}"),
    )
    .unwrap();
    git(
        root,
        &["commit", "-qam", "declare a hook that takes a while"],
    );
    let doc = gate(&sample, &["--changed"], 0);
    let check = &doc["rungs"][3];
    assert_eq!(check["status"], "passed", "{check}");
    assert!(check["details"]["hook_log"].is_string(), "{check}");
    let body = check["details"]["hook_body_ms"]
        .as_u64()
        .expect("hook_body_ms");
    let rung = check["elapsed_ms"].as_u64().unwrap();
    assert!(body >= 300, "{check}");
    assert!(body <= rung, "{check}");
}
