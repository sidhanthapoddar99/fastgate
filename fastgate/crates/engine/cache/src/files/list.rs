//! The list of a checkout's files, which Git gives anew for every look.

use super::Stop;
use super::git::{Head, Tracked, Tree, submodule};
use super::scan::Table;
use super::seen::{Look, Seen};
use super::stamp::{Stamp, unreadable};
use crate::outputs::{Outputs, Proof};
use fastgate_base::fs::own_output;
use fastgate_workspace::git::Repo;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The files of a checkout and of every submodule that is checked out in it.
pub(super) struct List {
    /// Relative to the project's checkout, with `/` between names, sorted.
    pub(super) paths: Vec<String>,
    pub(super) trees: Vec<Tree>,
    /// Folders that are repositories of their own: each submodule, and each one that Git found
    /// untracked.
    pub(super) nested: BTreeSet<String>,
    /// Why nothing can stand for what is at a path.
    pub(super) refused: BTreeMap<String, String>,
    /// When HEAD of each tree last moved, read before anything else.
    pub(super) heads: Vec<Head>,
    /// The digest of each tree's index.
    pub(super) index: [u8; 32],
    /// The credential files of each tree that have a blob ID, relative to the tree.
    private: Vec<Vec<(String, String)>>,
}

pub(super) fn list(repo: &Repo, look: &Look) -> Result<List, Stop> {
    let mut list = List {
        paths: Vec::new(),
        trees: Vec::new(),
        nested: BTreeSet::new(),
        refused: BTreeMap::new(),
        heads: Vec::new(),
        index: [0; 32],
        private: Vec::new(),
    };
    let mut index = Sha256::new();
    // A file that Git would add counts for no target in an output that every target shares. A
    // tool's own roots differ by target, so each target's key leaves those out itself.
    let outputs = Outputs::new(&look.root, Path::new(""), &[], &look.exclude, &[])
        .map_err(|why| Stop::Refused(why.0))?;
    let mut next = vec![Tree {
        prefix: String::new(),
        repo: repo.clone(),
        folders: Vec::new(),
        untracked: Default::default(),
    }];
    while let Some(mut tree) = next.pop() {
        list.heads.push(tree.head());
        let (tracked, others) = tree.files(&mut index, look.until, look.first)?;
        let mut private = Vec::new();
        for entry in tracked {
            match entry {
                Tracked::File(path) => list.paths.push(tree.prefix.clone() + &path),
                Tracked::Private(path, blob) => {
                    list.paths.push(tree.prefix.clone() + &path);
                    private.push((path, blob));
                }
                Tracked::Submodule(path) => {
                    let prefix = tree.prefix.clone() + &path;
                    list.nested.insert(prefix.clone());
                    match submodule(&look.root, &prefix) {
                        Ok(None) => {}
                        Ok(Some(repo)) => next.push(Tree {
                            prefix: prefix + "/",
                            repo,
                            folders: Vec::new(),
                            untracked: Default::default(),
                        }),
                        Err(Stop::Refused(why)) => list.refuse(prefix, why),
                        Err(Stop::Late) => return Err(Stop::Late),
                    }
                }
            }
        }
        for path in others {
            let path = tree.prefix.clone() + &path;
            // Keep the same inventory for tracked and addable files. A later target can
            // explicitly read a file another excludes. Private files never need opening.
            let skip = match outputs.untracked(path.as_ref()) {
                Some(Proof::Excluded) => {
                    path.ends_with('/') || fastgate_base::forbidden(Path::new(&path))
                }
                other => other.is_some(),
            };
            if skip || own_output::is_at(&look.root, &path) {
                continue;
            }
            if let Some(nested) = path.strip_suffix('/') {
                let why = format!(
                    "`{nested}` is a Git repository of its own, whose files this checkout does \
                     not list. Add it to `.gitignore` if no test reads it"
                );
                list.nested.insert(nested.into());
                list.refuse(nested.into(), why);
                continue;
            }
            list.paths.push(path);
        }
        list.trees.push(tree);
        list.private.push(private);
    }
    list.index = index.finalize().into();
    list.paths.sort_unstable();
    // A path in conflict has several entries, and Git's two answers can both name a new one.
    list.paths.dedup();
    Ok(list)
}

impl List {
    /// Keeps `path` in the list with the reason that nothing stands for it.
    fn refuse(&mut self, path: String, why: String) {
        self.paths.push(path.clone());
        self.refused.insert(path, why);
    }

    /// The tracked credential files that Git says are the blobs of its index. Their stamps are
    /// taken before Git is asked, so a later edit shows as another revision.
    pub(super) fn vouched(&self, look: &Look, was: &Table) -> Result<BTreeMap<String, Seen>, Stop> {
        let mut vouched = BTreeMap::new();
        for (tree, private) in self.trees.iter().zip(&self.private) {
            let mut asked = Vec::new();
            for (short, blob) in private {
                let path = tree.prefix.clone() + short;
                let stamp = Stamp::at(&look.root.join(&path));
                let stamp = stamp.map_err(|why| unreadable(&path, &why))?;
                if let Some((_, stamp)) = stamp.filter(|(meta, _)| meta.is_file()) {
                    let seen = look.private(stamp, Some(blob));
                    let hint = was.at(&path);
                    if !hint.is_some_and(|hint| hint.quiet && hint.same(&seen)) {
                        asked.push(short.as_str());
                    }
                    vouched.insert(path, seen);
                }
            }
            for path in tree.modified(&asked, look.until)? {
                vouched.remove(&(tree.prefix.clone() + &path));
            }
        }
        Ok(vouched)
    }
}
