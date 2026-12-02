//! Bind the installed checker and its runtime search roots independently of Git.

use super::{Entries, InputPaths, invalid, python};
use crate::{
    Tool, Unit,
    inputs::{Roots, receipt::FileReceipts, writes},
};
use fast_gate_observe::ordinary::InputStamp;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CacheLaunch {
    pub paths: BTreeSet<PathBuf>,
    pub trees: BTreeSet<PathBuf>,
}

pub struct RuntimeCheck<'a> {
    launch: &'a CacheLaunch,
    inputs: &'a [InputStamp],
    unbound: AtomicBool,
}

impl<'a> RuntimeCheck<'a> {
    pub fn new(launch: &'a CacheLaunch, inputs: &'a [InputStamp]) -> Self {
        Self {
            launch,
            inputs,
            unbound: AtomicBool::new(false),
        }
    }

    pub fn complete(&self) -> bool {
        !self.unbound.load(Ordering::Relaxed)
    }

    pub(crate) fn bind_ty(&self, root: &Path, path: &Path) {
        if !path.starts_with(root) && !self.launch.trees.iter().any(|tree| path.starts_with(tree)) {
            self.unbound.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn bind_mypy(&self, root: &Path, path: &Path) {
        if self.stamped(root, path) {
            return;
        }
        // Walking a bound runtime tree records its directory aliases and fingerprints the
        // physical descendants once. A reported path through an alias may use that stamp.
        if !self.launch.trees.iter().any(|tree| path.starts_with(tree))
            || !path
                .canonicalize()
                .is_ok_and(|real| self.stamped(root, &real))
        {
            self.unbound.store(true, Ordering::Relaxed);
        }
    }

    fn stamped(&self, root: &Path, path: &Path) -> bool {
        let key = path.strip_prefix(root).unwrap_or(path);
        self.inputs
            .binary_search_by(|stamp| stamp.key().0.cmp(key))
            .is_ok()
    }
}

pub fn cache_launch(
    unit: &Unit,
    root: &Path,
    configs: &BTreeSet<String>,
    receipts: Option<&FileReceipts>,
) -> Result<CacheLaunch, String> {
    if let Some(name) = uv_override(unit) {
        return Err(format!(
            "uv can select a different Python environment when {name} is set"
        ));
    }
    verified_launch(unit, root, configs, receipts)
        .map_err(|_| "the unit's runtime and launch inputs could not be verified".into())
}

fn uv_override(unit: &Unit) -> Option<&'static str> {
    let launcher = Path::new(unit.launcher.first()?).file_name()?;
    if launcher != "uv" || unit.tool != Tool::Mypy {
        return None;
    }
    // These settings can change the project, interpreter, environment or uv configuration.
    [
        "UV_PROJECT_ENVIRONMENT",
        "UV_ACTIVE",
        "UV_PYTHON",
        "UV_NO_PROJECT",
        "UV_ISOLATED",
        "UV_WORKING_DIR",
        "UV_PROJECT",
        "UV_CONFIG_FILE",
        "UV_NO_CONFIG",
        "UV_ENV_FILE",
        "UV_NO_ENV_FILE",
        "UV_SYSTEM_PYTHON",
        "UV_MANAGED_PYTHON",
        "UV_NO_MANAGED_PYTHON",
        "UV_PYTHON_INSTALL_DIR",
        "UV_PYTHON_PREFERENCE",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
    ]
    .into_iter()
    .find(|name| std::env::var_os(name).is_some())
}

fn verified_launch(
    unit: &Unit,
    root: &Path,
    configs: &BTreeSet<String>,
    receipts: Option<&FileReceipts>,
) -> io::Result<CacheLaunch> {
    let unit = super::super::normalized(unit, root).map_err(io::Error::other)?;
    let cwd = unit.cwd(root);
    let entries = Entries::resolve(&unit, root)?;
    let inputs = InputPaths::collect(&entries, &unit, &cwd, root, true)?;
    check_shims(&inputs)?;
    let roots = runtime_roots(&unit, root, &cwd, configs, &entries, &inputs)?;
    let (trees, extra) = roots.cache_paths();
    let paths = inputs
        .files
        .into_iter()
        .chain(inputs.dirs)
        .chain(inputs.missing)
        .map(PathBuf::from)
        .chain(extra.cloned())
        .collect();
    let launch = CacheLaunch {
        paths,
        trees: trees.clone(),
    };
    if let Some(receipts) = receipts {
        receipts.observe_roots(roots)?;
    }
    Ok(launch)
}

fn check_shims(inputs: &InputPaths) -> io::Result<()> {
    for name in &inputs.files {
        let path = Path::new(name);
        let physical = path.canonicalize()?;
        if path.components().any(|part| part.as_os_str() == "shims")
            || physical.file_name().is_some_and(|name| name == "mise")
        {
            return Err(io::Error::other(
                "a tool shim cannot prove its dispatched executable",
            ));
        }
    }
    Ok(())
}

fn runtime_roots(
    unit: &Unit,
    root: &Path,
    cwd: &Path,
    configs: &BTreeSet<String>,
    entries: &Entries,
    inputs: &InputPaths,
) -> io::Result<Roots> {
    let mut roots = Roots::default();
    if unit.tool == Tool::Mypy {
        if std::env::var_os("PYTHONHOME").is_some() || !unit.args.is_empty() {
            return Err(io::Error::other(
                "a Python launch override needs a fresh check",
            ));
        }
        python::observe(&mut roots, inputs, &entries.tool, cwd, true)?;
        for path in writes::cache_mypy(root, cwd, configs).map_err(|_| invalid())? {
            roots.import_path(path)?;
        }
    }
    if unit.tool == Tool::Ty {
        ty_roots(&mut roots, unit, root, cwd, configs)?;
    }
    Ok(roots)
}

fn ty_roots(
    roots: &mut Roots,
    unit: &Unit,
    root: &Path,
    cwd: &Path,
    configs: &BTreeSet<String>,
) -> io::Result<()> {
    // Ty can resolve a Python environment from a location outside the declared source tree.
    // An explicit custom resolver needs a fresh run, which binds the search roots it reports.
    if !unit.args.is_empty() {
        return Err(io::Error::other("ty arguments need a fresh check"));
    }
    for name in configs {
        let path = root.join(name);
        if fast_gate_observe::forbidden(&path) {
            return Err(invalid());
        }
        if !matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("ty.toml" | "pyproject.toml")
        ) {
            continue;
        }
        let Some(bytes) =
            fast_gate_home::regular::read(&path, 4 * 1024 * 1024).map_err(|_| invalid())?
        else {
            continue;
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        let config: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
        let custom = if path.ends_with("ty.toml") {
            config.contains_key("environment")
        } else {
            config
                .get("tool")
                .and_then(|tool| tool.get("ty"))
                .and_then(|ty| ty.get("environment"))
                .is_some()
        };
        if custom {
            return Err(io::Error::other(
                "a custom ty environment needs a fresh check",
            ));
        }
    }
    for directory in cwd.ancestors().take_while(|path| path.starts_with(root)) {
        roots.import_path(directory.join(".venv"))?;
    }
    for name in ["VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH"] {
        if let Some(paths) = std::env::var_os(name) {
            for path in std::env::split_paths(&paths) {
                roots.import_path(cwd.join(path))?;
            }
        }
    }
    Ok(())
}
