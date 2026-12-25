//! Resolve path keys against the project and any explicitly declared external roots.

use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::load::path::{expand, is_glob};
use fastgate_diag::{Diagnostic, codes, findings::finding::lexical};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod glob;

/// The one word that `env` values replace.
pub const ROOT_WORD: &str = "{root}";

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
    pub(super) fn new(
        root: &Path,
        home: Option<&'a Path>,
        project: &ProjectFile,
        faults: &mut Vec<Diagnostic>,
    ) -> Self {
        let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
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

    /// What stands for `{root}`. A checkout whose path is not valid text keeps the word, because no
    /// other text names it.
    pub(super) fn root_text(&self) -> &str {
        self.root.to_str().unwrap_or(ROOT_WORD)
    }

    /// `env` as a child gets it, with `{root}` replaced by the checkout's own path. Every reader of
    /// a target's or a step's variables gets them from here, so none can meet the word itself.
    pub(super) fn rooted(
        &self,
        env: &BTreeMap<String, Sourced<String>>,
    ) -> BTreeMap<String, String> {
        let root = self.root_text();
        env.iter()
            .map(|(name, text)| (name.clone(), text.value.replace(ROOT_WORD, root)))
            .collect()
    }

    /// The expanded spelling, retaining parent components that can follow a link.
    pub(super) fn written(&self, key: &Sourced<String>) -> Result<PathBuf, String> {
        expand(&self.root, self.home, &key.value).map_err(str::to_owned)
    }

    pub(super) fn literal(&self, key: &Sourced<String>) -> Result<PathBuf, String> {
        let path = expand(&self.root, self.home, &key.value).map_err(str::to_owned)?;
        self.checked_path(&path)
    }

    pub(super) fn runner_path(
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

    pub(super) fn glob(&self, spelling: &str) -> Result<String, String> {
        expand(&self.root, self.home, spelling)?;
        let parts: Vec<_> = spelling.split('/').collect();
        let first_pattern = parts.iter().position(|part| is_glob(part));
        let (base, suffix) = match first_pattern {
            Some(index) => {
                if parts[index..].contains(&"..") {
                    return Err("a file glob cannot cross a parent after a wildcard".into());
                }
                let start = parts[..index].join("/");
                let base = if start.is_empty() {
                    if spelling.starts_with('/') { "/" } else { "." }
                } else {
                    &start
                };
                (
                    self.checked_path(&expand(&self.root, self.home, base)?)?,
                    // `*/dist/` names the same folder as `*/dist`, and as a glob it matches nothing.
                    parts[index..].join("/").trim_end_matches('/').to_owned(),
                )
            }
            None => (
                self.checked_path(&expand(&self.root, self.home, spelling)?)?,
                String::new(),
            ),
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
        // The resolved folder is written with the platform's separator; the glob dialect and the
        // checks on a glob read `/`.
        fastgate_base::path::slashes(&pattern).ok_or_else(|| "a glob needs a UTF-8 folder".into())
    }

    fn checked_path(&self, path: &Path) -> Result<PathBuf, String> {
        let known = canonical_prefix(path)
            .map_err(|error| format!("the path could not be resolved: {error}"))?;
        if known.starts_with(&self.root)
            // The path names its outside location itself; no link silently led there.
            || known == lexical(path)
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

/// Re-resolve a step path at the moment of use. A generated directory can appear, but
/// another canonical destination means the checked declaration no longer owns that path.
pub(super) fn verify_step(
    root: &Path,
    external: &[ExternalInput],
    step: &super::runs::Step,
) -> fastgate_diag::Result<()> {
    let home = std::env::home_dir();
    let paths = Paths {
        root: fastgate_base::path::canonical(root).map_err(|error| {
            Diagnostic::error(
                &codes::config::UNREADABLE,
                format!("the project root could not be verified: {error}"),
            )
        })?,
        home: home.as_deref(),
        external: external.to_vec(),
    };
    for configured in step.inputs.iter().chain(&step.outputs) {
        let fault = |why: String| {
            Diagnostic::error(
                &codes::config::BAD_VALUE,
                format!(
                    "step path `{}` could not be verified: {why}",
                    configured.spelling,
                ),
            )
            .at(configured.source.clone())
        };
        let now = paths.glob(&configured.spelling).map_err(fault)?;
        if now != configured.glob {
            return Err(fault(
                "it resolves to a different location than when the run was planned".into(),
            )
            .into());
        }
    }
    Ok(())
}

fn external(
    name: &str,
    item: &Sourced<crate::config::keys::project::ExternalDef>,
    root: &Path,
    home: Option<&Path>,
    project: &ProjectFile,
    faults: &mut Vec<Diagnostic>,
) -> Option<ExternalInput> {
    super::names::check_name(name, item, "external", faults);
    let path = &item.value.root;
    let folder = match expand(root, home, &path.value)
        .map_err(str::to_owned)
        .and_then(|p| fastgate_base::path::canonical(p).map_err(|e| e.to_string()))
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

/// A file or build directory need not exist yet. Resolve its existing prefix and keep the suffix,
/// but treat a dangling symlink as an error instead of treating it as a missing output.
fn canonical_prefix(path: &Path) -> std::io::Result<PathBuf> {
    match fastgate_base::path::canonical(path) {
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
