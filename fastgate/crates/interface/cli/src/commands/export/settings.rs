//! A settings file as the export holds it: each key that is set, and a value only where it cannot
//! be a credential, by the rule a report's config part follows. A file that cannot be read as
//! YAML, TOML or JSON shows nothing, because no part of it can be told safe.

use crate::commands::report::config::shown;
use fastgate_workspace::config::plain::yaml_values;
use serde_json::Value;
use std::fmt::Write;
use std::path::Path;

/// Every key `bytes` sets, one per line, as `key = value`, or `None` when it cannot be read.
pub(super) fn rendered(name: &str, bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let value: Value = match Path::new(name).extension()?.to_str()? {
        "json" => serde_json::from_str(text).ok()?,
        "yaml" => yaml_values(text)?,
        _ => serde_json::to_value(toml::from_str::<toml::Table>(text).ok()?).ok()?,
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
        Value::Array(items) if prefix.is_empty() && !items.is_empty() => {
            let _ = writeln!(out, "{}", shown(prefix, value));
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
    }

    #[test]
    fn a_yaml_file_shows_its_keys_and_only_plain_values() {
        let text = rendered(
            "boundaries/api.yaml",
            b"paths: ['api/**']\nenv: { API_TOKEN: abc }\ntest:\n  unit:\n    case-limit: 45s\n    \
              parallel: false\n    when: asked\n",
        );
        assert_eq!(
            text.expect("read"),
            "env.API_TOKEN = (text, left out)\n\
             paths = (1 values, left out)\n\
             test.unit.case-limit = \"45s\"\n\
             test.unit.parallel = false\n\
             test.unit.when = \"asked\"\n"
        );
        let skipped = rendered("skip.yaml", b"- test: a\n- test: b\n");
        assert_eq!(skipped.expect("read"), "(2 values, left out)\n");
        assert!(rendered("fastgate.yaml", b"checks: [").is_none());
    }

    #[test]
    fn a_json_file_with_a_comment_shows_nothing() {
        assert!(rendered("x.json", b"{\"a\": // no\n 1}").is_none());
    }
}
