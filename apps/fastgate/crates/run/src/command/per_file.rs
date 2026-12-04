//! The tracked inventory and exact argument expansion of a file-grain command target.

use fastgate_workspace::config::PerFile;
use rustix::fs::{self, CWD, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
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
    let checkout = fs::openat(CWD, root, OFlags::PATH | OFlags::DIRECTORY, Mode::empty())
        .map_err(|why| format!("the checkout could not be opened: {why}"))?;
    let mut selected = Vec::new();
    for file in tracked.iter().filter(|file| matcher.is_match(file)) {
        if !label(file) {
            return Err(format!("{file:?} is not a checkout-relative file label"));
        }
        let found = fs::openat2(
            &checkout,
            file.as_str(),
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        );
        let fd = match found {
            Ok(fd) => fd,
            Err(Errno::NOENT) => continue,
            Err(why) => return Err(format!("tracked file {file:?} could not be read: {why}")),
        };
        if !fs::fstat(&fd).is_ok_and(|s| FileType::from_raw_mode(s.st_mode).is_file()) {
            return Err(format!(
                "tracked file {file:?} is not a readable regular file"
            ));
        }
        selected.push(file.clone());
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

fn label(file: &str) -> bool {
    !file.is_empty()
        && !file.contains('\0')
        && file
            .split('/')
            .all(|piece| !matches!(piece, "" | "." | ".."))
        && Path::new(file)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Replace the exact file word. The absolute path starts with a slash even for a file
/// whose checkout label starts with a dash, and still works from a configured working directory.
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
