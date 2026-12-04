//! Admission to the shared project cache. The CLI supplies the legacy results inventory.

use crate::Store;
use crate::disk::Folder;
use crate::disk::layout::{
    CACHEDIR_TAG, SEALS, SEGMENTS, is_seal_name, is_segment_name, parse_generation_folder,
};
use crate::error::At;
use crate::store::existing_tree;
use fastgate_home::{Home, ProjectId};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

pub const PROJECT_CAP_BYTES: u64 = 512 << 20;
pub const MAX_SEGMENTS: usize = 64;
pub(crate) const MAX_SEGMENT_BYTES: u64 = 256 << 20;

static SEGMENT_MAINTENANCE: AtomicBool = AtomicBool::new(false);

/// This process published a segment or could not publish because the segment count was full.
pub fn segment_maintenance_requested() -> bool {
    SEGMENT_MAINTENANCE.load(Ordering::Relaxed)
}

pub(crate) fn request_segment_maintenance() {
    SEGMENT_MAINTENANCE.store(true, Ordering::Relaxed);
}

impl Store {
    /// Refresh the legacy results inventory on an already borrowed store.
    pub fn set_results_bytes(&self, bytes: u64) {
        self.results_bytes.store(bytes, Ordering::Relaxed);
    }

    /// Supplies the caller's latest legacy results size for subsequent publications.
    pub fn with_results_bytes(self, bytes: u64) -> Self {
        self.set_results_bytes(bytes);
        self
    }

    /// Counts bytes held by the store's segments and seals, including retired generations.
    pub fn bytes(&self) -> fastgate_diag::Result<u64> {
        self.bytes_with(|| Ok(())).at(self.tree.path(), "measured")
    }

    /// Counts the project's tree bytes without making a store or opening its authentication key.
    pub fn existing_bytes(home: &Home, project: &ProjectId) -> fastgate_diag::Result<u64> {
        let Some(tree) = existing_tree(home, project)? else {
            return Ok(0);
        };
        tree_bytes(&tree, &mut || Ok(())).at(tree.path(), "measured")
    }

    pub(crate) fn bytes_with(
        &self,
        mut checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<u64> {
        tree_bytes(&self.tree, &mut checkpoint)
    }

    pub(crate) fn segment_fits(&self, bytes: u64) -> fastgate_diag::Result<bool> {
        if bytes > MAX_SEGMENT_BYTES {
            return Ok(false);
        }
        let folder = &self.live.segments;
        let full = self
            .has_segments(MAX_SEGMENTS, || Ok(()))
            .at(folder.path(), "listed")?;
        if full {
            request_segment_maintenance();
        }
        Ok(!full && self.fits(0, bytes)?)
    }

    pub(crate) fn has_segments(
        &self,
        limit: usize,
        checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<bool> {
        Ok(self
            .live
            .segments
            .names_checked(checkpoint)?
            .iter()
            .filter(|name| is_segment_name(name))
            .take(limit)
            .count()
            == limit)
    }

    pub(crate) fn seal_fits(
        &self,
        previous_bytes: u64,
        new_bytes: u64,
    ) -> fastgate_diag::Result<bool> {
        self.fits(previous_bytes, new_bytes)
    }

    fn fits(&self, replaced: u64, incoming: u64) -> fastgate_diag::Result<bool> {
        let results_bytes = self.results_bytes.load(Ordering::Relaxed);
        if results_bytes >= PROJECT_CAP_BYTES {
            return Ok(false);
        }
        Ok(self
            .bytes()?
            .saturating_sub(replaced)
            .saturating_add(results_bytes)
            .saturating_add(incoming)
            <= PROJECT_CAP_BYTES)
    }
}

fn tree_bytes(tree: &Folder, checkpoint: &mut impl FnMut() -> io::Result<()>) -> io::Result<u64> {
    let mut total = 0u64;
    for name in tree.names_checked(&mut *checkpoint)? {
        checkpoint()?;
        if parse_generation_folder(&name).is_none() {
            continue;
        }
        let Some(folder) = tree.child_if_present(&name)? else {
            continue;
        };
        total = total.saturating_add(folder_bytes(
            &folder,
            SEGMENTS,
            is_segment_name,
            checkpoint,
        )?);
        total = total.saturating_add(folder_bytes(&folder, SEALS, is_seal_name, checkpoint)?);
    }
    Ok(total)
}

fn folder_bytes(
    generation: &Folder,
    held: &str,
    owned: impl Fn(&str) -> bool,
    checkpoint: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<u64> {
    let Some(folder) = generation.child_if_present(held)? else {
        return Ok(0);
    };
    let mut total = 0u64;
    for name in folder.names_checked(&mut *checkpoint)? {
        checkpoint()?;
        if owned(&name) || name == CACHEDIR_TAG {
            let size = folder.file_size(&name)?;
            total = total.saturating_add(size.unwrap_or(0));
        }
    }
    Ok(total)
}
