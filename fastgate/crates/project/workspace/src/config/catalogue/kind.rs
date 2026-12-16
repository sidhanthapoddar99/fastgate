//! What a key's schema lets it hold: the kind a person edits, and the TOML value a typed value
//! becomes when it is saved.

use super::{Kind, Value};
use crate::config::view::explain::{resolve, unwrap};
use serde_json::{Map, Value as Json};

type Defs<'a> = Option<&'a Map<String, Json>>;

/// One thing a key may hold: a fixed value with what it means, or a type.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Alt {
    Const(Json, String),
    Type(String, Json),
}

/// Everything `node` lets a key hold, with `anyOf`, `oneOf`, `enum` and a list of types taken
/// apart; `null` is left out, because a person removes a key rather than writing nothing.
pub(super) fn alternatives(node: &Json, defs: Defs<'_>) -> Vec<Alt> {
    let node = resolve(node, defs);
    let said = |v: &Json| v.get("description").and_then(Json::as_str).map(unwrap);
    if let Some(Json::Array(values)) = node.get("enum") {
        return values
            .iter()
            .map(|v| Alt::Const(v.clone(), String::new()))
            .collect();
    }
    if let Some(value) = node.get("const") {
        return vec![Alt::Const(value.clone(), said(node).unwrap_or_default())];
    }
    for list in ["anyOf", "oneOf"] {
        if let Some(Json::Array(each)) = node.get(list) {
            return each.iter().flat_map(|a| alternatives(a, defs)).collect();
        }
    }
    let types: Vec<&str> = match node.get("type") {
        Some(Json::String(one)) => vec![one.as_str()],
        Some(Json::Array(many)) => many.iter().filter_map(Json::as_str).collect(),
        _ => Vec::new(),
    };
    let real = types.into_iter().filter(|t| *t != "null");
    real.map(|t| Alt::Type(t.to_owned(), node.clone()))
        .collect()
}

/// The kind a person edits a key of these alternatives as.
pub(super) fn kind(alts: &[Alt], defs: Defs<'_>) -> Kind {
    let consts: Vec<(String, String)> = alts
        .iter()
        .filter_map(|a| match a {
            Alt::Const(v, says) => Some((word(v), says.clone())),
            Alt::Type(..) => None,
        })
        .collect();
    let types: Vec<(&str, &Json)> = alts
        .iter()
        .filter_map(|a| match a {
            Alt::Type(t, node) => Some((t.as_str(), node)),
            Alt::Const(..) => None,
        })
        .collect();
    match types.as_slice() {
        [] if !consts.is_empty() => Kind::OneOf(consts),
        [("boolean", _)] if consts.is_empty() => Kind::Flag,
        [("boolean", _)] => Kind::OneOf(with_flags(consts)),
        [(_, _)] if !consts.is_empty() => Kind::Text {
            pattern: None,
            example: consts.first().map(|c| c.0.clone()),
        },
        [("integer", node)] => Kind::Number {
            min: node.get("minimum").and_then(Json::as_i64),
            max: node.get("maximum").and_then(Json::as_i64),
        },
        [("string", node)] => text(node),
        [("array", node)] if strings(node, defs) => Kind::List,
        _ => Kind::Other,
    }
}

fn with_flags(mut consts: Vec<(String, String)>) -> Vec<(String, String)> {
    for flag in ["true", "false"] {
        if !consts.iter().any(|c| c.0 == flag) {
            consts.push((flag.to_owned(), String::new()));
        }
    }
    consts
}

/// Free text, with an example when its pattern is one of the shared ones.
fn text(node: &Json) -> Kind {
    let pattern = node
        .get("pattern")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let example = pattern.as_deref().and_then(example);
    Kind::Text { pattern, example }
}

/// One value the shared patterns take, so the editor can show a person what to write.
fn example(pattern: &str) -> Option<String> {
    let known = [
        (fastgate_base::duration::PATTERN, "90s"),
        (fastgate_base::amount::THREADS_PATTERN, "75%"),
        (fastgate_base::amount::MEMORY_PATTERN, "8GiB"),
        (fastgate_base::version::VERSION_PATTERN, "0.3.0"),
    ];
    let found = known.iter().find(|(p, _)| *p == pattern);
    found.map(|(_, e)| (*e).to_owned())
}

fn strings(node: &Json, defs: Defs<'_>) -> bool {
    let items = node.get("items").map(|i| resolve(i, defs));
    items.and_then(|i| i.get("type")) == Some(&Json::from("string"))
}

/// A constant as a person writes it: a string bare, anything else as JSON writes it.
pub(super) fn word(value: &Json) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// The TOML value `value` is written as for a key of these alternatives, or why it does not fit.
pub(super) fn fit(value: &Value, alts: &[Alt]) -> Result<toml_edit::Value, String> {
    let takes = |t: &str| alts.iter().any(|a| matches!(a, Alt::Type(k, _) if k == t));
    let fitted = match value {
        Value::Flag(on) if takes("boolean") || constant(alts, &Json::Bool(*on)) => {
            Some(Json::Bool(*on))
        }
        Value::Number(n) if takes("integer") => Some(Json::from(*n)),
        Value::Text(text) => from_text(text, alts, &takes),
        Value::List(items) if takes("array") => Some(Json::from(items.clone())),
        _ => None,
    };
    let fitted = fitted.ok_or_else(|| refused(value, alts))?;
    toml_value(&fitted).ok_or_else(|| "this value cannot be written in TOML".to_owned())
}

fn constant(alts: &[Alt], value: &Json) -> bool {
    alts.iter()
        .any(|a| matches!(a, Alt::Const(c, _) if c == value))
}

/// A word that names a constant is that constant, whatever its type; else a whole number or
/// `true`/`false` where the key takes one; else text where it takes text.
fn from_text(text: &str, alts: &[Alt], takes: &dyn Fn(&str) -> bool) -> Option<Json> {
    let named = alts.iter().find_map(|a| match a {
        Alt::Const(c, _) if word(c) == text => Some(c.clone()),
        _ => None,
    });
    let number = text.parse::<i64>().ok().filter(|_| takes("integer"));
    let flag = text.parse::<bool>().ok().filter(|_| takes("boolean"));
    named
        .or(number.map(Json::from))
        .or(flag.map(Json::Bool))
        .or_else(|| takes("string").then(|| Json::from(text)))
}

fn refused(value: &Value, alts: &[Alt]) -> String {
    let words: Vec<String> = alts
        .iter()
        .map(|a| match a {
            Alt::Const(c, _) => format!("`{}`", word(c)),
            Alt::Type(t, _) => format!("a {t}"),
        })
        .collect();
    let given = match value {
        Value::Flag(_) => "true or false",
        Value::Number(_) => "a number",
        Value::Text(_) => "this text",
        Value::List(_) => "a list",
    };
    format!("it takes {}, not {given}", words.join(" or "))
}

/// A JSON value as a TOML value; `None` for `null`, which TOML has no word for.
pub(super) fn toml_value(value: &Json) -> Option<toml_edit::Value> {
    Some(match value {
        Json::Null => return None,
        Json::Bool(on) => (*on).into(),
        Json::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64()?.into(),
        },
        Json::String(s) => s.as_str().into(),
        Json::Array(items) => {
            let items: Option<Vec<toml_edit::Value>> = items.iter().map(toml_value).collect();
            toml_edit::Value::Array(items?.into_iter().collect())
        }
        Json::Object(map) => {
            let mut table = toml_edit::InlineTable::new();
            for (k, v) in map {
                table.insert(k, toml_value(v)?);
            }
            toml_edit::Value::InlineTable(table)
        }
    })
}

/// A JSON value as TOML writes it on one line.
pub(super) fn toml_text(value: &Json) -> String {
    toml_value(value).map_or_else(String::new, |v| v.to_string().trim().to_owned())
}
