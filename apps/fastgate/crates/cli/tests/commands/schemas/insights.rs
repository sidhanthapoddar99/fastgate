use super::{bundled, check, validator};
use crate::common::{Sample, code};
use fastgate_home::{Area, ProjectId};
use serde_json::{Value, json};
use std::fs;

#[test]
fn machine_status_reports_saved_insights_without_changing_them() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../status/tests/fixtures/status.json"
    )))
    .unwrap();
    let project = &fixture["insights"]["projects"][0];
    let id = ProjectId::explicit(project["project"].as_str().unwrap()).unwrap();
    let sample = Sample::new();
    let dir = Area::Runs
        .path(&sample.home.path().join("fastgate"))
        .join(id.folder_name())
        .join("insights");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v1.json");
    let stored = json!({
        "project": project["project"],
        "snapshot": {
            "read_at_ms": project["read_at_ms"],
            "suggestions": project["suggestions"],
            "new_or_worse": []
        },
        "observations": {"gates": [], "native_units": [], "memory": []}
    })
    .to_string();
    fs::write(&path, &stored).unwrap();

    let (doc, output) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&output), 0);
    let projects = &doc["status"]["insights"]["projects"];
    assert_eq!(projects, &json!([project]));
    assert_eq!(fs::read_to_string(path).unwrap(), stored);
    check(&validator(&bundled("status.json")), &doc, "saved insights");
}

#[test]
fn a_fresh_run_reports_current_output_and_keeps_it_available_on_a_hit() {
    if crate::common::guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"
[project]
show-insights = false
[target.t]
runner = "command"
cache-inputs = "declared"
command = ["/bin/cat", "noise.txt"]
owns = ["noise.txt"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("noise.txt"),
        "output from the test\n".repeat(60_000),
    )
    .unwrap();
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "0")];
    let (doc, out) = sample.json_env(&["run", "t"], &env);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "miss", "{doc}");
    assert_eq!(doc["insights"][0]["code"], "FG6916", "{doc}");
    check(&validator(&bundled("run.json")), &doc, "run with insights");

    let (hit, out) = sample.json_env(&["run", "t"], &env);
    assert_eq!(code(&out), 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");
    assert!(hit.get("insights").is_none());

    let (status, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0);
    assert_eq!(
        status["status"]["insights"]["projects"][0]["suggestions"],
        doc["insights"]
    );
}
