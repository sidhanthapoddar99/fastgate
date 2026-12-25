//! What a view hides: the value of a variable whose name marks a secret, and any URL's password.

use crate::config::secret::mask_url_passwords;
use fastgate_base::secret::{MASK, is_secret_name};
use serde_json::Value;

/// Whether `name` in the table `parent` is a variable whose name marks a secret. The table is the
/// `env` of a test or of a command, or the `build-env` of a database.
pub(in crate::config::view) fn is_secret(parent: &str, name: &str) -> bool {
    matches!(parent, "env" | "build-env" | "build_env") && is_secret_name(name)
}

pub(in crate::config::view) fn hide(text: &mut String, secret: bool) {
    *text = match secret {
        true => MASK.to_owned(),
        false => mask_url_passwords(text),
    };
}

/// `value` as a view shows it, when it stands at the key `names`.
pub(in crate::config::view) fn masked(mut value: Value, names: &[&str]) -> Value {
    let (parent, name) = match names {
        [.., parent, name] => (*parent, *name),
        [name] => ("", *name),
        [] => ("", ""),
    };
    hide_in(&mut value, parent, name);
    value
}

fn hide_in(value: &mut Value, parent: &str, name: &str) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                hide_in(inner, name, key);
            }
        }
        Value::Array(items) => {
            for item in items {
                hide_in(item, parent, name);
            }
        }
        Value::String(text) => hide(text, is_secret(parent, name)),
        _ => {}
    }
}
