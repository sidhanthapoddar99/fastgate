//! The config part of a report: every key that is set, and a value only where it cannot be a
//! credential. A command line, a path or a variable can hold a token or a client's name, and no
//! rule finds those reliably, so their values stay out and only their shape is shown.

use crate::frame::spec::Failure;
use fastgate_workspace::config::Loaded;
use serde_json::Value;
use std::fmt::Write;

/// The keys whose plain word values are shown: fastgate's own settings, not the project's text.
const SHOWN: &[&str] = &[
    "language",
    "type",
    "when",
    "refresh",
    "reuse",
    "limit",
    "case-limit",
    "memory",
    "memory-floor",
    "disk-floor",
    "cpu",
    "budget",
    "theme",
    // The words of the older form.
    "runner",
    "tier",
    "selection",
    "cache-inputs",
    "timeout",
    "threads",
    "reserve",
    "ram-budget",
];

/// The set values, or the config's errors when it did not load.
pub(super) fn text(loaded: &Result<Loaded, Failure>) -> String {
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(Failure(errors)) => {
            let mut text = String::from("The config could not be read:\n");
            for e in errors {
                let _ = writeln!(text, "{} {}", e.code.id, super::run::first_line(&e.cause));
            }
            return text;
        }
    };
    let mut text = String::new();
    for row in fastgate_workspace::config::show::set_values(loaded) {
        let _ = writeln!(text, "{} = {}", row.key, shown(&row.key, &row.value));
    }
    if text.is_empty() {
        text.push_str("(nothing set)\n");
    }
    text
}

/// How each kind a view leaves out ends, such as `(text, left out)`.
const LEFT_OUT: &str = ", left out)";

/// Whether `text` opens with one of the asides [`shown`] writes in place of a value: `(text, left
/// out)`, `(<n> values, left out)` or `(a table, left out)`, so the scrubber never cuts one as a
/// value and takes nothing else for one.
pub(crate) fn opens_with_aside(text: &str) -> bool {
    let Some(inside) = text.strip_prefix('(') else {
        return false;
    };
    let Some(at) = inside.find(LEFT_OUT) else {
        return false;
    };
    let kind = &inside[..at];
    let values = kind
        .strip_suffix(" values")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    kind == "text" || kind == "a table" || values
}

/// A number or a yes or no as it is; a plain word under one of [`SHOWN`]'s keys as it is; any
/// other value as its kind only.
pub(crate) fn shown(key: &str, value: &Value) -> String {
    let leaf = key.rsplit('.').next().unwrap_or(key);
    match value {
        Value::Bool(_) | Value::Number(_) | Value::Null => value.to_string(),
        Value::String(text) if SHOWN.contains(&leaf) && plain(text) => value.to_string(),
        Value::String(_) => format!("(text{LEFT_OUT}"),
        Value::Array(items) => format!("({} values{LEFT_OUT}", items.len()),
        Value::Object(_) => format!("(a table{LEFT_OUT}"),
    }
}

/// A short word of letters, digits and `.%:+-`, as a runner's name or an amount is.
fn plain(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".%:+-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::shown;
    use serde_json::json;

    #[test]
    fn only_plain_settings_show_their_value() {
        assert_eq!(shown("target.t.runner", &json!("command")), "\"command\"");
        assert_eq!(shown("target.t.budget", &json!("45s")), "\"45s\"");
        assert_eq!(shown("target.t.threads", &json!(2)), "2");
        assert_eq!(shown("api.unit.when", &json!("asked")), "\"asked\"");
        assert_eq!(shown("checks.case-limit", &json!("45s")), "\"45s\"");
        assert_eq!(
            shown("target.t.command[0]", &json!("curl")),
            "(text, left out)"
        );
        assert_eq!(
            shown("target.t.runner", &json!("sh -c x")),
            "(text, left out)"
        );
        assert_eq!(
            shown("target.t.reads", &json!(["a", "b"])),
            "(2 values, left out)"
        );
    }
}
