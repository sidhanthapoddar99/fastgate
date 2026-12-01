//! The committed JSON Schemas match the ones the types generate. To refresh them after a change
//! to the config types, run `fast-gate config schema > apps/fast-gate/schemas/fast-gate.schema.json`
//! and `fast-gate config schema --global > apps/fast-gate/schemas/global-config.schema.json`,
//! and `fast-gate config schema --fragment > apps/fast-gate/schemas/fast-gate.fragment.schema.json`.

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
fn the_fragment_schema_is_current() {
    assert!(
        committed("fast-gate.fragment.schema.json") == fast_gate_config::schema::fragment(),
        "apps/fast-gate/schemas/fast-gate.fragment.schema.json is stale; regenerate it with `fast-gate config schema --fragment`"
    );
}

#[test]
fn the_global_schema_is_current() {
    assert!(
        committed("global-config.schema.json") == fast_gate_config::schema::global(),
        "apps/fast-gate/schemas/global-config.schema.json is stale; regenerate it with `fast-gate config schema --global`"
    );
}

/// Every key path a schema allows, with `<name>` for any name and `[]` for any element.
fn schema_keys(v: &serde_json::Value, defs: &serde_json::Value, at: &str, out: &mut Vec<String>) {
    let v = match v.get("$ref").and_then(|r| r.as_str()) {
        Some(r) => &defs[r.trim_start_matches("#/$defs/")],
        None => v,
    };
    if let Some(props) = v.get("properties").and_then(|p| p.as_object()) {
        for (k, p) in props {
            let key = if at.is_empty() {
                k.clone()
            } else {
                format!("{at}.{k}")
            };
            out.push(key.clone());
            schema_keys(p, defs, &key, out);
        }
    }
    if let Some(each) = v.get("additionalProperties").filter(|a| a.is_object()) {
        schema_keys(each, defs, &format!("{at}.<name>"), out);
    }
    if let Some(items) = v.get("items") {
        schema_keys(items, defs, &format!("{at}[]"), out);
    }
}

/// Every key path a TOML document sets, named the way [`schema_keys`] names them.
fn toml_keys(v: &toml::Value, at: &str, named: bool, out: &mut Vec<String>) {
    match v {
        toml::Value::Table(t) => {
            for (k, val) in t {
                let part = if named { "<name>" } else { k.as_str() };
                let key = if at.is_empty() {
                    part.to_owned()
                } else {
                    format!("{at}.{part}")
                };
                if !named {
                    out.push(key.clone());
                }
                let has_named_entries = matches!(
                    key.as_str(),
                    "target" | "group" | "step" | "external" | "audit.external" | "database"
                );
                toml_keys(val, &key, has_named_entries, out);
            }
        }
        toml::Value::Array(items) => items
            .iter()
            .for_each(|i| toml_keys(i, &format!("{at}[]"), false, out)),
        _ => {}
    }
}

#[test]
fn the_every_key_sample_sets_every_key() {
    let schema = fast_gate_config::schema::project();
    let mut allowed = Vec::new();
    schema_keys(&schema, &schema["$defs"], "", &mut allowed);
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/every-key/fast-gate.toml");
    let text = std::fs::read_to_string(path).expect("the sample");
    let sample: toml::Value = toml::from_str(&text).expect("TOML");
    let mut set = Vec::new();
    toml_keys(&sample, "", false, &mut set);
    assert!(allowed.len() > 25, "the schema walk found only {allowed:?}");
    assert!(
        allowed.contains(&"target.<name>.covered-by".to_owned()),
        "{allowed:?}"
    );
    let missing: Vec<_> = allowed.iter().filter(|k| !set.contains(k)).collect();
    assert!(
        missing.is_empty(),
        "the every-key sample does not set {missing:?}"
    );
}
