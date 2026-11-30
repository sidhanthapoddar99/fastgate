//! Inspect mypy settings that can introduce side effects or unreported runtime inputs.

use fast_gate_home::regular;
use std::collections::BTreeSet;
use std::path::Path;

const MAX_CONFIG: usize = 4 * 1024 * 1024;

pub(crate) enum MypyFault {
    Report(String),
    Unverified(String),
}

pub(crate) fn check_mypy(root: &Path, configs: &BTreeSet<String>) -> Result<(), MypyFault> {
    for config in configs {
        let path = root.join(config);
        let unreadable =
            || MypyFault::Unverified(format!("`{config}` could not be checked for mypy settings"));
        let bytes = regular::read(&path, MAX_CONFIG).map_err(|_| unreadable())?;
        let Some(bytes) = bytes else { continue };
        let text = std::str::from_utf8(&bytes).map_err(|_| unreadable())?;
        if path.extension().is_some_and(|ext| ext == "toml") {
            let table = toml::from_str::<toml::Table>(text).map_err(|_| unreadable())?;
            if let Some(mypy) = table
                .get("tool")
                .and_then(|t| t.get("mypy"))
                .and_then(toml::Value::as_table)
            {
                inspect(config, mypy.keys().map(String::as_str))?;
            }
        } else {
            inspect(config, ini_keys(text))?;
        }
    }
    Ok(())
}

fn inspect<'a>(config: &str, keys: impl IntoIterator<Item = &'a str>) -> Result<(), MypyFault> {
    for key in keys {
        if key.eq_ignore_ascii_case("plugins") {
            return Err(MypyFault::Unverified(format!(
                "`{config}` configures mypy plugins whose runtime inputs cannot be verified"
            )));
        }
        if report_key(&key.to_ascii_lowercase()) {
            return Err(MypyFault::Report(format!(
                "`{config}` configures a mypy report output"
            )));
        }
    }
    Ok(())
}

fn ini_keys(text: &str) -> impl Iterator<Item = &str> {
    // ConfigParser accepts indented assignments and default values inherited by [mypy].
    // Watch all assignments since a plugin can read and import files outside the source graph.
    text.lines().map(str::trim).filter_map(|line| {
        if line.starts_with(['[', '#', ';']) {
            return None;
        }
        line.split_once(['=', ':']).map(|(key, _)| key.trim())
    })
}

fn report_key(key: &str) -> bool {
    key.ends_with("_report") || matches!(key, "timing_stats" | "line_checking_stats")
}
