//! Shared declared checkout input selection and stamping for one native check command.

use super::{Unkeyable, inventory, refusal, settings};
use crate::input::{InputKind, InputStamp, recheck_input};
use fastgate_exec::{forbidden, probe};
use fastgate_workspace::select::{Changes, Compiled};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type PathSet = BTreeSet<String>;
type Key = (PathBuf, InputKind);
const BUDGET: Duration = Duration::from_secs(5);
const MAX_TREE_INPUTS: usize = 50_000;

pub struct CheckInputs {
    units: BTreeMap<String, PathSet>,
    common: BTreeSet<PathBuf>,
}

impl CheckInputs {
    pub fn new(
        compiled: &Compiled,
        files: &[String],
        tracked: &[String],
        configs: impl Iterator<Item = PathBuf>,
    ) -> Result<Self, Unkeyable> {
        let changes = Changes {
            paths: files.iter().chain(tracked).cloned().collect(),
            outside: Vec::new(),
        };
        let (units, fallback) = inventory::check_paths(compiled, &changes)?;
        let common = configs
            .chain(
                changes
                    .paths
                    .into_iter()
                    .filter(|name| settings(Path::new(name)))
                    .map(PathBuf::from),
            )
            .chain(fallback.into_iter().map(PathBuf::from))
            .collect();
        Ok(Self { units, common })
    }

    pub fn paths(&self, unit: &str) -> impl Iterator<Item = PathBuf> {
        self.common.iter().cloned().chain(
            self.units
                .get(unit)
                .into_iter()
                .flatten()
                .map(PathBuf::from),
        )
    }
}

/// Each path is checked at most once in this phase. Start a new batch at publication.
pub struct CheckStamps {
    root: PathBuf,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    stamps: BTreeMap<Key, Result<InputStamp, Unkeyable>>,
    trees: BTreeMap<PathBuf, Result<Tree, Unkeyable>>,
}

#[derive(Default)]
struct Tree {
    keys: BTreeSet<Key>,
    aliases: BTreeMap<PathBuf, PathBuf>,
}

impl CheckStamps {
    pub fn new(root: &Path) -> Result<Self, Unkeyable> {
        let root = root
            .canonicalize()
            .map_err(|_| refusal("the checkout could not be resolved"))?;
        Ok(Self {
            root,
            state: Default::default(),
        })
    }

    pub fn capture(
        &self,
        paths: Vec<PathBuf>,
        trees: BTreeSet<PathBuf>,
        prior: Vec<InputStamp>,
    ) -> Result<Vec<InputStamp>, Unkeyable> {
        let keys = paths
            .into_iter()
            .map(|path| (path, InputKind::NativeContent))
            .collect();
        self.snapshot(keys, trees, prior)
    }

    pub fn verify(&self, inputs: &[InputStamp]) -> bool {
        let keys = inputs
            .iter()
            .map(|input| {
                let (path, kind) = input.key();
                (path.to_owned(), kind)
            })
            .collect();
        self.snapshot(keys, BTreeSet::new(), inputs.to_vec())
            .is_ok_and(|current| current == inputs)
    }

    fn snapshot(
        &self,
        keys: BTreeSet<Key>,
        trees: BTreeSet<PathBuf>,
        prior: Vec<InputStamp>,
    ) -> Result<Vec<InputStamp>, Unkeyable> {
        let state = Arc::clone(&self.state);
        let root = self.root.clone();
        let until = Instant::now() + BUDGET;
        probe::within(until, move || {
            let mut state = state
                .lock()
                .map_err(|_| refusal("declared input collection was interrupted"))?;
            snapshot(&mut state, &root, keys, trees, prior, until)
        })
        .map_err(|_| refusal("the declared input check timed out"))?
    }
}

fn snapshot(
    state: &mut State,
    root: &Path,
    mut keys: BTreeSet<Key>,
    trees: BTreeSet<PathBuf>,
    prior: Vec<InputStamp>,
    until: Instant,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let mut aliases = BTreeMap::new();
    for tree in trees {
        let physical = tree.canonicalize().map_err(|_| walk_error())?;
        if forbidden(&tree) || forbidden(&physical) {
            return Err(walk_error());
        }
        // Keep the alias itself while sharing the physical tree's paths and fingerprints.
        if tree != physical {
            keys.insert((tree.clone(), InputKind::DirectoryListing));
            aliases.insert(tree, physical.clone());
        }
        let paths = state
            .trees
            .entry(physical.clone())
            .or_insert_with(|| walk(&physical, until))
            .as_ref()
            .map_err(Clone::clone)?;
        keys.extend(paths.keys.iter().cloned());
        aliases.extend(paths.aliases.clone());
    }
    let prior: BTreeMap<_, _> = prior.iter().map(|input| (input.key(), input)).collect();
    let stamps = keys
        .into_iter()
        .map(|(path, kind)| {
            probe::remaining(until).map_err(|_| refusal("the declared input check timed out"))?;
            let path = root.join(path);
            let key = path.strip_prefix(root).unwrap_or(&path);
            let hint = prior.get(&(key, kind)).copied();
            state
                .stamps
                .entry((key.to_owned(), kind))
                .or_insert_with(|| {
                    recheck_input(root, path.clone(), kind, hint)
                        .map(|stamp| stamp.relative_to(root))
                        .map_err(|_| refusal("a declared native input could not be fingerprinted"))
                })
                .clone()
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    for (link, target) in aliases {
        if link.canonicalize().map_err(|_| walk_error())? != target {
            return Err(walk_error());
        }
    }
    Ok(stamps.into_iter().collect())
}

fn walk_error() -> Unkeyable {
    refusal("a native runtime tree could not be verified")
}

fn walk(root: &Path, until: Instant) -> Result<Tree, Unkeyable> {
    let mut pending = vec![root.to_owned()];
    let mut visited = BTreeSet::new();
    let mut tree = Tree::default();
    while let Some(path) = pending.pop() {
        probe::remaining(until).map_err(|_| refusal("the declared input check timed out"))?;
        tree.keys
            .insert((path.clone(), InputKind::DirectoryListing));
        if !visited.insert(path.clone()) {
            continue;
        }
        for entry in path.read_dir().map_err(|_| walk_error())? {
            let entry = entry.map_err(|_| walk_error())?;
            if entry.file_name() == ".git" {
                continue;
            }
            if tree.keys.len() + pending.len() >= MAX_TREE_INPUTS {
                return Err(walk_error());
            }
            let at = entry.path();
            if forbidden(&at) {
                return Err(walk_error());
            }
            let kind = entry.file_type().map_err(|_| walk_error())?;
            let (resolved, kind) = if kind.is_symlink() {
                let resolved = at.canonicalize().map_err(|_| walk_error())?;
                if forbidden(&resolved) {
                    return Err(walk_error());
                }
                let kind = resolved.metadata().map_err(|_| walk_error())?.file_type();
                (resolved, kind)
            } else {
                (at.clone(), kind)
            };
            if kind.is_dir() {
                if at != resolved {
                    tree.keys.insert((at.clone(), InputKind::DirectoryListing));
                    tree.aliases.insert(at, resolved.clone());
                }
                pending.push(resolved);
            } else if kind.is_file() {
                tree.keys.insert((at, InputKind::NativeContent));
            } else {
                return Err(walk_error());
            }
        }
    }
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn a_shared_stamp_stays_bound_to_its_phase_and_publication_detects_a_change() {
        let checkout = tempfile::tempdir().unwrap();
        let shared = checkout.path().join("shared");
        std::fs::write(&shared, "first").unwrap();
        let lookup = CheckStamps::new(checkout.path()).unwrap();
        let capture = || {
            lookup
                .capture(vec![shared.clone()], BTreeSet::new(), Vec::new())
                .unwrap()
        };
        let before = capture();
        std::fs::write(&shared, "later").unwrap();
        assert_eq!(capture(), before);
        let publication = CheckStamps::new(checkout.path()).unwrap();
        assert!(!publication.verify(&before));
    }

    #[cfg(unix)]
    #[test]
    fn runtime_aliases_share_file_stamps_and_keep_each_link_binding() {
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path();
        let installed = root.join("lib");
        let alternate = root.join("other-lib");
        let alias = root.join("lib64");
        for location in [&installed, &alternate] {
            std::fs::create_dir(location).unwrap();
            std::fs::write(location.join("dep.pyi"), "same stub").unwrap();
        }
        symlink("lib", &alias).unwrap();
        let lookup = CheckStamps::new(root).unwrap();
        let inputs = lookup
            .capture(
                Vec::new(),
                BTreeSet::from([installed, alias.clone()]),
                Vec::new(),
            )
            .unwrap();
        assert_eq!(
            inputs.iter().map(InputStamp::key).collect::<BTreeSet<_>>(),
            BTreeSet::from([
                (Path::new("lib"), InputKind::DirectoryListing),
                (Path::new("lib/dep.pyi"), InputKind::NativeContent),
                (Path::new("lib64"), InputKind::DirectoryListing),
            ])
        );
        std::fs::remove_file(&alias).unwrap();
        symlink("other-lib", alias).unwrap();
        assert!(!CheckStamps::new(root).unwrap().verify(&inputs));
    }
}
