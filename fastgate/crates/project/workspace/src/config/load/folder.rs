//! The project's own `.fastgate/` folder, which people write and Git keeps: `boundaries/*.toml`,
//! `skip.toml` and the project root’s `.fastignore` belong to the project, and `local/*.toml` to one person. The reads
//! table is read by the runs that use it.

use super::layers::Found;
use super::{Layer, LayerKind, boundary_file};
use crate::config::de::Sourced;
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

/// The folder's name at the project root. fastgate's home has the same name in the user's home.
pub const PROJECT_FOLDER: &str = ".fastgate";

/// Whether `path`, from the project root with `/` between folders, is the project's own folder or
/// lies in it. What it holds is fastgate's config, never a project's source or a folder of one.
pub fn in_project_folder(path: &str) -> bool {
    path.strip_prefix(PROJECT_FOLDER)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folder's part that each person keeps out of Git.
pub const LOCAL_FOLDER: &str = ".fastgate/local";

/// The paths every boundary leaves out, one per line as in a `.gitignore`.
pub const FASTIGNORE: &str = ".fastignore";
pub(in crate::config) const OLD_FASTIGNORE: &str = ".fastgate/.fastignore";

const BOUNDARIES: &str = ".fastgate/boundaries/*.toml";
pub(super) const RESOURCES: &str = ".fastgate/resources/**/*.yaml";
const SKIPS: &str = ".fastgate/skip.toml";
const LOCALS: &str = ".fastgate/local/*.toml";

/// Which part of the folder a config file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config) enum Part {
    /// One boundary with its targets.
    Boundary,
    /// A self-contained service, named by its file stem.
    Resource,
    /// The paths every boundary leaves out.
    Ignored,
    Skips,
    Local,
}

impl Part {
    /// The part that `file` is, or `None` when it lies elsewhere in the project.
    pub(in crate::config) fn of(root: &Path, file: &Path) -> Option<Self> {
        let inside = file.strip_prefix(root).ok()?;
        let parent = inside.parent()?;
        if parent.starts_with(crate::config::keys::resource::SCRIPTS) {
            return None;
        }
        if parent.starts_with(".fastgate/resources") && inside.extension()? == "yaml" {
            Some(Self::Resource)
        } else if inside == Path::new(SKIPS) {
            Some(Self::Skips)
        } else if inside == Path::new(FASTIGNORE) {
            Some(Self::Ignored)
        } else if parent == Path::new(LOCAL_FOLDER) {
            Some(Self::Local)
        } else {
            boundary_file::name_of(inside).map(|_| Self::Boundary)
        }
    }
}

/// The globs of the folder's config files. None when the folder is fastgate's own home, which
/// holds the machine's files and no project's.
pub(in crate::config) fn globs(
    root: &Path,
    home: Option<&Path>,
    user_home: Option<&Path>,
) -> Vec<Sourced<String>> {
    if is_home(root, home, user_home) {
        return Vec::new();
    }
    [BOUNDARIES, RESOURCES, FASTIGNORE, SKIPS, LOCALS]
        .map(|glob| Sourced {
            key: PROJECT_FOLDER.into(),
            ..Sourced::default_value(glob.to_owned())
        })
        .into()
}

/// Whether the project's folder is fastgate's home: the one in use, or the default one.
pub fn is_home(root: &Path, home: Option<&Path>, user_home: Option<&Path>) -> bool {
    let real = |path: PathBuf| fastgate_base::path::canonical(&path).unwrap_or(path);
    let folder = real(root.join(PROJECT_FOLDER));
    let default = user_home.map(|user| user.join(PROJECT_FOLDER));
    home.map(Path::to_path_buf)
        .into_iter()
        .chain(default)
        .any(|home| real(home) == folder)
}

/// Keeps `skip.toml` to the skip list, so nobody looks for a target or a setting there.
pub(super) fn only_skips(tree: &mut Node, found: &mut Found) {
    let Some(table) = tree.table_mut() else {
        return;
    };
    let others: Vec<String> = table
        .entries
        .keys()
        .filter(|key| *key != "skip")
        .cloned()
        .collect();
    for key in others {
        if let Some(entry) = table.entries.remove(&key) {
            let refused = Diagnostic::error(
                &codes::config::NOT_IN_INCLUDE,
                format!(
                    "`{key}` is set in {SKIPS}, which holds only `[[skip]]`; set it in fastgate.toml"
                ),
            );
            found.faults.push(entry.key_source.place(refused, &key));
        }
    }
}

/// Makes each target that only a person's local files define `opt-in`, unless one of them sets
/// `selection`. The value has the place of the target, which is why it is so.
pub(super) fn opt_in(root: &Path, layers: &mut [Layer]) {
    let inside = |layer: &Layer| {
        let file = layer.file.as_deref();
        file.is_some_and(|file| Part::of(root, file) == Some(Part::Local))
    };
    let defines = |layer: &Layer, name: &str| {
        !matches!(layer.kind, LayerKind::Global | LayerKind::Reserve)
            && layer.tree.at(&["target", name]).is_some()
    };
    for index in 0..layers.len() {
        if !inside(&layers[index]) {
            continue;
        }
        let targets = layers[index].tree.at(&["target"]).and_then(Node::table);
        let names: Vec<String> = targets.map_or_else(Vec::new, |targets| {
            targets.entries.keys().cloned().collect()
        });
        for name in names {
            let set = |layer: &Layer| layer.tree.at(&["target", &name, "selection"]).is_some();
            let kept = layers
                .iter()
                .any(|layer| set(layer) || (defines(layer, &name) && !inside(layer)));
            let target = layers[index].tree.at(&["target", &name]);
            let Some(source) = target.map(|target| target.source.clone()) else {
                continue;
            };
            if !kept {
                let path = ["target", &name, "selection"];
                layers[index].tree.put(&path, chosen(source));
            }
        }
    }
}

fn chosen(source: Source) -> Entry {
    Entry {
        key_source: source.clone(),
        node: Node::new(Value::String("opt-in".into()), source),
    }
}
