//! Read audits finish their walk before installing watches. A watch on a parent would
//! otherwise queue events while we read its children, before the reader can drain them.

use super::{register, visit};
use crate::observe::{Folders, Gap, Observed, WIDE, Watched, table::Table};
use rustix::fd::AsFd;
use std::{
    collections::{BTreeMap, VecDeque},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// Empty directories cost no watch, but each still costs a path and a listing check.
/// Charge paths before putting them on the queue, including very wide single listings.
const DISCOVERY: usize = 4 * WIDE;

pub(super) struct Discovery {
    remaining: usize,
    truncated: bool,
}

impl Discovery {
    pub(super) fn reserve(&mut self) -> bool {
        if self.remaining == 0 {
            self.truncated = true;
            return false;
        }
        self.remaining -= 1;
        true
    }
}

#[derive(PartialEq, Eq)]
struct Listing {
    device: u64,
    inode: u64,
    changed: (i64, i64),
    size: u64,
}

impl Listing {
    fn at(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() {
            return Err(io::Error::other("the path is no longer a directory"));
        }
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            size: meta.len(),
        })
    }
}

pub(in crate::observe) struct Directory {
    path: PathBuf,
    listing: Listing,
    unwatched_parent: bool,
}

impl Directory {
    /// A change after this folder's last setup check may still predate launch. Only leave
    /// room for scratch names when the directory is the same and the change is later.
    fn covered(&self, now: &Listing, launched: Option<(i64, i64)>) -> bool {
        self.listing == *now
            || (!self.unwatched_parent
                && self.listing.device == now.device
                && self.listing.inode == now.inode
                && launched.is_some_and(|start| now.changed > start))
    }

    /// Check all listings before launch. A watched directory reports its own moves, but a
    /// move of an unwatched ancestor can silently leave that watch on the old subtree.
    /// Metadata can disprove coverage. It can never restore a missed read.
    pub(in crate::observe) fn check(
        dirs: &[Self],
        launched: Option<(i64, i64)>,
        observed: &mut Observed,
    ) {
        if !observed.gaps.is_empty() {
            return;
        }
        for dir in dirs {
            // A second directory edit in the same clock tick can leave the same change time.
            if dir.listing.changed >= observed.before
                || !Listing::at(&dir.path).is_ok_and(|now| dir.covered(&now, launched))
            {
                let when = if launched.is_some() {
                    "during the audit"
                } else {
                    "while setting up the audit"
                };
                observed.gaps.push(Gap::Folder {
                    folder: dir.path.clone(),
                    why: format!(
                        "the directory changed or its listing could not be verified {when}"
                    ),
                });
                return;
            }
        }
    }
}

pub(in crate::observe) fn arm(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    observed: &mut Observed,
) -> Vec<Directory> {
    let [root] = watched.roots else {
        observed.gaps.push(Gap::Unavailable(
            "a read audit needs one checkout root".into(),
        ));
        return Vec::new();
    };
    let mut discovery = Discovery {
        remaining: DISCOVERY - 1,
        truncated: false,
    };
    let (directories, pending) = discovery.collect(root, watched, bound, observed);
    for folder in pending {
        let counts = counts(root, &folder.path, &mut observed.roots);
        if register(&inotify, folder, table, &mut observed.gaps) {
            counts.watched += 1;
        }
    }
    directories
}

impl Discovery {
    fn collect(
        &mut self,
        root: &Path,
        watched: &Watched<'_>,
        bound: usize,
        observed: &mut Observed,
    ) -> (Vec<Directory>, Vec<super::Folder>) {
        let mut queue = VecDeque::from([root.to_owned()]);
        let (mut directories, mut pending) = (Vec::new(), Vec::new());
        let mut more = 0;
        while let Some(path) = queue.pop_front() {
            let listing = match Listing::at(&path) {
                Ok(listing) => listing,
                Err(error) => {
                    observed.gaps.push(Gap::Folder {
                        folder: path,
                        why: error.to_string(),
                    });
                    continue;
                }
            };
            let Some((folder, children)) = visit(path, watched, &mut observed.gaps, Some(self))
            else {
                continue;
            };
            let counts = counts(root, &folder.path, &mut observed.roots);
            counts.listed += 1;
            let eligible = !folder.files.is_empty();
            directories.push(Directory {
                path: folder.path.clone(),
                listing,
                unwatched_parent: !eligible && !children.is_empty(),
            });
            queue.extend(children);
            if eligible {
                counts.eligible += 1;
                if pending.len() < bound {
                    pending.push(folder);
                } else {
                    more += 1;
                }
            }
        }
        if self.truncated {
            observed.gaps.push(Gap::Folder {
                folder: root.to_owned(),
                why: "reached the directory discovery limit, so folder counts are lower bounds"
                    .into(),
            });
        }
        if more > 0 {
            observed.gaps.push(Gap::TooMany { bound, more });
        }
        (directories, pending)
    }
}

fn counts<'a>(
    root: &Path,
    path: &Path,
    roots: &'a mut BTreeMap<PathBuf, Folders>,
) -> &'a mut Folders {
    let relative = path
        .strip_prefix(root)
        .expect("the walk stays under its root");
    let top = Path::new(relative.iter().next().unwrap_or_default());
    if !roots.contains_key(top) {
        roots.insert(top.to_owned(), Folders::default());
    }
    roots.get_mut(top).expect("the root was just counted")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_metadata_from_the_same_clock_tick_cannot_prove_a_listing() {
        let dir = tempfile::tempdir().unwrap();
        let listing = Listing::at(dir.path()).unwrap();
        let mut observed = Observed {
            before: listing.changed,
            ..Observed::default()
        };
        let directory = Directory {
            path: dir.path().to_owned(),
            listing,
            unwatched_parent: false,
        };
        Directory::check(&[directory], None, &mut observed);
        assert!(matches!(&observed.gaps[..], [Gap::Folder { .. }]));
    }

    #[test]
    fn a_change_after_verification_but_by_launch_is_not_target_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let mut listing = Listing::at(dir.path()).unwrap();
        let now = Listing::at(dir.path()).unwrap();
        listing.changed.0 -= 1;
        let directory = Directory {
            path: dir.path().to_owned(),
            listing,
            unwatched_parent: false,
        };
        assert!(!directory.covered(&now, Some(now.changed)));
        assert!(directory.covered(&now, Some((now.changed.0 - 1, 0))));
    }

    #[test]
    fn discovery_bounds_empty_siblings_and_reports_a_lower_bound() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        for n in 0..12 {
            fs::create_dir(root.join(n.to_string())).unwrap();
        }
        let watched = Watched {
            roots: std::slice::from_ref(&root),
            files: &[],
            prune: &|_| false,
            cache: None,
        };
        let mut discovery = Discovery {
            remaining: 3,
            truncated: false,
        };
        let mut observed = Observed::default();
        let (dirs, pending) = discovery.collect(&root, &watched, WIDE, &mut observed);
        assert_eq!(dirs.len(), 4);
        assert!(pending.is_empty());
        assert_eq!(observed.roots.len(), 4);
        assert!(
            matches!(&observed.gaps[..], [Gap::Folder { why, .. }] if why.contains("lower bound"))
        );
    }
}
