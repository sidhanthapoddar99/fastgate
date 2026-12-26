//! The files that a target's `reads` spell out, plus unlisted files matched by a glob in `reads`
//! for a part answered by a kept pass in this gate. A spelled-out file is always an input by the
//! project's own word, also where Git does not know it; a file matched only by a glob counts as an
//! input only for a part whose pass answered without running, because a part that ran may write
//! reports there.

use fastgate_base::forbidden;
use fastgate_base::fs::{inspect::Identity, regular};
use fastgate_base::path::canonical;
use fastgate_cache::files::{Files, Move};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The characters that make a name in a glob more than a name.
const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

/// The most bytes that a look reads of one file. Of a larger one it knows only whether it moved.
const MOST: usize = 4 << 20;

#[derive(Default)]
pub(super) struct Spelled {
    /// Each name from the project's folder, with the targets that spell it out.
    readers: BTreeMap<String, BTreeSet<String>>,
    /// Unlisted files matched by a glob in `reads` for targets answered by a kept pass.
    glob_readers: BTreeMap<String, BTreeSet<String>>,
    /// Those that Git lists nowhere, as the last look found them. `None` where there is no file.
    unlisted: BTreeMap<String, Option<Seen>>,
}

#[derive(Clone, PartialEq, Serialize)]
struct Seen {
    file: Identity,
    /// What stands for the content, where a look may read it.
    held: Option<[u8; 32]>,
}

impl Spelled {
    pub(super) fn look(loaded: &Loaded, repo: &Repo, files: &Files) -> Self {
        let mut readers = BTreeMap::<String, BTreeSet<String>>::new();
        for (name, target) in &loaded.config.model.targets {
            let reads = target.reads.iter().map(|read| &read.glob);
            for path in reads.filter(|glob| !glob.contains(WILD)) {
                readers
                    .entry(path.clone())
                    .or_default()
                    .insert(name.clone());
            }
        }
        let unlisted = readers.keys().filter(|name| {
            let top = super::from_top(loaded, repo, name);
            !top.is_some_and(|path| files.lists(Path::new(&path)))
        });
        let unlisted = unlisted.map(|name| (name.clone(), Seen::at(&loaded.root.join(name), None)));
        Self {
            unlisted: unlisted.collect(),
            readers,
            glob_readers: BTreeMap::new(),
        }
    }

    /// Records unlisted files matched by a reused target's `reads` globs from the key look,
    /// without walking directories again.
    pub(super) fn remember(
        &mut self,
        loaded: &Loaded,
        repo: &Repo,
        files: &Files,
        reads: &BTreeMap<String, Vec<String>>,
    ) {
        for (unit, paths) in reads {
            for name in paths {
                let top = super::from_top(loaded, repo, name);
                if top.is_some_and(|path| files.lists(Path::new(&path))) {
                    continue;
                }
                self.glob_readers
                    .entry(name.clone())
                    .or_default()
                    .insert(unit.clone());
                self.unlisted
                    .entry(name.clone())
                    .or_insert_with(|| Seen::at(&loaded.root.join(name), None));
            }
        }
    }

    /// The targets that spell out `name`, or reused a pass over a glob matching it.
    pub(super) fn readers<'s>(&'s self, name: &str) -> impl Iterator<Item = &'s String> {
        self.readers
            .get(name)
            .into_iter()
            .flatten()
            .chain(self.glob_readers.get(name).into_iter().flatten())
    }

    /// Whether the config of `target` spells out `name`.
    pub(super) fn by(&self, target: &str, name: &str) -> bool {
        let readers = self.readers.get(name);
        readers.is_some_and(|readers| readers.contains(target))
    }

    /// Whether `target` reused a pass over an unlisted `reads` glob that matched `name`.
    pub(super) fn by_glob(&self, target: &str, name: &str) -> bool {
        let readers = self.glob_readers.get(name);
        readers.is_some_and(|readers| readers.contains(target))
    }

    /// The files that Git lists nowhere, as they are now below `root`.
    fn now(&self, root: &Path) -> BTreeMap<String, Option<Seen>> {
        let each = self.unlisted.iter();
        each.map(|(name, was)| (name.clone(), Seen::at(&root.join(name), was.as_ref())))
            .collect()
    }

    /// Whether one of them moved since the last look.
    pub(super) fn moved(&self, root: &Path) -> bool {
        self.now(root) != self.unlisted
    }

    /// Looks at them again, for those that moved since the last look, with `prefix` before their
    /// names. `own` is whether programs of the gate may have written them meanwhile.
    pub(super) fn next(&mut self, root: &Path, prefix: &str, own: bool) -> Vec<Move> {
        let now = self.now(root);
        let was = std::mem::replace(&mut self.unlisted, now);
        let both = was.iter().zip(self.unlisted.values());
        let moved = both.filter(|((_, was), now)| was != now);
        let moved = moved.map(|((name, was), now)| Move {
            path: format!("{prefix}{name}"),
            // Nobody can say whether a program wrote the same bytes again where no look read them.
            other: Seen::other(was.as_ref(), now.as_ref()).unwrap_or(!own),
            untracked: true,
            relinked: false,
        });
        moved.collect()
    }

    /// Names the state of these files.
    pub(super) fn revision(&self) -> Vec<u8> {
        serde_json::to_vec(&self.unlisted).unwrap_or_default()
    }
}

impl Seen {
    /// The file at `path`, whose content is read again only when it moved since `was`. A link
    /// stands for what it leads to.
    fn at(path: &Path, was: Option<&Self>) -> Option<Self> {
        let end = canonical(path).ok()?;
        let file = Identity::of_plain_file(&end)?;
        if let Some(was) = was.filter(|was| was.file == file) {
            return Some(was.clone());
        }
        let may = !forbidden(path) && !forbidden(&end);
        let bytes = may.then(|| regular::read(&end, MOST).ok().flatten());
        let held = bytes.flatten().map(|bytes| Sha256::digest(bytes).into());
        Some(Self { file, held })
    }

    /// Whether the content is another one, or `None` when nobody can say.
    fn other(was: Option<&Self>, now: Option<&Self>) -> Option<bool> {
        let (Some(was), Some(now)) = (was, now) else {
            return Some(was.is_some() != now.is_some());
        };
        if was.file.size() != now.file.size() {
            return Some(true);
        }
        let held = was.held.zip(now.held);
        held.map(|(was, now)| was != now)
    }
}
