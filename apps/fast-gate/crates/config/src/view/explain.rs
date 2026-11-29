//! `config explain <key>`: what a key does, its type and its default, read from the same JSON
//! Schemas the types generate, so the explanation cannot drift from the parser.

use crate::keys::options::option;
use crate::view::schema;
use fast_gate_diag::{Diagnostic, codes};
use serde::Serialize;
use serde_json::{Map, Value};

/// One key, explained.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Explanation {
    /// The key as asked for, with any target or group name replaced by `<name>`.
    pub key: String,
    /// The files that take it: `fast-gate.toml` (and its includes and extra JSON), the global
    /// `config.toml`, or both.
    pub files: Vec<&'static str>,
    pub description: String,
    /// The kind of value, such as `string`, `array of strings`, `table` or `one of`.
    pub kind: String,
    /// The allowed values when there is a fixed set, each with its meaning when it has one.
    pub allowed: Vec<Allowed>,
    pub default: Option<Value>,
    /// A pattern the value must match, when there is one.
    pub pattern: Option<String>,
    /// The keys inside, for a table.
    pub keys: Vec<String>,
    /// The `FASTGATE_*` variable that sets it, when one does.
    pub env: Option<&'static str>,
    /// The flag that sets it, when one does.
    pub flag: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Allowed {
    pub value: String,
    pub description: Option<String>,
}

/// Explains a dotted key, such as `defaults.tier`, `rule.paths` or `target.<name>.reaches`. A
/// real target name, `*` and `<name>` all stand for any name; `rule[0]` is the same as `rule`.
pub fn explain(key: &str) -> Result<Explanation, Diagnostic> {
    let steps = steps(key).map_err(|why| {
        Diagnostic::error(&codes::config::UNKNOWN_OPTION, why).note(
            "a key is dotted names, such as defaults.tier, rule[0].paths or target.<name>.reaches",
        )
    })?;
    let found: Vec<(&'static str, Found)> = [
        ("fast-gate.toml", schema::project()),
        ("config.toml (global)", schema::global()),
    ]
    .into_iter()
    .filter_map(|(file, root)| Some((file, walk(&root, &steps)?)))
    .collect();
    let Some((_, first)) = found.first() else {
        return Err(Diagnostic::error(
            &codes::config::UNKNOWN_OPTION,
            format!("no config key is called `{key}`"),
        ));
    };
    let dotted = first.key.join(".");
    let opt = option(&dotted);
    Ok(Explanation {
        files: found.iter().map(|(f, _)| *f).collect(),
        description: unwrap(first.description.as_deref().unwrap_or("")),
        kind: first.kind.clone(),
        allowed: first.allowed.clone(),
        default: first.default.clone(),
        pattern: first.pattern.clone(),
        keys: first.keys.clone(),
        env: opt.map(|o| o.env),
        flag: opt.map(|o| o.flag),
        key: dotted,
    })
}

/// Doc comments wrap at 100 columns; an explanation reads as one paragraph.
fn unwrap(text: &str) -> String {
    text.split("\n\n")
        .map(|para| {
            para.split('\n')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The dotted key's parts, with array indexes dropped: `rule[0].paths` is `rule`, `paths`. A
/// part is a bare name of letters, digits, `-`, `_` or a `<name>` or `*` stand-in, or a name in double
/// quotes; each may be followed by whole-number indexes. Anything else is an error, because a
/// key read loosely could explain a key the user did not mean.
fn steps(key: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    let mut rest = key;
    loop {
        let (name, after) = segment(rest).ok_or_else(|| format!("`{key}` is not a dotted key"))?;
        let left = after.len();
        let after = indexes(after).ok_or_else(|| {
            format!("`{key}` has an index that is not a whole number in brackets")
        })?;
        out.push(Step {
            name,
            indexed: after.len() < left,
        });
        match after.strip_prefix('.') {
            Some(next) => rest = next,
            None if after.is_empty() => return Ok(out),
            None => {
                return Err(format!(
                    "`{key}` has `{after}` where a `.` or the end should be"
                ));
            }
        }
    }
}

/// One name at the start of `text`, and the text after it.
fn segment(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let end = quoted.find('"')?;
        let name = &quoted[..end];
        return (!name.is_empty()).then(|| (name.to_owned(), &quoted[end + 1..]));
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '<' | '>' | '*')))
        .unwrap_or(text.len());
    (end > 0).then(|| (text[..end].to_owned(), &text[end..]))
}

/// The text after any `[<digits>]` at its start, or `None` for a malformed index.
fn indexes(mut text: &str) -> Option<&str> {
    while let Some(inner) = text.strip_prefix('[') {
        let end = inner.find(']')?;
        let digits = &inner[..end];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text = &inner[end + 1..];
    }
    Some(text)
}

/// One name of a dotted key, and whether an index follows it.
struct Step {
    name: String,
    indexed: bool,
}

struct Found {
    key: Vec<String>,
    description: Option<String>,
    kind: String,
    allowed: Vec<Allowed>,
    default: Option<Value>,
    pattern: Option<String>,
    keys: Vec<String>,
}

fn walk(root: &Value, steps: &[Step]) -> Option<Found> {
    let defs = root.get("$defs").and_then(Value::as_object);
    let mut here = root;
    let mut key = Vec::new();
    for step in steps {
        let (next, name) = step_into(into_items(resolve(here, defs), defs), &step.name)?;
        // Only a list takes an index: `defaults[0].tier` names no key.
        if step.indexed && resolve(next, defs).get("type") != Some(&Value::from("array")) {
            return None;
        }
        key.push(name);
        here = next;
    }
    let node = resolve(here, defs);
    // A property's own description wins; a name in a table of names takes its type's.
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    Some(Found {
        key,
        description: text(here, "description").or_else(|| text(node, "description")),
        kind: kind(node, defs),
        allowed: allowed(node),
        default: if steps.is_empty() {
            None
        } else {
            here.get("default").cloned()
        },
        pattern: text(node, "pattern"),
        keys: into_items(node, defs)
            .get("properties")
            .and_then(Value::as_object)
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default(),
    })
}

/// One step down: a named property, or any name in a table of names, shown as `<name>`.
fn step_into<'a>(node: &'a Value, step: &str) -> Option<(&'a Value, String)> {
    if let Some(prop) = node.get("properties").and_then(|p| p.get(step)) {
        return Some((prop, step.to_owned()));
    }
    let each = node.get("additionalProperties").filter(|a| a.is_object())?;
    Some((each, "<name>".to_owned()))
}

/// Follows a `$ref` to its definition.
fn resolve<'a>(v: &'a Value, defs: Option<&'a Map<String, Value>>) -> &'a Value {
    match v.get("$ref").and_then(Value::as_str) {
        Some(r) => r
            .strip_prefix("#/$defs/")
            .and_then(|name| defs?.get(name))
            .map_or(v, |d| resolve(d, defs)),
        None => v,
    }
}

/// An array's items, so `rule.paths` reads the `paths` of one rule.
fn into_items<'a>(v: &'a Value, defs: Option<&'a Map<String, Value>>) -> &'a Value {
    match v.get("items") {
        Some(items) if v.get("type") == Some(&Value::from("array")) => resolve(items, defs),
        _ => v,
    }
}

fn kind(v: &Value, defs: Option<&Map<String, Value>>) -> String {
    // A `oneOf` of constants lists the allowed values; a `oneOf` of required keys, as a rule's
    // action has, only says which keys go together, so the value is still a table.
    if v.get("enum").is_some() || !allowed(v).is_empty() {
        return "one of".into();
    }
    match v.get("type").and_then(Value::as_str) {
        Some("array") => {
            let items = v.get("items").map(|i| resolve(i, defs));
            match items.map(|i| kind(i, defs)) {
                Some(k) if k == "table" => "array of tables".into(),
                Some(k) => format!("array of {k}s"),
                None => "array".into(),
            }
        }
        Some("object") if v.get("properties").is_none() => "table of names".into(),
        Some("object") => "table".into(),
        Some(t) => t.into(),
        None => "value".into(),
    }
}

fn allowed(v: &Value) -> Vec<Allowed> {
    if let Some(Value::Array(values)) = v.get("enum") {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(|s| Allowed {
                value: s.into(),
                description: None,
            })
            .collect();
    }
    v.get("oneOf")
        .and_then(Value::as_array)
        .map(|choices| {
            choices
                .iter()
                .filter_map(|c| {
                    Some(Allowed {
                        value: c.get("const")?.as_str()?.into(),
                        description: c.get("description").and_then(Value::as_str).map(unwrap),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_names_its_default_variable_and_flag() {
        let e = explain("defaults.tier").expect("known");
        assert_eq!(e.files, ["fast-gate.toml", "config.toml (global)"]);
        assert_eq!(e.kind, "one of");
        assert_eq!(e.default, Some(Value::from("fast")));
        assert_eq!(e.env, Some("FASTGATE_TIER"));
        assert_eq!(e.flag, Some("--tier"));
        let values: Vec<_> = e.allowed.iter().map(|a| a.value.as_str()).collect();
        assert_eq!(values, ["fast", "heavy"]);
        assert_eq!(
            explain("defaults.budget")
                .expect("known")
                .pattern
                .as_deref(),
            Some(crate::build::duration::PATTERN)
        );
    }

    #[test]
    fn a_malformed_key_is_an_error() {
        for key in [
            "",
            "defaults.",
            ".defaults",
            "defaults..tier",
            "rule[x].paths",
            "rule[].paths",
            "rule[0",
            "rule]0[",
            "defaults.tier!",
            "target.\"t.reaches",
            "defaults tier",
        ] {
            let err = explain(key).expect_err(key);
            assert_eq!(err.code.id, "FG2030", "{key}");
        }
        assert!(explain("target.\"web.app\".reaches").is_ok());
        assert!(explain("rule[12].paths[0]").is_ok());
        // Only a list takes an index.
        for key in ["defaults[0].tier", "defaults.tier[0]", "target[0].t.rung"] {
            assert_eq!(explain(key).expect_err(key).code.id, "FG2030", "{key}");
        }
    }

    #[test]
    fn names_and_indexes_stand_for_any_entry() {
        for key in [
            "target.platform-api.selection",
            "target.*.selection",
            "target.<name>.selection",
        ] {
            let e = explain(key).expect(key);
            assert_eq!(e.key, "target.<name>.selection");
            assert_eq!(e.files, ["fast-gate.toml"]);
            assert_eq!(e.default, Some(Value::from("default")));
            let opt_in = e
                .allowed
                .iter()
                .find(|a| a.value == "opt-in")
                .expect("opt-in");
            assert!(
                opt_in
                    .description
                    .as_deref()
                    .is_some_and(|d| d.contains("Only by name"))
            );
        }
        let paths = explain("rule[3].paths").expect("rule paths");
        assert_eq!(paths.key, "rule.paths");
        assert_eq!(paths.kind, "array of strings");
        assert!(!paths.description.contains('\n'));
        let rule = explain("rule").expect("rule");
        assert_eq!(rule.kind, "array of tables");
        assert!(rule.keys.contains(&"owner".to_owned()));
        assert_eq!(explain("target").expect("target").kind, "table of names");
    }

    #[test]
    fn an_unknown_key_is_its_own_error() {
        assert_eq!(
            explain("defaults.tire").expect_err("unknown").code.id,
            "FG2030"
        );
        assert_eq!(explain("cache").expect_err("not yet").code.id, "FG2030");
    }
}
