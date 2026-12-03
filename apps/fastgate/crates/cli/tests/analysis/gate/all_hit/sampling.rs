use super::{ALL, assert_lane, cache, guard_off, project, run_env};
use crate::common::warm::until_hit;
use serde_json::Value;

const SAMPLE_ALL: &[(&str, &str)] = &[("FASTGATE_CACHE_SAMPLE_BPS", "10000")];
const SAMPLED_TEST: &str = "sampled for a rerun of ";

#[test]
fn sampled_native_and_test_tree_passes_run_in_the_lanes() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    // Seed with the same sampling environment that the recipes will validate.
    let gate = || run_env(&sample, ALL, 0, SAMPLE_ALL);
    until_hit(&sample, &[], gate, stored_or_sampled);

    let doc = gate();
    assert_lane(&doc, ["passed"; 4]);
    for (rung, prefix) in [
        (0, "sampled native tree pass from "),
        (1, "sampled native tree pass from "),
        (2, SAMPLED_TEST),
    ] {
        let note = cache(&doc, rung);
        assert_eq!(note["decision"], "miss", "{doc}");
        assert!(note["why"].as_str().unwrap().starts_with(prefix), "{doc}");
    }
}

fn stored_or_sampled(doc: &Value) -> bool {
    (0..2).all(|rung| {
        let why = cache(doc, rung)["why"].as_str().unwrap();
        why.contains(". pass-stored: ") || why.starts_with("sampled native tree pass from ")
    }) && {
        let why = cache(doc, 2)["why"].as_str().unwrap();
        why.contains("The test earned a tree pass") || why.starts_with(SAMPLED_TEST)
    }
}
