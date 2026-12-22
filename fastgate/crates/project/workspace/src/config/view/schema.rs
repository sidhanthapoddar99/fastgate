//! JSON Schemas for each config file, so an editor checks the same keys the loader reads. The
//! program carries the schema of the merged project config and the global one, and takes each
//! file's own from the merged one. It does not carry the code that writes them, which is larger. A test generates them from the types again and fails when a file is stale.

#[cfg(test)]
mod generated;

use crate::config::load::FASTIGNORE;
use serde_json::Value;

const MERGED: &str = include_str!("../../../../../../schemas/fastgate.merged.schema.json");
const GLOBAL: &str = include_str!("../../../../../../schemas/fastgate.global.schema.json");

/// The schema of the project's whole config, every file merged: every required key, exactly one
/// action per rule and one edge kind per group. No one file holds all of it.
pub fn merged() -> Value {
    committed(MERGED)
}

/// The schema of `fastgate.toml`: the merged config without what has files of its own.
pub fn project() -> Value {
    project_of(merged())
}

/// The schema of one boundary's file, `.fastgate/boundaries/<name>.toml`.
pub fn boundary() -> Value {
    boundary_of(merged())
}

/// The schema of a part that merges into the project's config, such as an included file,
/// `fastgate.extra.json` or `fastgate.local.toml`, so a key another layer may supply is never
/// required here. A rule and a skipped case are whole in the file that writes them, because they
/// join and never merge, so each keeps every rule of [`merged`]. The extra JSON may name its
/// `$schema`.
pub fn fragment() -> Value {
    part_of(merged())
}

/// The top-level keys of the merged config that `fastgate.toml` does not hold, each with the file
/// that does.
pub(super) const OWN_FILES: [(&str, &str); 4] = [
    ("boundary", ".fastgate/boundaries/<name>.toml"),
    ("target", ".fastgate/boundaries/<name>.toml"),
    ("ignore", FASTIGNORE),
    ("resource", ".fastgate/resources/<name>.yaml"),
];

/// The merged keys as [`OWN_FILES`] hold them: a target's file already says its boundary.
pub(super) fn own_files(mut merged: Value) -> Value {
    take_property(&mut merged["$defs"]["TargetDef"], "boundary");
    merged
}

fn project_of(mut v: Value) -> Value {
    for (key, _) in OWN_FILES {
        take_property(&mut v, key);
    }
    title(
        &mut v,
        "fastgate.toml",
        "`fastgate.toml`, at the project root: the settings of the whole project. The root is the \
         base of every path in it.",
    );
    reachable(&mut v);
    v
}

/// Schema of a single named service file.
pub fn resource() -> Value {
    resource_of(merged())
}

fn resource_of(mut v: Value) -> Value {
    let mut own = v["$defs"]["ResourceDef"].take();
    own["$schema"] = v["$schema"].take();
    own["$defs"] = v["$defs"].take();
    reachable(&mut own);
    own
}

fn boundary_of(mut v: Value) -> Value {
    let named = |v: &Value, name: &str| v["$defs"][name].clone();
    let mut own = named(&v, "BoundaryDef");
    let mut target = v["properties"]["target"].clone();
    target["description"] = Value::from(
        "The targets that test this boundary, by name. Each belongs to it, so none says `boundary`.",
    );
    own["properties"]["target"] = target;
    own["$schema"] = v["$schema"].clone();
    take_property(&mut v["$defs"]["TargetDef"], "boundary");
    own["$defs"] = v["$defs"].take();
    title(
        &mut own,
        "a boundary's file",
        "`.fastgate/boundaries/<name>.toml`: one boundary, named after the file, and the targets \
         that test it. Every path starts at the project root.",
    );
    reachable(&mut own);
    own
}

fn title(v: &mut Value, title: &str, description: &str) {
    v["title"] = Value::from(title);
    v["description"] = Value::from(description);
}

/// Takes the property `key` out of a table's schema, and out of the keys it requires.
fn take_property(table: &mut Value, key: &str) {
    if let Some(props) = table.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove(key);
    }
    let left = table.get_mut("required").and_then(Value::as_array_mut);
    let left = left.map(|required| {
        required.retain(|name| name != key);
        required.len()
    });
    if left == Some(0)
        && let Some(table) = table.as_object_mut()
    {
        table.remove("required");
    }
}

/// Drops each definition that nothing left in the schema refers to.
fn reachable(v: &mut Value) {
    let Some(Value::Object(defs)) = v.as_object_mut().and_then(|top| top.remove("$defs")) else {
        return;
    };
    let mut kept = serde_json::Map::new();
    let mut left = Vec::new();
    refs(v, &mut left);
    while let Some(name) = left.pop() {
        if let Some(def) = defs.get(&name)
            && !kept.contains_key(&name)
        {
            refs(def, &mut left);
            kept.insert(name, def.clone());
        }
    }
    v["$defs"] = Value::Object(kept);
}

/// The name of every definition the value refers to.
fn refs(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            let name = map.get("$ref").and_then(Value::as_str);
            out.extend(name.and_then(|r| Some(r.strip_prefix("#/$defs/")?.to_owned())));
            map.values().for_each(|v| refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

fn remove_resources(v: &mut Value) {
    if let Some(props) = v["properties"].as_object_mut() {
        props.shift_remove("resource");
    }
    if let Some(defs) = v.get_mut("$defs").and_then(Value::as_object_mut) {
        for name in ["BoundaryDef", "TargetDef"] {
            if let Some(props) = defs
                .get_mut(name)
                .and_then(|d| d["properties"].as_object_mut())
            {
                props.shift_remove("resources");
            }
        }
        defs.retain(|name, _| {
            !matches!(
                name.as_str(),
                "ResourceDef" | "ResourceCommand" | "ResourceStart" | "ResourceCache" | "Share"
            )
        });
    }
}

fn part_of(mut v: Value) -> Value {
    remove_resources(&mut v);
    take_property(&mut v, "ignore");
    if let Some(top) = v.as_object_mut() {
        top.remove("required");
        top.remove("allOf");
        top.insert("title".into(), Value::from("fastgate.toml part"));
    }
    if let Some(props) = v.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove("config-dir");
        props.remove("share");
        props.insert(
            "$schema".into(),
            serde_json::json!({"type": "string", "description": "The schema's URL or path, for editors."}),
        );
    }
    if let Some(defs) = v.get_mut("$defs").and_then(Value::as_object_mut) {
        if let Some(general_props) = defs
            .get_mut("GeneralSection")
            .and_then(|d| d.get_mut("properties"))
            .and_then(Value::as_object_mut)
        {
            general_props.remove("min-version");
            general_props.remove("id");
            general_props.remove("include");
        }
        for (name, def) in defs.iter_mut() {
            if name != "RuleDef"
                && name != "SkipDef"
                && name != "AcceptDef"
                && let Some(def) = def.as_object_mut()
            {
                def.remove("required");
                def.remove("allOf");
                at_most_one(def);
            }
        }
    }
    v
}

/// A `oneOf` of required keys says "exactly one of these". A part may leave all of them to
/// another file, but merging never removes a key, so it still may not set two: the `oneOf`
/// becomes "not all of these". A `oneOf` of allowed values stays.
fn at_most_one(def: &mut serde_json::Map<String, Value>) {
    let Some(alts) = def.get("oneOf").and_then(Value::as_array) else {
        return;
    };
    let keys: Option<Vec<Value>> = alts
        .iter()
        .map(
            |a| match a.get("required").and_then(Value::as_array)?.as_slice() {
                [key] => Some(key.clone()),
                _ => None,
            },
        )
        .collect();
    if let Some(keys) = keys {
        def.remove("oneOf");
        def.insert("not".into(), serde_json::json!({ "required": keys }));
    }
}

/// The schema of the global `fastgate.toml`.
pub fn global() -> Value {
    committed(GLOBAL)
}

fn committed(text: &str) -> Value {
    serde_json::from_str(text).expect("a test reads every committed schema as JSON")
}
