//! Which variables a service's command may set for the tests.
use super::{PASS_ENV_RESERVED, PREFIX, WINDOWS_EXTRA, is_locale_name, is_strict_tool_name};

/// Whether a service's command may set `name` for a test: a plain name that replaces neither the
/// search path nor what the loader, Git, the language or fastgate itself reads.
pub fn resource_output_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return false;
    }
    let key = name.to_ascii_uppercase();
    !is_strict_tool_name(&key)
        && !WINDOWS_EXTRA.contains(&key.as_str())
        && !is_locale_name(&key)
        && !PASS_ENV_RESERVED.contains(&key.as_str())
        && !matches!(key.as_str(), "VIRTUAL_ENV" | "BASH_ENV" | "ENV")
        && ![PREFIX, "GIT_", "LD_", "DYLD_", "PYTHON", "PYTEST_"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
}
