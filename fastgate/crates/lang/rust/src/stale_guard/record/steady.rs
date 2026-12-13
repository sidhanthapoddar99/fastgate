//! Whether each path a unit read named one unchanged file for the whole build.
//!
//! A compiler opens a path by its name, so a folder or a link above a file can be swapped for
//! another one and back while the file itself keeps every timestamp. So the check walks the path as
//! the system does, one name at a time.

use super::super::discover::{PreCallEntry, probe_pre_call};
use super::super::inputs::QUIET_WINDOW_SECS;
use super::super::state::Timestamp;
use fastgate_base::fs::inspect::Identity;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The links one path may pass before the walk gives up, as in the kernel.
const MAX_LINKS: usize = 40;

/// What counts as unchanged since before a unit was compiled.
pub(in crate::stale_guard) struct Rules<'a> {
    /// The paths looked at before Cargo started.
    pub before: &'a HashMap<PathBuf, PreCallEntry>,
    pub workspace_root: &'a Path,
    /// The output folder's clock just before Cargo started.
    pub started: Option<Timestamp>,
    /// The unit's package and start, when the package's build script ran in this build. What the
    /// script made in its package before the unit started is what the unit read.
    pub scripted: Option<(&'a Path, Timestamp)>,
}

/// A walk over paths, which looks at each entry on the way once.
#[derive(Default)]
pub(in crate::stale_guard) struct PathWalk<'a> {
    rules: Option<Rules<'a>>,
    looked: HashMap<PathBuf, (PreCallEntry, bool)>,
    /// The real path of each path walked, or `None` when a name on the way was not steady.
    reached: HashMap<PathBuf, Option<PathBuf>>,
}

impl<'a> PathWalk<'a> {
    pub(in crate::stale_guard) fn under(rules: Rules<'a>) -> Self {
        Self {
            rules: Some(rules),
            ..Self::default()
        }
    }

    /// Every entry on the way to the paths walked so far.
    pub(in crate::stale_guard) fn into_entries(
        self,
    ) -> impl Iterator<Item = (PathBuf, PreCallEntry)> {
        self.looked
            .into_iter()
            .map(|(path, (entry, _))| (path, entry))
    }

    /// Whether `path` led to the same unchanged entry, or to nothing, for the whole build.
    pub(in crate::stale_guard) fn steady(&mut self, path: &Path) -> bool {
        match self.resolve(path, 0) {
            Some(real) => self.look(&real).1,
            None => false,
        }
    }

    fn resolve(&mut self, path: &Path, links: usize) -> Option<PathBuf> {
        if let Some(known) = self.reached.get(path) {
            return known.clone();
        }
        let (Some(parent), Some(last)) = (path.parent(), path.components().next_back()) else {
            return Some(path.to_path_buf());
        };
        let found = self.resolve(parent, links).and_then(|parent| match last {
            Component::Normal(name) => self.step(&parent, &parent.join(name), links),
            Component::ParentDir => Some(parent.parent().unwrap_or(&parent).to_path_buf()),
            _ => Some(parent),
        });
        self.reached.insert(path.to_path_buf(), found.clone());
        found
    }

    /// Follows one name. A folder that did not change kept its names, and an entry that did not
    /// change kept its place, because a rename marks both. So one of the two is enough, and a new
    /// file beside the path does not count. A name that is absent has only its folder to vouch.
    fn step(&mut self, parent: &Path, child: &Path, links: usize) -> Option<PathBuf> {
        let (entry, child_steady) = self.look(child).clone();
        let absent = entry == PreCallEntry::Absent;
        // Nothing here can tell whether the whole workspace moved during its own build.
        let above_workspace = self
            .rules
            .as_ref()
            .is_none_or(|rules| rules.workspace_root.starts_with(child));
        if !above_workspace && (absent || !child_steady) && !self.look(parent).1 {
            return None;
        }
        let target = match entry {
            PreCallEntry::Link { target, .. } => target,
            PreCallEntry::File {
                link: Some((_, target)),
                ..
            } => target,
            _ => return Some(child.to_path_buf()),
        };
        if links == MAX_LINKS {
            return Some(child.to_path_buf());
        }
        self.resolve(&parent.join(target), links + 1)
    }

    fn look(&mut self, path: &Path) -> &(PreCallEntry, bool) {
        self.looked.entry(path.to_path_buf()).or_insert_with(|| {
            let now = probe_pre_call(path);
            let steady = match &self.rules {
                Some(rules) => rules.unchanged(path, &now),
                None => true,
            };
            (now, steady)
        })
    }
}

impl Rules<'_> {
    fn unchanged(&self, path: &Path, now: &PreCallEntry) -> bool {
        let before = self.before.get(path);
        if *now == PreCallEntry::Absent || before == Some(now) {
            return true;
        }
        let Some(changed) = last_change(now) else {
            return false;
        };
        if before.is_none() && self.started.is_some_and(|at| is_before(changed, at)) {
            return true;
        }
        let same_place = match (before, now) {
            (None | Some(PreCallEntry::Absent), _) => true,
            (Some(PreCallEntry::Dir(then)), PreCallEntry::Dir(now)) => {
                (then.device(), then.inode()) == (now.device(), now.inode())
            }
            _ => false,
        };
        self.scripted
            .is_some_and(|(package, start)| path.starts_with(package) && changed <= start)
            && same_place
    }
}

/// Whether a change came before `start`. A file system that keeps whole seconds or milliseconds
/// can date a later change up to two seconds back.
fn is_before(changed: Timestamp, start: Timestamp) -> bool {
    let coarse = changed.1 % 1_000_000 == 0;
    changed
        < (
            start.0 - if coarse { QUIET_WINDOW_SECS } else { 0 },
            start.1,
        )
}

/// When the entry, its link included, last changed in any way.
fn last_change(entry: &PreCallEntry) -> Option<Timestamp> {
    let of = |id: &Identity| id.changed().map(|changed| changed.max(id.modified()));
    match entry {
        PreCallEntry::File { link, stat } => match link {
            Some((link, _)) => Some(of(link)?.max(of(stat)?)),
            None => of(stat),
        },
        PreCallEntry::Dir(stat) | PreCallEntry::Other(stat) => of(stat),
        PreCallEntry::Link { link_id, .. } => of(link_id),
        PreCallEntry::Absent | PreCallEntry::Unreadable => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// `ws/lib.rs`, and `ws/docs` which leads to `real/one`, as they were before the build.
    struct Tree {
        dir: tempfile::TempDir,
        before: HashMap<PathBuf, PreCallEntry>,
    }

    impl Tree {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(dir.path()).unwrap();
            for (folder, text) in [("one", "1"), ("two", "2")] {
                fs::create_dir_all(root.join("real").join(folder)).unwrap();
                fs::write(root.join("real").join(folder).join("page.md"), text).unwrap();
            }
            fs::create_dir(root.join("ws")).unwrap();
            fs::write(root.join("ws/lib.rs"), "").unwrap();
            symlink("../real/one", root.join("ws/docs")).unwrap();
            let mut look = PathWalk::default();
            for path in ["ws/lib.rs", "ws/docs/page.md", "ws/docs/absent.md"] {
                assert!(look.steady(&root.join(path)), "{path}");
            }
            let before = look.into_entries().collect();
            Self { dir, before }
        }

        fn at(&self, path: &str) -> PathBuf {
            fs::canonicalize(self.dir.path()).unwrap().join(path)
        }

        fn steady(&self, path: &str, scripted: Option<(&Path, Timestamp)>) -> bool {
            PathWalk::under(Rules {
                before: &self.before,
                workspace_root: &self.at("ws"),
                started: None,
                scripted,
            })
            .steady(&self.at(path))
        }
    }

    #[test]
    fn an_untouched_path_is_steady_and_a_new_neighbour_does_not_matter() {
        let tree = Tree::new();
        assert!(tree.steady("ws/docs/page.md", None));
        assert!(tree.steady("ws/docs/absent.md", None));
        fs::write(tree.at("real/one/other.md"), "").unwrap();
        fs::write(tree.at("ws/other.rs"), "").unwrap();
        assert!(tree.steady("ws/docs/page.md", None));
        assert!(tree.steady("ws/lib.rs", None));
        // The name could have been there for a moment, so the folder has to vouch.
        assert!(!tree.steady("ws/docs/absent.md", None));
    }

    #[test]
    fn a_link_or_a_folder_swapped_out_and_back_is_seen() {
        let tree = Tree::new();
        fs::remove_file(tree.at("ws/docs")).unwrap();
        symlink("../real/two", tree.at("ws/docs")).unwrap();
        fs::remove_file(tree.at("ws/docs")).unwrap();
        symlink("../real/one", tree.at("ws/docs")).unwrap();
        assert!(!tree.steady("ws/docs/page.md", None));
        assert!(tree.steady("ws/lib.rs", None));

        let tree = Tree::new();
        fs::rename(tree.at("real/one"), tree.at("real/kept")).unwrap();
        fs::rename(tree.at("real/two"), tree.at("real/one")).unwrap();
        fs::rename(tree.at("real/one"), tree.at("real/two")).unwrap();
        fs::rename(tree.at("real/kept"), tree.at("real/one")).unwrap();
        assert!(!tree.steady("ws/docs/page.md", None));
    }

    #[test]
    fn a_coarse_clock_gets_two_seconds() {
        assert!(is_before((100, 999_999_999), (101, 1)));
        assert!(!is_before((101, 5), (101, 5)));
        assert!(!is_before((99, 2_000_000), (101, 1)));
        assert!(is_before((98, 999_000_000), (101, 1)));
    }

    #[test]
    fn what_a_build_script_made_counts_until_its_unit_started() {
        let tree = Tree::new();
        let package = tree.at("ws");
        fs::write(tree.at("ws/generated.rs"), "").unwrap();
        assert!(!tree.steady("ws/generated.rs", None));
        let made = last_change(&probe_pre_call(&tree.at("ws/generated.rs"))).unwrap();
        assert!(tree.steady("ws/generated.rs", Some((&package, made))));
        assert!(!tree.steady("ws/generated.rs", Some((&package, (made.0 - 1, 0)))));
        // An input the script rewrote is another matter: an earlier unit may have read the old one.
        fs::write(tree.at("ws/lib.rs"), "changed").unwrap();
        let edited = last_change(&probe_pre_call(&tree.at("ws/lib.rs"))).unwrap();
        assert!(!tree.steady("ws/lib.rs", Some((&package, edited))));
    }
}
