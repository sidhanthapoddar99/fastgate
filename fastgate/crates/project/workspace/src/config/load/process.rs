//! Load options from this process: its `FASTGATE_*` variables, `--config` and the flags.

use super::global::GRAPH_ENV;
use super::{Find, LoadOptions};
use crate::config::keys::options::{FlagValue, OPTIONS, OptionDef};
use fastgate_base::env::CONFIG_ENV;
use fastgate_diag::{Diagnostic, Severity, codes};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

/// The variables this crate reads: `FASTGATE_CONFIG` and one per option.
pub fn env_vars() -> Vec<&'static str> {
    [CONFIG_ENV, GRAPH_ENV]
        .into_iter()
        .chain(OPTIONS.iter().map(|option| option.env))
        .collect()
}

impl LoadOptions {
    /// Options from this process: `config` is `--config` when given, else `FASTGATE_CONFIG`,
    /// else a walk up from `cwd`. `home` is fastgate's home, which the home crate locates.
    /// `known` names the other `FASTGATE_*` variables the program reads; any variable with the
    /// prefix that neither this crate nor `known` names gets a warning, because it is likely a
    /// misspelling that would otherwise change nothing. Only fastgate's own variables are read,
    /// so another variable that is not UTF-8 is never looked at.
    pub fn from_process(
        cwd: PathBuf,
        config: Option<PathBuf>,
        home: Option<PathBuf>,
        flags: Vec<FlagValue>,
        known: &[&str],
    ) -> Result<(Self, Vec<Diagnostic>), Vec<Diagnostic>> {
        let mut env = BTreeMap::new();
        let mut faults = Vec::new();
        for OptionDef { key, env: var, .. } in OPTIONS {
            match std::env::var_os(var).map(OsString::into_string) {
                Some(Ok(value)) => {
                    env.insert((*var).to_owned(), value);
                }
                Some(Err(_)) => faults.push(Diagnostic::error(
                    &codes::config::BAD_VALUE,
                    format!("`{var}` is not valid UTF-8, so it cannot set `{key}`"),
                )),
                None => {}
            }
        }
        if let Some(value) = std::env::var_os(GRAPH_ENV) {
            env.insert(GRAPH_ENV.into(), value.to_string_lossy().into_owned());
        }
        if !faults.is_empty() {
            return Err(faults);
        }
        let find = match config.or_else(|| std::env::var_os(CONFIG_ENV).map(PathBuf::from)) {
            Some(file) => Find::File(file),
            None => Find::Upward(cwd),
        };
        let options = Self {
            find,
            home,
            env,
            flags,
            running_version: None,
        };
        Ok((
            options,
            unknown_vars(std::env::vars_os().map(|(k, _)| k), known),
        ))
    }
}

/// A warning for each `FASTGATE_*` name nobody reads.
fn unknown_vars(names: impl Iterator<Item = OsString>, known: &[&str]) -> Vec<Diagnostic> {
    let ours = env_vars();
    names
        .filter_map(|n| n.into_string().ok())
        .filter(|n| n.starts_with(fastgate_base::env::PREFIX))
        .filter(|n| !ours.contains(&n.as_str()) && !known.contains(&n.as_str()))
        .map(|n| {
            let mut w = Diagnostic::error(
                &codes::config::UNKNOWN_VARIABLE,
                format!("`{n}` is set, but fastgate reads no variable by that name"),
            );
            w.severity = Severity::Warning;
            w
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_fastgate_variable_is_a_warning() {
        let names =
            ["FASTGATE_LIMT", "FASTGATE_LIMIT", "FASTGATE_HOME", "PATH"].map(OsString::from);
        let w = unknown_vars(names.into_iter(), &["FASTGATE_HOME"]);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].severity, Severity::Warning);
        assert!(w[0].cause.contains("FASTGATE_LIMT"), "{}", w[0].cause);
    }
}
