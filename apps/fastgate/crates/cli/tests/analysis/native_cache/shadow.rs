use super::{decision, fixture, recorded_tsc};
use crate::common::{Sample, code};
use serde_json::Value;
use std::fs;

#[test]
fn existing_cache_hits_verify_the_version_without_tracing() {
    let sample = fixture("");
    let root = sample.dir.path();
    let tool = recorded_tsc().replace(
        "    record_call version versions",
        r#"    if [ -f "$top/.git/tracer-must-be-absent" ]; then
        while read -r field value; do
            case "$field" in TracerPid:*) [ "$value" = 0 ] || exit 18; break;; esac
        done < /proc/self/status
    fi
    record_call version versions"#,
    );
    fs::write(root.join("app/tsc"), tool).unwrap();
    let settings = sample.home.path().join("fastgate/fastgate.toml");
    let content = fs::read_to_string(&settings).unwrap();
    fs::write(settings, format!("{content}\n[cache]\ntree = 'shadow'\n")).unwrap();
    check(&sample);
    let repeated = check(&sample);
    assert_eq!(decision(&repeated, "app-types"), "hit", "{repeated}");
    fs::write(root.join(".git/tracer-must-be-absent"), "").unwrap();
    let hit = check(&sample);
    assert_eq!(decision(&hit, "app-types"), "hit", "{hit}");
}

fn check(sample: &Sample) -> Value {
    let (doc, result) = sample.json_with_closed_inheritance(
        &["typecheck", "--changed", "HEAD^", "app-types"],
        &[("FASTGATE_CACHE_SAMPLE_BPS", "0")],
    );
    assert_eq!(code(&result), 0, "{doc}");
    doc
}
