//! What a pass of a pytest target depends on outside the checkout's own files: the interpreter and
//! the packages of its environment. It reads files only, so a reused pass starts no Python.

use crate::env::Python;
use fastgate_base::path::canonical;
use fastgate_run::language::{Fact, PassInputs};
use fastgate_workspace::imports::python::CONFIGS;
use std::path::{Path, PathBuf};

/// The settings in the folders above the checkout at `root`, which pytest takes when no folder from
/// `cwd` up to there has any, and the `conftest.py` files that it then loads from there too.
fn above(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let settles = |path: &PathBuf| {
        let named = path
            .file_stem()
            .is_some_and(|stem| stem.to_string_lossy().ends_with("pytest"));
        // The other files hold settings of many tools. `[tool:pytest]` is the one in `setup.cfg`.
        let text = || std::fs::read_to_string(path).unwrap_or_default();
        let sections = ["[pytest]", "[tool.pytest", "[tool:pytest]"];
        path.is_file() && (named || sections.iter().any(|section| text().contains(section)))
    };
    let found = |folder: &Path| {
        CONFIGS
            .map(|name| folder.join(name))
            .into_iter()
            .find(settles)
    };
    let mut own = cwd
        .ancestors()
        .take_while(|folder| folder.starts_with(root));
    if own.any(|folder| found(folder).is_some()) {
        return Vec::new();
    }
    let mut tests = Vec::new();
    for folder in root.ancestors().skip(1) {
        tests.push(folder.join("conftest.py"));
        if let Some(config) = found(folder) {
            tests.retain(|path| path.is_file());
            tests.push(config);
            return tests;
        }
    }
    Vec::new()
}

pub(crate) fn inputs(root: &Path, cwd: &Path, python: &Python) -> Result<PassInputs, String> {
    let program = canonical(&python.program).map_err(|why| why.to_string())?;
    let Some(home) = &python.env else {
        return Err(format!(
            "{} is in no virtual environment, so its packages are not known",
            program.display()
        ));
    };
    Ok(PassInputs {
        folders: vec![root.to_owned()],
        // No root: the runner gives pytest its cache and temporary folders outside the checkout on
        // each run, and `.pytest_cache` and `__pycache__` are on the shared list of caches.
        build_outputs: Vec::new(),
        // A pass from before the reporter counted loaded modules has no proof for them.
        facts: vec![
            Fact::plain("python", program.display().to_string()),
            Fact::plain("pytest loaded inputs", "2"),
        ],
        files: [vec![program], above(root, cwd)].concat(),
        python: Some(home.clone()),
        ..PassInputs::default()
    })
}
