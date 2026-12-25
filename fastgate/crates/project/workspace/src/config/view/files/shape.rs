//! One key in the schema of a file: what it may hold, in every form in which it can be written.

use super::comment::unwrap;
use crate::config::view::key_path::Step;
use serde::Serialize;
use serde_json::{Map, Value};

pub(in crate::config::view) type Defs<'a> = Option<&'a Map<String, Value>>;

/// One value of a fixed set.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Allowed {
    pub value: String,
    pub description: Option<String>,
}

/// What a schema says about one key.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::config::view) struct Shape {
    /// The comment on the key. A name that its author picked has the one of its kind of thing, or
    /// else the one of the table that it stands in.
    pub(in crate::config::view) comment: String,
    pub(in crate::config::view) kind: String,
    pub(in crate::config::view) allowed: Vec<Allowed>,
    pub(in crate::config::view) default: Option<Value>,
    pub(in crate::config::view) pattern: Option<String>,
    pub(in crate::config::view) keys: Vec<String>,
}

/// How far a key leads into a schema before a name is unknown, and which names stand there.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::config::view) struct Stuck {
    pub(in crate::config::view) depth: usize,
    pub(in crate::config::view) known: Vec<String>,
}

/// The key at `steps` below the top of `schema`.
pub(in crate::config::view) fn find(schema: &Value, steps: &[Step]) -> Result<Shape, Stuck> {
    let defs = schema.get("$defs").and_then(Value::as_object);
    let mut here = schema;
    let mut comment = text(schema, "description");
    for (depth, step) in steps.iter().enumerate() {
        let known = || Stuck {
            depth,
            known: keys(here, defs),
        };
        let next = below(here, defs, &step.name).ok_or_else(known)?;
        // Only a list takes an index: `checks[0].limit` names no key.
        if step.indexed && !forms(next, defs).iter().any(|form| is(form, "array")) {
            return Err(known());
        }
        let own = text(next, "description").or_else(|| text(resolve(next, defs), "description"));
        comment = own.or(comment);
        here = next;
    }
    let forms = forms(here, defs);
    Ok(Shape {
        comment: comment.unwrap_or_default(),
        kind: kind(&forms, defs),
        allowed: forms.iter().flat_map(|form| allowed(form)).collect(),
        default: here.get("default").filter(|_| !steps.is_empty()).cloned(),
        pattern: forms.iter().find_map(|form| text(form, "pattern")),
        keys: keys(here, defs),
    })
}

fn text(node: &Value, key: &str) -> Option<String> {
    node.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn is(node: &Value, kind: &str) -> bool {
    node.get("type").and_then(Value::as_str) == Some(kind)
}

/// Follows a `$ref` to its definition.
fn resolve<'a>(node: &'a Value, defs: Defs<'a>) -> &'a Value {
    let name = node.get("$ref").and_then(Value::as_str);
    let name = name.and_then(|name| name.strip_prefix("#/$defs/"));
    match name.and_then(|name| defs?.get(name)) {
        Some(found) => resolve(found, defs),
        None => node,
    }
}

/// Every form in which the value at `steps` may be written, and the definitions that they name.
pub(in crate::config::view) fn forms_at<'a>(
    schema: &'a Value,
    steps: &[Step],
) -> (Vec<&'a Value>, Defs<'a>) {
    let defs = schema.get("$defs").and_then(Value::as_object);
    let mut steps = steps.iter();
    let node = steps.try_fold(schema, |here, step| below(here, defs, &step.name));
    (node.map_or_else(Vec::new, |node| forms(node, defs)), defs)
}

/// Every form in which a value may be written, such as one word or a list of them.
pub(in crate::config::view) fn forms<'a>(node: &'a Value, defs: Defs<'a>) -> Vec<&'a Value> {
    let node = resolve(node, defs);
    match node.get("anyOf").and_then(Value::as_array) {
        Some(each) if node.get("type").is_none() => {
            each.iter().flat_map(|one| forms(one, defs)).collect()
        }
        _ => vec![node],
    }
}

/// The tables that a value may be, or that may be the items of its list.
fn tables<'a>(node: &'a Value, defs: Defs<'a>) -> Vec<&'a Value> {
    let inner = |form: &'a Value| match form.get("items") {
        Some(items) => tables(items, defs),
        None if is(form, "object") => vec![form],
        None => Vec::new(),
    };
    forms(node, defs).into_iter().flat_map(inner).collect()
}

/// One step down: a key, or any name in a table of names.
fn below<'a>(node: &'a Value, defs: Defs<'a>, name: &str) -> Option<&'a Value> {
    let tables = tables(node, defs);
    let key = |table: &&'a Value| table.get("properties")?.get(name);
    let any = |table: &&'a Value| table.get("additionalProperties").filter(|a| a.is_object());
    let named = tables.iter().find_map(key);
    named.or_else(|| tables.iter().find_map(any))
}

fn keys(node: &Value, defs: Defs<'_>) -> Vec<String> {
    let tables = tables(node, defs).into_iter();
    let keys = tables.filter_map(|table| table.get("properties")?.as_object());
    keys.flat_map(Map::keys).cloned().collect()
}

fn kind(forms: &[&Value], defs: Defs<'_>) -> String {
    let mut kinds: Vec<String> = Vec::new();
    for form in forms {
        let one = kind_of(form, defs);
        if !kinds.contains(&one) {
            kinds.push(one);
        }
    }
    kinds.join(" or ")
}

fn kind_of(form: &Value, defs: Defs<'_>) -> String {
    if !allowed(form).is_empty() {
        return "one of".into();
    }
    // A text that may be written without quotes has more types than one, and is a text first.
    let first = form.get("type").and_then(|one| one.get(0).or(Some(one)));
    match first.and_then(Value::as_str) {
        Some("array") => match form.get("items").map(|items| self::forms(items, defs)) {
            Some(items) => format!("array of {}", plural(&kind(&items, defs))),
            None => "array".into(),
        },
        Some("object") if form.get("properties").is_none() => "table of names".into(),
        Some("object") => "table".into(),
        Some(word) => word.into(),
        None => "value".into(),
    }
}

/// `string` as `strings`, `array of strings` as `arrays of strings`.
fn plural(kind: &str) -> String {
    let one = |kind: &str| match kind.split_once(' ') {
        None => format!("{kind}s"),
        Some(("one", rest)) => format!("one {rest}"),
        Some((first, rest)) => format!("{first}s {rest}"),
    };
    kind.split(" or ").map(one).collect::<Vec<_>>().join(" or ")
}

/// The fixed values of a form, each with its meaning when it has one.
fn allowed(form: &Value) -> Vec<Allowed> {
    let list = |node: &Value, key: &str| match node.get(key) {
        Some(Value::Array(values)) => values.clone(),
        _ => Vec::new(),
    };
    let word = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    let plain = |node: &Value| {
        let words = list(node, "enum").into_iter().map(|value| Allowed {
            value: word(&value),
            description: None,
        });
        words.collect::<Vec<_>>()
    };
    // A choice is one value with its description, or a list of the values that have none.
    let choices = list(form, "oneOf")
        .into_iter()
        .flat_map(|choice| match choice.get("const") {
            Some(value) => vec![Allowed {
                value: word(value),
                description: text(&choice, "description").as_deref().map(unwrap),
            }],
            None => plain(&choice),
        });
    plain(form).into_iter().chain(choices).collect()
}
