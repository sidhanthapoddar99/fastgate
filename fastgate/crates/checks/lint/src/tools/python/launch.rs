//! Site and import roots of the Python interpreter selected by a checker launcher.

use crate::inputs::Roots;
use crate::run::invoke;
use crate::run::launch::invalid;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The fault when mypy's pinned configs changed before it started.
pub(crate) fn config_changed(unit: &Unit) -> Box<Diagnostic> {
    invoke::error(
        &code::INPUT_CHANGED,
        format!(
            "{}: mypy's verified config changed before launch or could not be rechecked",
            unit.name
        ),
    )
}

/// Binds the virtual environment, interpreter sites and import paths the checker's interpreter
/// reads, among the launch's `files`.
pub(crate) fn observe(
    roots: &mut Roots,
    files: &BTreeSet<String>,
    executable: Option<&Path>,
    cwd: &Path,
) -> io::Result<()> {
    let mut sites = BTreeSet::new();
    if let Some(environment) = executable
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|path| path.join("pyvenv.cfg").is_file())
    {
        virtualenv(roots, &mut sites, environment)?;
    }
    for input in files {
        let interpreter = Path::new(input);
        if python_name(interpreter).is_some() {
            interpreter_roots(roots, &mut sites, interpreter)?;
        }
    }
    for name in ["PYTHONPATH", "MYPYPATH"] {
        if let Some(paths) = std::env::var_os(name) {
            for path in std::env::split_paths(&paths) {
                roots.import_path(cwd.join(path))?;
            }
        }
    }
    for site in sites {
        observe_site(roots, &site)?;
    }
    Ok(())
}

/// The virtual environment that a checker loads packages from: for ty the one its variables name,
/// and for mypy the one that it runs from.
pub(crate) fn environment_of(unit: &Unit, root: &Path, programs: &[PathBuf]) -> Option<PathBuf> {
    match unit.tool {
        Tool::Ty => ["VIRTUAL_ENV", "CONDA_PREFIX"]
            .iter()
            .filter_map(std::env::var_os)
            .find(|home| !home.is_empty())
            .map(|home| unit.cwd(root).join(home)),
        Tool::Mypy => {
            let mut homes = programs.iter().filter_map(|path| path.parent()?.parent());
            let home = homes.find(|home| home.join("pyvenv.cfg").is_file());
            home.map(Path::to_owned)
        }
        _ => None,
    }
}

fn interpreter_roots(
    roots: &mut Roots,
    sites: &mut BTreeSet<PathBuf>,
    interpreter: &Path,
) -> io::Result<()> {
    let installed = fastgate_base::path::canonical(interpreter)?;
    let prefix = interpreter
        .parent()
        .and_then(Path::parent)
        .ok_or_else(invalid)?;
    if prefix.join("pyvenv.cfg").is_file() {
        virtualenv(roots, sites, prefix)?;
    }
    let version = python_name(&installed).and_then(|name| name.strip_prefix("python"));
    let Some(version) = version.filter(|name| name.starts_with(char::is_numeric)) else {
        return Ok(());
    };
    let prefix = installed
        .parent()
        .and_then(Path::parent)
        .ok_or_else(invalid)?;
    for prefix in [prefix, Path::new("/usr/local")] {
        for library in ["lib", "lib64"] {
            let stdlib = prefix.join(library).join(format!("python{version}"));
            existing_tree(roots, stdlib.clone())?;
            sites.insert(stdlib.join("site-packages"));
        }
        if prefix == Path::new("/usr") || prefix == Path::new("/usr/local") {
            sites.insert(prefix.join(format!("lib/python{version}/dist-packages")));
            sites.insert(prefix.join("lib/python3/dist-packages"));
        }
    }
    if let Some(home) = std::env::var_os("PYTHONUSERBASE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local")))
    {
        sites.insert(home.join(format!("lib/python{version}/site-packages")));
    }
    Ok(())
}

fn virtualenv(roots: &mut Roots, sites: &mut BTreeSet<PathBuf>, prefix: &Path) -> io::Result<()> {
    roots.tree(prefix.to_owned());
    for library in [prefix.join("lib"), prefix.join("lib64")] {
        for entry in read_dir(&library)?.into_iter().flatten() {
            let path = entry?.path();
            if python_name(&path).is_some() && path.is_dir() {
                sites.insert(path.join("site-packages"));
            }
        }
    }
    Ok(())
}

fn observe_site(roots: &mut Roots, site: &Path) -> io::Result<()> {
    let Some(entries) = read_dir(site)? else {
        // Remember the missing name so a site directory added during startup cannot go unseen.
        return roots.import_path(site.to_owned());
    };
    roots.tree(site.to_owned());
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "pth")
            && !path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
        {
            observe_pth(roots, site, &path)?;
        }
    }
    Ok(())
}

fn observe_pth(roots: &mut Roots, site: &Path, path: &Path) -> io::Result<()> {
    let physical = fastgate_base::path::canonical(path)?;
    if fastgate_base::forbidden(&physical) {
        return Err(invalid());
    }
    let bytes = fastgate_base::fs::regular::read(&physical, 4 * 1024 * 1024)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Python versions disagree about extra Unicode line separators in .pth files.
    // Refuse ambiguous input before interpreting any line as a comment or executable.
    if text.chars().any(|ch| {
        (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
            || matches!(ch, '\u{2028}' | '\u{2029}')
    }) {
        return Err(invalid());
    }
    roots.entry(path.to_owned());
    for line in text.split(['\r', '\n']) {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("import ") || line.starts_with("import\t") {
            continue;
        }
        roots.import_path(site.join(line.trim_end()))?;
    }
    Ok(())
}

fn read_dir(path: &Path) -> io::Result<Option<std::fs::ReadDir>> {
    if fastgate_base::forbidden(path) {
        return Err(invalid());
    }
    match path.read_dir() {
        Ok(entries) => Ok(Some(entries)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn existing_tree(roots: &mut Roots, path: PathBuf) -> io::Result<()> {
    match path.metadata() {
        Ok(meta) if meta.is_dir() => roots.tree(path),
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    Ok(())
}

fn python_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let suffix = name.strip_prefix("python")?;
    suffix
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
        .then_some(name)
}
