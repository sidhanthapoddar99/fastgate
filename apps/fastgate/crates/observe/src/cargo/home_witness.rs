//! Checks that mutations remaining in the log could not have touched Cargo home's namespace.

use super::{CargoHomeWitness, can_replace_entry, directory};
use crate::{Act, Kernel, Question};
use rustix::fs::fstat;
use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Verified direct bookkeeping operations were already removed by the recorder. A remaining
/// mutation can preserve the witness only when it is disjoint from the home and its direct names.
pub(crate) fn proves_disjoint_mutations<'a>(
    witness: &CargoHomeWitness,
    calls: impl Iterator<Item = &'a Question>,
) -> bool {
    let mut paths = MutationPaths::default();
    calls
        .filter(|call| mutates(call))
        .all(|call| paths.remember(witness.path(), call))
        && paths
            .parents
            .iter()
            .all(|parent| paths.disjoint(witness, parent))
}

#[derive(Default)]
struct MutationPaths {
    parents: BTreeSet<PathBuf>,
    made_directories: BTreeSet<PathBuf>,
    replaced_names: BTreeSet<PathBuf>,
}

impl MutationPaths {
    fn remember(&mut self, home: &Path, call: &Question) -> bool {
        let path: PathBuf = call
            .base
            .directory()
            .join(&call.path)
            .components()
            .collect();
        if !plain(&path) || affects_home(home, &path) {
            return false;
        }
        if let Some(Kernel::Path(actual) | Kernel::Deleted(actual)) = &call.kernel {
            return plain(actual) && !affects_home(home, actual);
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        self.parents.insert(parent.to_owned());
        if matches!(call.call, "mkdir" | "mkdirat") {
            self.made_directories.insert(path);
        } else if can_replace_entry(call) && !removes_directory(call) {
            // A rename or symlink can change which directory a later name traverses, even
            // if the original spelling and inode are restored by retirement.
            self.replaced_names.insert(path);
        }
        true
    }

    fn disjoint(&self, witness: &CargoHomeWitness, parent: &Path) -> bool {
        let home = witness.identity();
        if parent
            .ancestors()
            .any(|part| self.replaced_names.contains(part))
        {
            return false;
        }
        for current in parent.ancestors() {
            match directory(current).and_then(|fd| Ok(fstat(fd)?)) {
                Ok(stat) => {
                    return current != parent
                        || (stat.st_dev, stat.st_ino) != (home.device, home.inode);
                }
                Err(why)
                    if why.kind() == io::ErrorKind::NotFound
                        && self.made_directories.contains(current) => {}
                Err(_) => return false,
            }
        }
        false
    }
}

fn plain(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| part == Component::ParentDir)
        && !crate::forbidden(path)
}

fn affects_home(home: &Path, path: &Path) -> bool {
    home.starts_with(path) || path.parent() == Some(home)
}

fn mutates(call: &Question) -> bool {
    call.outcome.is_ok()
        && (call.act == Act::Change
            || call.act == Act::Open
                && !call.flag("O_PATH")
                && ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
                    .into_iter()
                    .any(|flag| call.flag(flag)))
}

fn removes_directory(call: &Question) -> bool {
    call.call == "rmdir" || call.call == "unlinkat" && call.flag("AT_REMOVEDIR")
}
