//! The form of a target or group name.

use crate::config::de::Sourced;
use crate::select::model::DEFAULT_SET;
use fastgate_diag::{Diagnostic, codes};

/// A check's name: the name of its boundary and its own, with a dot between them, or one word.
pub(super) fn check_target<T>(name: &str, at: &Sourced<T>, faults: &mut Vec<Diagnostic>) {
    for part in name.split('.') {
        check_name(part, at, "target", faults);
    }
}

/// One word of a name: ASCII letters, digits, `-` and `_`, starting with a letter or digit.
pub(super) fn check_name<T>(name: &str, at: &Sourced<T>, what: &str, faults: &mut Vec<Diagnostic>) {
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if first_ok && rest_ok {
        return;
    }
    let why = if name.starts_with('@') {
        format!("names that start with `@` are reserved, such as `{DEFAULT_SET}`")
    } else {
        "use ASCII letters, digits, `-` and `_`, starting with a letter or a digit".to_owned()
    };
    faults.push(at.diagnostic(
        &codes::config::BAD_NAME,
        format!("`{name}` is not a valid {what} name: {why}"),
    ));
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::config::keys::project::NAME_PATTERN;

    #[test]
    fn the_name_pattern_and_the_name_check_agree() {
        let pattern = regex::Regex::new(NAME_PATTERN).expect("pattern");
        let at = Sourced::default_value(());
        for name in [
            "web", "a-b_c", "9x", "", "-a", "@default", "a.b", "a b", "é",
        ] {
            let mut faults = Vec::new();
            check_name(name, &at, "target", &mut faults);
            assert_eq!(pattern.is_match(name), faults.is_empty(), "{name}");
        }
    }
}
