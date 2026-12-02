//! Inspect mypy settings that can introduce side effects or unreported runtime inputs.

use fast_gate_home::regular;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MAX_CONFIG: usize = 4 * 1024 * 1024;

pub(crate) enum MypyFault {
    Report(String),
    Unverified(String),
}

pub(crate) fn check_mypy(
    root: &Path,
    cwd: &Path,
    configs: &BTreeSet<String>,
) -> Result<BTreeSet<PathBuf>, MypyFault> {
    mypy_paths(root, cwd, configs, false)
}

pub(crate) fn cache_mypy(
    root: &Path,
    cwd: &Path,
    configs: &BTreeSet<String>,
) -> Result<BTreeSet<PathBuf>, MypyFault> {
    mypy_paths(root, cwd, configs, true)
}

fn mypy_paths(
    root: &Path,
    cwd: &Path,
    configs: &BTreeSet<String>,
    cache: bool,
) -> Result<BTreeSet<PathBuf>, MypyFault> {
    let mut paths = BTreeSet::new();
    for config in configs {
        let path = root.join(config);
        let unreadable =
            || MypyFault::Unverified(format!("`{config}` could not be checked for mypy settings"));
        let bytes = regular::read(&path, MAX_CONFIG).map_err(|_| unreadable())?;
        let Some(bytes) = bytes else { continue };
        let text = std::str::from_utf8(&bytes).map_err(|_| unreadable())?;
        let values = if path.extension().is_some_and(|ext| ext == "toml") {
            let table = toml::from_str::<toml::Table>(text).map_err(|_| unreadable())?;
            toml_paths(config, &table, cache)?
        } else {
            inspect(config, ini_keys(text), cache)?;
            ini_paths(text)
        };
        for value in values {
            paths.insert(literal_path(&path, cwd, &value).ok_or_else(unreadable)?);
        }
    }
    Ok(paths)
}

fn toml_paths(config: &str, table: &toml::Table, cache: bool) -> Result<Vec<String>, MypyFault> {
    let Some(mypy) = table
        .get("tool")
        .and_then(|t| t.get("mypy"))
        .and_then(toml::Value::as_table)
    else {
        return Ok(Vec::new());
    };
    inspect(config, mypy.keys().map(String::as_str), cache)?;
    let Some(value) = mypy.get("mypy_path") else {
        return Ok(Vec::new());
    };
    if let Some(value) = value.as_str() {
        return Ok(split_paths(value).collect());
    }
    value
        .as_array()
        .and_then(|values| {
            values
                .iter()
                .map(|value| value.as_str().map(|text| text.trim().to_owned()))
                .collect()
        })
        .ok_or_else(|| MypyFault::Unverified(format!("`{config}` has an unreadable mypy_path")))
}

fn inspect<'a>(
    config: &str,
    keys: impl IntoIterator<Item = &'a str>,
    cache: bool,
) -> Result<(), MypyFault> {
    for key in keys {
        if cache
            && ["python_executable", "custom_typeshed_dir"]
                .iter()
                .any(|known| key.eq_ignore_ascii_case(known))
        {
            return Err(MypyFault::Unverified(
                "a custom mypy interpreter or typeshed needs a fresh check".into(),
            ));
        }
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
    ini_lines(text)
        .filter_map(|line| {
            line.trim()
                .split_once(['=', ':'])
                .map(|(key, _)| key.trim())
        })
        .filter(|key| !key.starts_with('['))
}

fn ini_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| {
        let trimmed = line.trim_start();
        !trimmed.is_empty() && !trimmed.starts_with(['#', ';'])
    })
}

fn ini_paths(text: &str) -> Vec<String> {
    let mut lines = ini_lines(text).peekable();
    let mut paths = Vec::new();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let Some((key, value)) = trimmed.split_once(['=', ':']) else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("mypy_path") {
            continue;
        }
        let indent = line.len() - trimmed.len();
        let mut value = value.to_owned();
        while let Some(line) = lines.next_if(|line| line.len() - line.trim_start().len() > indent) {
            value.push('\n');
            value.push_str(line.trim());
        }
        paths.extend(split_paths(&value));
    }
    paths
}

fn split_paths(value: &str) -> impl Iterator<Item = String> {
    value.split([',', ':']).map(|path| path.trim().to_owned())
}

fn literal_path(config: &Path, cwd: &Path, path: &str) -> Option<PathBuf> {
    let config_dir = config.parent()?.to_str()?;
    let path = path
        .replace("${MYPY_CONFIG_FILE_DIR}", config_dir)
        .replace("$MYPY_CONFIG_FILE_DIR/", &format!("{config_dir}/"));
    if path.contains(['$', '%', '\0', '\r', '\n']) {
        return None;
    }
    if let Some(path) = path.strip_prefix("~/") {
        return Some(PathBuf::from(std::env::var_os("HOME")?).join(path));
    }
    (!path.starts_with('~')).then(|| cwd.join(path))
}

fn report_key(key: &str) -> bool {
    key.ends_with("_report") || matches!(key, "timing_stats" | "line_checking_stats")
}
