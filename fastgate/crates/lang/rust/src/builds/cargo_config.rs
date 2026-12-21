//! Resolve the Cargo locations that can receive output. Follow Cargo's configuration order and
//! resolve a relative value from the configuration file that supplied it.

use rustc_stable_hash::StableSipHasher128;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

pub(super) const BUILD: &str = "CARGO_BUILD_BUILD_DIR";
pub(super) const TARGET: &str = "CARGO_TARGET_DIR";
pub(super) const TARGET_CONFIG: &str = "CARGO_BUILD_TARGET_DIR";
pub(super) const TEMP: &str = "TMPDIR";
pub(super) const PLATFORM: &str = "CARGO_BUILD_TARGET";

#[derive(Default)]
pub(super) struct Config {
    target: Option<Setting>,
    build: Option<Setting>,
    platform: bool,
    temporary: Option<Temporary>,
    pub(super) home: Option<PathBuf>,
    /// Why each setting that keeps a build out of a shared folder does so, in words.
    pub(super) unshared: BTreeMap<String, String>,
    /// The variables `[env]` sets, and the folders outside crates come from.
    pub(super) variables: BTreeMap<String, Variable>,
    pub(super) sources: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct Variable {
    pub value: String,
    /// Whether it wins over a variable of the process.
    pub force: bool,
}

struct Setting {
    base: PathBuf,
    value: OsString,
}

enum Temporary {
    Plain(Setting),
    Options {
        value: Option<Setting>,
        relative: bool,
        force: bool,
    },
}

impl Temporary {
    fn apply(current: &mut Option<Self>, base: &Path, value: &toml::Value) -> Result<(), String> {
        let different_types = "Cargo env.TMPDIR mixes a string and a table";
        if value.is_str() {
            if matches!(current, Some(Self::Options { .. })) {
                return Err(different_types.into());
            }
            *current = Some(Self::Plain(config_setting(base, value, "env.TMPDIR")?));
            return Ok(());
        }
        let table = value
            .as_table()
            .ok_or("Cargo env.TMPDIR must be a string or table")?;
        let Self::Options {
            value,
            relative,
            force,
        } = current.get_or_insert(Self::Options {
            value: None,
            relative: false,
            force: false,
        })
        else {
            return Err(different_types.into());
        };
        if let Some(dir) = table.get("value") {
            *value = Some(config_setting(base, dir, "env.TMPDIR")?);
        }
        for (name, flag) in [("relative", relative), ("force", force)] {
            if let Some(field) = table.get(name) {
                *flag = field
                    .as_bool()
                    .ok_or_else(|| format!("Cargo env.TMPDIR.{name} must be a boolean"))?;
            }
        }
        Ok(())
    }

    fn output(self, inherited: bool) -> Result<Option<PathBuf>, String> {
        let (value, relative, force) = match self {
            Self::Plain(value) => (value, false, false),
            Self::Options {
                value,
                relative,
                force,
            } => (
                value.ok_or("Cargo env.TMPDIR has no value")?,
                relative,
                force,
            ),
        };
        if inherited && !force {
            return Ok(None);
        }
        if relative {
            return Ok(Some(value.literal()));
        }
        let path = PathBuf::from(value.value);
        if !path.is_absolute() {
            return Err("Cargo env.TMPDIR is relative to an unverified producer working directory; use an absolute value or relative = true".into());
        }
        Ok(Some(path))
    }
}

impl Setting {
    fn literal(self) -> PathBuf {
        self.base.join(self.value)
    }

    fn template(self, workspace: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
        let Some(text) = self.value.to_str() else {
            return Err("Cargo build.build-dir is not UTF-8".into());
        };
        let mut value = text.to_owned();
        if value.contains("{workspace-root}") {
            value = value.replace("{workspace-root}", utf8(workspace, "Cargo workspace")?);
        }
        if value.contains("{cargo-cache-home}") {
            let home = home.ok_or("Cargo's home could not be found for build.build-dir")?;
            value = value.replace("{cargo-cache-home}", utf8(home, "Cargo home")?);
        }
        if value.contains("{workspace-path-hash}") {
            value = value.replace("{workspace-path-hash}", &workspace_hash(workspace));
        }
        if value.contains(['{', '}']) {
            return Err("Cargo build.build-dir has an unknown path template".into());
        }
        Ok(self.base.join(value))
    }
}

impl Config {
    pub(super) fn read(cwd: &Path, values: &BTreeMap<String, String>) -> Result<Self, String> {
        let home = crate::toolchain::home(cwd, |name| env(values, name));
        let mut config = Self {
            home,
            ..Self::default()
        };
        let folders = cwd
            .ancestors()
            .map(|dir| dir.join(".cargo"))
            .collect::<Vec<_>>();
        for folder in config
            .home
            .clone()
            .into_iter()
            .chain(folders.into_iter().rev())
        {
            config.load_folder(&folder)?;
        }
        config.platform |= env(values, PLATFORM).is_some();
        if let Some(value) = env(values, TARGET).or_else(|| env(values, TARGET_CONFIG)) {
            config.target = Some(setting(cwd, value, "build.target-dir")?);
        }
        if let Some(value) = env(values, BUILD) {
            config.build = Some(setting(cwd, value, "build.build-dir")?);
        }
        Ok(config)
    }

    pub(super) fn custom(&self) -> bool {
        self.target.is_some() || self.build.is_some() || self.platform
    }

    pub(super) fn paths(
        self,
        cwd: &Path,
        workspace: &Path,
        explicit: Option<&str>,
    ) -> Result<Vec<PathBuf>, String> {
        let home = self.home.clone();
        let mut paths = self.build_paths(cwd, workspace, explicit)?;
        paths.extend(home);
        Ok(paths)
    }

    /// The target folder that a variable or a config file sets.
    pub(super) fn target_dir(self) -> Option<PathBuf> {
        self.target.map(Setting::literal)
    }

    /// The target folder, and the build folder when Cargo has another one for that.
    pub(super) fn build_paths(
        self,
        cwd: &Path,
        workspace: &Path,
        explicit: Option<&str>,
    ) -> Result<Vec<PathBuf>, String> {
        let target = explicit
            .map(|path| cwd.join(path))
            .or_else(|| self.target.map(Setting::literal))
            .unwrap_or_else(|| workspace.join("target"));
        let build = self
            .build
            .map(|path| path.template(workspace, self.home.as_deref()))
            .transpose()?;
        let mut paths = vec![target];
        paths.extend(build);
        Ok(paths)
    }

    pub(super) fn temporary_path(
        &mut self,
        inherits_tmpdir: bool,
    ) -> Result<Option<PathBuf>, String> {
        self.temporary
            .take()
            .map_or(Ok(None), |value| value.output(inherits_tmpdir))
    }

    fn load_folder(&mut self, folder: &Path) -> Result<(), String> {
        for name in ["config", "config.toml"] {
            let path = folder.join(name);
            if let Some(doc) = document(&path)? {
                // Cargo prefers the extensionless file when both are present.
                return self.apply(&path, doc, &mut BTreeSet::new());
            }
        }
        Ok(())
    }

    fn apply(
        &mut self,
        path: &Path,
        doc: toml::Value,
        stack: &mut BTreeSet<PathBuf>,
    ) -> Result<(), String> {
        let normalized =
            fastgate_base::path::canonical(path).map_err(|error| path_fault(path, error))?;
        if stack.len() >= 32 || !stack.insert(normalized.clone()) {
            return Err(format!(
                "Cargo config includes a cycle or too many ancestors at {}",
                path.display()
            ));
        }
        if let Some(includes) = doc.get("include") {
            for item in includes
                .as_array()
                .ok_or_else(|| path_fault(path, "include must be an array"))?
            {
                let (relative, optional) =
                    include(item).map_err(|error| path_fault(path, error))?;
                let included = path.parent().unwrap_or(Path::new(".")).join(relative);
                match document(&included)? {
                    Some(doc) => self.apply(&included, doc, stack)?,
                    None if optional => {}
                    None => return Err(path_fault(&included, "required Cargo config is missing")),
                }
            }
        }
        let base = path
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        if let Some(temp) = doc.get("env").and_then(|env| env.get(TEMP)) {
            Temporary::apply(&mut self.temporary, base, temp).map_err(|e| path_fault(path, e))?;
        }
        self.apply_build(path, base, &doc)?;
        self.apply_sharing(base, &doc);
        stack.remove(&normalized);
        Ok(())
    }

    /// Reads what decides whether checkouts may share a build folder. A later file wins over an
    /// earlier one, and an empty wrapper is none.
    fn apply_sharing(&mut self, base: &Path, doc: &toml::Value) {
        let table = |name: &str| doc.get(name).and_then(toml::Value::as_table).into_iter();
        for (key, value) in table("build").flatten() {
            if ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"].contains(&key.as_str()) {
                let why = format!("Cargo's config sets `build.{key}`");
                self.refuse(key, value.as_str() != Some(""), why);
            }
        }
        if doc.get("paths").is_some() {
            let why = "Cargo's config replaces crates with `paths`".into();
            self.refuse("paths", true, why);
        }
        for (name, value) in table("env").flatten() {
            let flag = |key| value.get(key).and_then(toml::Value::as_bool);
            let relative = flag("relative").or(value.is_str().then_some(false));
            if let Some(relative) = relative {
                let why = format!("`{name}` holds the checkout's path");
                self.refuse(&format!("env.{name}"), relative, why);
            }
            let variable = self.variables.entry(name.clone()).or_default();
            variable.force = flag("force").unwrap_or(variable.force && !value.is_str());
            if let Some(value) = value.as_str().or_else(|| value.get("value")?.as_str()) {
                value.clone_into(&mut variable.value);
            }
        }
        for (_, source) in table("source").flatten() {
            let folder = |kind: &&str| source.get(kind)?.as_str();
            let folders = ["directory", "local-registry"].iter().filter_map(folder);
            self.sources.extend(folders.map(|folder| base.join(folder)));
        }
    }

    fn refuse(&mut self, key: &str, refused: bool, why: String) {
        self.unshared.remove(key);
        if refused {
            self.unshared.insert(key.to_owned(), why);
        }
    }

    fn apply_build(&mut self, path: &Path, base: &Path, doc: &toml::Value) -> Result<(), String> {
        let Some(build) = doc.get("build") else {
            return Ok(());
        };
        if let Some(dir) = build.get("target-dir") {
            self.target = Some(
                config_setting(base, dir, "build.target-dir").map_err(|e| path_fault(path, e))?,
            );
        }
        if let Some(dir) = build.get("build-dir") {
            self.build = Some(
                config_setting(base, dir, "build.build-dir").map_err(|e| path_fault(path, e))?,
            );
        }
        self.platform |= build.get("target").is_some();
        Ok(())
    }
}

pub(super) fn env(values: &BTreeMap<String, String>, key: &str) -> Option<OsString> {
    fastgate_base::env::lookup(values, key)
        .map(OsString::from)
        .or_else(|| std::env::var_os(key))
}

fn document(path: &Path) -> Result<Option<toml::Value>, String> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(path_fault(path, "Cargo config is not a regular file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(path_fault(path, error)),
    }
    let text = fs::read_to_string(path).map_err(|error| path_fault(path, error))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|_| path_fault(path, "invalid Cargo configuration"))
}

fn include(value: &toml::Value) -> Result<(&str, bool), &'static str> {
    let (path, optional) = match value {
        toml::Value::String(path) => (path.as_str(), false),
        toml::Value::Table(fields) => {
            let path = fields
                .get("path")
                .and_then(toml::Value::as_str)
                .ok_or("include path missing")?;
            let optional = fields
                .get("optional")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            (path, optional)
        }
        _ => return Err("an include must be a path or table"),
    };
    if !path.ends_with(".toml") {
        return Err("an included Cargo config must end with .toml");
    }
    Ok((path, optional))
}

fn config_setting(base: &Path, value: &toml::Value, key: &str) -> Result<Setting, String> {
    let value = value
        .as_str()
        .ok_or_else(|| format!("Cargo {key} must be a path"))?;
    setting(base, value.into(), key)
}

fn setting(base: &Path, value: OsString, key: &str) -> Result<Setting, String> {
    if value.is_empty() {
        return Err(format!("Cargo {key} is empty"));
    }
    Ok(Setting {
        base: base.to_path_buf(),
        value,
    })
}

fn utf8<'a>(path: &'a Path, what: &str) -> Result<&'a str, String> {
    path.to_str()
        .ok_or_else(|| format!("{what} path is not UTF-8"))
}

fn path_fault(path: &Path, cause: impl std::fmt::Display) -> String {
    format!("{}: {cause}", path.display())
}

fn workspace_hash(workspace: &Path) -> String {
    // Cargo hashes the position of the canonical workspace manifest with its stable Sip hasher,
    // in the plain form: on Windows a verbatim `\\?\` path would hash to another folder.
    let path = workspace.join("Cargo.toml");
    let path =
        fastgate_base::path::canonical(&path).unwrap_or_else(|_| fastgate_base::path::plain(path));
    manifest_hash(&path)
}

fn manifest_hash(path: &Path) -> String {
    let mut hasher = StableSipHasher128::new();
    path.hash(&mut hasher);
    let digest = Hasher::finish(&hasher).to_le_bytes();
    let mut value = fastgate_base::hex::encode(&digest[..1]);
    value.push('/');
    fastgate_base::hex::push(&mut value, &digest[1..]);
    value
}

#[cfg(test)]
mod path_form_tests {
    use super::*;

    /// A workspace named by its verbatim path and by its plain form hashes alike, and the hash is
    /// that of the plain manifest path, the one Cargo writes.
    #[test]
    fn a_verbatim_workspace_and_its_plain_form_hash_alike() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").expect("manifest");
        let resolved = std::fs::canonicalize(dir.path()).expect("resolved");
        let plain = fastgate_base::path::plain(resolved.clone());
        assert_eq!(workspace_hash(&resolved), workspace_hash(&plain));
        assert_eq!(
            workspace_hash(&resolved),
            manifest_hash(&plain.join("Cargo.toml"))
        );
        let missing = plain.join("missing");
        let verbatim_missing = resolved.join("missing");
        assert_eq!(workspace_hash(&verbatim_missing), workspace_hash(&missing));
    }
}
