//! Bind the directories and names used to resolve scanned inputs.

use super::{Roots, Window, at, changed, invalid, safe};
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

    /// Compares every folder and name. It gives the names whose moved change time the window
    /// excused, so that the scan can ask more of the folders above them.
    pub(crate) fn verify(&self, window: &Window) -> io::Result<Vec<PathBuf>> {
        let mut excused = Vec::new();
        for (path, id) in &self.directories {
            if at(path, directory(path))? != *id {
                return Err(changed("a native input ancestor changed during the check"));
            }
        }
        for (path, before) in &self.names {
            let mut now = at(path, observe(path, Some(window)))?;
            if let (Some(before), Some(now)) = (before, &mut now)
                && now.entry.excused
            {
                now.entry.changed = before.entry.changed;
                now.entry.excused = false;
                excused.push(path.clone());
            }
            if now != *before {
                return Err(changed(
                    "a native input resolution name changed during the check",
                ));
            }
        }
        Ok(excused)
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
    size: u64,
    mode: u32,
    owner: (u32, u32),
    changed: (i64, i64),
    modified: (i64, i64),
    /// Whether the window let a moved change time pass as a link that another checkout made.
    excused: bool,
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
            excused: false,
        }
    }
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
                    None,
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
        Stamp::identity((entry.st_dev, entry.st_ino))
    } else {
        stamp(&entry, window, Some(path))?
    };
    Ok(Some(Name { entry, target }))
}

/// A `name` that another checkout links is no change while its folder did not change.
#[cfg(target_os = "linux")]
fn stamp(st: &Stat, window: Option<&Window>, name: Option<&Path>) -> io::Result<Stamp> {
    let mut excused = false;
    if let Some(window) = window {
        window.check_file(st, || {
            excused = name.is_some_and(|name| window.folder_held(name));
            excused
        })?;
    }
    Ok(Stamp {
        id: (st.st_dev, st.st_ino),
        size: st.st_size as u64,
        mode: st.st_mode,
        owner: (st.st_uid, st.st_gid),
        changed: (st.st_ctime, st.st_ctime_nsec as i64),
        modified: (st.st_mtime, st.st_mtime_nsec as i64),
        excused,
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
    let target = if meta.is_symlink() {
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
    let entry = if lock_dir(path) && meta.is_dir() {
        let id = file::id_at(path)?;
        Stamp::identity((id.device, id.inode))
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
        size: meta.len(),
        mode: file::attributes(meta),
        owner: file::owner(meta),
        changed: file::changed(meta).unwrap_or_default(),
        modified: file::modified(meta),
        excused: false,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::inputs::recent::Reader;

    fn compare(ancestors: &Ancestors) -> io::Result<Vec<PathBuf>> {
        ancestors.verify(&Window {
            not_before: (i64::MAX, 0),
            threads: 1,
            reader: Reader::current()?,
            left_out: crate::inputs::recent::LeftOut::default(),
            checkout: PathBuf::new(),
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
    #[test]
    fn a_link_another_checkout_makes_to_a_resolution_name_is_no_change() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let package = fixture.path().join("package");
        let name = package.join("package.json");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(&name, "{}").unwrap();
        let mut roots = Roots::default();
        roots.tree(package.clone());
        let mut ancestors = Ancestors::default();
        ancestors.record(&roots).unwrap();
        let time = || file::changed(&name.metadata().unwrap()).unwrap();
        let before = time();
        for round in 0..5_000 {
            std::fs::hard_link(&name, fixture.path().join(format!("copy-{round}"))).unwrap();
            if time() != before {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_ne!(time(), before, "the link never showed");
        let window = Window {
            not_before: time(),
            threads: 1,
            reader: Reader::current().unwrap(),
            left_out: crate::inputs::recent::LeftOut::default(),
            checkout: PathBuf::new(),
        };
        let written = name.metadata().unwrap().modified().unwrap();
        assert!(file::modified(&name.metadata().unwrap()) < window.not_before);
        assert_eq!(
            ancestors.verify(&window).unwrap(),
            std::slice::from_ref(&name)
        );

        let set_mode = |mode| std::fs::set_permissions(&name, PermissionsExt::from_mode(mode));
        let mode = name.metadata().unwrap().permissions().mode();
        set_mode(0o700).unwrap();
        assert!(ancestors.verify(&window).is_err(), "another mode");
        set_mode(mode).unwrap();
        ancestors.verify(&window).unwrap();

        let resize = |text: &str| {
            std::fs::write(&name, text).unwrap();
            let open = std::fs::File::options().write(true).open(&name).unwrap();
            open.set_modified(written).unwrap();
        };
        resize("{ }");
        assert!(
            ancestors.verify(&window).is_err(),
            "another size under the old time"
        );
        resize("{}");
        ancestors.verify(&window).unwrap();

        // A change from before the window started is one the window never looked at.
        let later = Window {
            not_before: (i64::MAX, 0),
            threads: 1,
            reader: Reader::current().unwrap(),
            left_out: crate::inputs::recent::LeftOut::default(),
            checkout: PathBuf::new(),
        };
        assert!(ancestors.verify(&later).is_err(), "no window excused it");

        std::fs::write(package.join("new"), "").unwrap();
        assert!(ancestors.verify(&window).is_err(), "its folder changed too");
    }
}
