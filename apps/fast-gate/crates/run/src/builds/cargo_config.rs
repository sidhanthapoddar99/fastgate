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
pub(super) const PLATFORM: &str = "CARGO_BUILD_TARGET";

#[derive(Default)]
pub(super) struct Config {
    target: Option<Setting>,
    build: Option<Setting>,
    platform: bool,
    pub(super) home: Option<PathBuf>,
}

struct Setting {
    base: PathBuf,
    value: OsString,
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
        let home = env(values, "CARGO_HOME")
            .filter(|path| !path.is_empty())
            .map(|path| cwd.join(path))
            .or_else(|| env(values, "HOME").map(|home| cwd.join(home).join(".cargo")));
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
            config.target = Some(setting(cwd, value, "target-dir")?);
        }
        if let Some(value) = env(values, BUILD) {
            config.build = Some(setting(cwd, value, "build-dir")?);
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
        paths.extend(self.home);
        Ok(paths)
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
        let normalized = path
            .canonicalize()
            .map_err(|error| path_fault(path, error))?;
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
        self.apply_build(path, &doc)?;
        stack.remove(&normalized);
        Ok(())
    }

    fn apply_build(&mut self, path: &Path, doc: &toml::Value) -> Result<(), String> {
        let Some(build) = doc.get("build") else {
            return Ok(());
        };
        let base = path
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        if let Some(dir) = build.get("target-dir") {
            self.target =
                Some(config_setting(base, dir, "target-dir").map_err(|e| path_fault(path, e))?);
        }
        if let Some(dir) = build.get("build-dir") {
            self.build =
                Some(config_setting(base, dir, "build-dir").map_err(|e| path_fault(path, e))?);
        }
        self.platform |= build.get("target").is_some();
        Ok(())
    }
}

pub(super) fn env(values: &BTreeMap<String, String>, key: &str) -> Option<OsString> {
    values
        .get(key)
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
        .ok_or_else(|| format!("Cargo build.{key} must be a path"))?;
    setting(base, value.into(), key)
}

fn setting(base: &Path, value: OsString, key: &str) -> Result<Setting, String> {
    if value.is_empty() {
        return Err(format!("Cargo build.{key} is empty"));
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
    // Cargo hashes the position of the canonical workspace manifest with its stable Sip hasher.
    let path = workspace.join("Cargo.toml");
    let path = path.canonicalize().unwrap_or(path);
    let mut hasher = StableSipHasher128::new();
    path.hash(&mut hasher);
    let digest = Hasher::finish(&hasher).to_le_bytes();
    let mut value = format!("{:02x}/", digest[0]);
    for byte in &digest[1..] {
        use std::fmt::Write;
        let _ = write!(value, "{byte:02x}");
    }
    value
}
