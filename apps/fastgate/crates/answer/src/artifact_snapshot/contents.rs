//! Complete, content-bound output trees. Every captured directory name must have a regular file
//! or directory witness, including names the general artifact scan could not follow.

use super::ArtifactSnapshot;
use crate::root::check_label;
use crate::{GuardedRead, Lease, Refused};
use std::path::{Path, PathBuf};

impl ArtifactSnapshot {
    /// Verifies the captured subtree and hashes all its files. Directories have no file digest.
    /// A name added, hidden behind a link, or lacking a stable captured stamp refuses the tree.
    pub fn output_tree(
        &self,
        directory: &Path,
        lease: &dyn Lease,
    ) -> Result<Vec<(PathBuf, Option<GuardedRead>)>, Refused> {
        check_label(directory)?;
        self.verify_namespace()?;
        if !self.directories.contains_key(directory) {
            return Err(Refused::Incomplete);
        }
        let mut pending = vec![directory.to_owned()];
        let mut items = Vec::new();
        while let Some(path) = pending.pop() {
            let content = if let Some(folder) = self.directories.get(&path) {
                pending.extend(folder.names.iter().rev().map(|name| path.join(name)));
                None
            } else {
                Some(self.output_file(&path, lease)?)
            };
            items.push((path, content));
        }
        self.confirm_output_tree(&items)?;
        Ok(items)
    }

    fn output_file(&self, path: &Path, lease: &dyn Lease) -> Result<GuardedRead, Refused> {
        let stamp = self.stamps.get(path).ok_or(Refused::Incomplete)?;
        if stamp.links() != 1 {
            return Err(Refused::Changed);
        }
        let read = self.root.read(path, lease)?;
        if read.stamp() != stamp {
            return Err(Refused::Changed);
        }
        Ok(read)
    }

    fn confirm_output_tree(&self, items: &[(PathBuf, Option<GuardedRead>)]) -> Result<(), Refused> {
        for (path, content) in items {
            let expected = match content {
                Some(read) => read.stamp(),
                None => &self.directories.get(path).ok_or(Refused::Incomplete)?.stamp,
            };
            if self.root.stat(path)? != *expected {
                return Err(Refused::Changed);
            }
        }
        self.verify_namespace()
    }
}
