//! `config explain <key>`: what a key does, its type and its default, read from the same JSON
//! Schemas the types generate, so the explanation cannot drift from the parser.

use super::key_path::{Step, steps};
use crate::config::catalogue::walk::leaves_of;
use crate::config::keys::options::option;
use crate::config::load::{LOCAL_FILE, LayerKind, PROJECT_FILE, roles};
use crate::config::view::schema;
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use serde_json::{Map, Value};

/// One key, explained.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Explanation {
    /// The key as asked for, with any target or group name replaced by `<name>`.
    pub key: String,
    /// The project, checkout-local, or global files that take the key.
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

/// Explains a dotted key, such as `general.tier`, `rule.paths` or `target.<name>.reaches`. A
/// real target name, `*` and `<name>` all stand for any name; `rule[0]` is the same as `rule`.
pub fn explain(key: &str) -> fastgate_diag::Result<Explanation> {
    let lookup = crate::config::load::migrate::canonical_key(key);
    let effective_key = lookup.as_deref().unwrap_or(key);
    let steps = steps(effective_key).map_err(|why| {
        Diagnostic::error(&codes::config::UNKNOWN_OPTION, why).note(
            "a key is dotted names, such as general.tier, rule[0].paths or target.<name>.reaches",
        )
    })?;
    let merged = schema::merged();
    let top = steps.first().map(|step| step.name.as_str());
    let own = schema::OWN_FILES.iter().find(|(key, _)| top == Some(*key));
    // A file that holds one table alone is no layer of settings, so no layer's rule is asked of it.
    let shared = match own {
        Some((_, file)) => (*file, schema::own_files(merged.clone()), None),
        None => (PROJECT_FILE, merged.clone(), Some(LayerKind::Project)),
    };
    let found: Vec<(&'static str, Found)> = [
        shared,
        (LOCAL_FILE, merged, Some(LayerKind::Local)),
        (
            "fastgate.toml (global)",
            schema::global(),
            Some(LayerKind::Global),
        ),
    ]
    .into_iter()
    .filter_map(|(file, root, layer)| {
        let found = walk(&root, &steps)?;
        let taken = layer.is_none_or(|layer| takes(&root, &layer, &found.key));
        taken.then_some((file, found))
    })
    .collect();
    let Some((_, first)) = found.first() else {
        return Err(Diagnostic::error(
            &codes::config::UNKNOWN_OPTION,
            format!("no config key is called `{key}`"),
        )
        .into());
    };
    let dotted = first.key.join(".");
    let opt = option(&dotted);
    // A table of the project and of the machine can hold other keys in each.
    let mut keys: Vec<String> = first.keys.clone();
    for key in found.iter().flat_map(|(_, f)| &f.keys) {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    Ok(Explanation {
        files: found.iter().map(|(file, _)| *file).collect(),
        description: unwrap(first.description.as_deref().unwrap_or("")),
        kind: first.kind.clone(),
        allowed: first.allowed.clone(),
        default: first.default.clone(),
        pattern: first.pattern.clone(),
        keys,
        env: opt.map(|o| o.env),
        flag: opt.map(|o| o.flag),
        key: dotted,
    })
}

/// Whether a load takes `key`, or a key inside it, from a file of this layer, by the load's own rule.
fn takes(root: &Value, layer: &LayerKind, key: &[String]) -> bool {
    let any_name = |_: &[String]| vec!["<name>".to_owned()];
    leaves_of(root, &any_name).iter().any(|leaf| {
        // A leaf can be a list of tables, and `key` a key in one of them.
        let inside = leaf.path.starts_with(key);
        let path = if inside { &leaf.path } else { key };
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        (inside || key.starts_with(&leaf.path)) && roles::refusal(layer, &path).is_none()
    })
}

/// Doc comments wrap at 100 columns; an explanation reads as one paragraph.
pub(in crate::config) fn unwrap(text: &str) -> String {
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
pub(in crate::config) fn resolve<'a>(
    v: &'a Value,
    defs: Option<&'a Map<String, Value>>,
) -> &'a Value {
    match v.get("$ref").and_then(Value::as_str) {
        Some(r) => r
            .strip_prefix("#/$defs/")
            .and_then(|name| defs?.get(name))
            .map_or(v, |d| resolve(d, defs)),
        None => v,
    }
}

/// An array's items, so `rule.paths` reads the `paths` of one rule.
pub(in crate::config) fn into_items<'a>(
    v: &'a Value,
    defs: Option<&'a Map<String, Value>>,
) -> &'a Value {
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

pub(in crate::config) fn allowed(v: &Value) -> Vec<Allowed> {
    let list = |v: &Value, key: &str| match v.get(key) {
        Some(Value::Array(values)) => values.clone(),
        _ => Vec::new(),
    };
    let plain = |v: &Value| {
        let words = list(v, "enum").into_iter().filter_map(|value| {
            Some(Allowed {
                value: value.as_str()?.into(),
                description: None,
            })
        });
        words.collect::<Vec<_>>()
    };
    // A choice is one value with its description, or a list of the values that have none.
    let choices = list(v, "oneOf")
        .into_iter()
        .flat_map(|c| match c.get("const") {
            Some(value) => vec![Allowed {
                value: word(value),
                description: c.get("description").and_then(Value::as_str).map(unwrap),
            }],
            None => plain(&c),
        });
    plain(v).into_iter().chain(choices).collect()
}

/// A constant as a person writes it after `--set`.
fn word(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_takes_a_word_or_a_flag_lists_both() {
        let e = explain("rust.test.share-builds").expect("known");
        assert_eq!((&*e.kind, e.default), ("one of", Some("auto".into())));
        let values: Vec<_> = e.allowed.iter().map(|a| &*a.value).collect();
        assert_eq!(values, ["auto", "true", "false"]);
    }

    #[test]
    fn the_keys_for_vulnerabilities_name_their_files_and_words() {
        let files = |key| explain(key).expect("known").files;
        let whole = explain("vulnerabilities").expect("known");
        assert_eq!(whole.files, ["fastgate.toml", "fastgate.toml (global)"]);
        for key in ["fail-on", "accept", "refresh-days", "npm-malware"] {
            assert!(whole.keys.iter().any(|k| k == key), "{key}");
        }
        assert_eq!(files("vulnerabilities.accept"), ["fastgate.toml"]);
        let global = files("vulnerabilities.enabled");
        assert_eq!(global, ["fastgate.toml (global)"]);
        let words = explain("vulnerabilities.fail-on").expect("known").allowed;
        let words: Vec<_> = words.iter().map(|a| a.value.as_str()).collect();
        assert_eq!(words, ["none", "low", "medium", "high", "critical"]);
    }

    #[test]
    fn an_option_names_its_default_variable_and_flag() {
        let e = explain("defaults.tier").expect("known");
        assert_eq!(
            e.files,
            [
                "fastgate.toml",
                "fastgate.local.toml",
                "fastgate.toml (global)"
            ]
        );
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
            Some(fastgate_base::duration::PATTERN)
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
        for key in [
            "defaults[0].tier",
            "defaults.tier[0]",
            "target[0].t.rung",
            "rule[0][0].paths",
            "target.t.command[0][1]",
        ] {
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
            let files = [".fastgate/boundaries/<name>.toml", "fastgate.local.toml"];
            assert_eq!(e.files, files);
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

    /// Each key is written in each file, and the load says whether the file takes it there.
    #[test]
    fn a_key_names_exactly_the_files_that_the_load_takes_it_in() {
        let any_name = |_: &[String]| vec!["x".to_owned()];
        let roots = [schema::merged(), schema::global()];
        let leaves = roots.iter().flat_map(|root| leaves_of(root, &any_name));
        let keys: std::collections::BTreeSet<Vec<String>> = leaves.map(|leaf| leaf.path).collect();
        let boundary_file = ".fastgate/boundaries/<name>.toml";
        for key in keys {
            // These two are in files of another format.
            if matches!(key[0].as_str(), "resource" | "ignore") {
                continue;
            }
            let mut files = vec![
                "fastgate.toml",
                "fastgate.local.toml",
                "fastgate.toml (global)",
            ];
            if matches!(key[0].as_str(), "boundary" | "target") {
                files.insert(1, boundary_file);
            }
            files.retain(|file| !refused_in(&key, file));
            let dotted = key.join(".");
            assert_eq!(explain(&dotted).expect("known").files, files, "{dotted}");
        }
        for (key, file) in [
            ("ignore", ".fastignore"),
            ("resource", ".fastgate/resources/<name>.yaml"),
            ("target.<name>.resources", boundary_file),
        ] {
            assert_eq!(explain(key).expect("known").files, [file]);
        }
        // A table is in each file that takes one of its keys.
        let gate = explain("gate").expect("known").files;
        assert_eq!(gate, ["fastgate.toml", "fastgate.local.toml"]);
    }

    /// Whether a load says that `file` is no place for `key`, whose names are all `x`.
    fn refused_in(key: &[String], file: &str) -> bool {
        use crate::config::load::{Find, LoadOptions, load};
        let dir = tempfile::tempdir().unwrap();
        let (root, home) = (dir.path().join("project"), dir.path().join("home"));
        std::fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(root.join("fastgate.toml"), "").unwrap();
        let (at, key) = match file {
            "fastgate.toml (global)" => (home.join("fastgate.toml"), key),
            // A boundary's own keys stand at the top of its file.
            ".fastgate/boundaries/<name>.toml" => {
                let own = if key[0] == "boundary" { &key[2..] } else { key };
                (root.join(".fastgate/boundaries/x.toml"), own)
            }
            file => (root.join(file), key),
        };
        std::fs::write(at, format!("{} = false\n", key.join("."))).unwrap();
        let find = Find::File(root.join("fastgate.toml"));
        let options = LoadOptions {
            home: Some(home),
            ..LoadOptions::files_only(find)
        };
        let place = [
            &codes::config::UNKNOWN_KEY,
            &codes::config::NOT_IN_INCLUDE,
            &codes::config::BAD_SET,
            &codes::config::BOUNDARY_FILE,
            &codes::config::OLD_LAYOUT,
        ];
        // `false` is the wrong kind of value for most keys, which is another fault.
        let faults = load(&options).err();
        let mut faults = faults.iter().flatten();
        faults.any(|fault| place.iter().any(|code| code.id == fault.code.id))
    }

    #[test]
    fn an_unknown_key_is_its_own_error() {
        assert_eq!(
            explain("defaults.tire").expect_err("unknown").code.id,
            "FG2030"
        );
        assert_eq!(
            explain("unknown-section")
                .expect_err("unknown top-level key")
                .code
                .id,
            "FG2030"
        );
    }
}
