//! TypeScript's file inventory: which paths are its sources, which are installed packages, and
//! the absolute paths it lists, each verified.

use fastgate_diag::findings::finding::{Place, lexical};
use std::collections::BTreeSet;
use std::path::{Component, Path};

/// The endings of every file that TypeScript's inventory can hold.
pub(crate) const KINDS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "json"];

/// Whether a path is a candidate for TypeScript's JavaScript, TypeScript or JSON inventory.
/// The compiler's report still determines which candidates it actually reads.
pub(crate) fn source(path: &Path) -> bool {
    let ending = path.extension().and_then(|suffix| suffix.to_str());
    ending.is_some_and(|ending| KINDS.contains(&ending))
}

/// Whether a path lies in an installed package tree.
pub(crate) fn dependency(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

/// Validate and normalize every native TypeScript entry, including installed libraries.
pub(crate) fn tsc_inventory<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    place: Place<'_>,
) -> Result<Vec<String>, &'static str> {
    let mut files = BTreeSet::new();
    for path in paths {
        let absolute = Path::new(path);
        if !absolute.is_absolute()
            || path.len() > 4096
            || path.contains(['\r', '\0'])
            || absolute.components().any(|p| p == Component::ParentDir)
        {
            return Err("TypeScript listed an invalid inventory path");
        }
        let absolute = lexical(absolute);
        let source = absolute
            .strip_prefix(place.root)
            .ok()
            .filter(|p| !dependency(p));
        let regular = match source {
            Some(path) => fastgate_base::fs::inspect::regular(place.root, path).ok() == Some(true),
            None => absolute.is_file(),
        };
        if !regular || !files.insert(absolute.to_string_lossy().into_owned()) {
            return Err("TypeScript listed an unverified or repeated inventory path");
        }
    }
    Ok(files.into_iter().collect())
}
