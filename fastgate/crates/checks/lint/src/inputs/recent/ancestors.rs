//! Bind the directories and names used to resolve scanned inputs.

use super::{Roots, Trees, Window, at, changed, invalid, safe};
use fastgate_base::fs::file;
#[cfg(target_os = "linux")]
use rustix::fs::{AtFlags, CWD, FileType, Stat, statat};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

type Id = (u64, u64);
type Watched<'a> = (&'a Window, &'a Trees<'a>);

/// Whether a registered language's tools write their own locks into the folder.
fn lock_dir(path: &Path) -> bool {
    crate::language::all()
        .any(|language| language.lock_dirs().iter().any(|name| path.ends_with(name)))
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Ancestors {
    directories: BTreeMap<PathBuf, Id>,
    names: BTreeMap<PathBuf, Option<Name>>,
}

impl Ancestors {
    pub(crate) fn record(&mut self, roots: &Roots) -> io::Result<()> {
        for dir in roots.ancestry() {
            if !self.directories.contains_key(dir) {
                self.record_chain(dir)?;
                let physical = fastgate_base::path::canonical(dir)?;
                if physical != dir {
                    self.record_chain(&physical)?;
                }
            }
        }
        for name in &roots.candidates {
            self.record_name(name.clone())?;
        }
        Ok(())
    }

    fn record_chain(&mut self, dir: &Path) -> io::Result<()> {
        for path in dir.ancestors().take_while(|path| path.is_absolute()) {
            if self.directories.contains_key(path) {
                break;
            }
            self.directories
                .insert(path.to_owned(), at(path, directory(path))?);
            let languages = crate::language::all().flat_map(|language| language.resolution_names());
            for name in crate::tools::resolution_names().chain(languages) {
                self.record_name(path.join(name))?;
            }
        }
        Ok(())
    }

    fn record_name(&mut self, name: PathBuf) -> io::Result<()> {
        if let std::collections::btree_map::Entry::Vacant(entry) = self.names.entry(name) {
            let before = at(entry.key(), observe(entry.key(), None))?;
            entry.insert(before);
        }
        Ok(())
    }

    pub(crate) fn verify(&self, window: &Window, trees: &Trees<'_>) -> io::Result<()> {
        for (path, id) in &self.directories {
            if at(path, directory(path))? != *id {
                return Err(changed("a native input ancestor changed during the check"));
            }
        }
        for (path, before) in &self.names {
            if !same_name(before, &at(path, observe(path, Some((window, trees))))?) {
                return Err(changed(
                    "a native input resolution name changed during the check",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn add(&mut self, other: Self) -> io::Result<()> {
        for (path, id) in other.directories {
            if *self.directories.entry(path).or_insert(id) != id {
                return Err(invalid());
            }
        }
        for (path, name) in other.names {
            let name = match self.names.remove(&path) {
                Some(first) => earlier_name(first, name).ok_or_else(invalid)?,
                None => name,
            };
            self.names.insert(path, name);
        }
        Ok(())
    }
}

fn directory(path: &Path) -> io::Result<Id> {
    safe(path)?;
    if !path.metadata()?.is_dir() {
        return Err(invalid());
    }
    let id = file::id_following(path)?;
    Ok((id.device, id.inode))
}

#[derive(Debug, Deserialize, Serialize)]
struct Name {
    entry: Stamp,
    target: Option<Stamp>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Stamp {
    id: Id,
    size: u64,
    mode: u32,
    owner: (u32, u32),
    changed: (i64, i64),
    modified: (i64, i64),
    /// Whether it was a regular file with other names too.
    linked: bool,
}

impl Stamp {
    /// A folder a tool writes its own locks in, which only its identity binds.
    fn identity(id: Id) -> Self {
        Self {
            id,
            size: 0,
            mode: 0,
            owner: (0, 0),
            changed: (0, 0),
            modified: (0, 0),
            linked: false,
        }
    }

    /// Whether `now` is the same state. A link another checkout made moves only the change time of
    /// a file, so that alone is no change while the file has other names.
    fn same(&self, now: &Self) -> bool {
        let kept = |at: &Self| (at.id, at.size, at.mode, at.owner, at.modified);
        kept(self) == kept(now) && (self.changed == now.changed || now.linked)
    }

    /// The earlier of two observations, or none when the later one saw another state.
    fn earlier(self, other: Self) -> Option<Self> {
        let (first, then) = match self.changed <= other.changed {
            true => (self, other),
            false => (other, self),
        };
        first.same(&then).then_some(first)
    }
}

/// The earlier of two observations of one name, or none when they saw different states.
fn earlier_name(one: Option<Name>, other: Option<Name>) -> Option<Option<Name>> {
    match (one, other) {
        (None, None) => Some(None),
        (Some(one), Some(other)) => Some(Some(Name {
            entry: one.entry.earlier(other.entry)?,
            target: match (one.target, other.target) {
                (None, None) => None,
                (Some(one), Some(other)) => Some(one.earlier(other)?),
                _ => return None,
            },
        })),
        _ => None,
    }
}

fn same_name(before: &Option<Name>, now: &Option<Name>) -> bool {
    match (before, now) {
        (None, None) => true,
        (Some(before), Some(now)) => {
            before.entry.same(&now.entry)
                && match (&before.target, &now.target) {
                    (None, None) => true,
                    (Some(before), Some(now)) => before.same(now),
                    _ => false,
                }
        }
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn observe(path: &Path, window: Option<Watched<'_>>) -> io::Result<Option<Name>> {
    safe(path)?;
    let entry = match statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(entry) => entry,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let target = if FileType::from_raw_mode(entry.st_mode) == FileType::Symlink {
        match fastgate_base::path::canonical(path) {
            Ok(physical) => {
                safe(&physical)?;
                let target = statat(CWD, &physical, AtFlags::SYMLINK_NOFOLLOW)?;
                Some(stamp(path, Some(&physical), &target, window)?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let entry = if lock_dir(path) && FileType::from_raw_mode(entry.st_mode) == FileType::Directory {
        // A tool creates its own locks here. Bind the directory and its config names.
        Stamp::identity((entry.st_dev, entry.st_ino))
    } else {
        stamp(path, None, &entry, window)?
    };
    Ok(Some(Name { entry, target }))
}

/// The state `path` shows, or the state of the file `end` that a link there leads to.
#[cfg(target_os = "linux")]
fn stamp(
    path: &Path,
    end: Option<&Path>,
    st: &Stat,
    window: Option<Watched<'_>>,
) -> io::Result<Stamp> {
    if let Some((window, trees)) = window {
        window.check_at(st, || trees.lead(path, end, window))?;
    }
    Ok(Stamp {
        id: (st.st_dev, st.st_ino),
        size: st.st_size as u64,
        mode: st.st_mode,
        owner: (st.st_uid, st.st_gid),
        changed: (st.st_ctime, st.st_ctime_nsec as i64),
        modified: (st.st_mtime, st.st_mtime_nsec as i64),
        linked: FileType::from_raw_mode(st.st_mode) == FileType::RegularFile && st.st_nlink > 1,
    })
}

#[cfg(not(target_os = "linux"))]
fn observe(path: &Path, window: Option<Watched<'_>>) -> io::Result<Option<Name>> {
    safe(path)?;
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let target = if meta.is_symlink() {
        match fastgate_base::path::canonical(path) {
            Ok(physical) => {
                safe(&physical)?;
                let target = physical.symlink_metadata()?;
                Some(stamp_path(path, Some(&physical), &target, window)?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let entry = if lock_dir(path) && meta.is_dir() {
        let id = file::id_at(path)?;
        Stamp::identity((id.device, id.inode))
    } else {
        stamp_path(path, None, &meta, window)?
    };
    Ok(Some(Name { entry, target }))
}

#[cfg(not(target_os = "linux"))]
fn stamp_path(
    path: &Path,
    end: Option<&Path>,
    meta: &std::fs::Metadata,
    window: Option<Watched<'_>>,
) -> io::Result<Stamp> {
    if let Some((window, trees)) = window {
        window.check_at(end.unwrap_or(path), meta, || trees.lead(path, end, window))?;
    }
    let id = file::id_at(path)?;
    Ok(Stamp {
        id: (id.device, id.inode),
        size: meta.len(),
        mode: file::attributes(meta),
        owner: file::owner(meta),
        changed: file::changed(meta).unwrap_or_default(),
        modified: file::modified(meta),
        linked: file::has_other_names(meta),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::inputs::recent::Reader;

    fn compare(ancestors: &Ancestors) -> io::Result<()> {
        let window = Window {
            not_before: (i64::MAX, 0),
            threads: 1,
            reader: Reader::current()?,
            left_out: crate::inputs::recent::LeftOut::default(),
        };
        ancestors.verify(&window, &Trees::of(&Roots::default()))
    }

    #[test]
    fn a_replaced_ancestor_invalidates_every_kind_of_input_below_it() {
        for name in [
            "declarations/index.d.ts",
            "configs/base.json",
            "wrapper/run",
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let ancestor = fixture.path().join("current");
            let input = ancestor.join(name);
            std::fs::create_dir_all(input.parent().unwrap()).unwrap();
            std::fs::write(&input, "unchanged bytes").unwrap();
            let mut roots = Roots::default();
            roots.anchor(input.clone());
            let mut ancestors = Ancestors::default();
            ancestors.record(&roots).unwrap();
            compare(&ancestors).unwrap();

            std::fs::rename(&ancestor, fixture.path().join("retired")).unwrap();
            std::fs::create_dir_all(input.parent().unwrap()).unwrap();
            std::fs::write(&input, "unchanged bytes").unwrap();
            assert!(compare(&ancestors).is_err(), "{name}");
        }
    }

    #[test]
    fn unrelated_ancestor_activity_is_ignored_but_new_resolution_names_are_refused() {
        let fixture = tempfile::tempdir().unwrap();
        let tree = fixture.path().join("project");
        std::fs::create_dir(&tree).unwrap();
        let mut roots = Roots::default();
        roots.tree(tree);
        let mut ancestors = Ancestors::default();
        ancestors.record(&roots).unwrap();
        std::fs::write(fixture.path().join("unrelated"), "other work").unwrap();
        compare(&ancestors).unwrap();
        std::fs::create_dir(fixture.path().join("node_modules")).unwrap();
        assert!(compare(&ancestors).is_err());
    }
    #[test]
    fn a_link_another_checkout_makes_to_a_resolution_name_is_no_change() {
        let fixture = tempfile::tempdir().unwrap();
        let package = fixture.path().join("package");
        let name = package.join("package.json");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(&name, "{}").unwrap();
        let observed = || {
            let mut roots = Roots::default();
            roots.tree(package.clone());
            let mut ancestors = Ancestors::default();
            ancestors.record(&roots).unwrap();
            ancestors
        };
        let time = || file::changed(&name.metadata().unwrap());
        let (mut first, also_first, before) = (observed(), observed(), time());
        for round in 0..5_000 {
            std::fs::hard_link(&name, fixture.path().join(format!("copy-{round}"))).unwrap();
            if time() != before {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_ne!(time(), before, "the link never showed");
        let now = name.metadata().unwrap();
        let window = Window {
            not_before: file::changed(&now).unwrap(),
            threads: 1,
            reader: Reader::current().unwrap(),
            left_out: crate::inputs::recent::LeftOut::default(),
        };
        assert!(file::modified(&now) < window.not_before);
        let mut roots = Roots::default();
        roots.tree(package.clone());
        let trees = Trees::of(&roots);
        first.verify(&window, &trees).unwrap();
        let mut later = observed();
        first.add(observed()).unwrap();
        later.add(also_first).unwrap();
        later.verify(&window, &trees).unwrap();
        first.verify(&window, &trees).unwrap();
        let nowhere = Roots::default();
        let outside = first.verify(&window, &Trees::of(&nowhere));
        assert!(outside.is_err(), "no scanned tree holds the name");

        let written = name.metadata().unwrap().modified().unwrap();
        std::fs::write(&name, "{ }").unwrap();
        let open = std::fs::File::options().write(true).open(&name).unwrap();
        open.set_modified(written).unwrap();
        assert!(compare(&first).is_err(), "another size under the old time");
    }
    #[test]
    fn a_linked_name_under_another_owner_is_a_change_in_either_order() {
        let at = |changed, group| Stamp {
            owner: (7, group),
            changed: (changed, 0),
            linked: true,
            ..Stamp::identity((1, 2))
        };
        assert!(at(1, 3).same(&at(2, 3)));
        assert!(!at(1, 3).same(&at(2, 4)));
        for (one, other) in [(at(1, 3), at(2, 3)), (at(2, 3), at(1, 3))] {
            assert_eq!(one.earlier(other).unwrap().changed, (1, 0));
        }
        let left = Stamp {
            linked: false,
            ..at(2, 3)
        };
        assert!(left.earlier(at(1, 3)).is_none(), "one name is left");
    }
}
