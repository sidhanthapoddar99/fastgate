//! The committed schema no longer offers a dropped key, and the sample config sets every key the
//! types allow.

use std::path::Path;

fn committed(name: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../schemas")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    serde_json::from_str(&text).expect("the committed schema is JSON")
}

#[test]
fn the_global_schema_no_longer_offers_the_dropped_sweep_key() {
    let schema = committed("fastgate.global.schema.json");
    let reserve = &schema["$defs"]["Reserve"]["properties"];
    assert!(
        reserve.get("cpu").is_some(),
        "the reserve section is where it was"
    );
    assert!(reserve.get("sweep-all-incremental").is_none());
    assert!(
        schema["properties"]["reserve"]["default"]
            .get("sweep-all-incremental")
            .is_none()
    );
}

/// Every key path a schema allows, with `<name>` for any name and `[]` for any element.
fn schema_keys(v: &serde_json::Value, defs: &serde_json::Value, at: &str, out: &mut Vec<String>) {
    let v = pointed(v);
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

/// A boundary key's own schema, without the word that points it at the boundary's settings file.
fn pointed(v: &serde_json::Value) -> &serde_json::Value {
    let word = |c: &serde_json::Value| {
        matches!(
            c["const"].as_str(),
            Some("fastgate.file" | "fastgate.settings")
        )
    };
    match v["anyOf"].as_array().map(Vec::as_slice) {
        Some([own, other]) if word(other) => own,
        _ => v,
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
                    "target"
                        | "boundary"
                        | "group"
                        | "step"
                        | "external"
                        | "database"
                        | "rust.test.profile.package"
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
fn the_two_samples_set_every_key() {
    let schema = fastgate_workspace::config::schema::project();
    let mut allowed = Vec::new();
    schema_keys(&schema, &schema["$defs"], "", &mut allowed);
    let mut set = Vec::new();
    for text in [
        include_str!("../fixtures/every-key/fastgate.toml"),
        include_str!("../fixtures/suite-keys.toml"),
    ] {
        let sample: toml::Value = toml::from_str(text).expect("TOML");
        toml_keys(&sample, "", false, &mut set);
    }
    assert!(allowed.len() > 25, "the schema walk found only {allowed:?}");
    assert!(
        allowed.contains(&"target.<name>.covered-by".to_owned()),
        "{allowed:?}"
    );
    // Shared settings have the same type on both tables. The samples need only set one copy
    // when the schema of the inherited field is identical to the target field's.
    let shared = |key: &str| {
        let Some(path) = key.strip_prefix("boundary.<name>.") else {
            return false;
        };
        let field = path.split('.').next().expect("a boundary field");
        let inherited = pointed(&schema["$defs"]["BoundaryDef"]["properties"][field]);
        let target = &schema["$defs"]["TargetDef"]["properties"][field];
        !target.is_null() && inherited == target && set.contains(&format!("target.<name>.{path}"))
    };
    let missing: Vec<_> = allowed
        .iter()
        .filter(|k| !set.contains(k) && !shared(k))
        .collect();
    assert!(missing.is_empty(), "the samples do not set {missing:?}");
}

#[test]
fn the_sample_of_every_suite_key_fits_the_schema() {
    let sample = include_str!("../fixtures/suite-keys.toml");
    let sample: toml::Value = toml::from_str(sample).expect("TOML");
    let sample = serde_json::to_value(sample).expect("JSON");
    let schema = fastgate_workspace::config::schema::project();
    let validator = jsonschema::validator_for(&schema).expect("schema");
    assert!(validator.is_valid(&sample));
}
