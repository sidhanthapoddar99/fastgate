//! What a `package.json` and a tsconfig say.

use crate::imports::join;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::imports::js) struct Package {
    pub folder: String,
    pub name: String,
    pub needs: BTreeSet<String>,
    pub entries: Value,
    pub imports: Value,
    /// The package has `exports`, so no other path inside it can be imported.
    pub closed: bool,
}

impl Package {
    pub(super) fn new(folder: &str, json: Value) -> Self {
        let field = |key: &str| json.get(key).cloned().unwrap_or_default();
        let needs = [
            "dependencies",
            "devDependencies",
            "peerDependencies",
            "optionalDependencies",
        ];
        let needs = needs.iter().filter_map(|key| json.get(*key)?.as_object());
        let entries = match field("exports") {
            Value::Null => {
                let main: Vec<Value> = ["main", "module", "browser", "source"].map(field).into();
                serde_json::json!({ ".": main })
            }
            Value::Object(map) if map.keys().any(|key| key.starts_with('.')) => Value::Object(map),
            one => serde_json::json!({ ".": one }),
        };
        Self {
            folder: folder.to_owned(),
            name: field("name").as_str().unwrap_or_default().to_owned(),
            needs: needs.flat_map(|map| map.keys().cloned()).collect(),
            entries,
            imports: field("imports"),
            closed: json.get("exports").is_some(),
        }
    }
}

/// `to` for a text that the pattern fits: the same text, or any text in place of one `*`.
pub(in crate::imports::js) fn matched(pattern: &str, to: &str, text: &str) -> Option<String> {
    let Some((before, after)) = pattern.split_once('*') else {
        return (pattern == text).then(|| to.to_owned());
    };
    let middle = text.strip_prefix(before)?.strip_suffix(after)?;
    Some(to.replace('*', middle))
}

/// Every text in a value. What only a type checker reads names no code.
pub(in crate::imports::js) fn texts(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::String(text) => into.push(text.clone()),
        Value::Array(values) => values.iter().for_each(|value| texts(value, into)),
        Value::Object(map) => {
            map.iter()
                .filter(|(key, _)| *key != "types")
                .for_each(|(_, value)| texts(value, into));
        }
        _ => {}
    }
}

pub(in crate::imports::js) fn aliases_of(
    folder: &str,
    config: &Value,
) -> Option<(String, Vec<(String, String)>)> {
    let options = config.get("compilerOptions")?;
    let base = options.get("baseUrl").and_then(Value::as_str);
    let top = join(folder, base.unwrap_or("."))?;
    let mut patterns = Vec::new();
    for (pattern, places) in options
        .get("paths")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let places = places
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        patterns.extend(places.filter_map(|to| Some((pattern.clone(), join(&top, to)?))));
    }
    if base.is_some() {
        patterns.push(("*".to_owned(), format!("{top}/*")));
    }
    (!patterns.is_empty()).then(|| (folder.to_owned(), patterns))
}

/// Whether a config gives an installed package's name to another file: `name: ...` or `find: "name"`.
pub(in crate::imports::js) fn remaps(config: &str, name: &str) -> bool {
    config.match_indices(name).any(|(at, _)| {
        let (before, after) = (&config[..at], &config[at + name.len()..]);
        let starts = before.ends_with(['"', '\'', '^', '{', ',', ' ', '\n', '\t']);
        let after = after
            .trim_start_matches('$')
            .trim_start_matches(['"', '\'']);
        let before = before.trim_end_matches(['"', '\'', '^', '/']).trim_end();
        starts && (after.trim_start().starts_with(':') || before.ends_with("find:"))
    })
}

/// JSON with the comments and the last commas that config files may hold.
pub(in crate::imports::js) fn relaxed(text: &str) -> Value {
    if let Ok(value) = serde_json::from_str(text) {
        return value;
    }
    let (mut out, mut chars, mut inside) = (String::new(), text.chars().peekable(), false);
    while let Some(c) = chars.next() {
        match (inside, c, chars.peek()) {
            (true, '\\', _) => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            (_, '"', _) => inside = !inside,
            (false, '/', Some('/')) => {
                while chars.next_if(|c| *c != '\n').is_some() {}
                continue;
            }
            (false, '/', Some('*')) => {
                let mut last = ' ';
                while let Some(c) = chars.next().filter(|c| !(last == '*' && *c == '/')) {
                    last = c;
                }
                continue;
            }
            (false, '}' | ']', _) => out.truncate(out.trim_end().trim_end_matches(',').len()),
            _ => {}
        }
        out.push(c);
    }
    serde_json::from_str(&out).unwrap_or_default()
}
