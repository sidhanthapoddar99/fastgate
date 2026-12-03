//! Opening the store: the project's tree folder pinned, the live generation read from its pointer,
//! and each of the generation's folders pinned, so every later read and write lands in the
//! generation this handle opened, even after a reset.

use crate::disk::layout::{PENDING, QUARANTINE, REFUSED, SEALS, SEGMENTS, generation_folder};
use crate::disk::{Folder, generation};
use crate::error::{At, damaged};
use crate::key::{Signer, strong_key};
use fastgate_home::{Area, CacheShare, Home, PROJECT_ID_FILE, ProjectId};
use fastgate_tree::Digest;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, atomic::AtomicU64};
use std::time::Duration;

/// How long a pass is believed after its run finished, unless the caller says otherwise: the
/// home's default keep time for a project's runs.
pub const KEEP_PASSES: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One project's pass store, open at one generation.
pub struct Store {
    pub(crate) tree: Folder,
    generation: u64,
    pub(crate) live: Live,
    pub(crate) signer: Arc<dyn Signer>,
    keep_ms: u64,
    pub(crate) results_bytes: AtomicU64,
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
        Self::pin(tree, generation, signer)
    }

    /// Opens an initialized store without creating any files, including its authentication key.
    pub fn open_existing(
        home: &Home,
        project: &ProjectId,
        signer: impl FnOnce() -> fastgate_diag::Result<Arc<dyn Signer>>,
    ) -> fastgate_diag::Result<Option<Store>> {
        let Some(tree) = existing_tree(home, project)? else {
            return Ok(None);
        };
        let Some(number) = generation::read_pointer(&tree)? else {
            return Ok(None);
        };
        Self::pin(tree, number, signer()?).map(Some)
    }

    fn pin(tree: Folder, generation: u64, signer: Arc<dyn Signer>) -> fastgate_diag::Result<Store> {
        let live = Live::pin(&tree, generation)?;
        Ok(Store {
            tree,
            generation,
            live,
            signer,
            keep_ms: millis(KEEP_PASSES),
            results_bytes: AtomicU64::new(0),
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

pub(crate) fn existing_tree(
    home: &Home,
    project: &ProjectId,
) -> fastgate_diag::Result<Option<Folder>> {
    let path = home.path(Area::Cache);
    let cache = match Folder::pin(&path) {
        Ok(cache) => cache,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).at(&path, "opened"),
    };
    let name = project.folder_name();
    let Some(folder) = cache
        .child_if_present(&name)
        .at(&cache.join(&name), "opened")?
    else {
        return Ok(None);
    };
    let share = CacheShare::Tree.name();
    let tree = folder
        .child_if_present(share)
        .at(&folder.join(share), "opened")?;
    if tree.is_some() {
        check_claim(&folder, project)?;
    }
    Ok(tree)
}

fn check_claim(folder: &Folder, project: &ProjectId) -> fastgate_diag::Result<()> {
    let path = folder.join(PROJECT_ID_FILE);
    let expected = format!("{project}\n");
    let mut found = Vec::new();
    if let Some(file) = folder.open_file(PROJECT_ID_FILE).at(&path, "opened")? {
        file.take(expected.len() as u64 + 1)
            .read_to_end(&mut found)
            .at(&path, "read")?;
    }
    if found != expected.as_bytes() {
        return Err(damaged(&path, "the project claim does not match"));
    }
    Ok(())
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
