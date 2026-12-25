//! What a project promises that the programs its configure starts in the checkout read, in
//! `configure` of its config. CMake's trace cannot say which files such a program reads, so
//! without the promise every file of the checkout decides whether the project configures again,
//! and a project that runs a script at configure time configures again after every edit. With it,
//! only the files it names do, and whether something is at each path it looks for.

use super::{Tree, hash_tree};
use fastgate_reuse::reads::{Globs, looked as found};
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

impl Promise {
    /// The promise of a config that names `reads` and `looks`. One that names nothing says
    /// nothing, so the whole checkout counts.
    pub(crate) fn of(reads: &[String], looks: &[String]) -> Option<Self> {
        (!reads.is_empty() || !looks.is_empty()).then(|| Self {
            reads: reads.to_vec(),
            looks: looks.to_vec(),
        })
    }
}

/// What is at each path `promise` looks at, `None` when one cannot be told.
pub(super) fn looked(root: &Path, promise: &Promise) -> Option<String> {
    let looks: Vec<&str> = promise.looks.iter().map(String::as_str).collect();
    found(root, &looks)
}

/// The hash of what the promise of `tree`, the checkout at `root`, names, or of every file in it
/// when there is no promise or one it cannot follow: a path it looks at that cannot be told, or a
/// link where its globs reach, because the walk records a link, not what it leads to.
pub(super) fn hash(tree: &Tree, root: &Path) -> String {
    let whole = || hash_tree(&tree.files);
    let Some(promise) = &tree.promise else {
        return whole();
    };
    let (Ok(globs), Some(looked)) = (Globs::new(&promise.reads), &tree.looked) else {
        return whole();
    };
    let relative = |path: &Path| path.strip_prefix(root).ok().and_then(slashed);
    let linked = tree.links.iter().filter_map(|link| relative(link));
    if linked.into_iter().any(|link| globs.reaches(&link)) {
        return whole();
    }
    let named = tree
        .files
        .iter()
        .filter(|(path, _)| relative(path).is_some_and(|relative| globs.matches(&relative)));
    let named = named.map(|(path, stamp)| (path.clone(), *stamp)).collect();
    let mut hash = Sha256::new();
    hash.update(hash_tree(&named));
    hash.update(looked);
    fastgate_base::hex::encode(hash.finalize())
}

/// `path` with `/` between its parts, as the config's globs are written.
fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    parts.map(|parts| parts.join("/"))
}
