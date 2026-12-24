//! A settings file as the export holds it: each key that is set, and a value only where it cannot
//! be a credential, by the rule a report's config part follows. A file that cannot be read as
//! TOML or JSON shows nothing, because no part of it can be told safe.

use crate::commands::report::config::shown;
use serde_json::Value;
use std::fmt::Write;

/// Every key `bytes` sets, one per line, as `key = value`, or `None` when it cannot be read.
pub(super) fn rendered(name: &str, bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let value: Value = if name.ends_with(".json") {
        serde_json::from_str(text).ok()?
    } else {
        serde_json::to_value(toml::from_str::<toml::Table>(text).ok()?).ok()?
    };
    let mut out = String::new();
    keys("", &value, &mut out);
    if out.is_empty() {
        out.push_str("(nothing set)\n");
    }
    Some(out)
}

/// Each leaf under `prefix`: a table's keys joined with dots, a list or a scalar as one line.
fn keys(prefix: &str, value: &Value, out: &mut String) {
    match value {
        Value::Object(table) if !table.is_empty() => {
            // In name order whatever order the file wrote them in, so two exports compare.
            let mut sorted: Vec<_> = table.iter().collect();
            sorted.sort_by_key(|(key, _)| *key);
            for (key, inner) in sorted {
                let key = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                keys(&key, inner, out);
            }
        }
        _ if prefix.is_empty() => {}
        _ => {
            let _ = writeln!(out, "{prefix} = {}", shown(prefix, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rendered;

    #[test]
    fn a_settings_file_shows_its_keys_and_only_plain_values() {
        let text = rendered(
            "fastgate.toml",
            b"[target.t]\nrunner = 'command'\ncommand = ['curl', '-H', 'x']\nparallel = true\n\
              [boundary.b.env]\nAPI_TOKEN = 'abc'\n",
        )
        .expect("read");
        assert_eq!(
            text,
            "boundary.b.env.API_TOKEN = (text, left out)\n\
             target.t.command = (3 values, left out)\n\
             target.t.parallel = true\n\
             target.t.runner = \"command\"\n"
        );
        assert!(rendered("tui.toml", b"theme = = 1").is_none());
        assert!(rendered("x.json", b"{\"a\": // no\n 1}").is_none());
    }
}
