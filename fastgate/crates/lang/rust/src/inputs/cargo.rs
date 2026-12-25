//! Cargo merges configuration from its cwd ancestors and home, including imported files.

use super::{document, regular, relative};
use crate::cargo_files::{Fault, Look, config_base, walk_configs};
use fastgate_base::toolchain_files;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn watch(cwd: &Path, watched: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    watch_from(cwd, |name| std::env::var_os(name), watched).map(|_| ())
}

/// Watches the configs Cargo reads from `cwd` in the supplied environment, and returns
/// Cargo's home folder when the environment places it.
pub(super) fn watch_from(
    cwd: &Path,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let mut sources = Sources::default();
    let home = sources.collect(cwd, get, |_, _| Ok(()))?;
    watched.extend(sources.watched);
    Ok(home)
}

/// Whether a config that Cargo reads from `cwd` names `build.<key>`. One that cannot be read may.
pub(crate) fn names_build(
    cwd: &Path,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
    key: &str,
) -> bool {
    let mut named = false;
    let read = Sources::default().collect(cwd, get, |_, config| {
        named |= config
            .get("build")
            .is_some_and(|build| build.get(key).is_some());
        Ok(())
    });
    named || read.is_err()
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
        get: impl Fn(&str) -> Option<std::ffi::OsString>,
        visit: impl FnMut(&Path, &toml::Value) -> Result<(), String>,
    ) -> Result<Option<PathBuf>, String> {
        let home = config_home(cwd, get)?;
        let mut verified = Verified {
            watched: &mut self.watched,
            visit,
        };
        walk_configs(cwd, home.as_deref(), &mut verified)?;
        Ok(home)
    }
}

/// A look that opens a config only when no link its user can change leads there, and that notes each
/// place it looked at.
struct Verified<'a, V> {
    watched: &'a mut BTreeSet<PathBuf>,
    visit: V,
}

impl<V> Look for Verified<'_, V>
where
    V: FnMut(&Path, &toml::Value) -> Result<(), String>,
{
    fn open(&mut self, path: &Path) -> Result<Option<toml::Value>, String> {
        self.watched.insert(path.to_owned());
        if regular(path)? {
            return document(path);
        }
        Ok(None)
    }

    fn included(&self, folder: &Path, name: &str) -> Result<PathBuf, String> {
        relative(folder, name)
    }

    fn optional(&self, config: &Path, value: &toml::Value) -> Result<bool, String> {
        value.as_bool().ok_or_else(|| {
            let config = config.display();
            format!("Cargo config {config}: Cargo config include optional must be a bool")
        })
    }

    fn take(&mut self, config: &Path, doc: &toml::Value) -> Result<(), String> {
        (self.visit)(config, doc)
    }

    fn fault(&self, path: &Path, fault: Fault) -> String {
        let path = path.display();
        match fault {
            Fault::List => format!("Cargo config include in {path} must be an array"),
            Fault::Missing => format!("missing Cargo config {path}"),
            Fault::Entry | Fault::Path | Fault::Ending => {
                format!("Cargo config {path}: a Cargo config include must name a TOML file")
            }
        }
    }
}

fn config_home(
    cwd: &Path,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, String> {
    let cargo_home = get("CARGO_HOME")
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
    Ok(crate::toolchain::home(cwd, |key| {
        if key == "CARGO_HOME" {
            cargo_home.clone()
        } else {
            get(key)
        }
    }))
}

/// What the Cargo configs add to the files that Clippy reads.
#[derive(Default)]
pub(super) struct Additions {
    /// The folders that `CLIPPY_CONF_DIR` names.
    pub clippy_dirs: BTreeSet<PathBuf>,
    /// The manifests that `[patch]` and `paths` put in place of a dependency.
    pub overrides: Vec<PathBuf>,
}

pub(super) fn additions(
    cwd: &Path,
    workspace: &Path,
    configs: &BTreeSet<PathBuf>,
) -> Result<Additions, String> {
    let mut found = Additions::default();
    let dirs = &mut found.clippy_dirs;
    if let Some(value) = std::env::var_os("CLIPPY_CONF_DIR") {
        let name = value.to_str().ok_or("CLIPPY_CONF_DIR is not UTF-8")?;
        dirs.extend([relative(cwd, name)?, relative(workspace, name)?]);
    }
    for config in configs.iter().filter(|path| is_config(path)) {
        let Some(doc) = document(config)? else {
            continue;
        };
        let base = config_base(config).ok_or("Cargo config has no parent")?;
        found.overrides.extend(overrides(base, &doc)?);
        let Some(env) = doc.get("env").and_then(|env| env.get("CLIPPY_CONF_DIR")) else {
            continue;
        };
        let value = env
            .as_str()
            .or_else(|| env.get("value").and_then(toml::Value::as_str))
            .ok_or("Cargo's CLIPPY_CONF_DIR must name a directory")?;
        if env.get("relative").and_then(toml::Value::as_bool) == Some(true) {
            dirs.insert(relative(base, value)?);
        } else {
            dirs.extend([relative(cwd, value)?, relative(workspace, value)?]);
        }
    }
    Ok(found)
}

/// Whether a watched file is a Cargo config, not a manifest, a lockfile or a toolchain file.
fn is_config(path: &Path) -> bool {
    let mut others = ["Cargo.toml", "Cargo.lock"]
        .into_iter()
        .chain(toolchain_files::NAMES);
    !others.any(|name| path.ends_with(name))
}

/// The manifests of the local packages that a config whose paths start at `base` puts in place of
/// others.
fn overrides(base: &Path, config: &toml::Value) -> Result<Vec<PathBuf>, String> {
    let mut manifests = super::packages::patches(base, config)?;
    let folders = config.get("paths").and_then(toml::Value::as_array);
    for folder in folders.into_iter().flatten() {
        let folder = folder.as_str().ok_or("Cargo's `paths` must name folders")?;
        manifests.push(relative(base, folder)?.join("Cargo.toml"));
    }
    Ok(manifests)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_cargo_includes_watch_absent_optional_candidates() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let folder = root.join(".cargo");
        std::fs::create_dir(&folder).unwrap();
        let start = folder.join("config.toml");
        let nested = folder.join("nested.toml");
        let optional = folder.join("optional.toml");
        std::fs::write(&start, "include = ['nested.toml']\n").unwrap();
        std::fs::write(
            &nested,
            "include = [{ path = 'optional.toml', optional = true }]\n",
        )
        .unwrap();
        let mut sources = Sources::default();
        let mut order = Vec::new();
        sources
            .collect(
                root,
                |_| None,
                |path, _| {
                    order.push(path.to_owned());
                    Ok(())
                },
            )
            .unwrap();
        for path in [&start, &nested, &optional] {
            assert!(sources.watched.contains(path), "{}", path.display());
        }
        assert_eq!(order, [nested.clone(), start]);
        std::fs::write(&nested, "include = ['config.toml']\n").unwrap();
        let cycle = sources.collect(root, |_| None, |_, _| Ok(()));
        assert!(cycle.unwrap_err().contains("a cycle"));
    }

    /// A fault names the config it is in, or the file that is missing.
    #[test]
    fn a_config_that_cannot_be_followed_is_named() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(".cargo");
        std::fs::create_dir(&folder).unwrap();
        let start = folder.join("config.toml");
        let (shown, gone) = (start.display(), folder.join("gone.toml"));
        for (include, why) in [
            (
                "'a.toml'",
                format!("Cargo config include in {shown} must be an array"),
            ),
            (
                "[1]",
                format!("Cargo config {shown}: a Cargo config include must name a TOML file"),
            ),
            (
                "['a.json']",
                format!("Cargo config {shown}: a Cargo config include must name a TOML file"),
            ),
            (
                "[{ path = 'a.toml', optional = 1 }]",
                format!("Cargo config {shown}: Cargo config include optional must be a bool"),
            ),
            (
                "['gone.toml']",
                format!("missing Cargo config {}", gone.display()),
            ),
        ] {
            std::fs::write(&start, format!("include = {include}\n")).unwrap();
            let read = Sources::default().collect(temp.path(), |_| None, |_, _| Ok(()));
            assert_eq!(read, Err(why), "{include}");
        }
    }
}
