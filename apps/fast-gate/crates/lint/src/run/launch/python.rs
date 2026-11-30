//! Site and import roots of the Python interpreter selected by a checker launcher.

use super::{InputPaths, invalid};
use crate::inputs::Roots;
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn observe(
    roots: &mut Roots,
    inputs: &InputPaths,
    executable: &Path,
    cwd: &Path,
) -> io::Result<()> {
    if let Some(environment) = executable
        .parent()
        .and_then(Path::parent)
        .filter(|path| path.join("pyvenv.cfg").is_file())
    {
        roots.tree(environment.to_owned());
    }
    for input in &inputs.files {
        let interpreter = Path::new(input);
        if python_name(interpreter).is_some() {
            interpreter_roots(roots, interpreter)?;
        }
    }
    for name in ["PYTHONPATH", "MYPYPATH"] {
        if let Some(paths) = std::env::var_os(name) {
            for path in std::env::split_paths(&paths) {
                existing_tree(roots, cwd.join(path))?;
            }
        }
    }
    Ok(())
}

fn interpreter_roots(roots: &mut Roots, interpreter: &Path) -> io::Result<()> {
    let installed = interpreter.canonicalize()?;
    let prefix = interpreter
        .parent()
        .and_then(Path::parent)
        .ok_or_else(invalid)?;
    if prefix.join("pyvenv.cfg").is_file() {
        roots.tree(prefix.to_owned());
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
            existing_tree(roots, prefix.join(library).join(format!("python{version}")))?;
        }
    }
    if let Some(home) = std::env::var_os("PYTHONUSERBASE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local")))
    {
        existing_tree(
            roots,
            home.join("lib")
                .join(format!("python{version}/site-packages")),
        )?;
    }
    Ok(())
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
