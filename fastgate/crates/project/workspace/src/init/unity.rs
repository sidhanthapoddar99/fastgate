//! Unity: no boundary. Each project is named, so nobody reads a green run as if it covered it.

use super::Scan;
use super::tree::Tree;

/// The folder of every Unity project.
pub(super) fn folders<'a>(tree: &Tree<'a>) -> Vec<&'a str> {
    let files = tree.named("ProjectVersion.txt").into_iter();
    let folder = |file: &'a str| file.strip_suffix("ProjectSettings/ProjectVersion.txt");
    files
        .filter_map(folder)
        .map(|at| at.trim_end_matches('/'))
        .collect()
}

pub(super) fn find(scan: &mut Scan<'_>) {
    for at in folders(&scan.tree) {
        let why = "a Unity project; a `custom` check can hold its batch-mode line";
        scan.leave(if at.is_empty() { "." } else { at }, why);
    }
}
