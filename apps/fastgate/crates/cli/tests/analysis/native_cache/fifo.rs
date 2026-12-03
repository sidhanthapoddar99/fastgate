use super::{decision, fixture, recorded_tsc, resolution, run};
use crate::common::{
    Sample, code,
    warm::{assert_hit, settle_inputs},
};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::fs;

#[test]
fn an_incidental_fifo_bypasses_a_warm_legacy_pass_before_the_hit() {
    let sample = fixture("");
    let root = sample.dir.path();
    let target = &["app-types"];
    settle_inputs(&sample, &[]);
    assert_eq!(
        decision(&run(&sample, root, "0", 0, target), "app-types"),
        "miss"
    );
    assert_hit(run(&sample, root, "0", 0, target), |doc| {
        decision(doc, "app-types") == "hit"
    });
    let saved = pass_bytes(&sample);
    assert!(saved > 0, "the test needs an existing passing result");
    let previous = resolution::checks(&sample, root);
    let fifo = root.join(".fixture-controls/native-preflight/unrelated-control");
    mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
    for expected in [previous + 1, previous + 2] {
        let checked = run(&sample, root, "0", 0, target);
        assert_eq!(decision(&checked, "app-types"), "bypassed", "{checked}");
        assert_eq!(resolution::checks(&sample, root), expected);
    }
    assert_eq!(pass_bytes(&sample), saved);
}

#[test]
fn a_typechecker_that_cannot_run_under_a_small_grant_saves_no_pass() {
    let sample = fixture("");
    if sample
        .command()
        .get_envs()
        .any(|(key, value)| key == "FASTGATE_GUARD" && value.is_some_and(|value| value == "off"))
    {
        return;
    }
    let root = sample.dir.path();
    let tool = recorded_tsc().replace(
        "    record_call check \"\"",
        "    /usr/bin/python3 -I -S -B -c 'load = b\"x\" * (320 * 1024 * 1024)' || exit 97",
    );
    fs::write(root.join("app/tsc"), tool).unwrap();
    let args = ["typecheck", "--changed", "HEAD^", "app-types"];
    let (failed, output) = sample.json(&args);
    assert_eq!(code(&output), 3, "{failed}");
    assert_eq!(pass_bytes(&sample), 0);
    let (checked, output) = sample.json_env(&args, &[(crate::common::NATIVE_MEMORY, "512")]);
    assert_eq!(code(&output), 0, "{checked}");
    assert_eq!(decision(&checked, "app-types"), "miss", "{checked}");
    assert!(pass_bytes(&sample) > 0);
}

fn pass_bytes(sample: &Sample) -> u64 {
    let (status, output) = sample.json(&["cache", "status", "--project", "native-cache"]);
    assert_eq!(code(&output), 0, "{status}");
    status["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["pass_bytes"].as_u64().unwrap())
        .sum()
}
