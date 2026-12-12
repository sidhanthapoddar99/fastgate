//! Cargo merges configuration from its cwd ancestors and home, including imported files.

use super::{document, regular, relative};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn watch(cwd: &Path, watched: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    watch_from(
        cwd,
        std::env::var_os("CARGO_HOME"),
        std::env::var_os("HOME"),
        watched,
    )
    .map(|_| ())
}

/// Watches the configs Cargo reads from `cwd` with this `CARGO_HOME` and `HOME`, and returns
/// Cargo's home folder, `None` when neither places it.
pub(super) fn watch_from(
    cwd: &Path,
    cargo_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let mut sources = Sources::default();
    let home = sources.collect(cwd, cargo_home, home, |_, _| Ok(()))?;
    watched.extend(sources.watched);
    Ok(home)
}

/// Cargo configs in merge order, alongside absent candidates watched for later creation.
#[derive(Default)]
pub(crate) struct Sources {
    watched: BTreeSet<PathBuf>,
}

impl Sources {
    pub(crate) fn collect(
        &mut self,
        cwd: &Path,
        cargo_home: Option<std::ffi::OsString>,
        home: Option<std::ffi::OsString>,
        mut visit: impl FnMut(&Path, &toml::Value) -> Result<(), String>,
    ) -> Result<Option<PathBuf>, String> {
        let home = config_home(cwd, cargo_home, home)?;
        let parents: Vec<_> = cwd.ancestors().map(|path| path.join(".cargo")).collect();
        for folder in home.iter().cloned().chain(parents.into_iter().rev()) {
            for name in ["config", "config.toml"] {
                let config = folder.join(name);
                self.watched.insert(config.clone());
                if regular(&config)? {
                    self.includes(&config, &mut BTreeSet::new(), &mut visit)?;
                    break;
                }
            }
        }
        Ok(home)
    }

    fn includes(
        &mut self,
        path: &Path,
        stack: &mut BTreeSet<PathBuf>,
        visit: &mut impl FnMut(&Path, &toml::Value) -> Result<(), String>,
    ) -> Result<(), String> {
        if stack.len() >= 32 || !stack.insert(path.to_owned()) {
            return Err(format!(
                "Cargo config includes a cycle or too many ancestors at {}",
                path.display()
            ));
        }
        let doc =
            document(path)?.ok_or_else(|| format!("missing Cargo config {}", path.display()))?;
        if let Some(items) = doc.get("include") {
            let items = items.as_array().ok_or_else(|| {
                format!(
                    "Cargo config include in {} must be an array",
                    path.display()
                )
            })?;
            for item in items {
                let (name, optional) =
                    entry(item).map_err(|why| format!("Cargo config {}: {why}", path.display()))?;
                let included = relative(path.parent().expect("absolute config file"), name)?;
                self.watched.insert(included.clone());
                if regular(&included)? || !optional {
                    self.includes(&included, stack, visit)?;
                }
            }
        }
        stack.remove(path);
        visit(path, &doc)
    }
}

fn config_home(
    cwd: &Path,
    cargo_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, String> {
    let cargo_home = cargo_home
        .map(|value| {
            if Path::new(&value)
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            {
                return relative(cwd, value.to_str().ok_or("Cargo home is not UTF-8")?)
                    .map(PathBuf::into_os_string);
            }
            Ok(value)
        })
        .transpose()?;
    Ok(crate::toolchain::home(cwd, cargo_home, home))
}

fn entry(item: &toml::Value) -> Result<(&str, bool), String> {
    let name = item
        .as_str()
        .or_else(|| item.get("path").and_then(toml::Value::as_str))
        .filter(|name| name.ends_with(".toml"))
        .ok_or("a Cargo config include must name a TOML file")?;
    let optional = item
        .get("optional")
        .map(|value| {
            value
                .as_bool()
                .ok_or("Cargo config include optional must be a bool")
        })
        .transpose()?
        .unwrap_or(false);
    Ok((name, optional))
}

pub(super) fn clippy_config_dirs(
    cwd: &Path,
    workspace: &Path,
    configs: &BTreeSet<PathBuf>,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut dirs = BTreeSet::new();
    if let Some(value) = std::env::var_os("CLIPPY_CONF_DIR") {
        let name = value.to_str().ok_or("CLIPPY_CONF_DIR is not UTF-8")?;
        dirs.extend([relative(cwd, name)?, relative(workspace, name)?]);
    }
    for config in configs.iter().filter(|path| {
        ![
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "rust-toolchain",
        ]
        .iter()
        .any(|name| path.ends_with(name))
    }) {
        let Some(doc) = document(config)? else {
            continue;
        };
        let Some(env) = doc.get("env").and_then(|env| env.get("CLIPPY_CONF_DIR")) else {
            continue;
        };
        let value = env
            .as_str()
            .or_else(|| env.get("value").and_then(toml::Value::as_str))
            .ok_or("Cargo's CLIPPY_CONF_DIR must name a directory")?;
        if env.get("relative").and_then(toml::Value::as_bool) == Some(true) {
            let base = config
                .parent()
                .and_then(Path::parent)
                .ok_or("Cargo config has no parent")?;
            dirs.insert(relative(base, value)?);
        } else {
            dirs.extend([relative(cwd, value)?, relative(workspace, value)?]);
        }
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_cargo_includes_watch_absent_optional_candidates() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let start = root.join("config.toml");
        let nested = root.join("nested.toml");
        let optional = root.join("optional.toml");
        std::fs::write(&start, "include = ['nested.toml']\n").unwrap();
        std::fs::write(
            &nested,
            "include = [{ path = 'optional.toml', optional = true }]\n",
        )
        .unwrap();
        let mut sources = Sources::default();
        let mut order = Vec::new();
        sources
            .includes(&start, &mut BTreeSet::new(), &mut |path, _| {
                order.push(path.to_owned());
                Ok(())
            })
            .unwrap();
        assert_eq!(sources.watched, BTreeSet::from([nested.clone(), optional]));
        assert_eq!(order, [nested.clone(), start.clone()]);
        std::fs::write(&nested, "include = ['config.toml']\n").unwrap();
        assert!(
            sources
                .includes(&start, &mut BTreeSet::new(), &mut |_, _| Ok(()))
                .is_err()
        );
    }
}
