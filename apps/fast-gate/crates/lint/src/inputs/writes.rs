//! Refuse mypy's report destinations from its configuration before launching it.

use fast_gate_home::regular;
use std::collections::BTreeSet;
use std::path::Path;

const MAX_CONFIG: usize = 4 * 1024 * 1024;

pub fn check_mypy(root: &Path, configs: &BTreeSet<String>) -> Result<(), String> {
    for config in configs {
        let path = root.join(config);
        let bytes = regular::read(&path, MAX_CONFIG)
            .map_err(|_| format!("`{config}` could not be checked for report settings"))?;
        let Some(bytes) = bytes else { continue };
        let text =
            std::str::from_utf8(&bytes).map_err(|_| format!("`{config}` is not a UTF-8 config"))?;
        let writes = if path.extension().is_some_and(|ext| ext == "toml") {
            toml_writes(text)
        } else {
            ini_writes(text)
        };
        if writes {
            return Err(format!("`{config}` configures a mypy report output"));
        }
    }
    Ok(())
}

fn toml_writes(text: &str) -> bool {
    let Ok(table) = toml::from_str::<toml::Table>(text) else {
        return false;
    };
    table
        .get("tool")
        .and_then(|tool| tool.get("mypy"))
        .and_then(toml::Value::as_table)
        .is_some_and(|mypy| mypy.keys().any(|key| report_key(key)))
}

fn ini_writes(text: &str) -> bool {
    let mut active = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            active = line.starts_with("[mypy]") || line.starts_with("[DEFAULT]");
        } else if active
            && line
                .split_once(['=', ':'])
                .is_some_and(|(key, _)| report_key(&key.trim().to_ascii_lowercase()))
        {
            return true;
        }
    }
    false
}

fn report_key(key: &str) -> bool {
    key.ends_with("_report") || matches!(key, "timing_stats" | "line_checking_stats")
}
