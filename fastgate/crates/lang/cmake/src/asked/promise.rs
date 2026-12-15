//! What a project promises that the programs its configure starts in the checkout read, in the
//! `"(configure)"` entry of its reads table's `[cmake]` section. CMake's trace cannot say which
//! files such a program reads, so without the promise every file of the checkout decides whether
//! the project configures again, and a project that runs a script at configure time configures
//! again after every edit. With it, only the files it names do, and whether something is at each
//! path it looks for.

use super::{Tree, hash_tree};
use fastgate_reuse::table::{Globs, Language, Table};
use fastgate_reuse::whole::looked;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Promise {
    /// Globs relative to the project's folder, whose files count by their stamps.
    pub reads: Vec<String>,
    /// Paths relative to the project's folder, which count by whether something is there.
    pub looks: Vec<String>,
}

/// The promise of the project at `root`. `None` when it makes none, or its table cannot be read,
/// so the whole checkout counts.
pub(crate) fn load(root: &Path) -> Option<Promise> {
    let table = Table::load(root).ok()??;
    let entry = table.section(Language::Cmake)?.configure()?;
    Some(Promise {
        reads: entry.reads.clone(),
        looks: entry.looks.clone(),
    })
}

/// The hash of what `promise` names in `tree`, the checkout at `root`, or of the whole tree when
/// there is no promise, or one it cannot follow, such as a path to look for through a link.
pub(super) fn hash(tree: &Tree, root: &Path, promise: Option<&Promise>) -> String {
    let Some(promise) = promise else {
        return hash_tree(tree);
    };
    let globs = Globs::new(&promise.reads);
    let looks: Vec<&str> = promise.looks.iter().map(String::as_str).collect();
    let (Ok(globs), Some(looked)) = (globs, looked(root, &looks)) else {
        return hash_tree(tree);
    };
    let named = tree.iter().filter(|(path, _)| {
        let relative = path.strip_prefix(root).ok().and_then(slashed);
        relative.is_some_and(|relative| globs.matches(&relative))
    });
    let named: Tree = named.map(|(path, stamp)| (path.clone(), *stamp)).collect();
    let mut hash = Sha256::new();
    hash.update(hash_tree(&named));
    hash.update(looked);
    fastgate_base::hex::encode(hash.finalize())
}

/// `path` with `/` between its parts, as the table's globs are written.
fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    parts.map(|parts| parts.join("/"))
}
