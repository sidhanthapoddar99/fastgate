//! What a pass of a pytest target depends on outside the checkout's own files: the interpreter, and
//! every installed package with its version and files. It reads files only, so a reused pass starts
//! no Python. A path into the checkout is written as `{root}`, so two worktrees with the same
//! packages give the same facts.

use crate::env::Python;
use fastgate_base::path::canonical;
use fastgate_run::language::PassInputs;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Lines of a package's `RECORD` whose files hold the environment's own path, so their hashes
/// differ between two worktrees. What they say is read on its own.
const OWN_PATH: [&str; 6] = [
    "../",
    "__editable__",
    ".pth,",
    "direct_url.json",
    "uv_cache.json",
    ".pyc,",
];

pub(crate) fn inputs(
    root: &Path,
    python: &Python,
    env: &BTreeMap<String, String>,
) -> Result<PassInputs, String> {
    let program = canonical(&python.program).map_err(|why| why.to_string())?;
    let Some(home) = &python.env else {
        return Err(format!(
            "{} is in no virtual environment, so its packages are not known",
            program.display()
        ));
    };
    let config = read(&home.join("pyvenv.cfg"))?;
    let shared =
        |line: &str| line.starts_with("include-system-site-packages") && !line.ends_with("false");
    if config.lines().any(|line| shared(line.trim())) {
        return Err("its environment also reads the system's packages".to_owned());
    }
    let mut facts = vec![
        ("python".to_owned(), program.display().to_string()),
        ("pyvenv.cfg".to_owned(), portable(&config, root)),
    ];
    for site in sites(home)? {
        for name in entries(&site)? {
            facts.extend(package(root, home, &site.join(&name), &name)?);
        }
    }
    // pytest and Python load more on the word of these.
    let vars = env
        .iter()
        .filter(|(name, _)| name.starts_with("PYTEST_") || name.starts_with("PYTHON"));
    facts.extend(vars.map(|(name, value)| (format!("env {name}"), portable(value, root))));
    Ok(PassInputs {
        folders: vec![root.to_owned()],
        files: vec![program],
        facts,
        ..PassInputs::default()
    })
}

/// The environment's package folders.
fn sites(home: &Path) -> Result<Vec<PathBuf>, String> {
    let lib = entries(&home.join("lib")).unwrap_or_default();
    let mut sites: Vec<_> = lib
        .iter()
        .map(|version| home.join("lib").join(version))
        .collect();
    sites.push(home.join("Lib"));
    sites.iter_mut().for_each(|site| site.push("site-packages"));
    sites.retain(|site| site.is_dir());
    // A file system that ignores case shows one folder under both names.
    sites.dedup_by_key(|site| canonical(&*site).ok());
    if sites.is_empty() {
        return Err(format!("{} has no package folder", home.display()));
    }
    Ok(sites)
}

/// What one entry of a package folder adds: a package, or a file that is read when Python starts.
fn package(
    root: &Path,
    home: &Path,
    path: &Path,
    name: &str,
) -> Result<Vec<(String, String)>, String> {
    if name.ends_with(".egg-info") || name.ends_with(".egg-link") {
        return Err(format!("{name} does not list the files of its package"));
    }
    if name.ends_with(".pth") || name.starts_with("__editable__") {
        let text = read(path)?;
        let mut folders = text
            .lines()
            .map(Path::new)
            .filter(|line| line.is_absolute());
        return match folders.find(|folder| !folder.starts_with(root) && !folder.starts_with(home)) {
            Some(folder) => Err(format!(
                "{name} adds {}, outside the checkout",
                folder.display()
            )),
            None => Ok(vec![(format!("path {name}"), portable(&text, root))]),
        };
    }
    let hash = |text: &str| fastgate_base::hex::encode(Sha256::digest(text));
    // A module that lies there on its own is in no package's list.
    if name.ends_with(".py") {
        return Ok(vec![(format!("module {name}"), hash(&read(path)?))]);
    }
    let Some(package) = name.strip_suffix(".dist-info") else {
        return Ok(Vec::new());
    };
    let record = read(&path.join("RECORD"))?;
    let mut lines: Vec<_> = record
        .lines()
        .filter(|line| !OWN_PATH.iter().any(|own| line.contains(own)))
        .collect();
    lines.sort_unstable();
    let mut facts = vec![(format!("package {package}"), hash(&lines.join("\n")))];
    if let Ok(origin) = read(&path.join("direct_url.json")) {
        let origin = portable(&origin, root);
        // Code that is edited outside the checkout changes with no sign here.
        if origin.contains("\"editable\"") && !origin.contains("file://{root}") {
            return Err(format!(
                "{package} is installed from outside the checkout: {origin}"
            ));
        }
        facts.push((format!("origin {package}"), origin));
    }
    Ok(facts)
}

fn portable(text: &str, root: &Path) -> String {
    text.replace(&root.display().to_string(), "{root}")
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|why| format!("{}: {why}", path.display()))
}

fn entries(folder: &Path) -> Result<Vec<String>, String> {
    let names = || -> std::io::Result<Vec<String>> {
        let entries = std::fs::read_dir(folder)?;
        entries
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect()
    };
    let mut names = names().map_err(|why| format!("{}: {why}", folder.display()))?;
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests;
