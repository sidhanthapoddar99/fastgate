//! Deciding folder lookup for version managers (`mise` and `rustup`).
//!
//! Two folders with the same deciding config files on the path up to the project root (and the
//! same environment) receive the same answer from `mise` or `rustup`, so one invocation serves all
//! of them. When fastgate cannot prove that two folders see the same files — for example on a
//! symlink, an unreadable directory, an overriding environment variable, or a corrupt rustup
//! `settings.toml` — it falls back to the caller's own folder.

use crate::verdict_cache::mise::is_config;
use fastgate_base::env::lookup;
use fastgate_base::toolchain_files;
use fastgate_cache::declared::rustup_overrides;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Environment variables that can make `mise` choose different config files or variables per
/// working directory.
const MISE_UNSURE_VARS: [&str; 8] = [
    "MISE_CEILING_PATHS",
    "MISE_ENV_FILE",
    "MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS",
    "MISE_IGNORED_CONFIG_PATHS",
    "MISE_IGNORED_CONFIG_PATHS_APPEND",
    "MISE_LEGACY_VERSION_FILE",
    "MISE_OVERRIDE_TOOL_VERSIONS_FILENAMES",
    "MISE_PYTHON_UV_VENV_AUTO",
];

/// Idiomatic version files that `mise` may read in a subfolder in addition to its own config names.
const IDIOMATIC_FILES: [&str; 14] = [
    ".bun-version",
    ".crystal-version",
    ".dvmrc",
    ".elixir-version",
    ".erlang-version",
    ".go-version",
    ".java-version",
    ".node-version",
    ".nvmrc",
    ".php-version",
    ".python-version",
    ".ruby-version",
    ".sdkmanrc",
    ".terraform-version",
];

type MiseDirKey = (PathBuf, Vec<String>);

/// Per-phase memoized upward checks for deciding `mise` and `rustup` folders.
/// Never walks downward: inspects only directories on the upward path from a requested folder,
/// each at most once per phase.
#[derive(Default)]
pub(crate) struct Places {
    root: Option<PathBuf>,
    mise_dirs: Mutex<BTreeMap<MiseDirKey, Option<bool>>>,
    rustup_dirs: Mutex<BTreeMap<PathBuf, Option<bool>>>,
    overrides: Mutex<BTreeMap<PathBuf, Option<Arc<BTreeSet<PathBuf>>>>>,
}

impl Places {
    pub(super) fn set_root(&mut self, root: PathBuf) {
        self.root = Some(root);
    }

    pub(super) fn clear(&self) {
        self.mise_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.rustup_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.overrides
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The highest ancestor of `cwd` (at or below the project root) guaranteed to see the exact
    /// same `mise` config files as `cwd`, or `cwd` itself when unsure.
    pub(super) fn mise_anchor(&self, cwd: &Path, env: &BTreeMap<String, String>) -> PathBuf {
        if mise_env_unsure(env) {
            return cwd.to_owned();
        }
        let Some(stop) = self.stop_for(cwd) else {
            return cwd.to_owned();
        };
        let extra = mise_config_env_key(env);
        for dir in cwd.ancestors() {
            match self.dir_stops_mise(dir, &extra, env) {
                None => return cwd.to_owned(),
                Some(true) => return dir.to_owned(),
                Some(false) if dir == stop => return stop,
                Some(false) => {}
            }
        }
        cwd.to_owned()
    }

    /// The highest ancestor of `cwd` (at or below the project root) guaranteed to see the exact
    /// same `rustup` toolchain selection as `cwd`, or `cwd` itself when unsure.
    pub(crate) fn rustup_anchor(&self, cwd: &Path, env: &BTreeMap<String, String>) -> PathBuf {
        if let Some(tc) = lookup(env, "RUSTUP_TOOLCHAIN").filter(|v| !v.is_empty()) {
            if tc.contains(std::path::is_separator) {
                return cwd.to_owned();
            }
            return self.fixed_rustup_anchor(cwd);
        }
        let Some(home) = rustup_home(env) else {
            return cwd.to_owned();
        };
        let Some(overrides) = self.rustup_overrides(&home) else {
            return cwd.to_owned();
        };
        let Some(stop) = self.stop_for(cwd) else {
            return cwd.to_owned();
        };
        for dir in cwd.ancestors() {
            if !is_real_dir(dir) {
                return cwd.to_owned();
            }
            if matches_override(&overrides, dir) {
                return dir.to_owned();
            }
            match self.dir_has_rust_toolchain(dir) {
                None => return cwd.to_owned(),
                Some(true) => return dir.to_owned(),
                Some(false) if dir == stop => return stop,
                Some(false) => {}
            }
        }
        cwd.to_owned()
    }

    fn fixed_rustup_anchor(&self, cwd: &Path) -> PathBuf {
        let Some(stop) = self.stop_for(cwd) else {
            return cwd.to_owned();
        };
        for dir in cwd.ancestors() {
            if !is_real_dir(dir) {
                return cwd.to_owned();
            }
            if dir == stop {
                return stop;
            }
        }
        cwd.to_owned()
    }

    fn stop_for(&self, cwd: &Path) -> Option<PathBuf> {
        if let Some(root) = &self.root
            && cwd.starts_with(root)
        {
            return Some(root.clone());
        }
        for dir in cwd.ancestors() {
            match std::fs::symlink_metadata(dir.join(".git")) {
                Ok(_) => return Some(dir.to_owned()),
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(_) => return None,
            }
        }
        None
    }

    fn dir_stops_mise(
        &self,
        dir: &Path,
        extra: &[String],
        env: &BTreeMap<String, String>,
    ) -> Option<bool> {
        let key = (dir.to_owned(), extra.to_vec());
        if let Some(&cached) = self
            .mise_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return cached;
        }
        let result = inspect_mise_dir(dir, env);
        self.mise_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, result);
        result
    }

    fn dir_has_rust_toolchain(&self, dir: &Path) -> Option<bool> {
        if let Some(&cached) = self
            .rustup_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(dir)
        {
            return cached;
        }
        let result = inspect_rustup_dir(dir);
        self.rustup_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(dir.to_owned(), result);
        result
    }

    fn rustup_overrides(&self, home: &Path) -> Option<Arc<BTreeSet<PathBuf>>> {
        if let Some(cached) = self
            .overrides
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(home)
        {
            return cached.clone();
        }
        let parsed = rustup_overrides(&home.join("settings.toml")).map(|paths| {
            let mut set = BTreeSet::new();
            for path in paths {
                if let Ok(real) = std::fs::canonicalize(&path) {
                    set.insert(real);
                }
                set.insert(path);
            }
            Arc::new(set)
        });
        self.overrides
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(home.to_owned(), parsed.clone());
        parsed
    }
}

/// The deciding folder for `rustup` starting from `cwd` with `env`.
pub fn rustup_deciding_folder(cwd: &Path, env: &BTreeMap<String, String>) -> PathBuf {
    Places::default().rustup_anchor(cwd, env)
}

fn is_real_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir())
}

fn matches_override(overrides: &BTreeSet<PathBuf>, dir: &Path) -> bool {
    if overrides.is_empty() {
        return false;
    }
    if overrides.contains(dir) {
        return true;
    }
    std::fs::canonicalize(dir).is_ok_and(|real| overrides.contains(&real))
}

fn inspect_mise_dir(dir: &Path, env: &BTreeMap<String, String>) -> Option<bool> {
    if !is_real_dir(dir) {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if entry_stops_mise(dir, &name, env)? {
            return Some(true);
        }
    }
    Some(false)
}

fn entry_stops_mise(dir: &Path, name: &OsStr, env: &BTreeMap<String, String>) -> Option<bool> {
    let text = name.to_string_lossy();
    if matches!(text.as_ref(), ".mise" | "mise" | ".venv" | ".env")
        || text.starts_with(".env.")
        || IDIOMATIC_FILES.contains(&text.as_ref())
        || toolchain_files::NAMES.contains(&text.as_ref())
    {
        return Some(true);
    }
    if text == ".config" {
        match std::fs::symlink_metadata(dir.join(".config").join("mise")) {
            Ok(_) => return Some(true),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(is_config(&dir.join(name), env))
}

fn inspect_rustup_dir(dir: &Path) -> Option<bool> {
    for name in toolchain_files::NAMES {
        match std::fs::symlink_metadata(dir.join(name)) {
            Ok(_) => return Some(true),
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        }
    }
    Some(false)
}

fn mise_env_unsure(env: &BTreeMap<String, String>) -> bool {
    if MISE_UNSURE_VARS
        .iter()
        .any(|name| lookup(env, name).is_some_and(|v| !v.is_empty()))
    {
        return true;
    }
    for (name, value) in env {
        let upper = name.to_ascii_uppercase();
        if !upper.starts_with("MISE_") || value.is_empty() {
            continue;
        }
        if (upper.ends_with("CONFIG_FILE") || upper.ends_with("CONFIG_DIR"))
            && std::env::split_paths(value).any(|p| !p.as_os_str().is_empty() && !p.is_absolute())
        {
            return true;
        }
        if upper.ends_with("CONFIG_FILENAMES") && value.contains(std::path::is_separator) {
            return true;
        }
    }
    false
}

fn mise_config_env_key(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    for (name, value) in env {
        let upper = name.to_ascii_uppercase();
        if upper.starts_with("MISE_")
            && (upper.ends_with("CONFIG_FILENAMES")
                || upper.ends_with("CONFIG_FILE")
                || upper.ends_with("CONFIG_DIR"))
            && !value.is_empty()
        {
            out.push(format!("{name}={value}"));
        }
    }
    out
}

fn rustup_home(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    lookup(env, "RUSTUP_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            lookup(env, "HOME")
                .or_else(|| lookup(env, "USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".rustup"))
        })
}

#[cfg(test)]
mod tests {
    use super::Places;
    use std::collections::BTreeMap;
    use std::fs;

    #[test]
    fn mise_dir_cache_keys_on_config_file_and_config_dir_env_vars() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let sub = root.join("sub");
        let custom_dir = sub.join("custom");
        fs::create_dir_all(&custom_dir).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        let custom_file = sub.join("extra.toml");
        fs::write(&custom_file, "[tools]\nnode = '22'\n").unwrap();
        fs::write(custom_dir.join("config.toml"), "[tools]\nnode = '22'\n").unwrap();

        let mut places = Places::default();
        places.set_root(root.clone());

        let plain = BTreeMap::new();
        assert_eq!(places.mise_anchor(&sub, &plain), root);

        let with_file = BTreeMap::from([(
            "MISE_GLOBAL_CONFIG_FILE".to_owned(),
            custom_file.to_string_lossy().into_owned(),
        )]);
        assert_eq!(places.mise_anchor(&sub, &with_file), sub);

        assert_eq!(places.mise_anchor(&custom_dir, &plain), root);
        let with_dir = BTreeMap::from([(
            "MISE_CONFIG_DIR".to_owned(),
            custom_dir.to_string_lossy().into_owned(),
        )]);
        assert_eq!(places.mise_anchor(&custom_dir, &with_dir), custom_dir);
    }
}
