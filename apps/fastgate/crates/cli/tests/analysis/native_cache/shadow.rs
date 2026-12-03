use super::{configure, decision, resolution};
use crate::common::{Sample, code, fx_shadow};
use serde_json::Value;

#[test]
fn a_legacy_typecheck_hit_does_not_choose_the_shadow_verdict() {
    let sample = configure(Sample::in_target_dir(), "");
    let root = sample.dir.path();
    check(&sample);
    let repeated = check(&sample);
    assert_eq!(decision(&repeated, "app-types"), "hit", "{repeated}");
    let checks = resolution::checks(&sample, root);
    fx_shadow::enable(&sample);
    let shadow = check(&sample);
    assert_eq!(decision(&shadow, "app-types"), "miss", "{shadow}");
    assert_eq!(resolution::checks(&sample, root), checks + 1);
}

fn check(sample: &Sample) -> Value {
    let (doc, result) = sample.json_with_closed_inheritance(
        &["typecheck", "--changed", "HEAD^", "app-types"],
        &[("FASTGATE_CACHE_SAMPLE_BPS", "0")],
    );
    assert_eq!(code(&result), 0, "{doc}");
    doc
}
