//! The tracked inventory and exact argument expansion of a file-grain command target.

use fastgate_workspace::config::PerFile;
#[cfg(unix)]
use rustix::fs::{self, FileType, Mode, OFlags};
#[cfg(target_os = "linux")]
use rustix::fs::{CWD, ResolveFlags};
#[cfg(unix)]
use rustix::io::Errno;
use std::fs::File;
use std::io;
#[cfg(windows)]
use std::path::PathBuf;
use std::path::{Component, Path};

mod execute;
pub(crate) use execute::{Completed, Launch};

/// The inventory a supervised job must judge.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub files: Vec<String>,
}

impl Plan {
    pub(crate) fn verify(&self) -> Result<(), &'static str> {
        if !ordered(&self.files) || self.files.iter().any(|file| !label(file)) {
            return Err("the per-file inventory is not a unique ordered list of checkout paths");
        }
        Ok(())
    }

    pub(crate) fn recheck(&self, root: &Path, settings: &PerFile) -> Result<(), String> {
        let current = tracked_paths(root)
            .and_then(|tracked| inventory(root, &tracked, settings))
            .map_err(|why| format!("the tracked test inventory could not be rechecked: {why}"))?;
        if current != self.files {
            return Err("the tracked test inventory changed while the target ran".into());
        }
        Ok(())
    }
}

/// The checkout-relative paths in the Git index, before the per-file selection.
pub fn tracked_paths(root: &Path) -> Result<Vec<String>, String> {
    fastgate_workspace::git::Repo::open(root)
        .and_then(|repo| repo.tracked())
        .map_err(|why| why.cause)
}

fn ordered(files: &[String]) -> bool {
    files.windows(2).all(|pair| pair[0] < pair[1])
}

/// Select tracked regular files, looking only beneath the pinned checkout directory.
/// A deletion may still be in the index. Other unreadable entries refuse the inventory.
pub fn inventory(
    root: &Path,
    tracked: &[String],
    settings: &PerFile,
) -> Result<Vec<String>, String> {
    let matcher = settings.matcher()?;
    let checkout =
        Checkout::open(root).map_err(|why| format!("the checkout could not be opened: {why}"))?;
    let mut selected = Vec::new();
    for file in tracked.iter().filter(|file| matcher.is_match(file)) {
        if !label(file) {
            return Err(format!("{file:?} is not a checkout-relative file label"));
        }
        match checkout.regular(Path::new(file)) {
            Ok(None) => continue,
            Ok(Some(true)) => (),
            Ok(Some(false)) => {
                return Err(format!(
                    "tracked file {file:?} is not a readable regular file"
                ));
            }
            Err(why) => return Err(format!("tracked file {file:?} could not be read: {why}")),
        }
        selected.push(file.clone());
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

struct Checkout {
    folder: File,
    #[cfg(windows)]
    root: PathBuf,
}

impl Checkout {
    #[cfg(target_os = "linux")]
    fn open(root: &Path) -> io::Result<Self> {
        let folder = fs::openat(CWD, root, OFlags::PATH | OFlags::DIRECTORY, Mode::empty())?;
        Ok(Self {
            folder: File::from(folder),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn open(root: &Path) -> io::Result<Self> {
        let folder = fastgate_base::fs::regular::open_plain_dir(root)?;
        Ok(Self {
            folder,
            #[cfg(windows)]
            root: root.to_owned(),
        })
    }

    #[cfg(target_os = "linux")]
    fn regular(&self, path: &Path) -> io::Result<Option<bool>> {
        match fs::openat2(
            &self.folder,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(fd) => {
                Ok(Some(fs::fstat(&fd).is_ok_and(|stat| {
                    FileType::from_raw_mode(stat.st_mode).is_file()
                })))
            }
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn regular(&self, path: &Path) -> io::Result<Option<bool>> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut directory = self.folder.try_clone()?;
        let mut names = path.iter().peekable();
        while let Some(name) = names.next() {
            if names.peek().is_none() {
                return match fs::statat(&directory, name, fs::AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode).is_file())),
                    Err(Errno::NOENT) => Ok(None),
                    Err(error) => Err(error.into()),
                };
            }
            directory = match fs::openat(&directory, name, flags, Mode::empty()) {
                Ok(dir) => File::from(dir),
                Err(Errno::NOENT) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
        }
        Err(io::ErrorKind::InvalidInput.into())
    }

    #[cfg(windows)]
    fn regular(&self, path: &Path) -> io::Result<Option<bool>> {
        use fastgate_base::fs::{file, inspect};

        let expected = file::id_from_file(&self.folder)?;
        let check = || {
            if file::id_at(&self.root)? == expected {
                Ok(())
            } else {
                Err(io::Error::other("the checkout directory changed"))
            }
        };
        check()?;
        let Some(meta) = inspect::metadata(&self.root, path)? else {
            check()?;
            return Ok(None);
        };
        if !meta.is_file() || file::is_link(&meta) {
            return Ok(Some(false));
        }
        let full = self.root.join(path);
        let opened = file::open_windows(&full, false, false)?;
        let observed = opened.metadata()?;
        if !observed.is_file()
            || file::is_link(&observed)
            || file::id_from_file(&opened)? != file::id_at(&full)?
            || !inspect::regular(&self.root, path)?
        {
            return Err(io::Error::other(
                "the checkout file changed while it was inspected",
            ));
        }
        check()?;
        Ok(Some(true))
    }
}

fn label(file: &str) -> bool {
    !file.is_empty()
        && !file.contains('\0')
        && (!cfg!(windows) || !file.contains(['\\', ':']))
        && file
            .split('/')
            .all(|piece| !matches!(piece, "" | "." | ".."))
        && Path::new(file)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Replace the exact file word with an absolute path, independent of the configured directory.
pub fn argv(root: &Path, file: &str, settings: &PerFile) -> Result<Vec<String>, String> {
    argv_with_report(root, file, settings, None)
}

pub(crate) fn argv_with_report(
    root: &Path,
    file: &str,
    settings: &PerFile,
    report: Option<&str>,
) -> Result<Vec<String>, String> {
    if !root.is_absolute() || !label(file) {
        return Err("a per-file argument must be a file label in the checkout".into());
    }
    let path = root.join(file);
    let file = path
        .to_str()
        .ok_or("the file argument's checkout path is not UTF-8")?;
    Ok(settings
        .argv
        .iter()
        .map(|word| {
            if word == "{file}" {
                file.to_owned()
            } else if let Some(report) = report {
                word.replace(super::JUNIT_PLACEHOLDER, report)
            } else {
                word.clone()
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_skips_absent_index_entries_and_refuses_directory_operands() {
        let checkout = tempfile::tempdir().expect("checkout");
        let root = checkout.path();
        std::fs::write(root.join("file.spec"), "").expect("file");
        std::fs::create_dir(root.join("folder.spec")).expect("folder");
        let settings = PerFile {
            files: vec!["*.spec".into()],
            argv: vec!["runner".into(), "{file}".into()],
            junit: false,
            threads: None,
        };
        assert_eq!(
            inventory(
                root,
                &["missing.spec".into(), "file.spec".into()],
                &settings
            )
            .unwrap(),
            ["file.spec"]
        );
        assert!(inventory(root, &["folder.spec".into()], &settings).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_checkout_labels_exclude_native_separators_and_stream_names() {
        assert!(label("cases/example.spec"));
        assert!(!label(r"cases\example.spec"));
        assert!(!label("cases/example.spec:other"));
    }
}
