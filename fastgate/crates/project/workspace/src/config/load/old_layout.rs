//! The layout of fastgate 0.3.2 and older, which no load reads: boundaries, targets and the ignore
//! list in `fastgate.toml` or its includes, the line files `.fastgate/boundaries/<name>/settings`
//! and the folder `.fastgate/targets/`. A project that still has any of it stops with the command
//! that converts it, and with nothing else, because every other fault would follow from it.

use super::folder::{FASTIGNORE, OLD_FASTIGNORE, Part};
use super::{Layer, LayerKind, boundary_file};
use crate::config::tree::{Entry, Node, join_key};
use fastgate_base::config_files::OLD_MAIN;
use fastgate_diag::{Diagnostic, Location, codes};
use std::path::Path;

/// The folder that held more targets.
pub(in crate::config) const TARGETS: &str = ".fastgate/targets";
/// The file each boundary's folder held.
pub(in crate::config) const SETTINGS: &str = "settings";

/// One error for each file or folder of the old layout, and one for each boundary that both
/// layouts define, in the order the loader read the files. Empty for a project in the layout of
/// today. `in_folder`: the project's `.fastgate/` is its own and not fastgate's home.
pub(super) fn refusals(root: &Path, layers: &[Layer], in_folder: bool) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for layer in layers {
        for (path, entry) in removed(&layer.tree) {
            let to = if path.starts_with("cache.") {
                FASTIGNORE
            } else {
                "reads"
            };
            let why =
                format!("`{path}` was removed. Run `fastgate config migrate` to move it to `{to}`");
            out.push(entry.key_source.place(refusal(why), &path));
        }
        let own = layer.file.as_deref().and_then(|file| Part::of(root, file));
        if matches!(layer.kind, LayerKind::Project | LayerKind::Include) && own.is_none() {
            inline(layer, layers, &mut out);
        }
    }
    if in_folder {
        folders(root, &mut out);
    }
    out
}

/// Only the migrator may read these keys, even when another layer overrides them.
pub(in crate::config) fn removed(tree: &Node) -> Vec<(String, &Entry)> {
    let mut keys = Vec::new();
    for name in ["exclude", "include-ignored"] {
        if let Some(entry) = tree.entry(&["cache", name]) {
            keys.push((format!("cache.{name}"), entry));
        }
    }
    for kind in ["boundary", "target"] {
        if let Some(table) = tree.at(&[kind]).and_then(Node::table) {
            for (name, item) in &table.entries {
                if let Some(entry) = item.node.entry(&["include-ignored"]) {
                    keys.push((join_key(&join_key(kind, name), "include-ignored"), entry));
                }
            }
        }
    }
    keys
}

/// What a project file or an include still holds.
fn inline(layer: &Layer, layers: &[Layer], out: &mut Vec<Diagnostic>) {
    let mut left = Vec::new();
    let named = |key: &str| layer.tree.at(&[key]).and_then(Node::table);
    for (name, entry) in named("boundary").into_iter().flat_map(|t| &t.entries) {
        match has_file(layers, name) {
            true => out.push(twice(name, entry)),
            false => left.push(("`[boundary.<name>]`", entry)),
        }
    }
    let targets = named("target").into_iter().flat_map(|t| &t.entries);
    left.extend(targets.map(|(_, entry)| ("`[target.<name>]`", entry)));
    let ignore = layer.tree.entry(&["ignore"]);
    left.extend(ignore.map(|entry| ("`ignore`", entry)));
    let Some((_, first)) = left.first() else {
        return;
    };
    let mut kinds: Vec<&str> = left.iter().map(|(kind, _)| *kind).collect();
    kinds.dedup();
    let why = format!(
        "this file holds {}, the layout of fastgate 0.3.2 and older. Each boundary now has a file \
         of its own with its targets, `{}/<name>.toml`, and the paths every boundary skips are in \
         `{FASTIGNORE}`. `fastgate config migrate` converts the project",
        listed(&kinds),
        boundary_file::FOLDER
    );
    out.push(first.key_source.place(refusal(why), ""));
}

fn listed(kinds: &[&str]) -> String {
    match kinds {
        [only] => (*only).to_owned(),
        [first, rest @ ..] => rest
            .iter()
            .fold((*first).to_owned(), |all, kind| format!("{all}, {kind}")),
        [] => String::new(),
    }
}

/// Whether boundary `name` has a file of its own among the files read.
fn has_file(layers: &[Layer], name: &str) -> bool {
    let path = boundary_file::path_of(name);
    let mut files = layers.iter().filter_map(|layer| layer.file.as_deref());
    files.any(|file| file.ends_with(&path))
}

fn twice(name: &str, entry: &Entry) -> Diagnostic {
    let key = join_key("boundary", name);
    let own = boundary_file::path_of(name);
    let why = format!(
        "boundary `{name}` is defined twice: here as `[{key}]` and in `{}`. A boundary lives in its \
         own file, so move what is missing there and remove it from here",
        own.display()
    );
    let diag = Diagnostic::error(&codes::config::BOUNDARY_FILE, why);
    entry.key_source.place(diag, &key)
}

/// The folders that only the old layout has. Each look is one listing, and a project without the
/// folder pays a failed open.
fn folders(root: &Path, out: &mut Vec<Diagnostic>) {
    if std::fs::symlink_metadata(root.join(OLD_FASTIGNORE)).is_ok() {
        let why = format!(
            "`{OLD_FASTIGNORE}` moved to `{FASTIGNORE}` at the project root. Run `fastgate config migrate`"
        );
        out.push(refusal(why).at(Location::file(OLD_FASTIGNORE)));
    }
    let toml = |name: &str, _| name.ends_with(".toml");
    if let Some(name) = first(&root.join(TARGETS), toml) {
        let why = format!(
            "fastgate no longer reads `{TARGETS}/`: a target lives in the file of the boundary it \
             tests, `{}/<name>.toml`. `fastgate config migrate` converts the project",
            boundary_file::FOLDER
        );
        out.push(refusal(why).at(Location::file(format!("{TARGETS}/{name}"))));
    }
    let folder = |_: &str, is_dir: bool| is_dir;
    if let Some(name) = first(&root.join(boundary_file::FOLDER), folder) {
        let why = format!(
            "a boundary is now one TOML file, `{}`, and no folder with a `{SETTINGS}` file. \
             `fastgate config migrate` converts the project",
            boundary_file::path_of(&name).display()
        );
        let at = format!("{}/{name}", boundary_file::FOLDER);
        out.push(refusal(why).at(Location::file(at)));
    }
    let stray =
        |name: &str, is_dir: bool| !is_dir && !name.ends_with(".toml") && !name.ends_with(".yaml");
    if let Some(name) = first(&root.join(boundary_file::FOLDER), stray) {
        let at = format!("{}/{name}", boundary_file::FOLDER);
        let why = format!(
            "`{at}` is read by nothing: `{}` holds one `<name>.toml` for each boundary; move the file away",
            boundary_file::FOLDER
        );
        let diag = Diagnostic::error(&codes::config::BOUNDARY_FILE, why);
        out.push(diag.at(Location::file(at)));
    }
}

/// The first entry of `folder` by name that `wanted` takes, given its name and whether it is a
/// folder. A hidden file, such as an editor's, is nobody's config. A folder that cannot be listed
/// holds nothing here: reading its files then says why.
fn first(folder: &Path, wanted: impl Fn(&str, bool) -> bool) -> Option<String> {
    let entries = std::fs::read_dir(folder).ok()?;
    let names = entries.flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        (!name.starts_with('.') && wanted(&name, is_dir)).then_some(name)
    });
    names.min()
}

fn refusal(why: String) -> Diagnostic {
    Diagnostic::error(&codes::config::OLD_LAYOUT, why)
}

/// The note for a project whose folder is fastgate's own home, so its boundaries have no place.
pub(super) fn home_note() -> String {
    format!(
        "this folder's `.fastgate` is fastgate's own home, which holds no project's files; keep \
         `{OLD_MAIN}` in a folder of its own"
    )
}
