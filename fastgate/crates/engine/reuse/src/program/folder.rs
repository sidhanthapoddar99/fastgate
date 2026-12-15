//! A program's working folder: every file below it, by content, links followed.

use super::{Hash, Hasher};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Past this many files a folder is not told, so a test run from the top of a large build costs
/// a bounded walk.
const MOST: usize = 200_000;

/// The digest of every file below `dir`, by its path from `dir` and its content, links followed.
/// `skip` names the paths, relative with `/`, whose files are not the program's input, such as
/// the build tool's own or another program's. An error when a file cannot be read or a link loops,
/// because the folder cannot then be told.
pub fn folder(dir: &Path, skip: &dyn Fn(&str) -> bool, hash: Hasher<'_>) -> Result<Hash, String> {
    let mut walk = Walk {
        skip,
        hash,
        files: Vec::new(),
        entered: BTreeSet::new(),
    };
    walk.enter(dir, "")?;
    walk.files.sort_unstable();
    let mut sum = Sha256::new();
    for (path, content) in &walk.files {
        sum.update((path.len() as u64).to_le_bytes());
        sum.update(path.as_bytes());
        sum.update(content);
    }
    Ok(sum.finalize().into())
}

struct Walk<'a> {
    skip: &'a dyn Fn(&str) -> bool,
    hash: Hasher<'a>,
    files: Vec<(String, Hash)>,
    /// The real folders on the way to the one being walked, so a link back to one is a loop.
    entered: BTreeSet<PathBuf>,
}

impl Walk<'_> {
    fn enter(&mut self, dir: &Path, prefix: &str) -> Result<(), String> {
        let unread = |why: std::io::Error| format!("{}: {why}", dir.display());
        let real = std::fs::canonicalize(dir).map_err(unread)?;
        if !self.entered.insert(real.clone()) {
            return Err(format!(
                "{}: a link leads back to a folder above it",
                dir.display()
            ));
        }
        for entry in std::fs::read_dir(dir).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err(format!("{}: a name that is not UTF-8", dir.display()));
            };
            let relative = format!("{prefix}{name}");
            if !(self.skip)(&relative) {
                self.take(&entry.path(), relative)?;
            }
        }
        self.entered.remove(&real);
        Ok(())
    }

    fn take(&mut self, path: &Path, relative: String) -> Result<(), String> {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => self.enter(path, &format!("{relative}/")),
            Ok(_) => {
                if self.files.len() >= MOST {
                    return Err(format!("more than {MOST} files below the working folder"));
                }
                let content = (self.hash)(path)
                    .ok_or_else(|| format!("{}: cannot be read", path.display()))?;
                self.files.push((relative, content));
                Ok(())
            }
            // A link that leads nowhere counts by where it points.
            Err(_) => {
                let target =
                    std::fs::read_link(path).map_err(|why| format!("{}: {why}", path.display()))?;
                let target = target.to_string_lossy();
                self.files
                    .push((relative, Sha256::digest(format!("link to {target}")).into()));
                Ok(())
            }
        }
    }
}
