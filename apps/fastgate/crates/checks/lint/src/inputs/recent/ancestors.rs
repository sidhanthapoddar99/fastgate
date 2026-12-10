//! Bind the directories and names used to resolve scanned inputs.

use super::{Roots, Window, changed, invalid};
use fastgate_base::fs::file;
#[cfg(target_os = "linux")]
use rustix::fs::{AtFlags, CWD, FileType, Stat, statat};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

type Id = (u64, u64);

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
            self.directories.insert(path.to_owned(), directory(path)?);
            let languages = crate::language::all().flat_map(|language| language.resolution_names());
            for name in crate::tools::resolution_names().chain(languages) {
                self.record_name(path.join(name))?;
            }
        }
        Ok(())
    }

    fn record_name(&mut self, name: PathBuf) -> io::Result<()> {
        if let std::collections::btree_map::Entry::Vacant(entry) = self.names.entry(name) {
            let before = observe(entry.key(), None)?;
            entry.insert(before);
        }
        Ok(())
    }

    pub(crate) fn verify(&self, window: &Window) -> io::Result<()> {
        for (path, id) in &self.directories {
            if directory(path)? != *id {
                return Err(changed("a native input ancestor changed during the check"));
            }
        }
        for (path, before) in &self.names {
            if observe(path, Some(window))? != *before {
                return Err(changed(
                    "a native input resolution name changed during the check",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn add(&mut self, other: Self) -> io::Result<()> {
        agree(&mut self.directories, other.directories)?;
        agree(&mut self.names, other.names)
    }
}

fn agree<T: Eq>(existing: &mut BTreeMap<PathBuf, T>, next: BTreeMap<PathBuf, T>) -> io::Result<()> {
    for (path, value) in next {
        match existing.entry(path) {
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &value => {
                return Err(invalid());
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(value);
            }
            _ => (),
        }
    }
    Ok(())
}

fn safe(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || fastgate_base::forbidden(path)
    {
        return Err(invalid());
    }
    Ok(())
}

fn directory(path: &Path) -> io::Result<Id> {
    safe(path)?;
    if !path.metadata()?.is_dir() {
        return Err(invalid());
    }
    let id = file::id_following(path)?;
    Ok((id.device, id.inode))
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Name {
    entry: Stamp,
    target: Option<Stamp>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Stamp {
    id: Id,
    changed: (i64, i64),
    modified: (i64, i64),
}

#[cfg(target_os = "linux")]
fn observe(path: &Path, window: Option<&Window>) -> io::Result<Option<Name>> {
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
                Some(stamp(
                    &statat(CWD, physical, AtFlags::SYMLINK_NOFOLLOW)?,
                    window,
                )?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let entry = if lock_dir(path) && FileType::from_raw_mode(entry.st_mode) == FileType::Directory {
        // A tool creates its own locks here. Bind the directory and its config names.
        Stamp {
            id: (entry.st_dev, entry.st_ino),
            changed: (0, 0),
            modified: (0, 0),
        }
    } else {
        stamp(&entry, window)?
    };
    Ok(Some(Name { entry, target }))
}

#[cfg(target_os = "linux")]
fn stamp(st: &Stat, window: Option<&Window>) -> io::Result<Stamp> {
    if let Some(window) = window {
        window.check(st)?;
    }
    Ok(Stamp {
        id: (st.st_dev, st.st_ino),
        changed: (st.st_ctime, st.st_ctime_nsec as i64),
        modified: (st.st_mtime, st.st_mtime_nsec as i64),
    })
}

#[cfg(not(target_os = "linux"))]
fn observe(path: &Path, window: Option<&Window>) -> io::Result<Option<Name>> {
    safe(path)?;
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let target = if file::is_link(&meta) {
        match fastgate_base::path::canonical(path) {
            Ok(physical) => {
                safe(&physical)?;
                let target = physical.symlink_metadata()?;
                Some(stamp_path(&physical, &target, window)?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let entry = if lock_dir(path) && meta.is_dir() && !file::is_link(&meta) {
        let id = file::id_at(path)?;
        Stamp {
            id: (id.device, id.inode),
            changed: (0, 0),
            modified: (0, 0),
        }
    } else {
        stamp_path(path, &meta, window)?
    };
    Ok(Some(Name { entry, target }))
}

#[cfg(not(target_os = "linux"))]
fn stamp_path(path: &Path, meta: &std::fs::Metadata, window: Option<&Window>) -> io::Result<Stamp> {
    if let Some(window) = window {
        window.check(meta)?;
    }
    let id = file::id_at(path)?;
    Ok(Stamp {
        id: (id.device, id.inode),
        changed: file::changed(meta).unwrap_or_default(),
        modified: file::modified(meta),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::inputs::recent::Reader;

    fn compare(ancestors: &Ancestors) -> io::Result<()> {
        ancestors.verify(&Window {
            not_before: (i64::MAX, 0),
            threads: 1,
            reader: Reader::current()?,
        })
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
}
