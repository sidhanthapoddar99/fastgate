//! Resolve path keys against the project and any explicitly declared external roots.

use crate::de::Sourced;
use crate::keys::project::ProjectFile;
use crate::load::path::{expand, is_glob};
use fast_gate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

mod glob;

/// One external tree and the checks that read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalInput {
    pub root: PathBuf,
    pub targets: BTreeSet<String>,
}

pub(super) struct Paths<'a> {
    root: PathBuf,
    home: Option<&'a Path>,
    pub external: Vec<ExternalInput>,
}

impl<'a> Paths<'a> {
    pub fn new(
        root: &Path,
        home: Option<&'a Path>,
        project: &ProjectFile,
        faults: &mut Vec<Diagnostic>,
    ) -> Self {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let external = project
            .external
            .iter()
            .filter_map(|(name, item)| external(name, item, &root, home, project, faults))
            .collect();
        Self {
            root,
            home,
            external,
        }
    }

    /// The path as written, for matching changes to a link or an ancestor of a path.
    pub fn written(&self, key: &Sourced<String>) -> Result<PathBuf, String> {
        expand(&self.root, self.home, &key.value)
            .map(|path| by_spelling(&path))
            .map_err(str::to_owned)
    }

    pub fn literal(&self, key: &Sourced<String>) -> Result<PathBuf, String> {
        let path = expand(&self.root, self.home, &key.value).map_err(str::to_owned)?;
        self.checked_path(&path)
    }

    pub fn runner_path(
        &self,
        key: &Sourced<String>,
        different_cwd: bool,
    ) -> Result<String, String> {
        let resolved = self.literal(key)?;
        let form = if different_cwd {
            &resolved
        } else {
            resolved
                .strip_prefix(&self.root)
                .map_or(resolved.as_path(), |relative| {
                    if relative.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        relative
                    }
                })
        };
        form.to_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "this runner needs a nonempty UTF-8 path".into())
    }

    pub fn default_manifest(&self, different_cwd: bool) -> Option<String> {
        if different_cwd {
            self.root
                .join("Cargo.toml")
                .into_os_string()
                .into_string()
                .ok()
        } else {
            Some("Cargo.toml".into())
        }
    }

    pub fn glob(&self, key: &Sourced<String>) -> Result<String, String> {
        expand(&self.root, self.home, &key.value)?;
        let parts: Vec<_> = key.value.split('/').collect();
        let first_pattern = parts.iter().position(|part| is_glob(part));
        let (base, suffix) = match first_pattern {
            Some(index) => {
                if parts[index..].contains(&"..") {
                    return Err("a file glob cannot cross a parent after a wildcard".into());
                }
                let start = parts[..index].join("/");
                let base = if start.is_empty() {
                    if key.value.starts_with('/') { "/" } else { "." }
                } else {
                    &start
                };
                (
                    self.checked_path(&expand(&self.root, self.home, base)?)?,
                    parts[index..].join("/"),
                )
            }
            None => (self.literal(key)?, String::new()),
        };
        if !suffix.is_empty() {
            self.check_glob_links(&base, &suffix)?;
        }
        let parent = base.strip_prefix(&self.root).unwrap_or(&base);
        let pattern = if suffix.is_empty() {
            parent.to_path_buf()
        } else {
            parent.join(suffix)
        };
        pattern
            .into_os_string()
            .into_string()
            .map_err(|_| "a glob needs a UTF-8 folder".into())
    }

    fn checked_path(&self, path: &Path) -> Result<PathBuf, String> {
        let known = canonical_prefix(path)
            .map_err(|error| format!("the path could not be resolved: {error}"))?;
        if known.starts_with(&self.root)
            || known == by_spelling(path)
            || self
                .external
                .iter()
                .any(|outside| known.starts_with(&outside.root))
        {
            Ok(known)
        } else {
            Err("a link leads outside the project and its declared external roots".into())
        }
    }
}

fn external(
    name: &str,
    item: &Sourced<crate::keys::project::ExternalDef>,
    root: &Path,
    home: Option<&Path>,
    project: &ProjectFile,
    faults: &mut Vec<Diagnostic>,
) -> Option<ExternalInput> {
    super::names::check_name(name, item, "external", faults);
    let path = &item.value.root;
    let folder = match expand(root, home, &path.value)
        .map_err(str::to_owned)
        .and_then(|p| p.canonicalize().map_err(|e| e.to_string()))
    {
        Ok(folder) if folder.is_dir() => folder,
        result => {
            let why = result
                .err()
                .unwrap_or_else(|| "the root is not a directory".into());
            faults.push(path.diagnostic(&codes::config::BAD_VALUE, why));
            return None;
        }
    };
    if folder.parent().is_none() {
        faults.push(path.diagnostic(
            &codes::config::BAD_VALUE,
            "an external root must be below /",
        ));
        return None;
    }
    let targets = item
        .value
        .targets
        .iter()
        .filter_map(|target| {
            if project.target.contains_key(&target.value) {
                Some(target.value.clone())
            } else {
                faults.push(target.diagnostic(
                    &codes::config::BAD_VALUE,
                    "this external tree names an undeclared target",
                ));
                None
            }
        })
        .collect::<BTreeSet<_>>();
    if targets.is_empty() {
        faults.push(item.diagnostic(
            &codes::config::BAD_VALUE,
            "an external tree needs at least one target",
        ));
    }
    Some(ExternalInput {
        root: folder,
        targets,
    })
}

/// Compare an explicit path with its resolved path to distinguish a named external location
/// from a link that silently leads outside.
fn by_spelling(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => result.push(part.as_os_str()),
        }
    }
    result
}

/// A file or build directory need not exist yet. Resolve its existing prefix and keep the suffix,
/// but treat a dangling symlink as an error instead of treating it as a missing output.
fn canonical_prefix(path: &Path) -> std::io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(real) => Ok(real),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match path.symlink_metadata() {
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                    match (path.parent(), path.file_name()) {
                        (Some(parent), Some(name)) => Ok(canonical_prefix(parent)?.join(name)),
                        _ => Err(error),
                    }
                }
                Ok(_) => Err(error),
                Err(access) => Err(access),
            }
        }
        Err(error) => Err(error),
    }
}
