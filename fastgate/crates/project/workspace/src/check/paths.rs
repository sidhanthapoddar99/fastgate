//! Pure matching and validation of a native check's declared path operands.

use super::{Discovery, Unit};
use globset::{GlobSet, GlobSetBuilder};
use std::path::{Component, Path};
use std::sync::Arc;

/// A declared operand compiled for matching files relative to a unit's root.
#[derive(Debug)]
pub struct Entry {
    name: String,
    normalized: String,
    glob: Option<GlobSet>,
    /// What the `!` operands behind this one take back.
    back: Option<Arc<GlobSet>>,
}

impl Entry {
    fn new(name: &str) -> Result<Self, String> {
        let normalized = normalize(name)?;
        let glob = is_glob(&normalized)
            .then(|| glob(&normalized))
            .transpose()?;
        Ok(Self {
            name: name.to_owned(),
            normalized,
            glob,
            back: None,
        })
    }

    /// The original declaration, for reporting problems at the supplied operand.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The spelling passed to tools, without ordinary dot components.
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// Whether the tool gets the files of this operand by name, because no word of its own says
    /// which ones they are: a glob, and a folder that some files are taken from.
    pub fn is_glob(&self) -> bool {
        self.glob.is_some() || self.back.is_some()
    }

    /// Whether a path relative to the project root is in this operand.
    pub fn matches(&self, unit: &Unit, project_path: &str) -> bool {
        unit.from_root(project_path).is_some_and(|path| {
            let holds = self.glob.as_ref().map_or_else(
                || self.normalized.is_empty() || under(path, &self.normalized),
                |glob| glob.is_match(path),
            );
            holds && !self.back.as_ref().is_some_and(|back| back.is_match(path))
        })
    }
}

/// The paths relative to the project's root, with ordinary dot components removed.
pub fn normalize(path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_string_lossy()),
            _ => {
                return Err(format!(
                    "`{path}` must be relative without parent components"
                ));
            }
        }
    }
    Ok(parts.join("/"))
}

/// Whether a path is inside the unit's declared operands before tool discovery.
pub fn within_operands(unit: &Unit, path: &str) -> Result<bool, String> {
    Ok(entries(unit)?.iter().any(|entry| entry.matches(unit, path)))
}

/// Compile each declared operand, using the unit root when no paths are given. One that starts
/// with `!` takes files back from those before it.
pub fn entries(unit: &Unit) -> Result<Vec<Entry>, String> {
    if unit.tool.discovery() == Discovery::ProjectFile && !unit.paths.is_empty() {
        return Err(format!(
            "{} reads its own project file and takes no path",
            unit.tool.name()
        ));
    }
    if unit.paths.is_empty() {
        return Ok(vec![Entry::new(".")?]);
    }
    let mut found = Vec::new();
    let mut back: Vec<&str> = Vec::new();
    // How many of `back` are in the set. A list can have hundreds, mostly side by side.
    let mut last: (usize, Option<Arc<GlobSet>>) = (0, None);
    for path in unit.paths.iter().rev() {
        if let Some(taken) = path.strip_prefix('!') {
            back.push(taken);
            continue;
        }
        if back.len() > last.0 {
            last = (back.len(), Some(Arc::new(folders_and_globs(&back)?)));
        }
        let mut entry = Entry::new(path)?;
        entry.back.clone_from(&last.1);
        found.push(entry);
    }
    if back.len() > last.0 {
        // One that stands before every operand takes nothing back, and must be right all the same.
        folders_and_globs(&back)?;
    }
    found.reverse();
    Ok(found)
}

/// Each name with all that lies below it.
fn folders_and_globs(names: &[&str]) -> Result<GlobSet, String> {
    let mut set = GlobSetBuilder::new();
    for name in names {
        let name = normalize(name)?;
        for pattern in [name.clone(), format!("{name}/**")] {
            let glob = fastgate_base::glob::path(&pattern);
            set.add(glob.map_err(|e| format!("`{pattern}` is not a valid glob: {e}"))?);
        }
    }
    set.build().map_err(|e| e.to_string())
}

/// A path as a word no tool takes for an option.
pub fn word(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    }
}

/// Whether the spelling contains a glob metacharacter.
pub fn is_glob(path: &str) -> bool {
    path.contains(['*', '?', '[', '{'])
}

fn under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A glob matched with `/` as a separator: `*` stays in one folder.
pub fn glob(pattern: &str) -> Result<GlobSet, String> {
    let g = fastgate_base::glob::path(pattern)
        .map_err(|e| format!("`{pattern}` is not a valid glob: {e}"))?;
    GlobSetBuilder::new()
        .add(g)
        .build()
        .map_err(|e| e.to_string())
}
