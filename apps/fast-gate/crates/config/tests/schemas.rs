//! The committed JSON Schemas match the ones the types generate. To refresh them after a change
//! to the config types, run `fast-gate config schema > apps/fast-gate/schemas/fast-gate.schema.json`
//! and `fast-gate config schema --global > apps/fast-gate/schemas/global-config.schema.json`.

use std::path::Path;

fn committed(name: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    serde_json::from_str(&text).expect("the committed schema is JSON")
}

#[test]
fn the_project_schema_is_current() {
    assert!(
        committed("fast-gate.schema.json") == fast_gate_config::schema::project(),
        "apps/fast-gate/schemas/fast-gate.schema.json is stale; regenerate it with `fast-gate config schema`"
    );
}

#[test]
fn the_global_schema_is_current() {
    assert!(
        committed("global-config.schema.json") == fast_gate_config::schema::global(),
        "apps/fast-gate/schemas/global-config.schema.json is stale; regenerate it with `fast-gate config schema --global`"
    );
}
