//! What the kernel keeps of each template input, for a build that cannot watch them. Every edit moves
//! a file's change time, also one that is undone, and every file that comes or goes moves its
//! folder's. So a look before the build and one after it tell what a watch tells, only later.

use super::{input_files, io, literal_start, named_files};
use crate::spec::Database;
use fastgate_base::fs::{file, inspect::Identity};
use fastgate_diag::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The inputs, every folder that a glob looks in with all it holds, and, marked `true`, the folders
/// above them, in which other files may come and go.
pub(crate) struct Stamps(BTreeMap<PathBuf, (bool, Identity)>);

impl Stamps {
    /// Looks before a build. A second edit in one tick of the file system's clock leaves no trace, so
    /// beside an input that is as new as this look, the tick has to end first.
    pub(super) fn before(db: &Database) -> Result<Self> {
        let quiet = file::quiet_before(std::time::SystemTime::now());
        let found = Self::of(db)?;
        let new = |at: &Identity| at.changed().is_none_or(|changed| changed >= quiet);
        if found.0.values().any(|(_, at)| new(at)) {
            std::thread::sleep(file::QUIET);
        }
        Ok(found)
    }

    fn of(db: &Database) -> Result<Self> {
        let root = &db.project_root;
        let mut found = Self(BTreeMap::new());
        let globs = db.inputs.iter().map(|glob| root.join(literal_start(glob)));
        let mut files = input_files(root, &db.inputs)?;
        files.extend(named_files(root, &db.build)?);
        for input in globs.chain(files.into_iter().map(|(_, file)| file)) {
            let above = input.ancestors().skip(1);
            for folder in above.take_while(|at| at.starts_with(root)) {
                found.look(folder, true)?;
            }
            found.tree(&input)?;
        }
        Ok(found)
    }

    fn tree(&mut self, path: &Path) -> Result<()> {
        if self.look(path, false)? {
            for entry in std::fs::read_dir(path).map_err(|e| io(path, &e))? {
                self.tree(&entry.map_err(|e| io(path, &e))?.path())?;
            }
        }
        Ok(())
    }

    /// Whether `path` is a folder.
    fn look(&mut self, path: &Path, above: bool) -> Result<bool> {
        let entry = std::fs::symlink_metadata(path).map_err(|e| io(path, &e))?;
        let stamp = (above, Identity::from(&entry));
        self.0.entry(path.to_owned()).or_insert(stamp).0 &= above;
        Ok(entry.is_dir())
    }

    /// Whether the inputs of `db` are as they were at this look.
    pub(super) fn hold(&self, db: &Database) -> Result<bool> {
        let now = Self::of(db)?.0;
        let place = |at: &Identity| (at.device(), at.inode());
        // A folder that was moved away and back has another change time, and its last entry has not.
        let same = |(now, was): (&(bool, Identity), &(bool, Identity))| {
            let stayed = place(&now.1) == place(&was.1) && !now.1.moved_only_in_change_time(&was.1);
            now == was || (now.0 && was.0 && stayed)
        };
        Ok(now.keys().eq(self.0.keys()) && now.values().zip(self.0.values()).all(same))
    }
}
