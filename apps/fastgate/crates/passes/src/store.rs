//! Opening the store: the project's tree folder pinned, the live generation read from its pointer,
//! and each of the generation's folders pinned, so every later read and write lands in the
//! generation this handle opened, even after a reset.

use crate::disk::layout::{PENDING, QUARANTINE, REFUSED, SEALS, SEGMENTS, generation_folder};
use crate::disk::{Folder, generation};
use crate::error::{At, damaged};
use crate::key::{Signer, strong_key};
use fastgate_home::{CacheShare, Home, ProjectId};
use fastgate_tree::Digest;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long a pass is believed after its run finished, unless the caller says otherwise: the
/// home's default keep time for a project's runs.
pub const KEEP_PASSES: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One project's pass store, open at one generation.
pub struct Store {
    tree: Folder,
    generation: u64,
    pub(crate) live: Live,
    pub(crate) signer: Arc<dyn Signer>,
    keep_ms: u64,
}

/// The folders of the generation a handle opened.
pub(crate) struct Live {
    pub(crate) identity: (u64, u64),
    pub(crate) segments: Folder,
    pub(crate) seals: Folder,
    pub(crate) refused: Folder,
    pub(crate) quarantine: Folder,
    pub(crate) pending: Folder,
}

impl Store {
    /// Opens the project's store in the home, `cache/<project>/tree/`, making it when it is new.
    pub fn open(
        home: &Home,
        project: &ProjectId,
        signer: Arc<dyn Signer>,
    ) -> fastgate_diag::Result<Store> {
        let (dir, _) = home.cache_dir(CacheShare::Tree, project)?;
        Store::open_at(&dir, signer)
    }

    /// Opens the store held in `dir`, making its first generation when it has none.
    pub fn open_at(dir: &Path, signer: Arc<dyn Signer>) -> fastgate_diag::Result<Store> {
        let tree = Folder::pin(dir).at(dir, "opened")?;
        let generation = generation::live_or_first(&tree)?;
        let live = Live::pin(&tree, generation)?;
        Ok(Store {
            tree,
            generation,
            live,
            signer,
            keep_ms: millis(KEEP_PASSES),
        })
    }

    /// Believes a pass for `keep` after its run finished, instead of [`KEEP_PASSES`].
    pub fn keeping(mut self, keep: Duration) -> Store {
        self.keep_ms = millis(keep);
        self
    }

    /// The generation this handle opened. Its reads and writes stay there after a reset.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The generation the pointer names now.
    pub fn live_generation(&self) -> fastgate_diag::Result<u64> {
        generation::read_pointer(&self.tree)?
            .ok_or_else(|| damaged(self.tree.path(), "the generation pointer is missing"))
    }

    /// Starts a new, empty generation and points the store at it: every pass, refusal,
    /// quarantine, attempt and seal is left behind. This handle stays on its old generation, so
    /// open the store again to use the new one. Returns the new generation's number.
    pub fn reset(&self) -> fastgate_diag::Result<u64> {
        generation::reset(&self.tree)
    }

    /// The bytes the store's segments and seals hold, in every generation folder: one listing per
    /// folder and one status call per file.
    pub fn bytes(&self) -> fastgate_diag::Result<u64> {
        let mut total = 0u64;
        for number in generation::folders(&self.tree)? {
            let name = generation_folder(number);
            let Some(folder) = self
                .tree
                .child_if_present(&name)
                .at(&self.tree.join(&name), "opened")?
            else {
                continue;
            };
            for held in [SEGMENTS, SEALS] {
                total = total.saturating_add(folder_bytes(&folder, held)?);
            }
        }
        Ok(total)
    }

    /// The store's folder, `cache/<project>/tree/`.
    pub fn path(&self) -> &Path {
        self.tree.path()
    }

    /// The strong key of a pass digest, using the same home key this handle verifies.
    pub fn strong_key(&self, digest: &Digest) -> Digest {
        strong_key(self.signer(), digest)
    }

    /// How long a pass is believed, in milliseconds.
    pub(crate) fn keep_ms(&self) -> u64 {
        self.keep_ms
    }

    pub(crate) fn signer(&self) -> &dyn Signer {
        self.signer.as_ref()
    }
}

impl Live {
    fn pin(tree: &Folder, generation: u64) -> fastgate_diag::Result<Live> {
        let name = generation_folder(generation);
        let root = tree.child(&name).at(&tree.join(&name), "opened")?;
        let pin = |folder: &str| root.child(folder).at(&root.join(folder), "opened");
        Ok(Live {
            identity: root.identity().at(root.path(), "identified")?,
            segments: pin(SEGMENTS)?,
            seals: pin(SEALS)?,
            refused: pin(REFUSED)?,
            quarantine: pin(QUARANTINE)?,
            pending: pin(PENDING)?,
        })
    }
}

fn folder_bytes(generation: &Folder, held: &str) -> fastgate_diag::Result<u64> {
    let path = generation.join(held);
    let Some(folder) = generation.child_if_present(held).at(&path, "opened")? else {
        return Ok(0);
    };
    let mut total = 0u64;
    for name in folder.names().at(&path, "listed")? {
        let size = folder
            .file_size(&name)
            .at(&folder.join(&name), "measured")?;
        total = total.saturating_add(size.unwrap_or(0));
    }
    Ok(total)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
