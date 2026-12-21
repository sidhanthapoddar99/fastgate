//! The controller and its workers need independent, explicit database URLs.
use super::{
    BTreeMap, PASS_ENV_RESERVED, PREFIX, WINDOWS_EXTRA, is_locale_name, is_strict_tool_name,
};

/// The broker may put private connection strings only in a project variable.
/// In particular, never replace the execution path, loader or test tool settings.
pub fn worker_urls_name(name: &str) -> bool {
    let key = name.to_ascii_uppercase();
    resource_output_name(name)
        && key != "DATABASE_URL"
        && !["FG_", "PG"].iter().any(|prefix| key.starts_with(prefix))
}

/// Resource commands may provide a database connection of their own.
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

/// The config loader and broker must both reject overrides of the worker bindings.
pub fn worker_database_env_error(
    env: &BTreeMap<String, String>,
    name: &str,
) -> Option<&'static str> {
    for (key, value) in env {
        if key.eq_ignore_ascii_case(name) {
            return Some("worker-urls-env already appears in the database environment");
        }
        if key
            .get(..2)
            .is_some_and(|start| start.eq_ignore_ascii_case("PG"))
            || key.eq_ignore_ascii_case("DATABASE_URL") && value != "{base-url}"
        {
            return Some("database workers require the base URL without libpq defaults");
        }
    }
    None
}
